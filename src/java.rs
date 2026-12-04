use reqwest::blocking::Client;
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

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
    #[serde(default)]
    checksum: Option<String>,
}

#[derive(Debug, Clone)]
struct JavaDownloadCandidate {
    vendor_label: String,
    download_url: String,
    pkg_name: String,
    total_size: u64,
    sha256: Option<String>,
}

#[derive(Debug, Deserialize)]
struct AzulPackageSummary {
    package_uuid: String,
    name: String,
}

#[derive(Debug, Deserialize)]
struct AzulPackageDetail {
    name: String,
    download_url: String,
    #[serde(default)]
    size: Option<u64>,
    #[serde(default)]
    sha256_hash: Option<String>,
}

const MS_OPENJDK_25_WIN64_ZIP_URL: &str = "https://aka.ms/download-jdk/microsoft-jdk-25-windows-x64.zip";
const MS_OPENJDK_25_WIN64_SHA256_URL: &str = "https://aka.ms/download-jdk/microsoft-jdk-25-windows-x64.zip.sha256sum.txt";

fn parse_sha256_sum_text(raw: &str) -> Option<String> {
    raw.split_whitespace()
        .next()
        .map(|tok| tok.trim().to_ascii_lowercase())
        .filter(|tok| tok.len() == 64 && tok.chars().all(|c| c.is_ascii_hexdigit()))
}

fn verify_archive_sha256(path: &Path, expected_hex: &str) -> Result<(), String> {
    let expected = expected_hex.trim().to_ascii_lowercase();
    if expected.len() != 64 || !expected.chars().all(|c| c.is_ascii_hexdigit()) {
        return Err(format!("Mã SHA-256 tham chiếu không hợp lệ: {}", expected_hex));
    }
    let bytes = fs::read(path).map_err(|e| format!("Không đọc được file tải về để kiểm SHA-256: {}", e))?;
    let actual = crate::mojang::sha256_bytes_hex(&bytes);
    if actual != expected {
        return Err(format!(
            "Sai mã kiểm tra SHA-256 gói Java (mong đợi {}, thực tế {})",
            expected, actual
        ));
    }
    Ok(())
}

fn is_java25_temurin_jdk8394484_affected_release_text(raw: &str) -> bool {
    let mut is_adoptium = false;
    let mut ver_val = String::new();
    for line in raw.lines() {
        let t = line.trim();
        if let Some(rest) = t.strip_prefix("IMPLEMENTOR=") {
            if rest.trim_matches('"').eq_ignore_ascii_case("Eclipse Adoptium") {
                is_adoptium = true;
            }
        } else if let Some(rest) = t.strip_prefix("JAVA_VERSION=") {
            ver_val = rest.trim_matches('"').to_string();
        }
    }
    is_adoptium
        && (ver_val == "25"
            || ver_val.starts_with("25.0.0")
            || ver_val.starts_with("25.0.1")
            || ver_val.starts_with("25.0.2")
            || ver_val.starts_with("25.0.3")
            || ver_val.starts_with("25.0.4")
            || ver_val.starts_with("25.0.5"))
}

fn installed_java_needs_8394484_upgrade(java_exe: &Path, major: u32) -> bool {
    if major != 25 || !cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        return false;
    }
    let Some(home) = java_exe.parent().and_then(|p| p.parent()) else {
        return false;
    };
    let release_path = home.join("release");
    match fs::read_to_string(release_path) {
        Ok(raw) => is_java25_temurin_jdk8394484_affected_release_text(&raw),
        Err(_) => false,
    }
}

fn windows_x64_java25_primary_candidate(fetched_sha256: Option<String>) -> JavaDownloadCandidate {
    JavaDownloadCandidate {
        vendor_label: "Microsoft Build of OpenJDK (đã vá JDK-8394484)".into(),
        download_url: MS_OPENJDK_25_WIN64_ZIP_URL.into(),
        pkg_name: "microsoft-jdk-25-windows-x64.zip".into(),
        total_size: 210_000_000,
        sha256: fetched_sha256,
    }
}

fn pick_azul_win_x64_summary(items: &[AzulPackageSummary]) -> Option<&AzulPackageSummary> {
    items.iter().find(|p| {
        let lower = p.name.to_ascii_lowercase();
        lower.contains("win_x64") && lower.ends_with(".zip")
    })
}

fn resolve_azul_zulu_win64_jre_candidate(
    client: &Client,
    major: u32,
) -> Result<Option<JavaDownloadCandidate>, String> {
    if !cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        return Ok(None);
    }
    let list_url = format!(
        "https://api.azul.com/metadata/v1/zulu/packages/?java_version={}&os=windows&archive_type=zip&java_package_type=jre&javafx_bundled=false&latest=true&release_status=ga&page_size=20",
        major
    );
    let list_resp = client
        .get(&list_url)
        .header("User-Agent", crate::updater::app_user_agent())
        .timeout(Duration::from_secs(12))
        .send()
        .map_err(|e| format!("Lỗi kết nối API Azul Zulu Java: {}", e))?;
    if !list_resp.status().is_success() {
        return Err(format!(
            "Azul Zulu trả về mã lỗi HTTP {} khi tìm Java {}",
            list_resp.status(),
            major
        ));
    }
    let items: Vec<AzulPackageSummary> = list_resp
        .json()
        .map_err(|e| format!("Lỗi đọc danh sách gói Java từ Azul Zulu: {}", e))?;
    let Some(chosen) = pick_azul_win_x64_summary(&items) else {
        return Ok(None);
    };

    let detail_url = format!(
        "https://api.azul.com/metadata/v1/zulu/packages/{}",
        chosen.package_uuid
    );
    let detail_resp = client
        .get(&detail_url)
        .header("User-Agent", crate::updater::app_user_agent())
        .timeout(Duration::from_secs(12))
        .send()
        .map_err(|e| format!("Lỗi lấy chi tiết gói Azul Zulu Java {}: {}", major, e))?;
    if !detail_resp.status().is_success() {
        return Err(format!(
            "Azul Zulu chi tiết trả về HTTP {} cho Java {}",
            detail_resp.status(),
            major
        ));
    }
    let detail: AzulPackageDetail = detail_resp
        .json()
        .map_err(|e| format!("Lỗi đọc metadata chi tiết Azul Zulu Java {}: {}", major, e))?;
    let sha256 = detail
        .sha256_hash
        .as_deref()
        .and_then(parse_sha256_sum_text);

    Ok(Some(JavaDownloadCandidate {
        vendor_label: "Azul Zulu JRE (CDN tốc độ cao)".into(),
        download_url: detail.download_url,
        pkg_name: detail.name,
        total_size: detail.size.unwrap_or(42_000_000),
        sha256,
    }))
}

fn resolve_java_download_candidates(client: &Client, major: u32) -> Result<Vec<JavaDownloadCandidate>, String> {
    let mut candidates = Vec::new();
    let mut errors = Vec::new();

    if major == 25 && cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        let fetched_sha = client
            .get(MS_OPENJDK_25_WIN64_SHA256_URL)
            .header("User-Agent", crate::updater::app_user_agent())
            .timeout(Duration::from_secs(15))
            .send()
            .ok()
            .filter(|r| r.status().is_success())
            .and_then(|r| r.text().ok())
            .and_then(|txt| parse_sha256_sum_text(&txt));
        candidates.push(windows_x64_java25_primary_candidate(fetched_sha));
    }

    if cfg!(all(target_os = "windows", target_arch = "x86_64")) {
        match resolve_azul_zulu_win64_jre_candidate(client, major) {
            Ok(Some(cand)) => candidates.push(cand),
            Ok(None) => {}
            Err(e) => errors.push(e),
        }
    }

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
    match client
        .get(&api_url)
        .header("User-Agent", crate::updater::app_user_agent())
        .timeout(Duration::from_secs(15))
        .send()
    {
        Ok(resp) if resp.status().is_success() => {
            match resp.json::<Vec<AdoptiumAsset>>() {
                Ok(assets) => {
                    if let Some(first) = assets.into_iter().next() {
                        candidates.push(JavaDownloadCandidate {
                            vendor_label: "Eclipse Adoptium Temurin".into(),
                            download_url: first.binary.package.link,
                            pkg_name: first.binary.package.name,
                            total_size: first.binary.package.size.unwrap_or(45_000_000),
                            sha256: first.binary.package.checksum,
                        });
                    } else {
                        errors.push(format!(
                            "Không tìm thấy gói cài đặt Java {} cho {} {}",
                            major, adoptium_os, adoptium_arch
                        ));
                    }
                }
                Err(e) => errors.push(format!("Lỗi đọc dữ liệu JSON từ Adoptium: {}", e)),
            }
        }
        Ok(resp) => errors.push(format!(
            "Adoptium trả về mã lỗi HTTP {} khi tìm Java {}",
            resp.status(),
            major
        )),
        Err(e) => errors.push(format!("Lỗi kết nối API Adoptium Java: {}", e)),
    }

    if candidates.is_empty() {
        return Err(errors.into_iter().next().unwrap_or_else(|| {
            format!("Không tìm thấy nguồn tải hợp lệ cho Java {}", major)
        }));
    }
    Ok(candidates)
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

/// Verifies both a Java executable (`bin/java(.exe)` or `bin/javaw.exe`) and core runtime modules (`lib/modules`) exist and are non-empty.
pub fn has_valid_runtime_files(java_exe: &Path, major: u32) -> bool {
    if !java_exe.is_file() {
        return false;
    }
    let Some(home) = java_home_from_exe(java_exe) else {
        return false;
    };
    let non_empty = |p: &Path| p.is_file() && p.metadata().map(|m| m.len() > 0).unwrap_or(false);
    let modules_ok = non_empty(&home.join("lib").join("modules"));
    if major > 8 {
        modules_ok
    } else {
        modules_ok
            || non_empty(&home.join("lib").join("rt.jar"))
            || non_empty(&home.join("jre").join("lib").join("rt.jar"))
    }
}

/// Converts a Windows path containing non-ASCII characters (e.g. Vietnamese accents in user
/// profile or custom folder names) to its 8.3 ASCII short path when available, preventing
/// OpenJDK `jli.dll` `GetModuleFileNameA` failures (`Error: could not find java.dll`).
pub fn to_ascii_safe_windows_path(path: &Path) -> PathBuf {
    #[cfg(windows)]
    {
        if path.to_string_lossy().is_ascii() {
            return path.to_path_buf();
        }
        use std::ffi::OsString;
        use std::os::windows::ffi::{OsStrExt, OsStringExt};

        #[link(name = "kernel32")]
        extern "system" {
            fn GetShortPathNameW(
                lpszLongPath: *const u16,
                lpszShortPath: *mut u16,
                cchBuffer: u32,
            ) -> u32;
        }

        let wide: Vec<u16> = path.as_os_str().encode_wide().chain(std::iter::once(0)).collect();
        let needed = unsafe { GetShortPathNameW(wide.as_ptr(), std::ptr::null_mut(), 0) };
        if needed > 0 {
            let mut buf = vec![0u16; needed as usize + 1];
            let written = unsafe { GetShortPathNameW(wide.as_ptr(), buf.as_mut_ptr(), buf.len() as u32) };
            if written > 0 && (written as usize) < buf.len() {
                let candidate = PathBuf::from(OsString::from_wide(&buf[..written as usize]));
                if candidate.to_string_lossy().is_ascii() {
                    return candidate;
                }
            }
        }
    }
    path.to_path_buf()
}

/// Ensures the runtime root directory resolves to an ASCII-only physical location on Windows.
/// OpenJDK `jvm.dll`/`net.dll` expand 8.3 short paths back to the physical directory name via
/// `GetFinalPathNameByHandle`, so a runtime stored directly inside a non-ASCII directory (e.g.
/// Vietnamese accents in `C:\Users\Việt Anh\...`) still fails `SystemImage`/`net.dll` load.
/// When `preferred` contains non-ASCII characters on Windows, redirect to `%PUBLIC%\VNLauncher\runtimes`.
pub fn resolve_effective_runtimes_dir(preferred: &Path) -> PathBuf {
    if preferred.to_string_lossy().is_ascii() {
        let _ = fs::create_dir_all(preferred);
        return preferred.to_path_buf();
    }
    #[cfg(windows)]
    {
        let fallback_base = std::env::var_os("PUBLIC")
            .map(PathBuf::from)
            .filter(|p| p.to_string_lossy().is_ascii())
            .unwrap_or_else(std::env::temp_dir);
        let fallback = fallback_base.join("VNLauncher").join("runtimes");
        let _ = fs::create_dir_all(&fallback);
        return fallback;
    }
    #[cfg(not(windows))]
    {
        let _ = fs::create_dir_all(preferred);
        preferred.to_path_buf()
    }
}

/// Executes `<java_exe> -version` to confirm the binary genuinely runs and extracts `(major_version, banner)`.
pub fn verify_java_executable(java_exe: &Path) -> Result<(u32, String), String> {
    let exec_path = to_ascii_safe_windows_path(java_exe);
    if !exec_path.is_file() {
        return Err(format!("Không tìm thấy file Java tại: {}", java_exe.display()));
    }
    let mut cmd = std::process::Command::new(&exec_path);
    cmd.arg("-version");
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        cmd.creation_flags(0x0800_0000);
    }
    let out = cmd
        .output()
        .map_err(|e| format!("Không chạy được Java ({}): {}", java_exe.display(), e))?;
    let combined = format!(
        "{}\n{}",
        String::from_utf8_lossy(&out.stderr),
        String::from_utf8_lossy(&out.stdout)
    );
    if !out.status.success() {
        return Err(format!(
            "Java '{}' thoát lỗi khi kiểm tra `-version` ({}): {}",
            java_exe.display(),
            out.status,
            combined.lines().next().unwrap_or("")
        ));
    }
    let mut parsed_major = None;
    for line in combined.lines() {
        if let Some(idx) = line.find("version \"") {
            let rest = &line[idx + 9..];
            if let Some(end) = rest.find('"') {
                if let Some(m) = parse_java_major_str(&rest[..end]) {
                    parsed_major = Some(m);
                    break;
                }
            }
        }
    }
    let major = parsed_major.ok_or_else(|| {
        format!(
            "Không đọc được phiên bản từ `{} -version`: {}",
            java_exe.display(),
            combined.lines().take(2).collect::<Vec<_>>().join(" | ")
        )
    })?;
    let banner = combined
        .lines()
        .map(|l| l.trim())
        .filter(|l| !l.is_empty())
        .take(2)
        .collect::<Vec<_>>()
        .join(" | ");
    Ok((major, banner))
}

/// Searches `runtimes_dir/java-<major>` for a complete, valid Java runtime (`bin/java(.exe)` + `lib/modules`).
pub fn find_installed_java(runtimes_dir: &Path, major: u32) -> Option<PathBuf> {
    let find_in = |root: &Path| -> Option<PathBuf> {
        let target_dir = root.join(format!("java-{}", major));
        if !target_dir.exists() {
            return None;
        }
        let exe = find_java_exe_recursive(&target_dir)?;
        if has_valid_runtime_files(&exe, major) {
            Some(to_ascii_safe_windows_path(&exe))
        } else {
            None
        }
    };
    if let Some(found) = find_in(runtimes_dir) {
        return Some(found);
    }
    if !runtimes_dir.to_string_lossy().is_ascii() {
        let fallback = resolve_effective_runtimes_dir(runtimes_dir);
        if fallback != runtimes_dir {
            return find_in(&fallback);
        }
    }
    None
}

fn find_installed_java_verified(runtimes_dir: &Path, major: u32) -> Option<PathBuf> {
    let exe = find_installed_java(runtimes_dir, major)?;
    match verify_java_executable(&exe) {
        Ok((actual, _)) if actual == major => Some(exe),
        _ => None,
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
    if is_java_runtime_in_use(&target_dir) {
        let _ = fs::remove_dir_all(temp_dir);
        return Err(format!(
            "Java {} đang được tiến trình game khác sử dụng — từ chối ghi đè runtime đang chạy.",
            major
        ));
    }
    let bak_dir = runtimes_dir.join(format!("java-{}.bak.{}", major, std::process::id()));
    let _ = fs::remove_dir_all(&bak_dir);
    let had_old = target_dir.exists();
    if had_old {
        fs::rename(&target_dir, &bak_dir)
            .map_err(|e| format!("Không thể tạm dịch chuyển Java {} cũ khi thay thế: {}", major, e))?;
    }
    if let Err(e) = fs::rename(temp_dir, &target_dir) {
        if had_old {
            let _ = fs::rename(&bak_dir, &target_dir);
        }
        let _ = fs::remove_dir_all(temp_dir);
        return Err(format!("Không thể hoàn tất đổi tên thư mục Java {}: {}", major, e));
    }
    if bak_dir.exists() {
        let _ = fs::remove_dir_all(&bak_dir);
    }
    find_installed_java(runtimes_dir, major).ok_or_else(|| {
        format!(
            "Đã cài Java {} nhưng không xác minh được thực thi sau khi hoàn tất",
            major
        )
    })
}

/// Detects log lines indicating a genuine corrupted local Java runtime installation
/// (e.g. broken jimage / `lib/modules`). NEVER triggers merely on
/// `"Error occurred during initialization of VM"`, bad JVM flags, low RAM, or mod conflicts.
pub fn detect_corrupted_runtime_log(line: &str) -> Option<&'static str> {
    let lower = line.to_lowercase();
    if lower.contains("unrecognized vm option")
        || lower.contains("improperly specified vm option")
        || lower.contains("could not reserve enough space")
        || lower.contains("invalid maximum heap size")
        || lower.contains("outofmemoryerror")
    {
        return None;
    }
    if lower.contains("incompatible magic value")
        && (lower.contains("java.base") || lower.contains("modules") || lower.contains("object") || lower.contains("classformaterror"))
    {
        Some("Incompatible magic value")
    } else if lower.contains("modules size has changed") {
        Some("modules size has changed")
    } else if lower.contains("failed setting boot class path") {
        Some("Failed setting boot class path")
    } else if lower.contains("jimage") && (lower.contains("corrupt") || lower.contains("truncated") || lower.contains("invalid")) {
        Some("Corrupted jimage")
    } else {
        None
    }
}

/// Checks whether any currently running OS process executes a binary inside `runtime_dir`.
pub fn is_java_runtime_in_use(runtime_dir: &Path) -> bool {
    if !runtime_dir.exists() {
        return false;
    }
    let norm_dir = fs::canonicalize(runtime_dir).unwrap_or_else(|_| runtime_dir.to_path_buf());
    let norm_dir_str = norm_dir.to_string_lossy().replace('\\', "/").to_lowercase();

    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::All, true);
    for proc_info in sys.processes().values() {
        if let Some(exe) = proc_info.exe() {
            let norm_exe = fs::canonicalize(exe).unwrap_or_else(|_| exe.to_path_buf());
            let exe_str = norm_exe.to_string_lossy().replace('\\', "/").to_lowercase();
            if exe_str.starts_with(&norm_dir_str) {
                return true;
            }
        }
    }
    false
}

/// Removes the corrupted `java-<major>` runtime (and any `.tmp` leftover) ONLY if it is NOT
/// currently used by another running Java/Minecraft process.
pub fn cleanup_corrupted_java_runtime(runtimes_dir: &Path, major: u32) -> Result<bool, String> {
    let target_dir = runtimes_dir.join(format!("java-{}", major));
    if is_java_runtime_in_use(&target_dir) {
        return Err(format!(
            "Java {} đang được tiến trình game khác sử dụng — từ chối xóa runtime đang chạy.",
            major
        ));
    }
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

pub struct CrossProcessJavaLock {
    path: PathBuf,
}

impl Drop for CrossProcessJavaLock {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

fn is_pid_alive(pid: u32) -> bool {
    let mut sys = sysinfo::System::new();
    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid)]), true);
    sys.process(sysinfo::Pid::from_u32(pid)).is_some()
}

pub fn acquire_cross_process_lock_with_timeout(
    runtimes_dir: &Path,
    major: u32,
    timeout: Duration,
) -> Result<CrossProcessJavaLock, String> {
    fs::create_dir_all(runtimes_dir).map_err(|e| format!("Không tạo được thư mục runtimes: {}", e))?;
    let lock_path = runtimes_dir.join(format!(".java-{}.lock", major));
    let start = std::time::Instant::now();
    loop {
        let now_ms = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        match OpenOptions::new().write(true).create_new(true).open(&lock_path) {
            Ok(mut f) => {
                let _ = writeln!(f, "pid={}\ncreated_ms={}", std::process::id(), now_ms);
                let _ = f.sync_all();
                return Ok(CrossProcessJavaLock { path: lock_path });
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {
                let raw = fs::read_to_string(&lock_path).unwrap_or_default();
                let holder_pid = raw
                    .lines()
                    .find_map(|l| l.strip_prefix("pid=").and_then(|v| v.trim().parse::<u32>().ok()));
                let stale = match holder_pid {
                    Some(pid) if !is_pid_alive(pid) => true,
                    None => {
                        // Unparseable lock left by abrupt termination
                        fs::metadata(&lock_path)
                            .and_then(|m| m.modified())
                            .map(|mt| {
                                SystemTime::now().duration_since(mt).unwrap_or_default() > Duration::from_secs(10)
                            })
                            .unwrap_or(true)
                    }
                    _ => false,
                };
                if stale {
                    let _ = fs::remove_file(&lock_path);
                    continue;
                }
                if start.elapsed() >= timeout {
                    return Err(format!(
                        "Tiến trình khác (PID {}) đang tải/cài Java {} — hết thời gian chờ khóa liên tiến trình.",
                        holder_pid.map(|p| p.to_string()).unwrap_or_else(|| "khác".into()),
                        major
                    ));
                }
                std::thread::sleep(Duration::from_millis(120));
            }
            Err(e) => {
                return Err(format!("Không thể tạo khóa liên tiến trình Java {}: {}", major, e));
            }
        }
    }
}

fn java_runtime_mutex(runtimes_dir: &Path, major: u32) -> Arc<Mutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<Mutex<()>>>>> = OnceLock::new();
    let map_lock = LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let key = format!("{}#{}", runtimes_dir.to_string_lossy().to_lowercase(), major);
    let mut map = map_lock.lock().unwrap();
    map.entry(key)
        .or_insert_with(|| Arc::new(Mutex::new(())))
        .clone()
}

/// Removes abandoned Java download/extraction temp artifacts whose owning PID has already exited.
fn cleanup_stale_java_temp_files(runtimes_dir: &Path, major: u32) {
    let dir_prefix = format!("java-{}.tmp.", major);
    let Ok(entries) = fs::read_dir(runtimes_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        let p = entry.path();
        if p.is_dir() && name.starts_with(&dir_prefix) {
            if let Some(pid) = name
                .strip_prefix(&dir_prefix)
                .and_then(|rest| rest.split('.').next())
                .and_then(|s| s.parse::<u32>().ok())
            {
                if !is_pid_alive(pid) {
                    let _ = fs::remove_dir_all(&p);
                }
            }
        } else if p.is_file() && name.ends_with(".tmp") {
            let trimmed = name.trim_end_matches(".tmp");
            if let Some(pid) = trimmed.rsplit('.').next().and_then(|s| s.parse::<u32>().ok()) {
                if !is_pid_alive(pid) {
                    let _ = fs::remove_file(&p);
                }
            }
        }
    }
}

/// Ensures the requested Java major version (e.g. 25, 21, 17, 8) is available locally and passes `-version`.
/// Prefers high-speed official CDN runtimes (Microsoft OpenJDK for Java 25, Azul Zulu JRE for Windows x64,
/// with Eclipse Adoptium Temurin fallback), serializing both threads and OS processes.
pub fn ensure_java_runtime(
    client: &Client,
    runtimes_dir: &Path,
    major: u32,
    custom_java_path: &str,
    status_log: &Arc<Mutex<String>>,
) -> Result<PathBuf, String> {
    if !custom_java_path.trim().is_empty() {
        let custom = PathBuf::from(custom_java_path.trim());
        let (actual_major, _) = verify_java_executable(&custom).map_err(|e| {
            format!("Đường dẫn Java tùy chỉnh không chạy được: {}", e)
        })?;
        if actual_major < major {
            return Err(format!(
                "Java tùy chỉnh là Java {}, trong khi phiên bản game này yêu cầu tối thiểu Java {}. Hãy để trống để launcher tự tải Java {} chuẩn.",
                actual_major, major, major
            ));
        }
        return Ok(to_ascii_safe_windows_path(&custom));
    }

    let effective_runtimes = resolve_effective_runtimes_dir(runtimes_dir);
    let runtimes_dir = effective_runtimes.as_path();

    let rt_lock = java_runtime_mutex(runtimes_dir, major);
    let _guard = rt_lock
        .lock()
        .map_err(|_| format!("Không khóa được tiến trình kiểm tra Java {}", major))?;
    let _proc_lock = acquire_cross_process_lock_with_timeout(runtimes_dir, major, Duration::from_secs(180))?;
    cleanup_stale_java_temp_files(runtimes_dir, major);

    let mut fallback_existing: Option<PathBuf> = None;
    if let Some(existing) = find_installed_java_verified(runtimes_dir, major) {
        if installed_java_needs_8394484_upgrade(&existing, major)
            && !is_java_runtime_in_use(&runtimes_dir.join("java-25"))
        {
            set_status(
                status_log,
                "☕ Phát hiện Java 25 Temurin cũ — đang nâng cấp sang Microsoft OpenJDK 25 (vá JDK-8394484)...",
            );
            fallback_existing = Some(existing);
        } else {
            return Ok(existing);
        }
    }
    if fallback_existing.is_none() {
        let broken_dir = runtimes_dir.join(format!("java-{}", major));
        if broken_dir.exists() && !is_java_runtime_in_use(&broken_dir) {
            let _ = cleanup_corrupted_java_runtime(runtimes_dir, major);
        }
        set_status(
            status_log,
            &format!("☕ Đang tìm bản Java {} ổn định...", major),
        );
    }

    let candidates: Vec<JavaDownloadCandidate> = if fallback_existing.is_some() {
        let fetched_sha = client
            .get(MS_OPENJDK_25_WIN64_SHA256_URL)
            .header("User-Agent", crate::updater::app_user_agent())
            .timeout(Duration::from_secs(15))
            .send()
            .ok()
            .filter(|r| r.status().is_success())
            .and_then(|r| r.text().ok())
            .and_then(|txt| parse_sha256_sum_text(&txt));
        vec![windows_x64_java25_primary_candidate(fetched_sha)]
    } else {
        resolve_java_download_candidates(client, major)?
    };
    let total_candidates = candidates.len();
    let mut attempt_errors = Vec::new();

    for (cand_idx, candidate) in candidates.into_iter().enumerate() {
        let nonce = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0);
        let temp_dir = runtimes_dir.join(format!("java-{}.tmp.{}.{}", major, std::process::id(), nonce));
        let temp_archive = runtimes_dir.join(format!("{}.{}.tmp", candidate.pkg_name, std::process::id()));
        if temp_dir.exists() {
            let _ = fs::remove_dir_all(&temp_dir);
        }
        if temp_archive.exists() {
            let _ = fs::remove_file(&temp_archive);
        }
        if let Err(e) = fs::create_dir_all(&temp_dir) {
            attempt_errors.push(format!("{}: Không thể tạo thư mục tạm giải nén Java: {}", candidate.vendor_label, e));
            continue;
        }

        set_status(
            status_log,
            &format!(
                "☕ Đang tải Java {} từ {} ({:.1} MB)...",
                major,
                candidate.vendor_label,
                candidate.total_size as f64 / 1_048_576.0
            ),
        );

        let has_fallback = cand_idx + 1 < total_candidates;
        if let Err(e) = download_file_with_progress(
            client,
            &candidate.download_url,
            &temp_archive,
            candidate.total_size,
            status_log,
            &format!("Java {}", major),
            has_fallback,
        ) {
            let _ = fs::remove_file(&temp_archive);
            let _ = fs::remove_dir_all(&temp_dir);
            attempt_errors.push(format!("{}: {}", candidate.vendor_label, e));
            continue;
        }

        if let Some(ref expected_sha) = candidate.sha256 {
            if let Err(e) = verify_archive_sha256(&temp_archive, expected_sha) {
                let _ = fs::remove_file(&temp_archive);
                let _ = fs::remove_dir_all(&temp_dir);
                attempt_errors.push(format!("{}: {}", candidate.vendor_label, e));
                continue;
            }
        }

        set_status(
            status_log,
            &format!("📦 Đang giải nén Java {} vào thư mục tạm...", major),
        );

        let extract_res = if candidate.pkg_name.ends_with(".tar.gz") || candidate.pkg_name.ends_with(".tgz") {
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
            attempt_errors.push(format!("{}: {}", candidate.vendor_label, e));
            continue;
        }

        match finalize_staged_java_runtime(runtimes_dir, major, &temp_dir, Some(&temp_archive)) {
            Ok(finalized) => match verify_java_executable(&finalized) {
                Ok((actual_major, _)) if actual_major == major => return Ok(finalized),
                Ok((actual_major, _)) => {
                    attempt_errors.push(format!(
                        "{}: Java {} giải nén cho phiên bản thực tế Java {} (không khớp mong đợi).",
                        candidate.vendor_label, major, actual_major
                    ));
                }
                Err(e) => attempt_errors.push(format!("{}: {}", candidate.vendor_label, e)),
            },
            Err(e) => attempt_errors.push(format!("{}: {}", candidate.vendor_label, e)),
        }
    }

    if let Some(existing) = fallback_existing {
        return Ok(existing);
    }
    Err(attempt_errors.join(" | "))
}

fn download_file_with_progress(
    client: &Client,
    url: &str,
    dest: &Path,
    expected_size: u64,
    status_log: &Arc<Mutex<String>>,
    label: &str,
    abort_if_too_slow: bool,
) -> Result<(), String> {
    let mut resp = client
        .get(url)
        .header("User-Agent", crate::updater::app_user_agent())
        .timeout(Duration::from_secs(900))
        .send()
        .map_err(|e| format!("Lỗi tải {}: {}", label, e))?;

    if !resp.status().is_success() {
        return Err(format!("Tải {} thất bại (HTTP {})", label, resp.status()));
    }

    let expected_len = resp.content_length();
    let total = expected_len.unwrap_or(expected_size).max(1);
    let mut out = File::create(dest).map_err(|e| format!("Không tạo được file {}: {}", dest.display(), e))?;

    let mut downloaded: u64 = 0;
    let mut buf = [0u8; 65536];
    let mut last_percent = 0;
    let started = std::time::Instant::now();
    let mut last_ui_tick = started;

    loop {
        let n = resp
            .read(&mut buf)
            .map_err(|e| format!("Lỗi đọc luồng tải {}: {}", label, e))?;
        if n == 0 {
            break;
        }
        out.write_all(&buf[..n])
            .map_err(|e| format!("Lỗi ghi file {}: {}", dest.display(), e))?;
        downloaded += n as u64;
        let elapsed_secs = started.elapsed().as_secs_f64();
        let bps = if elapsed_secs > 0.2 {
            downloaded as f64 / elapsed_secs
        } else {
            0.0
        };
        if abort_if_too_slow
            && elapsed_secs >= 20.0
            && downloaded < total / 2
            && bps < 80.0 * 1024.0
        {
            return Err(format!(
                "Nguồn tải {} quá chậm ({:.0} KB/s), chuyển sang nguồn dự phòng...",
                label,
                bps / 1024.0
            ));
        }

        let percent = ((downloaded * 100) / total).min(100);
        if percent >= last_percent + 5 || percent == 100 || last_ui_tick.elapsed() >= Duration::from_millis(500) {
            last_percent = percent;
            last_ui_tick = std::time::Instant::now();
            let speed_text = if bps >= 1_048_576.0 {
                format!("{:.1} MB/s", bps / 1_048_576.0)
            } else if bps >= 1024.0 {
                format!("{:.0} KB/s", bps / 1024.0)
            } else {
                "...".into()
            };
            set_status(
                status_log,
                &format!(
                    "☕ Đang tải {}: {}% ({:.1} / {:.1} MB · {})",
                    label,
                    percent,
                    downloaded as f64 / 1_048_576.0,
                    total as f64 / 1_048_576.0,
                    speed_text
                ),
            );
        }
    }
    out.flush()
        .map_err(|e| format!("Lỗi ghi đệm file {}: {}", dest.display(), e))?;
    if let Some(exp) = expected_len {
        if exp > 0 && downloaded != exp {
            return Err(format!(
                "Tải {} bị đứt giữa chừng ({} / {} bytes).",
                label, downloaded, exp
            ));
        }
    }
    if downloaded == 0 {
        return Err(format!("Tệp tải về {} bị rỗng (0 bytes).", label));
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

        // 3. Corrupted runtime log detection + safe VM-init/in-use protection
        assert_eq!(detect_corrupted_runtime_log("java.lang.ClassFormatError: Incompatible magic value 0"), Some("Incompatible magic value"));
        assert_eq!(detect_corrupted_runtime_log("Error: modules size has changed"), Some("modules size has changed"));
        assert!(
            detect_corrupted_runtime_log("Error occurred during initialization of VM").is_none(),
            "Must NEVER mark VM initialization error alone as corrupted Java"
        );
        assert!(detect_corrupted_runtime_log("Unrecognized VM option 'AlwaysActAsServerClassMachine'").is_none());
        assert!(detect_corrupted_runtime_log("Could not reserve enough space for 8388608KB object heap").is_none());
        assert!(detect_corrupted_runtime_log("Sound engine started").is_none());

        // Process-in-use guard: current test runner's own parent dir MUST report in-use and block deletion
        if let Ok(cur_exe) = std::env::current_exe() {
            if let Some(cur_dir) = cur_exe.parent() {
                assert!(is_java_runtime_in_use(cur_dir), "Directory holding a running exe must be detected as in-use");
            }
        }

        assert!(cleanup_corrupted_java_runtime(&runtimes, 21).unwrap());
        assert!(!runtimes.join("java-21").exists());
        assert!(find_installed_java(&runtimes, 21).is_none());

        // 4. Stub non-executable file MUST fail verify_java_executable & custom_java_path check
        let fake_exe = base.join("broken_java.exe");
        fs::write(&fake_exe, b"not_a_real_binary").unwrap();
        assert!(verify_java_executable(&fake_exe).is_err());
        let client = crate::mojang::build_http_client(5).unwrap();
        let st = Arc::new(Mutex::new(String::new()));
        let custom_err = ensure_java_runtime(&client, &runtimes, 25, &fake_exe.to_string_lossy(), &st).unwrap_err();
        assert!(custom_err.contains("Java tùy chỉnh"), "Unexpected error: {}", custom_err);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_cross_process_lock_stale_recovery_and_live_contention() {
        let base = std::env::temp_dir().join(format!("vn_java_xproc_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let runtimes = base.join("runtimes");
        fs::create_dir_all(&runtimes).unwrap();

        // 1. Stale dead-PID lockfile must be recovered automatically
        let stale_lock = runtimes.join(".java-25.lock");
        fs::write(&stale_lock, "pid=99999999\ncreated_ms=1\n").unwrap();
        let acquired = acquire_cross_process_lock_with_timeout(&runtimes, 25, Duration::from_secs(2))
            .expect("Stale dead-PID lock must be recovered");
        drop(acquired);
        assert!(!stale_lock.exists(), "Drop must release cross-process lock file");

        // 2. Active OS child holding lock must block competing process until timeout / release
        let mut child = std::process::Command::new(if cfg!(windows) { "cmd" } else { "sh" })
            .args(if cfg!(windows) { &["/c", "ping -n 3 127.0.0.1 >nul"][..] } else { &["-c", "sleep 2"][..] })
            .spawn()
            .expect("spawn helper child");
        fs::write(&stale_lock, format!("pid={}\ncreated_ms=9999999999999\n", child.id())).unwrap();
        let err = acquire_cross_process_lock_with_timeout(&runtimes, 25, Duration::from_millis(400))
            .err()
            .expect("Live child PID lock must prevent concurrent overwrite");
        assert!(err.contains(&child.id().to_string()), "Error must name holding PID: {}", err);

        let _ = child.kill();
        let _ = child.wait();
        // Once child exits, stale recovery must let us acquire immediately!
        let acquired_after = acquire_cross_process_lock_with_timeout(&runtimes, 25, Duration::from_secs(2))
            .expect("Once child exits, lock must become acquirable");
        drop(acquired_after);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_java25_sha256_parsing_verification_and_microsoft_candidate() {
        let ms_line = "0C5F4CBD780990D48727D7B65A7BE042936548938B286587748F1C71415CF8EE  microsoft-jdk-25.0.5.1-windows-x64.zip\n";
        let parsed = parse_sha256_sum_text(ms_line).unwrap();
        assert_eq!(parsed, "0c5f4cbd780990d48727d7b65a7be042936548938b286587748f1c71415cf8ee");
        assert!(parse_sha256_sum_text("not-a-hash").is_none());

        let base = std::env::temp_dir().join(format!("vn_java_sha_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let f = base.join("sample.zip");
        fs::write(&f, b"hello-java25").unwrap();
        let good_sha = crate::mojang::sha256_bytes_hex(b"hello-java25");
        verify_archive_sha256(&f, &good_sha).unwrap();
        assert!(verify_archive_sha256(&f, &"0".repeat(64)).is_err());

        let cand = windows_x64_java25_primary_candidate(Some(parsed));
        assert!(cand.download_url.contains("microsoft-jdk-25-windows-x64.zip"));
        assert!(cand.vendor_label.contains("JDK-8394484"));

        let tem25_rel = "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"25.0.5.1\"\n";
        let ms25_rel = "IMPLEMENTOR=\"Microsoft\"\nJAVA_VERSION=\"25.0.5.1\"\n";
        let tem21_rel = "IMPLEMENTOR=\"Eclipse Adoptium\"\nJAVA_VERSION=\"21.0.13.1\"\n";
        assert!(is_java25_temurin_jdk8394484_affected_release_text(tem25_rel));
        assert!(!is_java25_temurin_jdk8394484_affected_release_text(ms25_rel));
        assert!(!is_java25_temurin_jdk8394484_affected_release_text(tem21_rel));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_non_ascii_vietnamese_path_short_name_and_runtimes_fallback() {
        let base = std::env::temp_dir().join(format!("vn_đường_dẫn_có_dấu_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let runtimes = base.join("runtimes");
        fs::create_dir_all(&runtimes).unwrap();
        let sample = runtimes.join("sample.txt");
        fs::write(&sample, b"ok").unwrap();

        let effective = resolve_effective_runtimes_dir(&runtimes);
        assert!(
            effective.to_string_lossy().is_ascii(),
            "Effective runtimes dir must be physically ASCII on Windows: {}",
            effective.display()
        );
        if cfg!(windows) {
            let resolved_sample = to_ascii_safe_windows_path(&sample);
            assert!(resolved_sample.exists());
            assert!(resolved_sample.to_string_lossy().is_ascii());
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_azul_summary_selection_and_dead_pid_temp_cleanup() {
        let items = vec![
            AzulPackageSummary {
                package_uuid: "u32".into(),
                name: "zulu8.98.0.201-ca-jre8.0.514-win_i686.zip".into(),
            },
            AzulPackageSummary {
                package_uuid: "u64".into(),
                name: "zulu8.98.0.201-ca-jre8.0.514-win_x64.zip".into(),
            },
        ];
        let picked = pick_azul_win_x64_summary(&items).expect("must pick win_x64 over win_i686");
        assert_eq!(picked.package_uuid, "u64");

        let base = std::env::temp_dir().join(format!("vn_java_tmp_cleanup_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let live_pid = std::process::id();
        let dead_pid = 99_999_999u32;
        let dead_zip = base.join(format!("OpenJDK8U-jre.zip.{}.tmp", dead_pid));
        let dead_dir = base.join(format!("java-8.tmp.{}.123", dead_pid));
        let live_zip = base.join(format!("zulu8.zip.{}.tmp", live_pid));
        let live_dir = base.join(format!("java-8.tmp.{}.456", live_pid));

        fs::write(&dead_zip, b"stale").unwrap();
        fs::create_dir_all(&dead_dir).unwrap();
        fs::write(dead_dir.join("part.txt"), b"stale").unwrap();
        fs::write(&live_zip, b"active").unwrap();
        fs::create_dir_all(&live_dir).unwrap();

        cleanup_stale_java_temp_files(&base, 8);

        assert!(!dead_zip.exists(), "dead-PID archive temp must be removed");
        assert!(!dead_dir.exists(), "dead-PID staging dir must be removed");
        assert!(live_zip.exists(), "live-PID archive temp must be preserved");
        assert!(live_dir.exists(), "live-PID staging dir must be preserved");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore]
    fn live_azul_zulu_java8_download_and_verify() {
        let base = std::env::temp_dir().join(format!("vn_java8_live_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let runtimes = base.join("runtimes");
        fs::create_dir_all(&runtimes).unwrap();
        let client = crate::mojang::build_http_client(300).unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let t0 = std::time::Instant::now();
        let java_exe = ensure_java_runtime(&client, &runtimes, 8, "", &status)
            .expect("Java 8 via Azul Zulu CDN must download, verify SHA-256, and extract cleanly");
        let elapsed = t0.elapsed();
        let (major, banner) = verify_java_executable(&java_exe).unwrap();
        let last_status = status.lock().unwrap().clone();
        println!(
            "Downloaded & verified Java {} in {:.2}s | exe={} | banner={} | last_status={}",
            major,
            elapsed.as_secs_f64(),
            java_exe.display(),
            banner,
            last_status
        );
        assert_eq!(major, 8);
        let _ = fs::remove_dir_all(&base);
    }
}
