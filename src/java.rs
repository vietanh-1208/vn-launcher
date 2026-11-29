use reqwest::blocking::Client;
use serde::Deserialize;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

#[derive(Debug, Deserialize)]
struct AdoptiumAsset {
    binary: AdoptiumBinary,
}

#[derive(Debug, Deserialize)]
struct AdoptiumBinary {
    package: AdoptiumPackage,
}

#[derive(Debug, Deserialize)]
struct AdoptiumPackage {
    link: String,
    name: String,
    size: Option<u64>,
}

/// Determines the best Java version for a given Minecraft version string if version JSON isn't loaded yet.
/// Note: Java 21 is backward-compatible with MC 1.18+ (Fabric) and required for 1.20.5+ / 1.21+.
/// Furthermore, Java 21 supports Generational ZGC (-XX:+UseZGC -XX:+ZGenerational), which is a huge boost for 1024-chunk Distant Horizons!
pub fn recommended_java_major(mc_version: &str, json_major: Option<u32>) -> u32 {
    if let Some(m) = json_major {
        // Use exactly what Mojang requires (Java 16 is no longer published -> 17 runs those versions fine)
        return if m == 16 { 17 } else { m };
    }
    if mc_version.starts_with("26.") || mc_version.starts_with("25.") {
        25
    } else if mc_version.starts_with("1.21")
        || mc_version.starts_with("1.20")
        || mc_version.starts_with("1.19")
        || mc_version.starts_with("1.18")
    {
        21
    } else if mc_version.starts_with("1.17") {
        17
    } else {
        8
    }
}

fn java_bin_candidates() -> &'static [&'static str] {
    if cfg!(windows) {
        &["java.exe", "javaw.exe"]
    } else {
        &["java"]
    }
}

fn java_bin_name() -> &'static str {
    java_bin_candidates()[0]
}

fn java_home_from_exe(java_exe: &Path) -> Option<PathBuf> {
    java_exe.parent()?.parent().map(|p| p.to_path_buf())
}

/// Verifies both a Java executable (`bin/java(.exe)` or `bin/javaw.exe`) and core runtime modules (`lib/modules`) exist.
pub fn has_valid_runtime_files(java_exe: &Path, major: u32) -> bool {
    if !java_exe.is_file() {
        return false;
    }
    let Some(home) = java_home_from_exe(java_exe) else {
        return false;
    };
    let modules_ok = home.join("lib").join("modules").is_file();
    if major > 8 {
        modules_ok
    } else {
        modules_ok || home.join("lib").join("rt.jar").is_file() || home.join("jre").join("lib").join("rt.jar").is_file()
    }
}

/// Searches `runtimes_dir/java-<major>` for a complete, valid Java runtime (`bin/java(.exe)` + `lib/modules`).
pub fn find_installed_java(runtimes_dir: &Path, major: u32) -> Option<PathBuf> {
    let target_dir = runtimes_dir.join(format!("java-{}", major));
    if !target_dir.exists() {
        return None;
    }
    let exe = find_java_exe_recursive(&target_dir)?;
    if has_valid_runtime_files(&exe, major) {
        Some(exe)
    } else {
        None
    }
}

fn find_java_exe_in_home(home: &Path) -> Option<PathBuf> {
    for bin in java_bin_candidates() {
        let candidate = home.join("bin").join(bin);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

fn find_java_exe_recursive(dir: &Path) -> Option<PathBuf> {
    if let Some(p) = find_java_exe_in_home(dir) {
        return Some(p);
    }
    if let Some(p) = find_java_exe_in_home(&dir.join("Contents").join("Home")) {
        return Some(p);
    }
    if let Ok(entries) = fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                if let Some(p) = find_java_exe_in_home(&path) {
                    return Some(p);
                }
                if let Some(p) = find_java_exe_in_home(&path.join("Contents").join("Home")) {
                    return Some(p);
                }
            }
        }
    }
    None
}

/// Validates a staged `java-<major>.tmp` directory and atomically renames it to `java-<major>`.
/// Cleans up temporary files/directories on any failure.
pub fn finalize_staged_java_runtime(
    runtimes_dir: &Path,
    major: u32,
    temp_dir: &Path,
    temp_archive: Option<&Path>,
) -> Result<PathBuf, String> {
    if let Some(arch) = temp_archive {
        let _ = fs::remove_file(arch);
    }
    let exe = match find_java_exe_recursive(temp_dir) {
        Some(p) if has_valid_runtime_files(&p, major) => p,
        _ => {
            let _ = fs::remove_dir_all(temp_dir);
            return Err(format!(
                "Đã giải nén Java {} nhưng thiếu {} hoặc lib/modules (runtime không đầy đủ)",
                major,
                java_bin_name()
            ));
        }
    };
    let _ = exe;
    let target_dir = runtimes_dir.join(format!("java-{}", major));
    if target_dir.exists() {
        let _ = fs::remove_dir_all(&target_dir);
    }
    if let Err(e) = fs::rename(temp_dir, &target_dir) {
        let _ = fs::remove_dir_all(temp_dir);
        return Err(format!("Không thể hoàn tất đổi tên thư mục Java {}: {}", major, e));
    }
    find_installed_java(runtimes_dir, major).ok_or_else(|| {
        format!(
            "Đã cài Java {} nhưng không xác minh được thực thi sau khi hoàn tất",
            major
        )
    })
}

/// Detects log lines indicating a corrupted local Java runtime installation.
pub fn detect_corrupted_runtime_log(line: &str) -> Option<&'static str> {
    let lower = line.to_lowercase();
    if lower.contains("incompatible magic value") {
        Some("Incompatible magic value")
    } else if lower.contains("modules size has changed") {
        Some("modules size has changed")
    } else if lower.contains("error occurred during initialization of vm") {
        Some("Error occurred during initialization of VM")
    } else {
        None
    }
}

/// Removes the corrupted `java-<major>` runtime (and any `.tmp` leftover) so the next launch cleanly re-downloads it.
pub fn cleanup_corrupted_java_runtime(runtimes_dir: &Path, major: u32) -> Result<bool, String> {
    let target_dir = runtimes_dir.join(format!("java-{}", major));
    let temp_dir = runtimes_dir.join(format!("java-{}.tmp", major));
    let mut removed = false;
    if temp_dir.exists() {
        fs::remove_dir_all(&temp_dir).map_err(|e| format!("Không thể xóa thư mục tạm Java {}: {}", major, e))?;
        removed = true;
    }
    if target_dir.exists() {
        fs::remove_dir_all(&target_dir).map_err(|e| format!("Không thể xóa Java {} bị hỏng: {}", major, e))?;
        removed = true;
    }
    Ok(removed)
}

/// Ensures the requested Java major version (e.g. 21, 17, 8) is available locally in `runtimes_dir`.
/// Downloads Eclipse Adoptium Temurin JRE automatically if missing.
pub fn ensure_java_runtime(
    client: &Client,
    runtimes_dir: &Path,
    major: u32,
    custom_java_path: &str,
    status_log: &Arc<Mutex<String>>,
) -> Result<PathBuf, String> {
    if !custom_java_path.trim().is_empty() {
        let custom = PathBuf::from(custom_java_path.trim());
        if custom.exists() {
            return Ok(custom);
        }
    }

    if let Some(existing) = find_installed_java(runtimes_dir, major) {
        return Ok(existing);
    }

    set_status(
        status_log,
        &format!(
            "☕ Đang tìm bản Java {} tối ưu từ Eclipse Adoptium...",
            major
        ),
    );

    let adoptium_os = if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "mac"
    } else {
        "linux"
    };
    let adoptium_arch = if cfg!(target_arch = "aarch64") {
        "aarch64"
    } else {
        "x64"
    };

    let api_url = format!(
        "https://api.adoptium.net/v3/assets/latest/{}/hotspot?architecture={}&image_type=jre&os={}&vendor=eclipse",
        major, adoptium_arch, adoptium_os
    );

    let resp = client
        .get(&api_url)
        .header("User-Agent", "VN-Launcher/1.0 (Open-Source Rust MC Launcher)")
        .send()
        .map_err(|e| format!("Lỗi kết nối API Adoptium Java: {}", e))?;

    if !resp.status().is_success() {
        return Err(format!(
            "Adoptium trả về mã lỗi HTTP {} khi tìm Java {}",
            resp.status(),
            major
        ));
    }

    let assets: Vec<AdoptiumAsset> = resp
        .json()
        .map_err(|e| format!("Lỗi đọc dữ liệu JSON từ Adoptium: {}", e))?;

    let first = assets
        .first()
        .ok_or_else(|| format!("Không tìm thấy gói cài đặt Java {} cho {} {}", major, adoptium_os, adoptium_arch))?;

    let download_url = &first.binary.package.link;
    let pkg_name = &first.binary.package.name;
    let total_size = first.binary.package.size.unwrap_or(45_000_000);

    let temp_dir = runtimes_dir.join(format!("java-{}.tmp", major));
    let temp_archive = runtimes_dir.join(format!("{}.tmp", pkg_name));
    if temp_dir.exists() {
        let _ = fs::remove_dir_all(&temp_dir);
    }
    if temp_archive.exists() {
        let _ = fs::remove_file(&temp_archive);
    }
    fs::create_dir_all(&temp_dir)
        .map_err(|e| format!("Không thể tạo thư mục tạm giải nén Java: {}", e))?;

    set_status(
        status_log,
        &format!("☕ Đang tải {} ({:.1} MB)...", pkg_name, total_size as f64 / 1_048_576.0),
    );

    if let Err(e) = download_file_with_progress(
        client,
        download_url,
        &temp_archive,
        total_size,
        status_log,
        &format!("Java {}", major),
    ) {
        let _ = fs::remove_file(&temp_archive);
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(e);
    }

    set_status(
        status_log,
        &format!("📦 Đang giải nén Java {} vào thư mục tạm...", major),
    );

    let extract_res = if pkg_name.ends_with(".tar.gz") || pkg_name.ends_with(".tgz") {
        std::process::Command::new("tar")
            .arg("-xzf")
            .arg(&temp_archive)
            .arg("-C")
            .arg(&temp_dir)
            .output()
            .map_err(|e| format!("Lỗi chạy tar giải nén Java: {}", e))
            .and_then(|out| {
                if out.status.success() {
                    Ok(())
                } else {
                    Err(format!(
                        "Lỗi giải nén Java (.tar.gz): {}",
                        String::from_utf8_lossy(&out.stderr)
                    ))
                }
            })
    } else {
        extract_zip(&temp_archive, &temp_dir)
    };
    if let Err(e) = extract_res {
        let _ = fs::remove_file(&temp_archive);
        let _ = fs::remove_dir_all(&temp_dir);
        return Err(e);
    }

    finalize_staged_java_runtime(runtimes_dir, major, &temp_dir, Some(&temp_archive))
}

fn download_file_with_progress(
    client: &Client,
    url: &str,
    dest: &Path,
    expected_size: u64,
    status_log: &Arc<Mutex<String>>,
    label: &str,
) -> Result<(), String> {
    let mut resp = client
        .get(url)
        .header("User-Agent", "VN-Launcher/1.0")
        .timeout(Duration::from_secs(300))
        .send()
        .map_err(|e| format!("Lỗi tải {}: {}", label, e))?;

    if !resp.status().is_success() {
        return Err(format!("Tải {} thất bại (HTTP {})", label, resp.status()));
    }

    let total = resp.content_length().unwrap_or(expected_size).max(1);
    let mut out = File::create(dest).map_err(|e| format!("Không tạo được file {}: {}", dest.display(), e))?;

    let mut downloaded: u64 = 0;
    let mut buf = [0u8; 65536];
    let mut last_percent = 0;

    loop {
        let n = resp
            .read(&mut buf)
            .map_err(|e| format!("Lỗi đọc luồng tải {}: {}", label, e))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("Lỗi ghi file {}: {}", label, e))?;
        downloaded += n as u64;
        let percent = ((downloaded * 100) / total).min(100);
        if percent >= last_percent + 5 || percent == 100 {
            last_percent = percent;
            set_status(
                status_log,
                &format!(
                    "☕ Đang tải {}: {}% ({:.1} / {:.1} MB)",
                    label,
                    percent,
                    downloaded as f64 / 1_048_576.0,
                    total as f64 / 1_048_576.0
                ),
            );
        }
    }

    Ok(())
}

pub fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("Không mở được file zip: {}", e))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("File zip lỗi: {}", e))?;

    for i in 0..archive.len() {
        let mut entry = archive
            .by_index(i)
            .map_err(|e| format!("Lỗi đọc mục trong zip: {}", e))?;
        let Some(enclosed) = entry.enclosed_name() else {
            continue;
        };
        let out_path = dest_dir.join(enclosed);

        if entry.is_dir() {
            let _ = fs::create_dir_all(&out_path);
        } else {
            if let Some(parent) = out_path.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let mut outfile = File::create(&out_path)
                .map_err(|e| format!("Không thể ghi file {}: {}", out_path.display(), e))?;
            std::io::copy(&mut entry, &mut outfile)
                .map_err(|e| format!("Lỗi giải nén file {}: {}", out_path.display(), e))?;
        }
    }
    Ok(())
}

fn set_status(status_log: &Arc<Mutex<String>>, msg: &str) {
    if let Ok(mut guard) = status_log.lock() {
        *guard = msg.to_string();
    }
}

fn parse_java_major_str(raw: &str) -> Option<u32> {
    let s = raw.trim().trim_matches('"');
    let mut parts = s.split(['.', '_', '+', '-']);
    let first = parts.next()?.parse::<u32>().ok()?;
    if first == 1 {
        parts.next()?.parse::<u32>().ok()
    } else {
        Some(first)
    }
}

/// Detects the actual Java major version of a `java` / `java.exe` binary.
pub fn detect_java_exe_major(java_exe: &Path) -> Option<u32> {
    if !java_exe.exists() {
        return None;
    }
    if let Some(release_path) = java_exe.parent().and_then(|p| p.parent()).map(|p| p.join("release")) {
        if let Ok(txt) = fs::read_to_string(&release_path) {
            for line in txt.lines() {
                if let Some(val) = line.strip_prefix("JAVA_VERSION=") {
                    if let Some(m) = parse_java_major_str(val) {
                        return Some(m);
                    }
                }
            }
        }
    }
    let mut cmd = std::process::Command::new(java_exe);
    cmd.arg("-version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    if let Ok(out) = cmd.output() {
        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&out.stderr),
            String::from_utf8_lossy(&out.stdout)
        );
        for line in combined.lines() {
            if let Some(idx) = line.find("version \"") {
                let rest = &line[idx + 9..];
                if let Some(end) = rest.find('"') {
                    if let Some(m) = parse_java_major_str(&rest[..end]) {
                        return Some(m);
                    }
                }
            }
        }
    }
    None
}

/// Reads Mojang's cached version JSON `javaVersion.majorVersion` if already present locally.
pub fn cached_mc_json_java_major(shared_dir: &Path, mc_version: &str) -> Option<u32> {
    let p = shared_dir
        .join("versions")
        .join(mc_version)
        .join(format!("{}.json", mc_version));
    let raw = fs::read_to_string(p).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    v.get("javaVersion")
        .and_then(|j| j.get("majorVersion"))
        .and_then(|m| m.as_u64())
        .map(|m| m as u32)
}

/// Resolves the actual Java major version and human-readable label for a specific instance.
pub fn resolve_instance_java_info(
    runtimes_dir: &Path,
    shared_dir: &Path,
    mc_version: &str,
    inst_java_path: &str,
    global_java_path: &str,
) -> (u32, String) {
    let json_major = cached_mc_json_java_major(shared_dir, mc_version);
    let rec_major = recommended_java_major(mc_version, json_major);

    let custom_inst = inst_java_path.trim();
    if !custom_inst.is_empty() {
        let p = Path::new(custom_inst);
        if p.exists() {
            if let Some(m) = detect_java_exe_major(p) {
                return (m, format!("Java {} (Tùy chỉnh phiên bản)", m));
            }
            return (rec_major, format!("Java {} (Đường dẫn riêng)", rec_major));
        }
    }
    let custom_global = global_java_path.trim();
    if !custom_global.is_empty() {
        let p = Path::new(custom_global);
        if p.exists() {
            if let Some(m) = detect_java_exe_major(p) {
                return (m, format!("Java {} (Tùy chỉnh chung)", m));
            }
            return (rec_major, format!("Java {} (Đường dẫn chung)", rec_major));
        }
    }
    if let Some(exe) = find_installed_java(runtimes_dir, rec_major) {
        let m = detect_java_exe_major(&exe).unwrap_or(rec_major);
        return (m, format!("Java {} (Runtime đã cài)", m));
    }
    (rec_major, format!("Java {} (Chuẩn cho MC {})", rec_major, mc_version))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_staged_java_validation_atomic_rename_and_cleanup() {
        let base = std::env::temp_dir().join(format!("vn_java_stage_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let runtimes = base.join("runtimes");
        fs::create_dir_all(&runtimes).unwrap();

        // 1. Incomplete runtime (missing lib/modules) must fail and clean up .tmp archive & dir
        let bad_tmp = runtimes.join("java-21.tmp");
        let bad_arch = runtimes.join("jre21.zip.tmp");
        fs::create_dir_all(bad_tmp.join("jdk-21").join("bin")).unwrap();
        fs::write(bad_tmp.join("jdk-21").join("bin").join(java_bin_name()), b"stub").unwrap();
        fs::write(&bad_arch, b"archive").unwrap();
        let res = finalize_staged_java_runtime(&runtimes, 21, &bad_tmp, Some(&bad_arch));
        assert!(res.is_err(), "Missing lib/modules must fail validation");
        assert!(!bad_tmp.exists(), "Failed staging must remove java-21.tmp");
        assert!(!bad_arch.exists(), "Failed staging must remove .tmp archive");
        assert!(find_installed_java(&runtimes, 21).is_none());

        // 2. Complete runtime (bin/java + lib/modules) atomically renames java-21.tmp -> java-21
        let good_tmp = runtimes.join("java-21.tmp");
        let good_arch = runtimes.join("jre21.zip.tmp");
        fs::create_dir_all(good_tmp.join("jdk-21").join("bin")).unwrap();
        fs::create_dir_all(good_tmp.join("jdk-21").join("lib")).unwrap();
        fs::write(good_tmp.join("jdk-21").join("bin").join(java_bin_name()), b"stub").unwrap();
        fs::write(good_tmp.join("jdk-21").join("lib").join("modules"), b"modules").unwrap();
        fs::write(&good_arch, b"archive").unwrap();
        let ok_exe = finalize_staged_java_runtime(&runtimes, 21, &good_tmp, Some(&good_arch)).unwrap();
        assert!(ok_exe.exists());
        assert!(!good_tmp.exists(), "java-21.tmp must be renamed away");
        assert!(!good_arch.exists(), ".tmp archive must be deleted");
        assert!(find_installed_java(&runtimes, 21).is_some());

        // 3. Corrupted runtime log detection + cleanup
        assert_eq!(detect_corrupted_runtime_log("java.lang.ClassFormatError: Incompatible magic value 0"), Some("Incompatible magic value"));
        assert_eq!(detect_corrupted_runtime_log("Error: modules size has changed"), Some("modules size has changed"));
        assert_eq!(detect_corrupted_runtime_log("Error occurred during initialization of VM"), Some("Error occurred during initialization of VM"));
        assert!(detect_corrupted_runtime_log("Sound engine started").is_none());
        assert!(cleanup_corrupted_java_runtime(&runtimes, 21).unwrap());
        assert!(!runtimes.join("java-21").exists());
        assert!(find_installed_java(&runtimes, 21).is_none());

        let _ = fs::remove_dir_all(&base);
    }
}
