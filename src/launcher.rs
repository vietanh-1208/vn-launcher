use crate::config::{InstanceConfig, LauncherConfig, ModLoader};
use crate::fabric::ensure_fabric_loader;
use crate::java::{ensure_java_runtime, recommended_java_major, verify_java_executable};
use crate::modloader::ensure_forge_or_neoforge;
use crate::modrinth::{has_mod, install_project_for_loader, ContentKind};
use crate::mojang::{build_http_client, ensure_vanilla_version};
use crate::optimizer::{
    apply_offline_skin, configure_elyby_skin_loader, ensure_high_perf_gpu,
    prepare_game_dir, HardwareInfo,
};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::{Arc, Mutex};

pub struct LaunchedProcessInfo {
    pub child: Child,
    pub java_exe: PathBuf,
    pub java_banner: String,
    pub java_major: u32,
    pub masked_cmd_summary: String,
}

pub struct LaunchAccount {
    pub username: String,
    pub uuid: String,
    pub access_token: String,
    pub user_type: String,
    pub offline_skin: String,
    pub javaagent_arg: Option<String>,
}

/// `--quickPlayMultiplayer` exists since 1.20; older versions use `--server/--port`.
fn supports_quick_play(mc_version: &str) -> bool {
    if let Some(rest) = mc_version.strip_prefix("1.") {
        let minor: u32 = rest.split('.').next().and_then(|m| m.parse().ok()).unwrap_or(0);
        minor >= 20
    } else {
        true // snapshots & new-style versions (e.g. 26.1)
    }
}

/// Downloads everything needed and starts Minecraft. Returns the running game process
/// (stdout/stderr piped so the launcher can show the game log).
pub fn prepare_and_launch(
    config: &LauncherConfig,
    instance: &InstanceConfig,
    account: &LaunchAccount,
    override_server: Option<String>,
    hw: &HardwareInfo,
    status: &Arc<Mutex<String>>,
) -> Result<Child, String> {
    prepare_and_launch_inner(config, instance, account, override_server, hw, status, &[])
        .map(|info| info.child)
}

pub fn prepare_and_launch_with_details(
    config: &LauncherConfig,
    instance: &InstanceConfig,
    account: &LaunchAccount,
    override_server: Option<String>,
    hw: &HardwareInfo,
    status: &Arc<Mutex<String>>,
) -> Result<LaunchedProcessInfo, String> {
    prepare_and_launch_inner(config, instance, account, override_server, hw, status, &[])
}

#[cfg(test)]
pub fn prepare_and_launch_for_test(
    config: &LauncherConfig,
    instance: &InstanceConfig,
    account: &LaunchAccount,
    hw: &HardwareInfo,
    status: &Arc<Mutex<String>>,
    test_game_args: &[&str],
) -> Result<Child, String> {
    prepare_and_launch_inner(config, instance, account, None, hw, status, test_game_args)
        .map(|info| info.child)
}

fn prepare_and_launch_inner(
    config: &LauncherConfig,
    instance: &InstanceConfig,
    account: &LaunchAccount,
    override_server: Option<String>,
    hw: &HardwareInfo,
    status: &Arc<Mutex<String>>,
    test_game_args: &[&str],
) -> Result<LaunchedProcessInfo, String> {
    if instance.loader == ModLoader::Fabric {
        crate::fabric::ensure_fabric_supported_version(&instance.mc_version)?;
    }
    let client = build_http_client(120)?;

    let shared_dir = crate::config::LauncherConfig::normalize_data_dir(&config.shared_dir());
    let game_dir = crate::config::LauncherConfig::normalize_data_dir(&config.instance_game_dir(&instance.id));

    let vanilla = ensure_vanilla_version(&client, &shared_dir, &instance.mc_version, status)?;

    let json_java = vanilla.version_info.java_version.as_ref().map(|j| j.major_version);
    let required_java_major = recommended_java_major(&instance.mc_version, json_java);
    let java_override = if !instance.java_path.trim().is_empty() {
        instance.java_path.clone()
    } else {
        config.custom_java_path.clone()
    };
    let java_exe = ensure_java_runtime(&client, &config.runtimes_dir(), required_java_major, &java_override, status)?;
    let (actual_java_major, java_banner) = verify_java_executable(&java_exe)?;
    if actual_java_major < required_java_major {
        return Err(format!(
            "Java thực tế ({}) là Java {}, không đáp ứng yêu cầu tối thiểu Java {} của MC {}.",
            java_exe.display(),
            actual_java_major,
            required_java_major,
            instance.mc_version
        ));
    }
    let java_major = actual_java_major;
    ensure_high_perf_gpu(&java_exe);

    let mut diag = crate::diagnostics::run_pre_launch_checks(config, instance, java_major, &java_exe, status)?;
    if !diag.broken_libraries.is_empty() {
        let mut quarantined_any = false;
        for broken in &diag.broken_libraries {
            match crate::diagnostics::quarantine_stale_broken_library(broken) {
                Ok(true) => quarantined_any = true,
                Ok(false) => {}
                Err(e) => return Err(e),
            }
        }
        if quarantined_any {
            let _ = ensure_vanilla_version(&client, &shared_dir, &instance.mc_version, status)?;
            diag = crate::diagnostics::run_pre_launch_checks(config, instance, java_major, &java_exe, status)?;
        }
    }
    if let Some(first_warn) = diag.warnings.first() {
        if let Ok(mut s) = status.lock() {
            *s = format!("⚠ {}", first_warn);
        }
    }
    let mut effective_instance = instance.clone();
    effective_instance.ram_mb = diag.safe_ram_mb;
    let instance = &effective_instance;

    let mut classpath: Vec<PathBuf> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut extra_jvm_args: Vec<String> = Vec::new();
    let mut extra_game_args: Vec<String> = Vec::new();
    let main_class = match instance.loader {
        ModLoader::Fabric => {
            let fabric = ensure_fabric_loader(
                &client,
                &shared_dir,
                &instance.mc_version,
                instance.loader_version.as_deref(),
                status,
            )?;
            for (ga, jar) in fabric.fabric_jars {
                seen.insert(ga);
                classpath.push(jar);
            }
            fabric.main_class
        }
        ModLoader::NeoForge | ModLoader::Forge => {
            let spec = ensure_forge_or_neoforge(
                &client,
                &java_exe,
                &shared_dir,
                &instance.mc_version,
                instance.loader,
                instance.loader_version.as_deref(),
                status,
            )?;
            for (ga, jar) in spec.jars {
                if !ga.is_empty() {
                    seen.insert(ga);
                }
                if !classpath.contains(&jar) {
                    classpath.push(jar);
                }
            }
            extra_jvm_args = spec.extra_jvm_args;
            extra_game_args = spec.extra_game_args;
            spec.main_class
        }
        ModLoader::Vanilla => vanilla.version_info.main_class.clone(),
    };
    for (ga, jar) in &vanilla.classpath_jars {
        if seen.contains(ga) || !jar.exists() || classpath.contains(jar) {
            continue;
        }
        seen.insert(ga.clone());
        classpath.push(jar.clone());
    }
    if !main_class.contains("bootstraplauncher")
        && !main_class.contains("modlauncher")
        && !main_class.contains("fml.startup")
    {
        classpath.push(vanilla.client_jar.clone());
    }

    prepare_game_dir(&game_dir)?;
    if instance.afk_mode {
        crate::optimizer::apply_afk_graphics_options(&game_dir)?;
    }
    let loader_slug = match instance.loader {
        ModLoader::Fabric => Some("fabric"),
        ModLoader::NeoForge => Some("neoforge"),
        ModLoader::Forge => Some("forge"),
        ModLoader::Vanilla => None,
    };
    if account.javaagent_arg.is_some() {
        // Ely.by account: ensure CustomSkinLoader alongside authlib-injector so skins
        // also render properly on offline-mode / cracked servers (e.g. online-mode=false).
        if let Some(slug) = loader_slug {
            if !has_mod(&game_dir, "customskinloader") {
                if let Err(e) = install_project_for_loader(
                    &client,
                    ContentKind::Mod,
                    "customskinloader",
                    &instance.mc_version,
                    slug,
                    &game_dir,
                    status,
                ) {
                    if let Ok(mut s) = status.lock() {
                        *s = format!("⚠ Bỏ qua cài CustomSkinLoader: {}", e);
                    }
                }
            }
            let cached_skin = (!account.offline_skin.trim().is_empty())
                .then(|| Path::new(account.offline_skin.trim()));
            if let Err(e) = configure_elyby_skin_loader(&game_dir, &account.username, cached_skin) {
                if let Ok(mut s) = status.lock() {
                    *s = format!("⚠ Không cấu hình được CustomSkinLoader Ely.by: {}", e);
                }
            }
        }
    } else if instance.loader == ModLoader::Fabric && !account.offline_skin.trim().is_empty() {
        let skin_p = Path::new(account.offline_skin.trim());
        if skin_p.exists() {
            if !has_mod(&game_dir, "customskinloader") {
                if let Err(e) = install_project_for_loader(
                    &client,
                    ContentKind::Mod,
                    "customskinloader",
                    &instance.mc_version,
                    "fabric",
                    &game_dir,
                    status,
                ) {
                    if let Ok(mut s) = status.lock() {
                        *s = format!("⚠ Bỏ qua cài CustomSkinLoader: {}", e);
                    }
                }
            }
            if let Err(e) = apply_offline_skin(&game_dir, &account.username, skin_p) {
                if let Ok(mut s) = status.lock() {
                    *s = format!("⚠ Không áp dụng được skin offline: {}", e);
                }
            }
        }
    }

    for jar in &mut classpath {
        if let Ok(abs_jar) = std::path::absolute(&*jar) {
            *jar = abs_jar;
        }
        if !jar.is_file() {
            return Err(format!("Thiếu file thư viện classpath: {}", jar.display()));
        }
    }
    if instance.loader == ModLoader::Fabric {
        let main_entry = format!("{}.class", main_class.replace('.', "/"));
        if !classpath
            .iter()
            .any(|jar| crate::fabric::verify_jar_archive(jar, Some(&main_entry)))
        {
            return Err(format!(
                "Classpath Fabric thiếu lớp khởi động '{}' (kiểm tra thư viện fabric-loader trong {}).",
                main_class,
                shared_dir.join("libraries").display()
            ));
        }
    }

    let libs_abs = crate::java::to_ascii_safe_windows_path(&crate::modloader::abs_libraries_dir(&shared_dir));
    let natives_safe = crate::java::to_ascii_safe_windows_path(&vanilla.natives_dir);
    let game_dir_safe = crate::java::to_ascii_safe_windows_path(&game_dir);
    let assets_dir_safe = crate::java::to_ascii_safe_windows_path(&vanilla.assets_dir);
    let mut args = crate::optimizer::build_jvm_args(instance, java_major, &natives_safe, hw);
    args.extend(extra_jvm_args);
    if !args.iter().any(|a| a.starts_with("-DlibraryDirectory=")) {
        args.push(format!("-DlibraryDirectory={}", libs_abs.to_string_lossy()));
    }
    if let Some(ref agent) = account.javaagent_arg {
        args.push(agent.clone());
    }
    args.push("-cp".into());
    let cp_sep = crate::modloader::classpath_separator();
    args.push(
        classpath
            .iter()
            .map(|p| crate::java::to_ascii_safe_windows_path(p).to_string_lossy().to_string())
            .collect::<Vec<_>>()
            .join(cp_sep),
    );
    args.push(main_class);
    args.extend([
        "--username".into(),
        account.username.clone(),
        "--version".into(),
        instance.mc_version.clone(),
        "--gameDir".into(),
        game_dir_safe.to_string_lossy().to_string(),
        "--assetsDir".into(),
        assets_dir_safe.to_string_lossy().to_string(),
        "--assetIndex".into(),
        vanilla.asset_index_id.clone(),
        "--uuid".into(),
        account.uuid.clone(),
        "--accessToken".into(),
        account.access_token.clone(),
        "--userType".into(),
        account.user_type.clone(),
    ]);
    if needs_user_properties_arg(
        &instance.mc_version,
        vanilla.version_info.minecraft_arguments.as_deref(),
    ) {
        args.extend(["--userProperties".into(), "{}".into()]);
    }
    if supports_version_type_arg(
        &instance.mc_version,
        vanilla.version_info.minecraft_arguments.as_deref(),
    ) {
        args.extend([
            "--versionType".into(),
            resolve_launch_version_type(vanilla.version_info.version_type.as_deref()),
        ]);
    }
    args.extend(extra_game_args);
    args.extend(test_game_args.iter().map(|s| (*s).to_string()));
    if instance.fullscreen && !instance.afk_mode {
        args.push("--fullscreen".into());
    } else if instance.afk_mode {
        let w = if instance.window_width >= 1280 { 480 } else { instance.window_width.max(480) };
        let h = if instance.window_height >= 720 { 360 } else { instance.window_height.max(360) };
        args.extend(["--width".into(), w.to_string(), "--height".into(), h.to_string()]);
    } else {
        args.extend([
            "--width".into(),
            instance.window_width.max(640).to_string(),
            "--height".into(),
            instance.window_height.max(480).to_string(),
        ]);
    }

    let server = override_server
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| instance.quick_join_server.trim().to_string());
    if !server.is_empty() {
        if supports_quick_play(&instance.mc_version) {
            args.push("--quickPlayMultiplayer".into());
            args.push(server);
        } else {
            let mut parts = server.splitn(2, ':');
            let host = parts.next().unwrap_or_default().to_string();
            let port = parts.next().unwrap_or("25565").to_string();
            args.extend(["--server".into(), host, "--port".into(), port]);
        }
    }

    let masked_jvm_only = crate::log_analyzer::redact_sensitive_text(
        &args
            .iter()
            .take_while(|a| *a != "-cp")
            .cloned()
            .collect::<Vec<_>>()
            .join(" "),
    );
    let masked_cmd_summary = format!(
        "Java: {} ({}) [{}] | RAM: {}MB | WorkDir: {} | ClasspathJars: {} | JVM: {}",
        java_exe.display(),
        java_banner,
        std::env::consts::ARCH,
        instance.ram_mb,
        game_dir.display(),
        classpath.len(),
        masked_jvm_only
    );

    if let Ok(mut s) = status.lock() {
        *s = format!("Đang mở Minecraft {}...", instance.mc_version);
    }

    let mut cmd = Command::new(&java_exe);
    cmd.current_dir(&game_dir_safe)
        .args(&args)
        .env("__GL_THREADED_OPTIMIZATIONS", "0")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        const ABOVE_NORMAL_PRIORITY_CLASS: u32 = 0x0000_8000;
        cmd.creation_flags(CREATE_NO_WINDOW | ABOVE_NORMAL_PRIORITY_CLASS); // no black console + smooth CPU priority
    }
    let child = cmd
        .spawn()
        .map_err(|e| format!("Không chạy được Java ({}): {}", java_exe.display(), e))?;
    Ok(LaunchedProcessInfo {
        child,
        java_exe,
        java_banner,
        java_major,
        masked_cmd_summary,
    })
}

/// Resolves Minecraft's `--versionType` from the original version manifest metadata,
/// defaulting to `"release"` so vanilla/modded title screens keep Mojang/loader originals without launcher watermarks.
pub fn resolve_launch_version_type(raw: Option<&str>) -> String {
    raw.map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string)
        .unwrap_or_else(|| "release".to_string())
}

/// Legacy Minecraft versions prior to 1.9 (and any version JSON declaring `--userProperties`)
/// require `--userProperties {}` on startup.
pub fn needs_user_properties_arg(mc_version: &str, minecraft_arguments: Option<&str>) -> bool {
    if minecraft_arguments.is_some_and(|ma| ma.contains("--userProperties")) {
        return true;
    }
    if let Some(rest) = mc_version.trim().strip_prefix("1.") {
        if let Some(minor) = rest
            .split(['.', '-', '_', '+'])
            .next()
            .and_then(|m| m.parse::<u32>().ok())
        {
            return minor < 9;
        }
    }
    false
}

/// Mojang added `--versionType` in 1.9.3/1.9.4; omit it when legacy JSON `minecraftArguments`
/// does not declare `--versionType` (or for `< 1.9`).
pub fn supports_version_type_arg(mc_version: &str, minecraft_arguments: Option<&str>) -> bool {
    if let Some(ma) = minecraft_arguments {
        return ma.contains("--versionType");
    }
    if let Some(rest) = mc_version.trim().strip_prefix("1.") {
        if let Some(minor) = rest
            .split(['.', '-', '_', '+'])
            .next()
            .and_then(|m| m.parse::<u32>().ok())
        {
            return minor >= 9;
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::{needs_user_properties_arg, resolve_launch_version_type, supports_version_type_arg};

    #[test]
    fn test_resolve_launch_version_type_preserves_original_and_avoids_watermark() {
        assert_eq!(resolve_launch_version_type(None), "release");
        assert_eq!(resolve_launch_version_type(Some("")), "release");
        assert_eq!(resolve_launch_version_type(Some("  ")), "release");
        assert_eq!(resolve_launch_version_type(Some("release")), "release");
        assert_eq!(resolve_launch_version_type(Some("snapshot")), "snapshot");
        assert_eq!(resolve_launch_version_type(Some("old_beta")), "old_beta");
    }

    #[test]
    fn test_legacy_user_properties_and_version_type_flags() {
        let mc_189 = "--username ${auth_player_name} --userProperties ${user_properties} --userType ${user_type}";
        assert!(needs_user_properties_arg("1.8.9", Some(mc_189)));
        assert!(needs_user_properties_arg("1.7.10", None));
        assert!(!supports_version_type_arg("1.8.9", Some(mc_189)));
        assert!(!supports_version_type_arg("1.8.9", None));

        let mc_1122 = "--username ${auth_player_name} --userType ${user_type} --versionType ${version_type}";
        assert!(!needs_user_properties_arg("1.12.2", Some(mc_1122)));
        assert!(supports_version_type_arg("1.12.2", Some(mc_1122)));
        assert!(!needs_user_properties_arg("1.13.2", None));
        assert!(supports_version_type_arg("1.13.2", None));
    }
}
