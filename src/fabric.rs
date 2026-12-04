use crate::mojang::{download_file_verified, fetch_text_with_fallback, maven_coord_to_path};
use rayon::prelude::*;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::fs;
use std::io::BufReader;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Verifies that `jar_path` is a non-empty readable ZIP/JAR archive, decompresses
/// entries to verify CRC32 integrity (catching truncated or CRC-corrupt JARs), and
/// when `required_entry` is `Some(...)`, verifies that exact entry exists and reads cleanly.
pub fn verify_jar_archive(jar_path: &Path, required_entry: Option<&str>) -> bool {
    let Ok(file) = fs::File::open(jar_path) else {
        return false;
    };
    let Ok(mut archive) = zip::ZipArchive::new(BufReader::new(file)) else {
        return false;
    };
    if archive.is_empty() {
        return false;
    }
    let mut found_required = required_entry.is_none();
    for idx in 0..archive.len() {
        let Ok(mut entry) = archive.by_index(idx) else {
            return false;
        };
        if entry.is_dir() {
            continue;
        }
        if let Some(req) = required_entry {
            if entry.name() == req {
                found_required = true;
            }
        }
        if std::io::copy(&mut entry, &mut std::io::sink()).is_err() {
            return false;
        }
    }
    found_required
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FabricLoaderEntry {
    pub loader: FabricLoaderVersion,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FabricLoaderVersion {
    pub version: String,
    pub stable: bool,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FabricProfileJson {
    pub id: String,
    #[serde(rename = "mainClass")]
    pub main_class: String,
    pub libraries: Vec<FabricLibrary>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FabricLibrary {
    pub name: String,
    pub url: Option<String>,
    pub sha1: Option<String>,
}

pub struct PreparedFabric {
    #[allow(dead_code)]
    pub loader_version: String,
    pub main_class: String,
    pub fabric_jars: Vec<(String, PathBuf)>, // (group:artifact, jar_path)
}

/// Official Fabric Loader (`meta.fabricmc.net`) supports Minecraft 1.14+ (starting from snapshot `18w43a`).
pub fn supports_fabric_mc_version(mc_version: &str) -> bool {
    let v = mc_version.trim();
    if v.is_empty() {
        return false;
    }
    if let Some(rest) = v.strip_prefix("1.") {
        let minor_tok = rest.split(['.', '-', '_', '+']).next().unwrap_or("");
        return minor_tok.parse::<u32>().map(|m| m >= 14).unwrap_or(false);
    }
    let head = v.split(['.', '-', '_', '+']).next().unwrap_or("");
    if !head.is_empty() && head.chars().all(|c| c.is_ascii_digit()) {
        return head.parse::<u32>().map(|maj| maj >= 25).unwrap_or(false);
    }
    if let Some((y_str, tail)) = v.split_once('w') {
        if let Ok(year) = y_str.parse::<u32>() {
            let week_digits: String = tail.chars().take_while(|c| c.is_ascii_digit()).collect();
            if let Ok(week) = week_digits.parse::<u32>() {
                return year > 18 || (year == 18 && week >= 43);
            }
        }
    }
    false
}

pub(crate) fn ensure_fabric_supported_version(mc_version: &str) -> Result<(), String> {
    if !supports_fabric_mc_version(mc_version) {
        return Err(format!(
            "Fabric chính thức chỉ hỗ trợ từ Minecraft 1.14 trở lên (phiên bản {} không có Fabric). Hãy dùng Forge hoặc Vanilla.",
            mc_version
        ));
    }
    Ok(())
}

pub fn ensure_fabric_loader(
    client: &Client,
    shared_dir: &Path,
    mc_version: &str,
    requested_loader: Option<&str>,
    status_log: &Arc<Mutex<String>>,
) -> Result<PreparedFabric, String> {
    ensure_fabric_supported_version(mc_version)?;
    let loader_version = match requested_loader {
        Some(v) if !v.trim().is_empty() => v.trim().to_string(),
        _ => fetch_latest_fabric_loader(client, mc_version, status_log)?,
    };

    let fabric_dir = shared_dir
        .join("fabric")
        .join(format!("{}-{}", mc_version, loader_version));
    let libraries_dir = shared_dir.join("libraries");
    fs::create_dir_all(&fabric_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&libraries_dir).map_err(|e| e.to_string())?;

    let profile_path = fabric_dir.join("fabric-profile.json");
    let cached_profile = if profile_path.exists() {
        fs::read_to_string(&profile_path)
            .ok()
            .and_then(|raw| serde_json::from_str::<FabricProfileJson>(&raw).ok())
    } else {
        None
    };
    let profile: FabricProfileJson = if let Some(p) = cached_profile {
        p
    } else {
        set_status(
            status_log,
            &format!(
                "🧵 Đang tải cấu hình Fabric Loader {} cho MC {}...",
                loader_version, mc_version
            ),
        );
        let url = format!(
            "https://meta.fabricmc.net/v2/versions/loader/{}/{}/profile/json",
            mc_version, loader_version
        );
        let raw = fetch_text_with_fallback(client, &url)
            .map_err(|e| format!("Lỗi kết nối Fabric Meta API: {}", e))?;

        let parsed: FabricProfileJson =
            serde_json::from_str(&raw).map_err(|e| format!("Lỗi đọc JSON từ Fabric Meta: {}", e))?;
        let _ = fs::write(&profile_path, &raw);
        parsed
    };

    #[derive(Clone)]
    struct FabricTask {
        url: String,
        dest: PathBuf,
        sha1: Option<String>,
    }

    let main_class_entry = format!("{}.class", profile.main_class.replace('.', "/"));
    let mut tasks = Vec::new();
    let mut fabric_jars = Vec::new();
    let mut jar_checks: Vec<(String, PathBuf, Option<String>, bool)> = Vec::new();

    for lib in &profile.libraries {
        let Some(rel_path) = maven_coord_to_path(&lib.name) else {
            continue;
        };
        let dest = libraries_dir.join(&rel_path);
        let ga = extract_group_artifact(&lib.name);
        let is_loader_jar = ga == "net.fabricmc:fabric-loader";
        fabric_jars.push((ga.clone(), dest.clone()));
        jar_checks.push((ga, dest.clone(), lib.sha1.clone(), is_loader_jar));

        let sha_ok = crate::mojang::verify_file_sha1(&dest, lib.sha1.as_deref());
        let zip_ok = verify_jar_archive(
            &dest,
            if is_loader_jar {
                Some(main_class_entry.as_str())
            } else {
                None
            },
        );
        if !sha_ok || !zip_ok {
            let base = lib
                .url
                .as_deref()
                .unwrap_or("https://maven.fabricmc.net/")
                .trim_end_matches('/');
            let full_url = format!("{}/{}", base, rel_path);
            tasks.push(FabricTask {
                url: full_url,
                dest,
                sha1: lib.sha1.clone(),
            });
        }
    }

    if !tasks.is_empty() {
        set_status(
            status_log,
            &format!("🧵 Đang tải {} thư viện Fabric Loader...", tasks.len()),
        );
        let errors: Vec<String> = tasks
            .par_iter()
            .filter_map(|t| download_file_verified(client, &t.url, &t.dest, t.sha1.as_deref()).err())
            .collect();

        if let Some(err) = errors.first() {
            return Err(format!("Lỗi tải thư viện Fabric: {}", err));
        }
    }

    let mut found_main_class = false;
    for (ga, dest, sha1, is_loader_jar) in &jar_checks {
        if let Some(expected_sha1) = sha1.as_deref() {
            if !crate::mojang::verify_file_sha1(dest, Some(expected_sha1)) {
                return Err(format!(
                    "Thư viện Fabric '{}' không khớp mã kiểm tra SHA-1 từ nguồn: {}",
                    ga,
                    dest.display()
                ));
            }
        } else if !dest.is_file() {
            return Err(format!(
                "Thiếu file thư viện Fabric '{}': {}",
                ga,
                dest.display()
            ));
        }
        let req_entry = if *is_loader_jar {
            Some(main_class_entry.as_str())
        } else {
            None
        };
        if !verify_jar_archive(dest, req_entry) {
            return Err(format!(
                "Thư viện Fabric '{}' bị hỏng hoặc thiếu lớp khởi động '{}': {}",
                ga,
                profile.main_class,
                dest.display()
            ));
        }
        if *is_loader_jar {
            found_main_class = true;
        }
    }
    if !found_main_class
        && !jar_checks
            .iter()
            .any(|(_, p, _, _)| verify_jar_archive(p, Some(main_class_entry.as_str())))
    {
        return Err(format!(
            "Không tìm thấy lớp khởi động Fabric '{}' trong các thư viện đã tải (MC {}, Loader {}).",
            profile.main_class, mc_version, loader_version
        ));
    }

    Ok(PreparedFabric {
        loader_version,
        main_class: profile.main_class,
        fabric_jars,
    })
}

pub fn resolve_fabric_loader_version(
    client: &Client,
    shared_dir: &Path,
    mc_version: &str,
    requested_loader: Option<&str>,
    status_log: &Arc<Mutex<String>>,
) -> Result<String, String> {
    ensure_fabric_supported_version(mc_version)?;
    if let Some(v) = requested_loader {
        if !v.trim().is_empty() {
            return Ok(v.trim().to_string());
        }
    }
    if let Ok(ver) = fetch_latest_fabric_loader(client, mc_version, status_log) {
        return Ok(ver);
    }
    let fabric_root = shared_dir.join("fabric");
    let prefix = format!("{}-", mc_version);
    if let Ok(entries) = fs::read_dir(&fabric_root) {
        let mut candidates: Vec<String> = entries
            .flatten()
            .filter_map(|e| {
                let name = e.file_name().to_string_lossy().to_string();
                if name.starts_with(&prefix) && e.path().join("fabric-profile.json").exists() {
                    Some(name[prefix.len()..].to_string())
                } else {
                    None
                }
            })
            .collect();
        candidates.sort();
        if let Some(last) = candidates.pop() {
            return Ok(last);
        }
    }
    Err(format!("Không xác định được phiên bản Fabric Loader cho MC {}", mc_version))
}

fn fetch_latest_fabric_loader(
    client: &Client,
    mc_version: &str,
    status_log: &Arc<Mutex<String>>,
) -> Result<String, String> {
    set_status(
        status_log,
        &format!("🧵 Đang kiểm tra Fabric Loader mới nhất cho MC {}...", mc_version),
    );
    let url = format!("https://meta.fabricmc.net/v2/versions/loader/{}", mc_version);
    let raw = fetch_text_with_fallback(client, &url)
        .map_err(|e| format!("Không thể kết nối Fabric Meta: {}", e))?;

    let entries: Vec<FabricLoaderEntry> = serde_json::from_str(&raw)
        .map_err(|e| format!("Lỗi đọc danh sách Fabric Loader: {}", e))?;

    if let Some(stable) = entries.iter().find(|e| e.loader.stable) {
        return Ok(stable.loader.version.clone());
    }
    entries
        .first()
        .map(|e| e.loader.version.clone())
        .ok_or_else(|| format!("Không tìm thấy bản Fabric Loader nào cho MC {}", mc_version))
}

pub fn extract_group_artifact(maven_coord: &str) -> String {
    let parts: Vec<&str> = maven_coord.split(':').collect();
    if parts.len() >= 4 {
        format!("{}:{}:{}", parts[0], parts[1], parts[3])
    } else if parts.len() >= 2 {
        format!("{}:{}", parts[0], parts[1])
    } else {
        maven_coord.to_string()
    }
}

fn set_status(status_log: &Arc<Mutex<String>>, msg: &str) {
    if let Ok(mut guard) = status_log.lock() {
        *guard = msg.to_string();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_fabric_supports_only_1_14_plus_and_blocks_legacy() {
        for ok in ["1.14", "1.14.3", "1.14.4", "1.20.1", "1.21.11", "26.1", "26.1.2", "18w43a", "25w02a"] {
            assert!(supports_fabric_mc_version(ok), "{ok} should support Fabric");
        }
        for legacy in ["1.13.2", "1.13", "1.12.2", "1.11.2", "1.10.2", "1.8.9", "1.7.10", "18w30a", ""] {
            assert!(!supports_fabric_mc_version(legacy), "{legacy} must NOT support Fabric");
        }

        let client = crate::mojang::build_http_client(5).unwrap();
        let st = Arc::new(Mutex::new(String::new()));
        let tmp = std::env::temp_dir().join("vn_fabric_guard_test");
        let err = ensure_fabric_loader(&client, &tmp, "1.13.2", None, &st)
            .err()
            .expect("ensure_fabric_loader must fail fast on 1.13.2");
        assert!(err.contains("1.14"), "Unexpected error: {err}");
        let err2 = resolve_fabric_loader_version(&client, &tmp, "1.12.2", None, &st)
            .err()
            .expect("resolve_fabric_loader_version must fail fast on 1.12.2");
        assert!(err2.contains("1.14"), "Unexpected error: {err2}");
    }

    #[test]
    fn test_fabric_verify_jar_archive_and_corrupt_loader_recovery() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("vn_fabric_verify_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let corrupt_jar = base.join("corrupt.jar");
        fs::write(&corrupt_jar, b"not a zip archive at all").unwrap();
        assert!(!verify_jar_archive(&corrupt_jar, None));
        assert!(!verify_jar_archive(
            &corrupt_jar,
            Some("net/fabricmc/loader/impl/launch/knot/KnotClient.class")
        ));

        let no_knot_jar = base.join("missing_knot.jar");
        {
            let f = fs::File::create(&no_knot_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("META-INF/MANIFEST.MF", zip::write::SimpleFileOptions::default())
                .unwrap();
            zw.write_all(b"Manifest-Version: 1.0\n").unwrap();
            zw.finish().unwrap();
        }
        assert!(verify_jar_archive(&no_knot_jar, None));
        assert!(!verify_jar_archive(
            &no_knot_jar,
            Some("net/fabricmc/loader/impl/launch/knot/KnotClient.class")
        ));

        let valid_jar = base.join("valid_loader.jar");
        {
            let f = fs::File::create(&valid_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file(
                "net/fabricmc/loader/impl/launch/knot/KnotClient.class",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            zw.write_all(b"\xCA\xFE\xBA\xBE").unwrap();
            zw.finish().unwrap();
        }
        assert!(verify_jar_archive(
            &valid_jar,
            Some("net/fabricmc/loader/impl/launch/knot/KnotClient.class")
        ));

        // Corrupt a byte inside the entry payload while keeping the ZIP central directory intact
        let mut raw_bytes = fs::read(&valid_jar).unwrap();
        let payload_idx = 30 + "net/fabricmc/loader/impl/launch/knot/KnotClient.class".len() + 1;
        if raw_bytes.len() > payload_idx {
            raw_bytes[payload_idx] ^= 0xFF;
            let crc_corrupt = base.join("crc_corrupt.jar");
            fs::write(&crc_corrupt, &raw_bytes).unwrap();
            assert!(
                !verify_jar_archive(
                    &crc_corrupt,
                    Some("net/fabricmc/loader/impl/launch/knot/KnotClient.class")
                ),
                "CRC/stream corruption must be detected by verify_jar_archive"
            );
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore]
    fn live_fabric_1_21_11_clean_install_reopen_and_recovery() {
        let base = std::env::temp_dir().join(format!("vn_fabric_live_12111_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let shared = base.join("shared");
        let game_dir = base.join("instances").join("clean_1_21_11").join(".minecraft");
        fs::create_dir_all(&shared).unwrap();
        fs::create_dir_all(game_dir.join("mods")).unwrap();
        fs::create_dir_all(game_dir.join("saves").join("TestWorld")).unwrap();
        fs::write(game_dir.join("mods").join("user_keep.jar"), b"user-mod-data").unwrap();
        fs::write(
            game_dir.join("saves").join("TestWorld").join("level.dat"),
            b"world-data",
        )
        .unwrap();

        let client = crate::mojang::build_http_client(30).unwrap();
        let st = Arc::new(Mutex::new(String::new()));

        // 1. Clean install Fabric 1.21.11
        let prep1 = ensure_fabric_loader(&client, &shared, "1.21.11", None, &st)
            .expect("clean Fabric 1.21.11 install must succeed");
        assert_eq!(
            prep1.main_class,
            "net.fabricmc.loader.impl.launch.knot.KnotClient"
        );
        let (_, loader_jar) = prep1
            .fabric_jars
            .iter()
            .find(|(ga, _)| ga == "net.fabricmc:fabric-loader")
            .expect("fabric-loader jar must be in fabric_jars");
        assert!(loader_jar.is_file());
        assert!(verify_jar_archive(
            loader_jar,
            Some("net/fabricmc/loader/impl/launch/knot/KnotClient.class")
        ));

        // 2. Reopen (idempotent)
        let prep2 = ensure_fabric_loader(&client, &shared, "1.21.11", Some(&prep1.loader_version), &st)
            .expect("reopen Fabric 1.21.11 must succeed");
        assert_eq!(prep2.fabric_jars.len(), prep1.fabric_jars.len());

        // 3. Recovery after corrupting fabric-loader JAR (non-empty garbage that previously bypassed sha1=None)
        fs::write(loader_jar, b"CORRUPT_FABRIC_LOADER_BYTES").unwrap();
        assert!(!verify_jar_archive(
            loader_jar,
            Some("net/fabricmc/loader/impl/launch/knot/KnotClient.class")
        ));
        let prep3 = ensure_fabric_loader(&client, &shared, "1.21.11", Some(&prep1.loader_version), &st)
            .expect("recovery after corrupt loader jar must succeed");
        let (_, recovered_jar) = prep3
            .fabric_jars
            .iter()
            .find(|(ga, _)| ga == "net.fabricmc:fabric-loader")
            .unwrap();
        assert!(verify_jar_archive(
            recovered_jar,
            Some("net/fabricmc/loader/impl/launch/knot/KnotClient.class")
        ));

        // 4. Recovery after deleting fabric-loader JAR
        fs::remove_file(recovered_jar).unwrap();
        let prep4 = ensure_fabric_loader(&client, &shared, "1.21.11", Some(&prep1.loader_version), &st)
            .expect("recovery after missing loader jar must succeed");
        assert!(prep4
            .fabric_jars
            .iter()
            .any(|(ga, p)| ga == "net.fabricmc:fabric-loader"
                && verify_jar_archive(p, Some("net/fabricmc/loader/impl/launch/knot/KnotClient.class"))));

        // User mods & worlds must never be touched
        assert_eq!(
            fs::read(game_dir.join("mods").join("user_keep.jar")).unwrap(),
            b"user-mod-data"
        );
        assert_eq!(
            fs::read(game_dir.join("saves").join("TestWorld").join("level.dat")).unwrap(),
            b"world-data"
        );

        let _ = fs::remove_dir_all(&base);
    }
}
