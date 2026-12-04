use crate::config::{total_ram_mb, InstanceConfig, OptimizationProfile};
use std::fs;
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone)]
pub struct HardwareInfo {
    pub ram_mb: u64,
    pub cpu_name: String,
    pub cpu_threads: usize,
    pub gpu_name: String,
    pub has_dedicated_gpu: bool,
}

impl Default for HardwareInfo {
    fn default() -> Self {
        let ram_mb = total_ram_mb();
        let cpu_threads = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        Self {
            ram_mb,
            cpu_name: "Đang nhận diện CPU...".into(),
            cpu_threads,
            gpu_name: "Đang nhận diện GPU...".into(),
            has_dedicated_gpu: false,
        }
    }
}

/// Detects CPU, RAM, and GPU on a background thread without blocking the UI.
pub fn detect_hardware() -> HardwareInfo {
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    sys.refresh_cpu_list(sysinfo::CpuRefreshKind::everything());

    let ram_mb = (sys.total_memory() / (1024 * 1024)).max(total_ram_mb());
    let cpu_threads = sys.cpus().len().max(1);
    let cpu_name = sys
        .cpus()
        .first()
        .map(|c| c.brand().trim().to_string())
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "CPU x64".into());

    let mut gpu_name = "Integrated Graphics".to_string();
    let mut has_dedicated_gpu = false;
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        if let Ok(out) = Command::new("powershell")
            .args([
                "-NoProfile",
                "-WindowStyle",
                "Hidden",
                "-Command",
                "(Get-CimInstance Win32_VideoController | Select-Object -ExpandProperty Name) -join '|'",
            ])
            .creation_flags(0x0800_0000)
            .output()
        {
            let raw = String::from_utf8_lossy(&out.stdout).trim().to_string();
            let gpus: Vec<&str> = raw.split('|').map(|s| s.trim()).filter(|s| !s.is_empty()).collect();
            if let Some(dgpu) = gpus.iter().find(|g| {
                let l = g.to_lowercase();
                l.contains("nvidia") || l.contains("geforce") || l.contains("rtx") || l.contains("gtx") || l.contains("radeon rx")
            }) {
                gpu_name = (*dgpu).to_string();
                has_dedicated_gpu = true;
            } else if let Some(first) = gpus.first() {
                gpu_name = (*first).to_string();
            }
        }
    }
    #[cfg(target_os = "linux")]
    {
        if let Ok(out) = Command::new("sh")
            .args(["-c", "lspci 2>/dev/null | grep -iE 'vga|3d|display'"])
            .output()
        {
            let raw = String::from_utf8_lossy(&out.stdout);
            for line in raw.lines() {
                let desc = line.split(':').last().unwrap_or(line).trim();
                if !desc.is_empty() {
                    let l = desc.to_lowercase();
                    if l.contains("nvidia") || l.contains("geforce") || l.contains("rtx") || l.contains("gtx") || l.contains("radeon rx") {
                        gpu_name = desc.to_string();
                        has_dedicated_gpu = true;
                        break;
                    } else if gpu_name.is_empty() {
                        gpu_name = desc.to_string();
                    }
                }
            }
        }
    }
    #[cfg(target_os = "macos")]
    {
        if let Ok(out) = Command::new("system_profiler")
            .arg("SPDisplaysDataType")
            .output()
        {
            let raw = String::from_utf8_lossy(&out.stdout);
            for line in raw.lines() {
                let t = line.trim();
                if let Some(val) = t.strip_prefix("Chipset Model:") {
                    gpu_name = val.trim().to_string();
                    let l = gpu_name.to_lowercase();
                    has_dedicated_gpu = l.contains("apple m") || l.contains("radeon") || l.contains("pro");
                    break;
                }
            }
        }
    }

    HardwareInfo {
        ram_mb,
        cpu_name,
        cpu_threads,
        gpu_name,
        has_dedicated_gpu,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EffectiveProfile {
    Low,
    Balanced,
    High,
}

impl EffectiveProfile {
    pub fn label(&self) -> &'static str {
        match self {
            EffectiveProfile::Low => crate::ui::tr("Máy yếu (Potato PC)", "Low (Potato PC)"),
            EffectiveProfile::Balanced => crate::ui::tr("Tầm trung (Balanced)", "Balanced"),
            EffectiveProfile::High => crate::ui::tr("Máy khỏe (High-End)", "High-End"),
        }
    }
}

pub fn resolve_profile(profile: OptimizationProfile, hw: &HardwareInfo) -> EffectiveProfile {
    match profile {
        OptimizationProfile::Low => EffectiveProfile::Low,
        OptimizationProfile::Balanced => EffectiveProfile::Balanced,
        OptimizationProfile::High => EffectiveProfile::High,
        OptimizationProfile::Auto => {
            if hw.ram_mb <= 6_400 || hw.cpu_threads <= 4 {
                EffectiveProfile::Low
            } else if hw.ram_mb >= 15_360 && hw.has_dedicated_gpu {
                EffectiveProfile::High
            } else {
                EffectiveProfile::Balanced
            }
        }
    }
}

pub fn recommended_ram_for_profile(eff: EffectiveProfile, hw: &HardwareInfo) -> u32 {
    let max_safe = (hw.ram_mb as u32).saturating_sub(2560).max(1536);
    let target = match eff {
        EffectiveProfile::Low => 2048.min(max_safe),
        EffectiveProfile::Balanced => 3584.min(max_safe),
        EffectiveProfile::High => 6144.min(max_safe),
    };
    target.max(1536)
}

/// Checks whether `game_dir/mods` contains any `.jar` file whose name includes `DistantHorizons` (case-insensitive).
pub fn has_distant_horizons_mod(game_dir: &Path) -> bool {
    let mods_dir = game_dir.join("mods");
    fs::read_dir(mods_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.ends_with(".jar") && n.contains("distanthorizons")
        })
}

/// Adjusts `options.txt` `renderDistance` to `8` when Distant Horizons is present and `renderDistance > 12` or unset.
pub fn ensure_distant_horizons_render_distance(game_dir: &Path) -> Result<bool, String> {
    let options = game_dir.join("options.txt");
    let existing = fs::read_to_string(&options).unwrap_or_default();
    let mut lines: Vec<String> = Vec::new();
    let mut found = false;
    let mut changed = false;
    for raw in existing.lines() {
        if let Some((k, v)) = raw.split_once(':') {
            if k.trim() == "renderDistance" {
                found = true;
                let cur = v.trim().parse::<u32>().ok();
                if cur.map(|rd| rd > 12).unwrap_or(true) {
                    lines.push("renderDistance:8".into());
                    changed = true;
                } else {
                    lines.push(raw.to_string());
                }
                continue;
            }
        }
        lines.push(raw.to_string());
    }
    if !found {
        lines.push("renderDistance:8".into());
        changed = true;
    }
    if changed {
        if let Some(parent) = options.parent() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
        let mut out = lines.join("\n");
        if !out.is_empty() {
            out.push('\n');
        }
        fs::write(&options, out).map_err(|e| e.to_string())?;
    }
    Ok(changed)
}

/// JVM arguments helper preserving explicit user GC choices (`use_zgc` is opt-in only).
pub fn build_jvm_args_for_dir(
    instance: &InstanceConfig,
    _game_dir: &Path,
    java_major: u32,
    natives_dir: &Path,
    hw: &HardwareInfo,
) -> Vec<String> {
    build_jvm_args(instance, java_major, natives_dir, hw)
}

/// Splits user-supplied JVM flags honoring quoted tokens (`"..."` and `'...'`) so paths with spaces aren't torn apart.
pub fn split_jvm_args_quoted(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut quote: Option<char> = None;
    for ch in raw.chars() {
        match quote {
            Some(q) if ch == q => {
                quote = None;
            }
            Some(_) => cur.push(ch),
            None if ch == '"' || ch == '\'' => {
                quote = Some(ch);
            }
            None if ch.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            None => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn is_gc_selector_flag(arg: &str) -> bool {
    matches!(
        arg,
        "-XX:+UseG1GC"
            | "-XX:+UseZGC"
            | "-XX:+UseSerialGC"
            | "-XX:+UseParallelGC"
            | "-XX:+UseParallelOldGC"
            | "-XX:+UseShenandoahGC"
            | "-XX:+UseConcMarkSweepGC"
            | "-XX:+UseEpsilonGC"
    )
}

fn is_flag_incompatible_with_java(arg: &str, java_major: u32) -> bool {
    if java_major >= 23 && arg == "-XX:+ZGenerational" {
        return true;
    }
    if java_major >= 17
        && matches!(
            arg,
            "-XX:+UseConcMarkSweepGC"
                | "-XX:+CMSIncrementalMode"
                | "-XX:+AggressiveOpts"
                | "-XX:+UseBiasedLocking"
        )
    {
        return true;
    }
    if java_major <= 8
        && (arg.starts_with("--add-")
            || arg.starts_with("--enable-native-access")
            || arg == "-XX:+UseZGC"
            || arg == "-XX:+ZGenerational")
    {
        return true;
    }
    false
}

/// JVM arguments tuned per hardware tier (Low / Balanced / High), guarding against duplicate GCs,
/// version-removed JVM options (e.g. Java 25 `-XX:+ZGenerational`), and broken quoted paths.
pub fn build_jvm_args(
    instance: &InstanceConfig,
    java_major: u32,
    natives_dir: &Path,
    hw: &HardwareInfo,
) -> Vec<String> {
    let custom_parts: Vec<String> = split_jvm_args_quoted(&instance.custom_jvm_args)
        .into_iter()
        .filter(|a| !is_flag_incompatible_with_java(a, java_major))
        .collect();
    let custom_has_xmx = custom_parts.iter().any(|a| a.starts_with("-Xmx"));
    let custom_has_xms = custom_parts.iter().any(|a| a.starts_with("-Xms"));
    let custom_has_gc = custom_parts.iter().any(|a| is_gc_selector_flag(a));

    let ram = instance.ram_mb.max(1024);
    let eff = resolve_profile(instance.optimization_profile, hw);
    let xms = if instance.afk_mode {
        ram.min(256)
    } else {
        match eff {
            EffectiveProfile::Low => ram.min(512),
            EffectiveProfile::Balanced => ram.min(1024),
            EffectiveProfile::High => ram.min(2048),
        }
    };
    let mut args = Vec::new();
    if !custom_has_xmx {
        args.push(format!("-Xmx{}M", ram));
    }
    if !custom_has_xms {
        args.push(format!("-Xms{}M", xms));
    }
    #[cfg(target_os = "macos")]
    {
        args.push("-XstartOnFirstThread".into());
    }

    if !custom_has_gc {
        if instance.afk_mode {
            // Ultra-light single-thread SerialGC minimizes idle CPU & RAM footprint across multiple AFK tabs
            for a in [
                "-XX:+UseSerialGC",
                "-XX:MinHeapFreeRatio=10",
                "-XX:MaxHeapFreeRatio=20",
            ] {
                args.push(a.into());
            }
        } else if instance.use_zgc && java_major >= 21 {
            args.push("-XX:+UseZGC".into());
            if java_major < 23 {
                args.push("-XX:+ZGenerational".into());
            }
        } else if java_major <= 8 {
            // Safe Java 8 G1GC baseline only: never inject Java 9+/17+/21+ flags onto legacy MC (1.8.9..1.16.5)
            for a in [
                "-XX:+UseG1GC",
                "-XX:+UnlockExperimentalVMOptions",
                "-XX:+DisableExplicitGC",
                "-XX:MaxGCPauseMillis=50",
                "-XX:G1HeapRegionSize=8M",
            ] {
                args.push(a.into());
            }
        } else {
            let tier_flags: &[&str] = match eff {
                EffectiveProfile::Low => &[
                    "-XX:+UseG1GC",
                    "-XX:MaxGCPauseMillis=50",
                    "-XX:+UnlockExperimentalVMOptions",
                    "-XX:+DisableExplicitGC",
                    "-XX:G1HeapWastePercent=5",
                    "-XX:+AlwaysActAsServerClassMachine",
                    "-XX:+UseStringDeduplication",
                ],
                EffectiveProfile::Balanced => &[
                    "-XX:+UseG1GC",
                    "-XX:+UnlockExperimentalVMOptions",
                    "-XX:+DisableExplicitGC",
                    "-XX:G1NewSizePercent=20",
                    "-XX:G1ReservePercent=20",
                    "-XX:G1HeapRegionSize=8M",
                    "-XX:MaxGCPauseMillis=100",
                    "-XX:+PerfDisableSharedMem",
                    "-XX:+AlwaysActAsServerClassMachine",
                    "-XX:+UseStringDeduplication",
                ],
                EffectiveProfile::High => &[
                    "-XX:+UseG1GC",
                    "-XX:+ParallelRefProcEnabled",
                    "-XX:MaxGCPauseMillis=30",
                    "-XX:+UnlockExperimentalVMOptions",
                    "-XX:+DisableExplicitGC",
                    "-XX:G1NewSizePercent=30",
                    "-XX:G1MaxNewSizePercent=40",
                    "-XX:G1HeapRegionSize=8M",
                    "-XX:G1ReservePercent=20",
                    "-XX:G1HeapWastePercent=5",
                    "-XX:+PerfDisableSharedMem",
                    "-XX:+AlwaysActAsServerClassMachine",
                    "-XX:+UseStringDeduplication",
                ],
            };
            for a in tier_flags {
                args.push((*a).into());
            }
            if eff == EffectiveProfile::High && hw.ram_mb >= 15_360 {
                args.push("-XX:+AlwaysPreTouch".into());
            }
        }
    }
    if java_major >= 21 {
        args.push("--enable-native-access=ALL-UNNAMED".into());
    }

    let natives = natives_dir.to_string_lossy();
    args.push(format!("-Djava.library.path={}", natives));
    args.push(format!("-Dorg.lwjgl.librarypath={}", natives));
    args.push(format!("-Dminecraft.launcher.brand={}", crate::branding::jvm_launcher_brand()));
    args.push(format!("-Dminecraft.launcher.version={}", crate::updater::APP_VERSION));

    for part in custom_parts {
        if !args.contains(&part) {
            args.push(part);
        }
    }
    args
}

/// Creates the standard folders and a sensible options.txt the FIRST time only.
/// After that the player's in-game settings are never overwritten.
pub fn prepare_game_dir(game_dir: &Path) -> Result<(), String> {
    for sub in ["mods", "resourcepacks", "shaderpacks", "saves", "screenshots", "config"] {
        fs::create_dir_all(game_dir.join(sub)).map_err(|e| e.to_string())?;
    }
    let options = game_dir.join("options.txt");
    if !options.exists() {
        let initial = if total_ram_mb() <= 4_600 {
            "lang:vi_vn\nrenderDistance:6\nsimulationDistance:5\nenableVsync:false\nmaxFps:260\ngraphicsMode:0\nrenderClouds:\"false\"\nentityDistanceScaling:0.5\nentityShadows:false\nbiomeBlendRadius:0\nao:0\nmipmapLevels:0\nparticles:2\n"
        } else {
            "lang:vi_vn\nrenderDistance:12\nsimulationDistance:8\nenableVsync:false\nmaxFps:260\ngraphicsMode:1\nrenderClouds:\"false\"\nentityDistanceScaling:0.75\nbiomeBlendRadius:1\nparticles:1\n"
        };
        let _ = fs::write(&options, initial);
    }
    // Prevent Lithium + ModernFix getTemperature mixin conflict when ModernFix is installed
    let has_modernfix = fs::read_dir(game_dir.join("mods"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| e.file_name().to_string_lossy().to_lowercase().contains("modernfix"));
    if has_modernfix {
        ensure_modernfix_compat(game_dir);
    }
    Ok(())
}

/// Applies tiered graphics settings (`Low` / `Balanced` / `High`) to `options.txt` in-place.
/// Non-destructive: if the user installed Bobby or Distant Horizons (or set renderDistance higher on High-End),
/// existing `renderDistance` is preserved and never lowered.
pub fn optimize_graphics_options(
    game_dir: &Path,
    profile: OptimizationProfile,
    hw: &HardwareInfo,
) -> Result<EffectiveProfile, String> {
    fs::create_dir_all(game_dir).map_err(|e| e.to_string())?;
    let eff = resolve_profile(profile, hw);

    let has_view_mod = fs::read_dir(game_dir.join("mods"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .any(|e| {
            let n = e.file_name().to_string_lossy().to_lowercase();
            n.contains("bobby") || n.contains("distanthorizons") || n.contains("distant-horizons")
        });

    let presets: &[(&str, &str)] = match eff {
        EffectiveProfile::Low => &[
            ("renderDistance", "6"),
            ("simulationDistance", "5"),
            ("enableVsync", "false"),
            ("maxFps", "260"),
            ("graphicsMode", "0"),
            ("renderClouds", "\"false\""),
            ("entityDistanceScaling", "0.5"),
            ("entityShadows", "false"),
            ("biomeBlendRadius", "0"),
            ("ao", "0"),
            ("mipmapLevels", "0"),
            ("particles", "2"),
        ],
        EffectiveProfile::Balanced => &[
            ("renderDistance", "12"),
            ("simulationDistance", "8"),
            ("enableVsync", "false"),
            ("maxFps", "260"),
            ("graphicsMode", "1"),
            ("renderClouds", "\"fast\""),
            ("entityDistanceScaling", "0.75"),
            ("entityShadows", "true"),
            ("biomeBlendRadius", "1"),
            ("mipmapLevels", "2"),
            ("particles", "1"),
        ],
        EffectiveProfile::High => &[
            ("renderDistance", "16"),
            ("simulationDistance", "12"),
            ("enableVsync", "false"),
            ("maxFps", "260"),
            ("graphicsMode", "1"),
            ("renderClouds", "\"fancy\""),
            ("entityDistanceScaling", "1.0"),
            ("entityShadows", "true"),
            ("biomeBlendRadius", "2"),
            ("mipmapLevels", "4"),
            ("particles", "0"),
        ],
    };

    upsert_options_txt(game_dir, presets, Some((has_view_mod, eff)))?;
    Ok(eff)
}

const AFK_OPTIONS_PRESETS: &[(&str, &str)] = &[
    ("renderDistance", "2"),
    ("simulationDistance", "2"),
    ("enableVsync", "false"),
    ("maxFps", "15"),
    ("graphicsMode", "0"),
    ("renderClouds", "\"false\""),
    ("entityDistanceScaling", "0.5"),
    ("entityShadows", "false"),
    ("biomeBlendRadius", "0"),
    ("ao", "0"),
    ("mipmapLevels", "0"),
    ("particles", "2"),
    ("pauseOnLostFocus", "false"),
    ("soundCategory_master", "0.0"),
];

/// Applies minimal AFK/multi-tab settings in-place (muted audio, 15 FPS, 2 chunks, pauseOnLostFocus:false).
/// Called only when `instance.afk_mode` is enabled.
pub fn apply_afk_graphics_options(game_dir: &Path) -> Result<(), String> {
    upsert_options_txt(game_dir, AFK_OPTIONS_PRESETS, None)
}

fn upsert_options_txt(
    game_dir: &Path,
    presets: &[(&str, &str)],
    preserve_high_rd: Option<(bool, EffectiveProfile)>,
) -> Result<(), String> {
    fs::create_dir_all(game_dir).map_err(|e| e.to_string())?;
    let options = game_dir.join("options.txt");
    let existing = fs::read_to_string(&options).unwrap_or_default();

    let mut seen = vec![false; presets.len()];
    let mut lines: Vec<String> = Vec::new();
    for raw_line in existing.lines() {
        let mut replaced = false;
        if let Some((k, v)) = raw_line.split_once(':') {
            for (idx, (pk, pv)) in presets.iter().enumerate() {
                if k == *pk {
                    if k == "renderDistance" {
                        if let Some((has_view_mod, eff)) = preserve_high_rd {
                            let cur_rd = v.trim().parse::<u32>().unwrap_or(0);
                            let target_rd = pv.parse::<u32>().unwrap_or(12);
                            if (has_view_mod && cur_rd >= 12) || (eff == EffectiveProfile::High && cur_rd > target_rd) {
                                lines.push(raw_line.to_string());
                                seen[idx] = true;
                                replaced = true;
                                break;
                            }
                        }
                    }
                    lines.push(format!("{}:{}", pk, pv));
                    seen[idx] = true;
                    replaced = true;
                    break;
                }
            }
        }
        if !replaced {
            lines.push(raw_line.to_string());
        }
    }
    if lines.is_empty() {
        lines.push("lang:vi_vn".to_string());
    }
    for (idx, (pk, pv)) in presets.iter().enumerate() {
        if !seen[idx] {
            lines.push(format!("{}:{}", pk, pv));
        }
    }
    fs::write(&options, lines.join("\n") + "\n").map_err(|e| e.to_string())?;
    Ok(())
}

/// Registers the Java executable to use High Performance GPU in Windows Graphics Preferences.
pub fn ensure_high_perf_gpu(java_exe: &Path) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let exe_path = java_exe.to_string_lossy().replace('\'', "''");
        let ps = format!(
            "$p='HKCU:\\Software\\Microsoft\\DirectX\\UserGpuPreferences'; if(!(Test-Path $p)){{New-Item -Path $p -Force|Out-Null}}; Set-ItemProperty -Path $p -Name '{}' -Value 'GpuPreference=2;' -Force",
            exe_path
        );
        let _ = Command::new("powershell")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .creation_flags(0x0800_0000)
            .status();
    }
    #[cfg(not(windows))]
    let _ = java_exe;
}

pub fn ensure_modernfix_compat(game_dir: &Path) {
    let cfg_dir = game_dir.join("config");
    let _ = fs::create_dir_all(&cfg_dir);
    let mf = cfg_dir.join("modernfix-mixins.properties");
    let existing = fs::read_to_string(&mf).unwrap_or_default();
    if !existing.contains("mixin.perf.remove_biome_temperature_cache") {
        let mut out = existing.trim_end().to_string();
        if !out.is_empty() {
            out.push('\n');
        }
        out.push_str("mixin.perf.remove_biome_temperature_cache=false\n");
        let _ = fs::write(&mf, out);
    }
}

/// Configures Bobby so the in-game Render Distance ("Kh.cách kết xuất") slider
/// unlocks past 32 chunks (up to max_distance, e.g. 1024) while keeping all other
/// Bobby settings at default.
pub fn patch_bobby(game_dir: &Path, max_distance: u32) {
    let cfg_dir = game_dir.join("config");
    let _ = fs::create_dir_all(&cfg_dir);
    let max_d = max_distance.clamp(64, 1024);
    let content = format!(
        "enabled=true\nno-block-entities=true\nmax-render-distance={}\n",
        max_d
    );
    let _ = fs::write(cfg_dir.join("bobby.conf"), content);
}

/// Adjusts or creates the Distant Horizons v5 config tuned for high FPS + far horizon.
pub fn patch_distant_horizons(game_dir: &Path, lod_radius: u32) -> bool {
    let cfg_dir = game_dir.join("config");
    let _ = fs::create_dir_all(&cfg_dir);
    let path = cfg_dir.join("DistantHorizons.toml");
    let cpus = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
    let dh_threads = (cpus / 4).clamp(1, 3);
    let radius = lod_radius.clamp(32, 1024);

    let Ok(content) = fs::read_to_string(&path) else {
        // Pre-seed a valid v5 config before first launch so DH immediately uses fast settings
        let initial = format!(
            "_version = 5\n\n[common.multiThreading]\n\tnumberOfThreads = {}\n\tthreadRunTimeRatio = \"0.65\"\n\n[client.advanced.graphics]\n\tenableSsao = false\n\n[client.advanced.graphics.quality]\n\tlodChunkRenderDistanceRadius = {}\n\tenableCaveCulling = false\n",
            dh_threads, radius
        );
        let _ = fs::write(&path, initial);
        return true;
    };

    let replacements: [(&str, String); 5] = [
        ("lodChunkRenderDistanceRadius", radius.to_string()),
        ("numberOfThreads", dh_threads.to_string()),
        ("threadRunTimeRatio", "\"0.65\"".to_string()),
        ("enableSsao", "false".to_string()),
        ("enableCaveCulling", "false".to_string()),
    ];

    let mut changed = false;
    let mut out = String::with_capacity(content.len());
    for line in content.lines() {
        let trimmed = line.trim_start();
        let mut replaced = None;
        for (key, value) in &replacements {
            if trimmed.starts_with(&format!("{} =", key)) {
                let indent = &line[..line.len() - trimmed.len()];
                let new_line = format!("{}{} = {}", indent, key, value);
                if new_line != line {
                    changed = true;
                }
                replaced = Some(new_line);
                break;
            }
        }
        out.push_str(replaced.as_deref().unwrap_or(line));
        out.push('\n');
    }
    if changed {
        let _ = fs::write(&path, out);
    }
    true
}

/// Copies a local `.png` skin into `CustomSkinLoader/LocalSkin/skins/<username>.png`
/// and configures `CustomSkinLoader.json` so Offline accounts display their custom skin.
pub fn apply_offline_skin(game_dir: &Path, username: &str, skin_src: &Path) -> Result<(), String> {
    if !skin_src.exists() {
        return Err("Không tìm thấy file ảnh Skin đã chọn.".into());
    }
    let csl_dir = game_dir.join("CustomSkinLoader");
    let skins_dir = csl_dir.join("LocalSkin").join("skins");
    fs::create_dir_all(&skins_dir).map_err(|e| e.to_string())?;
    fs::copy(skin_src, skins_dir.join(format!("{}.png", username))).map_err(|e| e.to_string())?;

    let cfg_path = csl_dir.join("CustomSkinLoader.json");
    let should_write = fs::read_to_string(&cfg_path)
        .map(|s| !s.contains("\"LocalSkin\"") || !s.contains("\"ElyBy\""))
        .unwrap_or(true);
    if should_write {
        let cfg = serde_json::json!({
            "enable": true,
            "enableDynamicSkull": true,
            "enableTransparentSkin": true,
            "forceLoadAllTextures": true,
            "loadlist": [
                { "name": "LocalSkin", "type": "Legacy", "checkPNG": false, "skin": "LocalSkin/skins/{USERNAME}.png", "model": "auto" },
                { "name": "ElyBy", "type": "ElyByAPI", "root": "https://skinsystem.ely.by/textures/" },
                { "name": "Mojang", "type": "MojangAPI" },
                { "name": "LittleSkin", "type": "CustomSkinAPI", "root": "https://littleskin.cn/csl/" }
            ]
        });
        let _ = fs::write(&cfg_path, serde_json::to_string_pretty(&cfg).unwrap_or_default());
    }
    Ok(())
}

/// Configures CustomSkinLoader so Ely.by skins & capes load reliably in singleplayer
/// and on offline-mode / cracked multiplayer servers (`online-mode=false`), using
/// `ElyByAPI` primary lookup and an optional local cached skin PNG fallback.
pub fn configure_elyby_skin_loader(
    game_dir: &Path,
    username: &str,
    cached_skin: Option<&Path>,
) -> Result<(), String> {
    let csl_dir = game_dir.join("CustomSkinLoader");
    let skins_dir = csl_dir.join("LocalSkin").join("skins");
    fs::create_dir_all(&skins_dir).map_err(|e| e.to_string())?;
    if let Some(src) = cached_skin {
        if src.exists() {
            let _ = fs::copy(src, skins_dir.join(format!("{}.png", username)));
        }
    }
    let cfg_path = csl_dir.join("CustomSkinLoader.json");
    let should_write = fs::read_to_string(&cfg_path)
        .map(|s| !s.contains("\"ElyBy\""))
        .unwrap_or(true);
    if should_write {
        let cfg = serde_json::json!({
            "enable": true,
            "enableDynamicSkull": true,
            "enableTransparentSkin": true,
            "forceLoadAllTextures": true,
            "loadlist": [
                { "name": "ElyBy", "type": "ElyByAPI", "root": "https://skinsystem.ely.by/textures/" },
                { "name": "Mojang", "type": "MojangAPI" },
                { "name": "LocalSkin", "type": "Legacy", "checkPNG": false, "skin": "LocalSkin/skins/{USERNAME}.png", "model": "auto" },
                { "name": "LittleSkin", "type": "CustomSkinAPI", "root": "https://littleskin.cn/csl/" }
            ]
        });
        fs::write(&cfg_path, serde_json::to_string_pretty(&cfg).unwrap_or_default())
            .map_err(|e| e.to_string())?;
    }
    Ok(())
}

pub fn dir_size_bytes(path: &Path) -> u64 {
    let Ok(entries) = fs::read_dir(path) else { return 0 };
    let mut total = 0u64;
    for entry in entries.flatten() {
        let p = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_dir() {
                total += dir_size_bytes(&p);
            } else {
                total += meta.len();
            }
        }
    }
    total
}

/// Zips a Minecraft world directory into `dest_zip`.
pub fn backup_world_zip(world_dir: &Path, dest_zip: &Path) -> Result<(), String> {
    if let Some(parent) = dest_zip.parent() {
        fs::create_dir_all(parent).map_err(|e| e.to_string())?;
    }
    let file = fs::File::create(dest_zip).map_err(|e| e.to_string())?;
    let mut zip = zip::ZipWriter::new(file);
    let options = zip::write::SimpleFileOptions::default()
        .compression_method(zip::CompressionMethod::Deflated);

    fn add_dir(
        root: &Path,
        cur: &Path,
        zip: &mut zip::ZipWriter<fs::File>,
        options: zip::write::SimpleFileOptions,
    ) -> Result<(), String> {
        let entries = fs::read_dir(cur).map_err(|e| e.to_string())?;
        for entry in entries.flatten() {
            let p = entry.path();
            let name = entry.file_name().to_string_lossy().to_string();
            // Skip Windows/Java session lock file so backup succeeds cleanly
            if name == "session.lock" {
                continue;
            }
            let rel = p.strip_prefix(root).unwrap_or(&p).to_string_lossy().replace('\\', "/");
            if p.is_dir() {
                let _ = zip.add_directory(format!("{}/", rel), options);
                add_dir(root, &p, zip, options)?;
            } else if let Ok(mut f) = fs::File::open(&p) {
                zip.start_file(&rel, options).map_err(|e| e.to_string())?;
                std::io::copy(&mut f, zip).map_err(|e| e.to_string())?;
            }
        }
        Ok(())
    }

    add_dir(world_dir, world_dir, &mut zip, options)?;
    zip.finish().map_err(|e| e.to_string())?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{InstanceConfig, ModLoader, OptimizationProfile};

    #[test]
    fn test_resolve_profile_tiers() {
        let low_hw = HardwareInfo {
            ram_mb: 4096,
            cpu_name: "Intel Celeron".into(),
            cpu_threads: 4,
            gpu_name: "Intel UHD Graphics".into(),
            has_dedicated_gpu: false,
        };
        let mid_hw = HardwareInfo {
            ram_mb: 8192,
            cpu_name: "Intel Core 5 205H".into(),
            cpu_threads: 12,
            gpu_name: "NVIDIA GeForce RTX 3050 Laptop GPU".into(),
            has_dedicated_gpu: true,
        };
        let high_hw = HardwareInfo {
            ram_mb: 16384,
            cpu_name: "Ryzen 7".into(),
            cpu_threads: 16,
            gpu_name: "NVIDIA GeForce RTX 4070".into(),
            has_dedicated_gpu: true,
        };

        assert_eq!(resolve_profile(OptimizationProfile::Auto, &low_hw), EffectiveProfile::Low);
        assert_eq!(resolve_profile(OptimizationProfile::Auto, &mid_hw), EffectiveProfile::Balanced);
        assert_eq!(resolve_profile(OptimizationProfile::Auto, &high_hw), EffectiveProfile::High);
        assert_eq!(resolve_profile(OptimizationProfile::High, &low_hw), EffectiveProfile::High);
        assert_eq!(resolve_profile(OptimizationProfile::Low, &high_hw), EffectiveProfile::Low);
    }

    #[test]
    fn test_build_jvm_args_profiles() {
        let natives = std::env::temp_dir().join("vn_test_natives");
        let mut inst = InstanceConfig::new("Test", "1.21.4", ModLoader::Fabric);

        inst.optimization_profile = OptimizationProfile::Low;
        let low_hw = HardwareInfo { ram_mb: 4096, ..Default::default() };
        let low_args = build_jvm_args(&inst, 21, &natives, &low_hw);
        assert!(low_args.iter().any(|a| a == "-XX:MaxGCPauseMillis=50"));
        assert!(!low_args.iter().any(|a| a == "-XX:+AlwaysPreTouch"));

        inst.optimization_profile = OptimizationProfile::High;
        let high_hw = HardwareInfo { ram_mb: 16384, has_dedicated_gpu: true, ..Default::default() };
        let high_args = build_jvm_args(&inst, 21, &natives, &high_hw);
        assert!(high_args.iter().any(|a| a == "-XX:MaxGCPauseMillis=30"));
        assert!(high_args.iter().any(|a| a == "-XX:+AlwaysPreTouch"));
        assert!(high_args.iter().any(|a| a == "--enable-native-access=ALL-UNNAMED"));

        // Java 8 (e.g. MC 1.12.2 / 1.16.5) must NEVER receive Java 9+/17+/21+ flags
        let old_inst = InstanceConfig::new("Old", "1.12.2", ModLoader::Vanilla);
        let j8_args = build_jvm_args(&old_inst, 8, &natives, &high_hw);
        assert!(!j8_args.iter().any(|a| a.contains("AlwaysActAsServerClassMachine")));
        assert!(!j8_args.iter().any(|a| a.contains("--enable-native-access")));
        assert!(!j8_args.iter().any(|a| a.contains("UseZGC")));

        // Java 25: custom quoted paths & conflicting GCs/removed ZGenerational must not corrupt launch
        let mut j25_inst = InstanceConfig::new("Java25Custom", "26.3", ModLoader::Fabric);
        j25_inst.use_zgc = true;
        j25_inst.custom_jvm_args = r#"-Dvn.test="D:\Trò chơi\Folder Space" -XX:+UseSerialGC -XX:+ZGenerational"#.into();
        let j25_args = build_jvm_args(&j25_inst, 25, &natives, &high_hw);
        assert!(j25_args.contains(&"-Dvn.test=D:\\Trò chơi\\Folder Space".to_string()));
        assert!(j25_args.contains(&"-XX:+UseSerialGC".to_string()));
        assert!(!j25_args.contains(&"-XX:+UseG1GC".to_string()), "Must not emit conflicting GC alongside user GC");
        assert!(!j25_args.contains(&"-XX:+UseZGC".to_string()), "Must not emit UseZGC alongside user UseSerialGC");
        assert!(!j25_args.contains(&"-XX:+ZGenerational".to_string()), "Java 25 must never receive removed -XX:+ZGenerational");
    }

    #[test]
    fn test_non_destructive_bobby_override() {
        let dir = std::env::temp_dir().join("vn_test_bobby_preserve");
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mods")).unwrap();
        fs::write(dir.join("mods").join("bobby-5.2.0.jar"), b"dummy").unwrap();
        fs::write(dir.join("options.txt"), "renderDistance:64\nsimulationDistance:12\n").unwrap();

        let low_hw = HardwareInfo { ram_mb: 4096, ..Default::default() };
        let eff = optimize_graphics_options(&dir, OptimizationProfile::Low, &low_hw).unwrap();
        assert_eq!(eff, EffectiveProfile::Low);

        let updated = fs::read_to_string(dir.join("options.txt")).unwrap();
        assert!(updated.contains("renderDistance:64"), "Bobby renderDistance must not be lowered");
        assert!(updated.contains("particles:2"));
        assert!(updated.contains("entityShadows:false"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_distant_horizons_auto_zgc_and_render_distance() {
        let dir = std::env::temp_dir().join(format!("vn_test_dh_opt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(dir.join("mods")).unwrap();
        fs::write(dir.join("mods").join("DistantHorizons-2.3.2-b-1.21.1.jar"), b"dummy").unwrap();
        assert!(has_distant_horizons_mod(&dir));

        let mut inst = InstanceConfig::new("DH", "1.21.1", crate::config::ModLoader::Fabric);
        let hw = HardwareInfo { ram_mb: 16384, has_dedicated_gpu: true, ..Default::default() };
        // Presence of Distant Horizons must NEVER silently override user GC settings
        let args_default = build_jvm_args_for_dir(&inst, &dir, 21, Path::new("natives"), &hw);
        assert!(!args_default.iter().any(|a| a == "-XX:+UseZGC"), "DH must not silently force ZGC");
        assert!(args_default.iter().any(|a| a == "-XX:+UseG1GC"));
        // Explicit user opt-in to ZGC works cleanly
        inst.use_zgc = true;
        let args_zgc = build_jvm_args_for_dir(&inst, &dir, 21, Path::new("natives"), &hw);
        assert!(args_zgc.iter().any(|a| a == "-XX:+UseZGC"));
        assert!(args_zgc.iter().any(|a| a == "-XX:+ZGenerational"));
        assert!(!args_zgc.iter().any(|a| a == "-XX:+UseG1GC"));

        // renderDistance > 12 -> lowered to 8
        fs::write(dir.join("options.txt"), "renderDistance:20\nsimulationDistance:8\n").unwrap();
        assert!(ensure_distant_horizons_render_distance(&dir).unwrap());
        let opts = fs::read_to_string(dir.join("options.txt")).unwrap();
        assert!(opts.contains("renderDistance:8"));
        assert!(opts.contains("simulationDistance:8"));

        // renderDistance <= 12 -> preserved
        fs::write(dir.join("options.txt"), "renderDistance:10\n").unwrap();
        assert!(!ensure_distant_horizons_render_distance(&dir).unwrap());
        assert!(fs::read_to_string(dir.join("options.txt")).unwrap().contains("renderDistance:10"));

        // missing renderDistance -> set to 8
        fs::write(dir.join("options.txt"), "maxFps:260\n").unwrap();
        assert!(ensure_distant_horizons_render_distance(&dir).unwrap());
        assert!(fs::read_to_string(dir.join("options.txt")).unwrap().contains("renderDistance:8"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_configure_elyby_skin_loader_and_upgrade() {
        let dir = std::env::temp_dir().join(format!("vn_test_ely_csl_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let fake_png = dir.join("cached_ely.png");
        fs::write(&fake_png, b"\x89PNG\r\n\x1a\nFAKEPNG").unwrap();

        // Simulate an older CustomSkinLoader.json without ElyBy entry
        let csl_dir = dir.join("CustomSkinLoader");
        fs::create_dir_all(&csl_dir).unwrap();
        fs::write(csl_dir.join("CustomSkinLoader.json"), r#"{"loadlist":[{"name":"Mojang","type":"MojangAPI"}]}"#).unwrap();

        configure_elyby_skin_loader(&dir, "TestEly", Some(&fake_png)).unwrap();

        let raw = fs::read_to_string(csl_dir.join("CustomSkinLoader.json")).unwrap();
        assert!(raw.contains("\"ElyBy\""), "Must inject ElyBy entry");
        assert!(raw.contains("\"ElyByAPI\""), "Must use ElyByAPI loader type");
        assert!(raw.contains("https://skinsystem.ely.by/textures/"));
        assert!(csl_dir.join("LocalSkin").join("skins").join("TestEly.png").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_afk_mode_jvm_args_and_options_txt() {
        let dir = std::env::temp_dir().join(format!("vn_test_afk_mode_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join("options.txt"), "lang:vi_vn\nfov:90.0\nrenderDistance:12\npauseOnLostFocus:true\n").unwrap();

        let mut inst = InstanceConfig::new("AFK_Test", "1.20.1", crate::config::ModLoader::Fabric);
        inst.ram_mb = 1280;
        inst.afk_mode = true;
        let hw = HardwareInfo { ram_mb: 16384, ..Default::default() };
        let args = build_jvm_args(&inst, 17, Path::new("natives"), &hw);
        assert!(args.iter().any(|a| a == "-Xmx1280M"));
        assert!(args.iter().any(|a| a == "-Xms256M"));
        assert!(args.iter().any(|a| a == "-XX:+UseSerialGC"));
        assert!(args.iter().any(|a| a == "-XX:MinHeapFreeRatio=10"));
        assert!(args.iter().any(|a| a == "-XX:MaxHeapFreeRatio=20"));
        assert!(!args.iter().any(|a| a == "-XX:+UseG1GC"));

        apply_afk_graphics_options(&dir).unwrap();
        let updated = fs::read_to_string(dir.join("options.txt")).unwrap();
        assert!(updated.contains("lang:vi_vn"));
        assert!(updated.contains("fov:90.0"));
        assert!(updated.contains("renderDistance:2"));
        assert!(updated.contains("simulationDistance:2"));
        assert!(updated.contains("maxFps:15"));
        assert!(updated.contains("pauseOnLostFocus:false"));
        assert!(updated.contains("soundCategory_master:0.0"));

        let _ = fs::remove_dir_all(&dir);
    }
}
