use crate::config::ModLoader;
use crate::mojang::download_file_verified;
use reqwest::blocking::Client;
use serde::Deserialize;
use serde_json::Value;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::{Arc, Mutex};
use std::time::Duration;

pub struct ModdedSpec {
    pub main_class: String,
    pub jars: Vec<(String, PathBuf)>,
    pub extra_jvm_args: Vec<String>,
    pub extra_game_args: Vec<String>,
}

fn set_status(status: &Arc<Mutex<String>>, msg: &str) {
    if let Ok(mut g) = status.lock() {
        *g = msg.to_string();
    }
}

fn maven_coord_to_rel_path(name: &str) -> Option<String> {
    let parts: Vec<&str> = name.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let group = parts[0].replace('.', "/");
    let artifact = parts[1];
    let (ver, ext) = if let Some((v, e)) = parts[2].split_once('@') {
        (v, e)
    } else {
        (parts[2], "jar")
    };
    let (ver_clean, cls_opt) = if parts.len() >= 4 {
        let c = parts[3].split('@').next().unwrap_or("");
        let e = parts[3].split('@').nth(1).unwrap_or(ext);
        (ver, Some((c, e)))
    } else {
        (ver, None)
    };
    let filename = match cls_opt {
        Some((cls, e)) if !cls.is_empty() => format!("{}-{}-{}.{}", artifact, ver_clean, cls, e),
        _ => format!("{}-{}.{}", artifact, ver_clean, ext),
    };
    Some(format!("{}/{}/{}/{}", group, artifact, ver_clean, filename))
}

pub(crate) fn neoforge_version_prefix(mc_version: &str) -> Result<String, String> {
    let trimmed = mc_version.trim();
    if let Some(rest) = trimmed.strip_prefix("1.") {
        let mut p = rest.split('.');
        let minor = p.next().unwrap_or("21");
        let patch = p.next().unwrap_or("0");
        return Ok(format!("{}.{}.", minor, patch));
    }
    // Modern Minecraft CalVer releases (25.*, 26.*, e.g. 26.1 -> 26.1.0., 26.1.2 -> 26.1.2., 26.3 -> 26.3.0.)
    let parts: Vec<&str> = trimmed.split('.').collect();
    if parts.len() >= 2 && parts.iter().all(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_digit())) {
        if let Ok(year_major) = parts[0].parse::<u32>() {
            if year_major >= 25 {
                let minor = parts[1];
                let patch = parts.get(2).copied().unwrap_or("0");
                return Ok(format!("{}.{}.{}.", year_major, minor, patch));
            }
        }
    }
    Err(format!("NeoForge chưa hỗ trợ phiên bản {}", mc_version))
}

fn parse_neoforge_build_key(ver: &str, prefix: &str) -> (u8, Vec<u64>) {
    let rest = ver.strip_prefix(prefix).unwrap_or(ver);
    let numeric_head = rest.split(['-', '+']).next().unwrap_or("");
    let nums: Vec<u64> = numeric_head
        .split('.')
        .filter_map(|p| p.parse::<u64>().ok())
        .collect();
    let lower = ver.to_lowercase();
    let stability_tier = if lower.contains("alpha") || lower.contains("snapshot") || lower.contains("+pre") || lower.contains("+rc") {
        0
    } else if lower.contains("beta") {
        1
    } else {
        2
    };
    (stability_tier, nums)
}

pub(crate) fn select_best_neoforge_version<'a>(versions: &[&'a str], prefix: &str) -> Option<String> {
    let mut candidates: Vec<&'a str> = versions
        .iter()
        .copied()
        .filter(|v| v.starts_with(prefix))
        .filter(|v| {
            let low = v.to_lowercase();
            // Never install snapshot/alpha/pre/rc NeoForge builds for official Minecraft releases
            !low.contains("alpha") && !low.contains("snapshot") && !low.contains("+pre") && !low.contains("+rc")
        })
        .collect();

    if candidates.is_empty() {
        return None;
    }
    candidates.sort_by_key(|v| parse_neoforge_build_key(v, prefix));
    candidates.pop().map(|s| s.to_string())
}

pub(crate) fn resolve_neoforge_version(client: &Client, mc_version: &str) -> Result<String, String> {
    let prefix = neoforge_version_prefix(mc_version)?;

    let xml = client
        .get("https://maven.neoforged.net/releases/net/neoforged/neoforge/maven-metadata.xml")
        .header("User-Agent", crate::updater::app_user_agent())
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Không tải được danh sách NeoForge: {}", e))?
        .text()
        .map_err(|e| e.to_string())?;

    let all: Vec<&str> = xml
        .lines()
        .filter_map(|line| {
            line.trim()
                .strip_prefix("<version>")
                .and_then(|s| s.strip_suffix("</version>"))
        })
        .collect();

    select_best_neoforge_version(&all, &prefix)
        .ok_or_else(|| format!("Chưa có bản NeoForge phát hành cho Minecraft {}", mc_version))
}

pub(crate) fn resolve_forge_version(client: &Client, mc_version: &str) -> Result<String, String> {
    #[derive(Deserialize)]
    struct PromoResp {
        promos: HashMap<String, String>,
    }
    let resp: PromoResp = client
        .get("https://files.minecraftforge.net/net/minecraftforge/forge/promotions_slim.json")
        .header("User-Agent", crate::updater::app_user_agent())
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Không tải được danh sách Forge: {}", e))?
        .json()
        .map_err(|e| format!("Lỗi đọc danh sách Forge: {}", e))?;

    resp.promos
        .get(&format!("{}-recommended", mc_version))
        .or_else(|| resp.promos.get(&format!("{}-latest", mc_version)))
        .cloned()
        .ok_or_else(|| format!("Chưa có bản Forge cho Minecraft {}", mc_version))
}

fn find_installed_version_json(shared_dir: &Path, loader: ModLoader, mc_version: &str, ver: &str) -> Option<PathBuf> {
    let vers_dir = shared_dir.join("versions");
    let exact_candidates: Vec<String> = match loader {
        ModLoader::NeoForge => vec![format!("neoforge-{}", ver)],
        ModLoader::Forge => vec![format!("{}-forge-{}", mc_version, ver), format!("forge-{}", ver)],
        _ => Vec::new(),
    };
    for name in exact_candidates {
        let jf = vers_dir.join(&name).join(format!("{}.json", name));
        if jf.is_file() {
            return Some(jf);
        }
    }
    let Ok(entries) = fs::read_dir(&vers_dir) else { return None };
    let suffix = format!("-{}", ver);
    for e in entries.flatten() {
        let name = e.file_name().to_string_lossy().to_string();
        let loader_ok = match loader {
            ModLoader::NeoForge => name.starts_with("neoforge"),
            ModLoader::Forge => name.contains("forge") && name.starts_with(mc_version),
            _ => false,
        };
        if loader_ok && name.ends_with(&suffix) {
            let jf = e.path().join(format!("{}.json", name));
            if jf.is_file() {
                return Some(jf);
            }
        }
    }
    None
}

fn validate_installer_jar(inst_jar: &Path) -> bool {
    let Ok(f) = fs::File::open(inst_jar) else {
        return false;
    };
    if f.metadata().map(|m| m.len() < 1024).unwrap_or(true) {
        return false;
    }
    zip::ZipArchive::new(f).is_ok()
}

fn missing_libraries_for_json(version_json: &Path, shared_dir: &Path) -> Vec<String> {
    let Ok(raw) = fs::read_to_string(version_json) else {
        return vec!["version.json unreadable".into()];
    };
    let Ok(val) = serde_json::from_str::<Value>(&raw) else {
        return vec!["version.json invalid".into()];
    };
    let libs_dir = abs_libraries_dir(shared_dir);
    let mut missing = Vec::new();
    if let Some(libs) = val["libraries"].as_array() {
        for lib in libs {
            let name = lib["name"].as_str().unwrap_or("");
            let rel_opt = lib["downloads"]["artifact"]["path"]
                .as_str()
                .map(|s| s.to_string())
                .or_else(|| maven_coord_to_rel_path(name));
            let Some(rel) = rel_opt else { continue };
            let expected_sha1 = lib["downloads"]["artifact"]["sha1"].as_str();
            let p = libs_dir.join(&rel);
            if !crate::mojang::verify_file_sha1(&p, expected_sha1) {
                missing.push(rel);
            }
        }
    }
    missing
}

pub fn ensure_forge_or_neoforge(
    client: &Client,
    java_exe: &Path,
    shared_dir: &Path,
    mc_version: &str,
    loader: ModLoader,
    pinned_loader_version: Option<&str>,
    status: &Arc<Mutex<String>>,
) -> Result<ModdedSpec, String> {
    let pinned = pinned_loader_version
        .map(|s| s.trim())
        .filter(|s| !s.is_empty());
    let (loader_name, ver, installer_url, installer_name) = match loader {
        ModLoader::NeoForge => {
            let v = if let Some(p) = pinned {
                p.to_string()
            } else {
                set_status(status, &format!("Đang tìm bản NeoForge cho MC {}...", mc_version));
                resolve_neoforge_version(client, mc_version)?
            };
            let fname = format!("neoforge-{}-installer.jar", v);
            let url = format!("https://maven.neoforged.net/releases/net/neoforged/neoforge/{}/{}", v, fname);
            ("NeoForge", v, url, fname)
        }
        ModLoader::Forge => {
            let v = if let Some(p) = pinned {
                p.to_string()
            } else {
                set_status(status, &format!("Đang tìm bản Forge cho MC {}...", mc_version));
                resolve_forge_version(client, mc_version)?
            };
            let full = format!("{}-{}", mc_version, v);
            let fname = format!("forge-{}-installer.jar", full);
            let url = format!("https://maven.minecraftforge.net/net/minecraftforge/forge/{}/{}", full, fname);
            ("Forge", v, url, fname)
        }
        _ => return Err("Không phải Forge/NeoForge".into()),
    };

    let existing_json = find_installed_version_json(shared_dir, loader, mc_version, &ver)
        .filter(|jf| missing_libraries_for_json(jf, shared_dir).is_empty());

    let version_json = match existing_json {
        Some(p) => p,
        None => {
            let inst_dir = shared_dir.join("installers");
            fs::create_dir_all(&inst_dir).map_err(|e| e.to_string())?;
            let inst_jar = inst_dir.join(&installer_name);
            if !validate_installer_jar(&inst_jar) {
                let _ = fs::remove_file(&inst_jar);
                set_status(status, &format!("Đang tải trình cài {} {}...", loader_name, ver));
                download_file_verified(client, &installer_url, &inst_jar, None)?;
                if !validate_installer_jar(&inst_jar) {
                    let _ = fs::remove_file(&inst_jar);
                    return Err(format!("Tệp cài đặt {} {} tải về bị hỏng hoặc không phải JAR hợp lệ.", loader_name, ver));
                }
            }
            let profiles = shared_dir.join("launcher_profiles.json");
            if !profiles.exists() {
                let _ = fs::write(&profiles, "{\"profiles\":{}}");
            }
            set_status(status, &format!("Đang cài đặt {} {} (chờ ~15-30s lần đầu)...", loader_name, ver));
            let mut cmd = Command::new(java_exe);
            cmd.current_dir(&inst_dir)
                .arg("-jar")
                .arg(&inst_jar)
                .arg("--installClient")
                .arg(shared_dir);
            #[cfg(windows)]
            {
                use std::os::windows::process::CommandExt;
                cmd.creation_flags(0x0800_0000);
            }
            let out = cmd.output().map_err(|e| format!("Không chạy được bộ cài {}: {}", loader_name, e))?;
            if !out.status.success() {
                let err_txt = format!(
                    "{}\n{}",
                    String::from_utf8_lossy(&out.stderr),
                    String::from_utf8_lossy(&out.stdout)
                );
                return Err(format!(
                    "Cài đặt {} {} thất bại ({}): {}",
                    loader_name,
                    ver,
                    out.status,
                    err_txt.chars().take(320).collect::<String>()
                ));
            }
            let jf = find_installed_version_json(shared_dir, loader, mc_version, &ver)
                .ok_or_else(|| format!("Không tìm thấy file JSON sau khi cài {} {}", loader_name, ver))?;
            let still_missing = missing_libraries_for_json(&jf, shared_dir);
            if !still_missing.is_empty() {
                return Err(format!(
                    "Bộ cài {} {} hoàn tất nhưng thiếu {} thư viện bắt buộc (ví dụ: {}). Hãy kiểm tra mạng và thử lại.",
                    loader_name,
                    ver,
                    still_missing.len(),
                    still_missing[0]
                ));
            }
            jf
        }
    };

    let raw = fs::read_to_string(&version_json).map_err(|e| e.to_string())?;
    let val: Value = serde_json::from_str(&raw).map_err(|e| e.to_string())?;
    let version_id = val["id"].as_str().unwrap_or("").to_string();
    let main_class = val["mainClass"]
        .as_str()
        .ok_or_else(|| format!("Thiếu mainClass trong {}.json", version_id))?
        .to_string();

    let libs_dir = abs_libraries_dir(shared_dir);
    let mut jars: Vec<(String, PathBuf)> = Vec::new();
    if let Some(libs) = val["libraries"].as_array() {
        for lib in libs {
            let name = lib["name"].as_str().unwrap_or("");
            let ga = name.split(':').take(2).collect::<Vec<_>>().join(":");
            let rel_opt = lib["downloads"]["artifact"]["path"]
                .as_str()
                .map(|s| s.to_string())
                .or_else(|| maven_coord_to_rel_path(name));
            let Some(rel) = rel_opt else { continue };
            let p = libs_dir.join(&rel);
            if !p.is_file() {
                return Err(format!("Thiếu thư viện {} tại: {}", name, p.display()));
            }
            jars.push((ga, p));
        }
    }

    let extra_jvm_args = parse_mc_arguments_array(val["arguments"]["jvm"].as_array(), &libs_dir, &version_id);
    let extra_game_args = parse_mc_arguments_array(val["arguments"]["game"].as_array(), &libs_dir, &version_id);

    Ok(ModdedSpec {
        main_class,
        jars,
        extra_jvm_args,
        extra_game_args,
    })
}

/// Returns an OS-native absolute path (without Windows `\\?\` verbatim prefix) for `libraries`.
pub fn abs_libraries_dir(shared_dir: &Path) -> PathBuf {
    let libs_dir = shared_dir.join("libraries");
    std::path::absolute(&libs_dir).unwrap_or(libs_dir)
}

pub fn classpath_separator() -> &'static str {
    if cfg!(windows) { ";" } else { ":" }
}

pub fn substitute_mc_placeholders(s: &str, libs_dir: &Path, version_id: &str) -> String {
    s.replace("${library_directory}", &libs_dir.to_string_lossy())
        .replace("${classpath_separator}", classpath_separator())
        .replace("${version_name}", version_id)
}

fn rule_matches_current_os(item: &Value) -> bool {
    let Some(rules) = item["rules"].as_array() else {
        return true;
    };
    let cur_os = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    };
    let mut allowed = false;
    for r in rules {
        let action = r["action"].as_str().unwrap_or("allow");
        let os_match = match r["os"]["name"].as_str() {
            Some(name) => name == cur_os,
            None => true,
        };
        if os_match {
            allowed = action == "allow";
        }
    }
    allowed
}

pub fn parse_mc_arguments_array(arr: Option<&Vec<Value>>, libs_dir: &Path, version_id: &str) -> Vec<String> {
    let mut out = Vec::new();
    let Some(items) = arr else { return out };
    for item in items {
        if let Some(s) = item.as_str() {
            out.push(substitute_mc_placeholders(s, libs_dir, version_id));
        } else if item.is_object() && rule_matches_current_os(item) {
            if let Some(s) = item["value"].as_str() {
                out.push(substitute_mc_placeholders(s, libs_dir, version_id));
            } else if let Some(vs) = item["value"].as_array() {
                for v in vs {
                    if let Some(s) = v.as_str() {
                        out.push(substitute_mc_placeholders(s, libs_dir, version_id));
                    }
                }
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_forge_placeholders_and_abs_library_directory() {
        let libs = abs_libraries_dir(Path::new("relative_shared"));
        assert!(libs.is_absolute(), "libraries dir must be resolved to an absolute path");
        assert!(
            !libs.to_string_lossy().starts_with(r"\\?\"),
            "must not emit Windows verbatim \\\\?\\ prefix to Java"
        );

        let val: Value = serde_json::json!({
            "id": "1.20.1-forge-47.4.28",
            "arguments": {
                "jvm": [
                    "-Djava.net.preferIPv6Addresses=system",
                    "-DignoreList=bootstraplauncher,${version_name}.jar",
                    "-p",
                    "${library_directory}/cpw/mods/bootstraplauncher/1.1.2/bootstraplauncher-1.1.2.jar${classpath_separator}${library_directory}/cpw/mods/securejarhandler/2.1.10/securejarhandler-2.1.10.jar",
                    {
                        "rules": [{"action": "allow", "os": {"name": "windows"}}],
                        "value": "-DlibraryDirectory=${library_directory}"
                    }
                ],
                "game": [
                    "--fml.mcVersion", "1.20.1",
                    "--fml.forgeVersion", "${version_name}",
                    "--fml.libDir", "${library_directory}"
                ]
            }
        });

        let jvm = parse_mc_arguments_array(val["arguments"]["jvm"].as_array(), &libs, "1.20.1-forge-47.4.28");
        let game = parse_mc_arguments_array(val["arguments"]["game"].as_array(), &libs, "1.20.1-forge-47.4.28");
        let libs_str = libs.to_string_lossy().to_string();
        assert!(jvm.iter().any(|a| a.contains(&format!("bootstraplauncher,1.20.1-forge-47.4.28.jar"))));
        assert!(jvm.iter().any(|a| a.contains(&libs_str) && a.contains(classpath_separator())));
        assert!(!jvm.iter().any(|a| a.contains("${")));
        assert!(!game.iter().any(|a| a.contains("${")));
        assert!(game.iter().any(|a| a == &libs_str));
        assert!(game.iter().any(|a| a == "1.20.1-forge-47.4.28"));
    }

    #[test]
    fn test_neoforge_prefix_mapping_for_1_21_and_26_x() {
        assert_eq!(neoforge_version_prefix("1.21.11").unwrap(), "21.11.");
        assert_eq!(neoforge_version_prefix("1.21").unwrap(), "21.0.");
        assert_eq!(neoforge_version_prefix("26.1").unwrap(), "26.1.0.");
        assert_eq!(neoforge_version_prefix("26.1.1").unwrap(), "26.1.1.");
        assert_eq!(neoforge_version_prefix("26.1.2").unwrap(), "26.1.2.");
        assert_eq!(neoforge_version_prefix("26.2").unwrap(), "26.2.0.");
        assert_eq!(neoforge_version_prefix("26.3").unwrap(), "26.3.0.");
        assert!(neoforge_version_prefix("26.3-rc1").is_err());

        // Regression: 26.1.0.0-alpha.9+snapshot-6 MUST NEVER be chosen over 26.1.0.19-beta for release MC 26.1
        let sample_26_1 = &[
            "26.1.0.0-alpha.1+snapshot-1",
            "26.1.0.0-alpha.9+snapshot-6",
            "26.1.0.8-beta",
            "26.1.0.19-beta",
        ];
        assert_eq!(
            select_best_neoforge_version(sample_26_1, "26.1.0.").as_deref(),
            Some("26.1.0.19-beta")
        );
        // When both stable & beta exist, stable strictly wins even if numerical suffix is lower or earlier in XML
        let sample_mixed = &["26.1.2.130", "26.1.2.200-beta", "26.1.2.99"];
        assert_eq!(
            select_best_neoforge_version(sample_mixed, "26.1.2.").as_deref(),
            Some("26.1.2.130")
        );
        // Only snapshot/alpha available -> returns None instead of silently launching a snapshot
        assert_eq!(
            select_best_neoforge_version(&["26.1.0.0-alpha.9+snapshot-6"], "26.1.0."),
            None
        );
    }
}
