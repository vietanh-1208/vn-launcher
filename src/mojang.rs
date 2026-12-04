use rayon::prelude::*;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;
use std::time::Duration;

const VERSION_MANIFEST_URLS: &[&str] = &[
    "https://piston-meta.mojang.com/mc/game/version_manifest_v2.json",
    "https://launchermeta.mojang.com/mc/game/version_manifest_v2.json",
    "https://bmclapi2.bangbang93.com/mc/game/version_manifest_v2.json",
];

/// Builds an HTTP client bound to IPv4 (`0.0.0.0`) so it never hangs or fails on broken ISP IPv6 (`AAAA`) routes.
pub fn build_http_client(timeout_secs: u64) -> Result<Client, String> {
    let mut builder = Client::builder()
        .connect_timeout(Duration::from_secs(10))
        .timeout(Duration::from_secs(timeout_secs))
        .pool_max_idle_per_host(32)
        .pool_idle_timeout(Duration::from_secs(60))
        .tcp_nodelay(true)
        .tcp_keepalive(Duration::from_secs(30))
        .user_agent(crate::updater::app_user_agent());
    #[cfg(windows)]
    {
        builder = builder.local_address(Some(IpAddr::V4(Ipv4Addr::UNSPECIFIED)));
    }
    builder
        .build()
        .map_err(|e| format!("Không khởi tạo được kết nối mạng: {}", e))
}

/// Converts an official Mojang/Fabric download URL to a high-speed fallback mirror URL when primary CDN fails.
pub fn mirror_mojang_url(url: &str) -> Option<String> {
    let pairs = [
        ("https://piston-meta.mojang.com", "https://bmclapi2.bangbang93.com"),
        ("https://launchermeta.mojang.com", "https://bmclapi2.bangbang93.com"),
        ("https://piston-data.mojang.com", "https://bmclapi2.bangbang93.com"),
        ("https://launcher.mojang.com", "https://bmclapi2.bangbang93.com"),
        ("https://libraries.minecraft.net", "https://bmclapi2.bangbang93.com/maven"),
        ("https://resources.download.minecraft.net", "https://bmclapi2.bangbang93.com/assets"),
        ("https://meta.fabricmc.net", "https://bmclapi2.bangbang93.com/fabric-meta"),
        ("https://maven.fabricmc.net", "https://bmclapi2.bangbang93.com/maven"),
    ];
    for (from, to) in pairs {
        if let Some(rest) = url.strip_prefix(from) {
            return Some(format!("{}{}", to, rest));
        }
    }
    None
}

/// Ordered candidate URLs for resilient artifact download (primary Mojang/upstream, BMCLAPI mirror,
/// and Maven Central / Forge Maven fallbacks for standard Minecraft libraries).
pub fn download_candidate_urls(url: &str) -> Vec<String> {
    let mut out = vec![url.to_string()];
    if let Some(m) = mirror_mojang_url(url) {
        if !out.contains(&m) {
            out.push(m);
        }
    }
    if let Some(rest) = url.strip_prefix("https://libraries.minecraft.net/") {
        for base in [
            "https://repo1.maven.org/maven2/",
            "https://maven.minecraftforge.net/",
        ] {
            let cand = format!("{}{}", base, rest);
            if !out.contains(&cand) {
                out.push(cand);
            }
        }
    }
    out
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct VersionManifest {
    pub latest: LatestVersions,
    pub versions: Vec<ManifestVersionEntry>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LatestVersions {
    pub release: String,
    pub snapshot: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct ManifestVersionEntry {
    pub id: String,
    #[serde(rename = "type")]
    pub version_type: String,
    pub url: String,
    #[serde(default, rename = "releaseTime")]
    pub release_time: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OptimizeVersionScope {
    /// Official release within [1.21.11 .. 26.3] per Mojang's official version manifest
    InSupportedReleaseRange,
    /// Official release outside [1.21.11 .. 26.3] (e.g. 1.20.1, 1.21.1, 1.21.10, or newer than 26.3)
    OutOfRangeRelease,
    /// Snapshot, pre-release, release candidate, beta, or alpha
    NotOfficialRelease(String),
    /// Version ID is not present in official Mojang metadata
    UnknownVersion,
}

pub const OPTIMIZE_MIN_RELEASE_ID: &str = "1.21.11";
pub const OPTIMIZE_MAX_RELEASE_ID: &str = "26.3";

/// Official Mojang release entries snapshot (copied verbatim from Mojang `version_manifest_v2.json`
/// `release` sequence) used ONLY when `shared/version_manifest_v2.json` has not been cached on disk yet.
const EMBEDDED_OFFICIAL_RELEASES: &[(&str, &str)] = &[
    ("26.3", "2026-09-15T11:23:02+00:00"),
    ("26.2", "2026-06-16T12:03:33+00:00"),
    ("26.1.2", "2026-04-09T10:12:23+00:00"),
    ("26.1.1", "2026-04-01T09:06:36+00:00"),
    ("26.1", "2026-03-24T12:11:04+00:00"),
    ("1.21.11", "2025-12-09T12:23:30+00:00"),
    ("1.21.10", "2025-10-07T09:17:23+00:00"),
    ("1.21.9", "2025-09-30T11:58:43+00:00"),
    ("1.21.8", "2025-07-17T12:00:00+00:00"),
    ("1.21.5", "2025-03-25T12:00:00+00:00"),
    ("1.21.4", "2024-12-03T10:12:57+00:00"),
    ("1.21.3", "2024-10-23T13:19:43+00:00"),
    ("1.21.2", "2024-10-22T11:46:58+00:00"),
    ("1.21.1", "2024-08-08T12:24:45+00:00"),
    ("1.21", "2024-06-13T08:32:38+00:00"),
    ("1.20.6", "2024-04-29T12:00:00+00:00"),
    ("1.20.4", "2023-12-07T12:56:20+00:00"),
    ("1.20.2", "2023-09-21T09:30:00+00:00"),
    ("1.20.1", "2023-06-12T13:25:51+00:00"),
    ("1.19.4", "2023-03-14T12:00:00+00:00"),
    ("1.19.2", "2022-08-05T11:57:05+00:00"),
    ("1.18.2", "2022-02-28T10:48:16+00:00"),
    ("1.17.1", "2021-07-06T12:00:00+00:00"),
    ("1.16.5", "2021-01-15T16:05:32+00:00"),
    ("1.12.2", "2017-09-18T08:39:46+00:00"),
    ("1.8.9", "2015-12-03T09:24:39+00:00"),
];

pub fn save_cached_version_manifest(shared_dir: &Path, manifest: &VersionManifest) {
    let _ = fs::create_dir_all(shared_dir);
    if let Ok(raw) = serde_json::to_string(manifest) {
        let _ = fs::write(shared_dir.join("version_manifest_v2.json"), raw);
    }
}

pub fn load_cached_version_manifest(shared_dir: &Path) -> Option<VersionManifest> {
    let raw = fs::read_to_string(shared_dir.join("version_manifest_v2.json")).ok()?;
    serde_json::from_str(&raw).ok()
}

/// Evaluates whether `mc_version` is an official Mojang `release` within `[1.21.11 .. 26.3]`
/// using official manifest entries `(id, version_type)` ordered newest-to-oldest (NO version-name string comparison!).
pub fn check_optimize_version_scope_entries<'a, I>(entries: I, mc_version: &str) -> OptimizeVersionScope
where
    I: IntoIterator<Item = (&'a str, &'a str)>,
{
    let all: Vec<(&str, &str)> = entries.into_iter().collect();
    let Some(&(_, vtype)) = all.iter().find(|&&(id, _)| id == mc_version) else {
        return OptimizeVersionScope::UnknownVersion;
    };
    if vtype != "release" {
        return OptimizeVersionScope::NotOfficialRelease(vtype.to_string());
    }
    let releases: Vec<&str> = all
        .iter()
        .filter(|&&(_, t)| t == "release")
        .map(|&(id, _)| id)
        .collect();
    let Some(max_idx) = releases.iter().position(|&id| id == OPTIMIZE_MAX_RELEASE_ID) else {
        return OptimizeVersionScope::UnknownVersion;
    };
    let Some(min_idx) = releases.iter().position(|&id| id == OPTIMIZE_MIN_RELEASE_ID) else {
        return OptimizeVersionScope::UnknownVersion;
    };
    let (hi, lo) = if max_idx <= min_idx {
        (max_idx, min_idx)
    } else {
        (min_idx, max_idx)
    };
    match releases.iter().position(|&id| id == mc_version) {
        Some(idx) if idx >= hi && idx <= lo => OptimizeVersionScope::InSupportedReleaseRange,
        Some(_) => OptimizeVersionScope::OutOfRangeRelease,
        None => OptimizeVersionScope::UnknownVersion,
    }
}

/// Resolves official version scope from cached `shared/version_manifest_v2.json` (or embedded official Mojang snapshot).
pub fn resolve_optimize_version_scope(
    shared_dir: &Path,
    live_versions: Option<&[(String, String)]>,
    mc_version: &str,
) -> OptimizeVersionScope {
    if let Some(live) = live_versions {
        let has_bounds = live.iter().any(|(id, t)| t == "release" && id == OPTIMIZE_MIN_RELEASE_ID)
            && live.iter().any(|(id, t)| t == "release" && id == OPTIMIZE_MAX_RELEASE_ID);
        if has_bounds {
            return check_optimize_version_scope_entries(
                live.iter().map(|(id, t)| (id.as_str(), t.as_str())),
                mc_version,
            );
        }
    }
    if let Some(cached) = load_cached_version_manifest(shared_dir) {
        let has_bounds = cached.versions.iter().any(|v| v.version_type == "release" && v.id == OPTIMIZE_MIN_RELEASE_ID)
            && cached.versions.iter().any(|v| v.version_type == "release" && v.id == OPTIMIZE_MAX_RELEASE_ID);
        if has_bounds {
            return check_optimize_version_scope_entries(
                cached.versions.iter().map(|v| (v.id.as_str(), v.version_type.as_str())),
                mc_version,
            );
        }
    }
    // Check embedded official Mojang release table; non-present snapshot-like IDs are flagged accurately
    if mc_version.contains("-pre") || mc_version.contains("-rc") || mc_version.contains("w") {
        return OptimizeVersionScope::NotOfficialRelease("snapshot".to_string());
    }
    check_optimize_version_scope_entries(
        EMBEDDED_OFFICIAL_RELEASES.iter().map(|&(id, _)| (id, "release")),
        mc_version,
    )
}

#[cfg(test)]
mod scope_tests {
    use super::*;

    #[test]
    fn test_official_optimize_version_scope_1_21_11_to_26_3() {
        let entries = [
            ("26.4", "release"),
            ("26.3-rc1", "snapshot"),
            ("26.3", "release"),
            ("26.2", "release"),
            ("26.1.2", "release"),
            ("26.1.1", "release"),
            ("26.1", "release"),
            ("26w10a", "snapshot"),
            ("1.21.11", "release"),
            ("1.21.10", "release"),
            ("1.21.1", "release"),
            ("1.20.1", "release"),
        ];
        for ok_ver in ["1.21.11", "26.1", "26.1.1", "26.1.2", "26.2", "26.3"] {
            assert_eq!(
                check_optimize_version_scope_entries(entries.iter().copied(), ok_ver),
                OptimizeVersionScope::InSupportedReleaseRange,
                "Expected {} in supported range",
                ok_ver
            );
        }
        for out_ver in ["26.4", "1.21.10", "1.21.1", "1.20.1"] {
            assert_eq!(
                check_optimize_version_scope_entries(entries.iter().copied(), out_ver),
                OptimizeVersionScope::OutOfRangeRelease,
                "Expected {} out of range",
                out_ver
            );
        }
        for snap in ["26.3-rc1", "26w10a"] {
            assert!(
                matches!(
                    check_optimize_version_scope_entries(entries.iter().copied(), snap),
                    OptimizeVersionScope::NotOfficialRelease(_)
                ),
                "Expected {} rejected as non-release",
                snap
            );
        }
        assert_eq!(
            check_optimize_version_scope_entries(entries.iter().copied(), "99.99"),
            OptimizeVersionScope::UnknownVersion
        );
    }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct VersionInfo {
    pub id: String,
    #[serde(default, rename = "type")]
    pub version_type: Option<String>,
    #[serde(default, rename = "minecraftArguments")]
    pub minecraft_arguments: Option<String>,
    #[serde(rename = "mainClass")]
    pub main_class: String,
    #[serde(rename = "assetIndex")]
    pub asset_index: AssetIndexRef,
    pub assets: Option<String>,
    pub downloads: VersionDownloads,
    pub libraries: Vec<Library>,
    #[serde(rename = "javaVersion")]
    pub java_version: Option<JavaVersionInfo>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct JavaVersionInfo {
    #[serde(rename = "majorVersion")]
    pub major_version: u32,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AssetIndexRef {
    pub id: String,
    pub sha1: String,
    pub size: u64,
    pub url: String,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct VersionDownloads {
    pub client: DownloadArtifact,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct DownloadArtifact {
    pub sha1: Option<String>,
    pub size: Option<u64>,
    pub url: String,
    pub path: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct Library {
    pub name: String,
    pub downloads: Option<LibraryDownloads>,
    pub url: Option<String>,
    pub rules: Option<Vec<OsRule>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct LibraryDownloads {
    pub artifact: Option<DownloadArtifact>,
    pub classifiers: Option<HashMap<String, DownloadArtifact>>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OsRule {
    pub action: String,
    pub os: Option<OsConstraint>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct OsConstraint {
    pub name: Option<String>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AssetIndexFile {
    pub objects: HashMap<String, AssetObject>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct AssetObject {
    pub hash: String,
    pub size: u64,
}

pub struct PreparedVanilla {
    pub version_info: VersionInfo,
    pub client_jar: PathBuf,
    pub classpath_jars: Vec<(String, PathBuf)>,
    pub natives_dir: PathBuf,
    pub assets_dir: PathBuf,
    pub asset_index_id: String,
}

pub fn fetch_version_manifest(client: &Client) -> Result<VersionManifest, String> {
    let mut last_err = String::new();
    for url in VERSION_MANIFEST_URLS {
        for attempt in 1..=2 {
            match client
                .get(*url)
                .header("User-Agent", crate::updater::app_user_agent())
                .timeout(Duration::from_secs(15))
                .send()
            {
                Ok(resp) if resp.status().is_success() => {
                    match resp.json::<VersionManifest>() {
                        Ok(m) if !m.versions.is_empty() => return Ok(m),
                        Ok(_) => last_err = "Danh sách phiên bản trả về trống".to_string(),
                        Err(e) => last_err = format!("Lỗi đọc JSON danh sách phiên bản Mojang: {}", e),
                    }
                }
                Ok(resp) => {
                    last_err = format!("HTTP {} từ {}", resp.status(), url);
                }
                Err(e) => {
                    last_err = format!("Lỗi tải danh sách phiên bản từ Mojang: {}", e);
                }
            }
            if attempt == 1 {
                thread::sleep(Duration::from_millis(250));
            }
        }
    }
    Err(last_err)
}

pub fn fetch_text_with_fallback(client: &Client, url: &str) -> Result<String, String> {
    let mut candidates = vec![url.to_string()];
    if let Some(mirror) = mirror_mojang_url(url) {
        candidates.push(mirror);
    }
    let mut last_err = String::new();
    for candidate in &candidates {
        for attempt in 1..=2 {
            match client
                .get(candidate)
                .header("User-Agent", crate::updater::app_user_agent())
                .timeout(Duration::from_secs(20))
                .send()
            {
                Ok(resp) if resp.status().is_success() => {
                    match resp.text() {
                        Ok(txt) if !txt.trim().is_empty() => return Ok(txt),
                        Ok(_) => last_err = format!("Dữ liệu rỗng từ {}", candidate),
                        Err(e) => last_err = e.to_string(),
                    }
                }
                Ok(resp) => last_err = format!("HTTP {} từ {}", resp.status(), candidate),
                Err(e) => last_err = e.to_string(),
            }
            if attempt == 1 {
                thread::sleep(Duration::from_millis(250));
            }
        }
    }
    Err(last_err)
}

pub fn current_mojang_os() -> &'static str {
    if cfg!(target_os = "windows") {
        "windows"
    } else if cfg!(target_os = "macos") {
        "osx"
    } else {
        "linux"
    }
}

/// Evaluates Mojang OS rules for the current OS (Windows, Linux, macOS)
pub fn is_library_allowed_on_current_os(rules: &Option<Vec<OsRule>>) -> bool {
    let Some(rule_list) = rules else {
        return true;
    };
    if rule_list.is_empty() {
        return true;
    }
    let cur = current_mojang_os();
    let mut allowed = false;
    for rule in rule_list {
        let matches_os = match &rule.os {
            None => true,
            Some(os) => match &os.name {
                None => true,
                Some(name) => name == cur,
            },
        };
        if matches_os {
            allowed = rule.action == "allow";
        }
    }
    allowed
}

fn classify_native_for_current_os(lib_name: &str) -> (bool, bool) {
    if !lib_name.contains(":natives-") {
        return (true, false);
    }
    if cfg!(target_os = "windows") {
        let ok = lib_name.ends_with(":natives-windows");
        (ok, ok)
    } else if cfg!(target_os = "macos") {
        let is_mac = lib_name.contains(":natives-macos") || lib_name.contains(":natives-osx");
        let is_arm = lib_name.ends_with("-arm64");
        let ok = is_mac && (cfg!(target_arch = "aarch64") || !is_arm);
        (ok, ok)
    } else {
        let is_linux = lib_name.contains(":natives-linux");
        let is_arm = lib_name.ends_with("-arm64");
        let ok = is_linux && (cfg!(target_arch = "aarch64") == is_arm || !is_arm);
        (ok, ok)
    }
}

/// Converts Maven coordinates `group:artifact:version[:classifier]` to a relative path
pub fn maven_coord_to_path(coord: &str) -> Option<String> {
    let parts: Vec<&str> = coord.split(':').collect();
    if parts.len() < 3 {
        return None;
    }
    let group_path = parts[0].replace('.', "/");
    let artifact = parts[1];
    let version = parts[2];
    if parts.len() >= 4 {
        let classifier = parts[3];
        Some(format!(
            "{}/{}/{}/{}-{}-{}.jar",
            group_path, artifact, version, artifact, version, classifier
        ))
    } else {
        Some(format!(
            "{}/{}/{}/{}-{}.jar",
            group_path, artifact, version, artifact, version
        ))
    }
}

/// Downloads and verifies Minecraft Vanilla client, libraries, natives, and assets using parallel threads.
pub fn ensure_vanilla_version(
    client: &Client,
    shared_dir: &Path,
    mc_version: &str,
    status_log: &Arc<Mutex<String>>,
) -> Result<PreparedVanilla, String> {
    let versions_dir = shared_dir.join("versions").join(mc_version);
    let libraries_dir = shared_dir.join("libraries");
    let assets_dir = shared_dir.join("assets");
    let natives_dir = versions_dir.join("natives");

    fs::create_dir_all(&versions_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&libraries_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&assets_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&natives_dir).map_err(|e| e.to_string())?;

    let version_json_path = versions_dir.join(format!("{}.json", mc_version));
    let version_info: VersionInfo = if version_json_path.exists() {
        let raw = fs::read_to_string(&version_json_path).map_err(|e| e.to_string())?;
        serde_json::from_str(&raw).map_err(|e| format!("Lỗi đọc {}.json: {}", mc_version, e))?
    } else {
        set_status(
            status_log,
            &format!("🌐 Đang lấy thông tin phiên bản Minecraft {}...", mc_version),
        );
        let manifest_cache = shared_dir.join("version_manifest_v2.json");
        let manifest = match fetch_version_manifest(client) {
            Ok(m) => {
                if let Ok(json_str) = serde_json::to_string(&m) {
                    let _ = fs::write(&manifest_cache, json_str);
                }
                m
            }
            Err(e) => {
                if let Ok(cached_raw) = fs::read_to_string(&manifest_cache) {
                    serde_json::from_str::<VersionManifest>(&cached_raw).map_err(|_| e)?
                } else {
                    return Err(e);
                }
            }
        };
        let entry = manifest
            .versions
            .iter()
            .find(|v| v.id == mc_version)
            .ok_or_else(|| format!("Không tìm thấy phiên bản Minecraft '{}'", mc_version))?;

        let raw = fetch_text_with_fallback(client, &entry.url)?;

        fs::write(&version_json_path, &raw).map_err(|e| e.to_string())?;
        serde_json::from_str(&raw).map_err(|e| format!("Lỗi phân tích {}.json: {}", mc_version, e))?
    };

    // 1. Download Client JAR
    let client_jar = versions_dir.join(format!("{}.jar", mc_version));
    if !verify_file_sha1(&client_jar, version_info.downloads.client.sha1.as_deref()) {
        set_status(
            status_log,
            &format!("⬇️ Đang tải Minecraft Client {}.jar...", mc_version),
        );
        download_file_verified(
            client,
            &version_info.downloads.client.url,
            &client_jar,
            version_info.downloads.client.sha1.as_deref(),
        )?;
    }

    // 2. Collect Libraries & Natives for Windows
    #[derive(Clone)]
    struct DownloadTask {
        url: String,
        dest: PathBuf,
        sha1: Option<String>,
        is_native_zip: bool,
    }

    let mut tasks = Vec::new();
    let mut classpath_jars = Vec::new();

    for lib in &version_info.libraries {
        if !is_library_allowed_on_current_os(&lib.rules) {
            continue;
        }
        let (native_allowed, is_native) = classify_native_for_current_os(&lib.name);
        if !native_allowed {
            continue;
        }
        let ga = crate::fabric::extract_group_artifact(&lib.name);

        if let Some(downloads) = &lib.downloads {
            if let Some(artifact) = &downloads.artifact {
                let rel_path = artifact
                    .path
                    .clone()
                    .or_else(|| maven_coord_to_path(&lib.name))
                    .unwrap_or_else(|| format!("unknown/{}.jar", lib.name.replace(':', "_")));
                let dest = libraries_dir.join(&rel_path);
                classpath_jars.push((ga.clone(), dest.clone()));
                if !verify_file_sha1(&dest, artifact.sha1.as_deref()) {
                    tasks.push(DownloadTask {
                        url: artifact.url.clone(),
                        dest,
                        sha1: artifact.sha1.clone(),
                        is_native_zip: is_native,
                    });
                } else if is_native {
                    let _ = extract_native_jar(&dest, &natives_dir);
                }
            }
            if let Some(classifiers) = &downloads.classifiers {
                let native_opt = if cfg!(target_os = "windows") {
                    classifiers.get("natives-windows")
                } else if cfg!(target_os = "macos") {
                    classifiers
                        .get("natives-macos")
                        .or_else(|| classifiers.get("natives-osx"))
                } else {
                    classifiers.get("natives-linux")
                };
                if let Some(native_art) = native_opt {
                    let rel_path = native_art
                        .path
                        .clone()
                        .unwrap_or_else(|| format!("natives/{}.jar", lib.name.replace(':', "_")));
                    let dest = libraries_dir.join(&rel_path);
                    if !verify_file_sha1(&dest, native_art.sha1.as_deref()) {
                        tasks.push(DownloadTask {
                            url: native_art.url.clone(),
                            dest,
                            sha1: native_art.sha1.clone(),
                            is_native_zip: true,
                        });
                    } else {
                        let _ = extract_native_jar(&dest, &natives_dir);
                    }
                }
            }
        } else if let Some(base_url) = &lib.url {
            if let Some(rel_path) = maven_coord_to_path(&lib.name) {
                let dest = libraries_dir.join(&rel_path);
                classpath_jars.push((ga, dest.clone()));
                if !verify_file_sha1(&dest, None) {
                    let full_url = format!("{}{}", base_url.trim_end_matches('/'), format!("/{}", rel_path));
                    tasks.push(DownloadTask {
                        url: full_url,
                        dest,
                        sha1: None,
                        is_native_zip: false,
                    });
                }
            }
        }
    }

    // Deduplicate library download tasks by destination path (Mojang JSONs like 1.13.2/1.14.3 list LWJGL twice),
    // keeping `is_native_zip = true` first so native extraction is never dropped.
    tasks.sort_by(|a, b| a.dest.cmp(&b.dest).then_with(|| b.is_native_zip.cmp(&a.is_native_zip)));
    tasks.dedup_by(|a, b| a.dest == b.dest);

    let pool_threads = (std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4) * 2).clamp(4, 8);
    let io_pool = rayon::ThreadPoolBuilder::new()
        .num_threads(pool_threads)
        .build()
        .ok();

    if !tasks.is_empty() {
        let total_libs = tasks.len();
        let done_libs = AtomicUsize::new(0);
        set_status(
            status_log,
            &format!("📚 Đang tải tốc độ cao {} thư viện Minecraft...", total_libs),
        );

        let run_libs = || -> Vec<String> {
            tasks
                .par_iter()
                .filter_map(|task| {
                    let res = download_file_verified(client, &task.url, &task.dest, task.sha1.as_deref());
                    if res.is_ok() && task.is_native_zip {
                        let _ = extract_native_jar(&task.dest, &natives_dir);
                    }
                    let finished = done_libs.fetch_add(1, Ordering::Relaxed) + 1;
                    if finished % 5 == 0 || finished == total_libs {
                        set_status(
                            status_log,
                            &format!("📚 Đang tải thư viện: {}/{}", finished, total_libs),
                        );
                    }
                    res.err()
                })
                .collect()
        };
        let errors = match &io_pool {
            Some(pool) => pool.install(run_libs),
            None => run_libs(),
        };

        if let Some(first_err) = errors.first() {
            return Err(format!("Lỗi tải thư viện Minecraft: {}", first_err));
        }
    }

    // 3. Download Asset Index & Assets in Parallel
    let indexes_dir = assets_dir.join("indexes");
    let objects_dir = assets_dir.join("objects");
    fs::create_dir_all(&indexes_dir).map_err(|e| e.to_string())?;
    fs::create_dir_all(&objects_dir).map_err(|e| e.to_string())?;

    let asset_index_path = indexes_dir.join(format!("{}.json", version_info.asset_index.id));
    if !verify_file_sha1(&asset_index_path, Some(&version_info.asset_index.sha1)) {
        set_status(
            status_log,
            &format!("🎨 Đang tải chỉ mục tài nguyên ({})...", version_info.asset_index.id),
        );
        download_file_verified(
            client,
            &version_info.asset_index.url,
            &asset_index_path,
            Some(&version_info.asset_index.sha1),
        )?;
    }

    let index_raw = fs::read_to_string(&asset_index_path).map_err(|e| e.to_string())?;
    let asset_index_file: AssetIndexFile =
        serde_json::from_str(&index_raw).map_err(|e| format!("Lỗi đọc asset index: {}", e))?;

    let mut missing_assets: Vec<(String, PathBuf, String)> = Vec::new();
    for obj in asset_index_file.objects.values() {
        let prefix = &obj.hash[0..2];
        let obj_path = objects_dir.join(prefix).join(&obj.hash);
        if !obj_path.exists() {
            let url = format!(
                "https://resources.download.minecraft.net/{}/{}",
                prefix, obj.hash
            );
            missing_assets.push((url, obj_path, obj.hash.clone()));
        }
    }

    // Deduplicate by destination path
    missing_assets.sort_by(|a, b| a.1.cmp(&b.1));
    missing_assets.dedup_by(|a, b| a.1 == b.1);

    if !missing_assets.is_empty() {
        // Pre-create 2-char hex subdirectories once so worker threads skip redundant create_dir_all syscalls
        let mut prefixes: Vec<&str> = missing_assets
            .iter()
            .filter_map(|(_, p, _)| p.parent().and_then(|d| d.file_name()).and_then(|n| n.to_str()))
            .collect();
        prefixes.sort_unstable();
        prefixes.dedup();
        for p in prefixes {
            let _ = fs::create_dir_all(objects_dir.join(p));
        }

        let total_assets = missing_assets.len();
        let done_assets = AtomicUsize::new(0);
        set_status(
            status_log,
            &format!("🎨 Đang tải tốc độ cao {} tài nguyên âm thanh & hình ảnh...", total_assets),
        );

        let run_assets = || -> Vec<String> {
            missing_assets
                .par_iter()
                .filter_map(|(url, dest, hash)| {
                    let res = download_file_verified(client, url, dest, Some(hash.as_str()));
                    let finished = done_assets.fetch_add(1, Ordering::Relaxed) + 1;
                    if finished % 50 == 0 || finished == total_assets {
                        set_status(
                            status_log,
                            &format!("🎨 Đang tải tài nguyên (Assets): {}/{}", finished, total_assets),
                        );
                    }
                    res.err()
                })
                .collect()
        };
        let asset_errors = match &io_pool {
            Some(pool) => pool.install(run_assets),
            None => run_assets(),
        };

        if let Some(first_err) = asset_errors.first() {
            return Err(format!("Lỗi tải tài nguyên Minecraft: {}", first_err));
        }
    }

    Ok(PreparedVanilla {
        asset_index_id: version_info.asset_index.id.clone(),
        version_info,
        client_jar,
        classpath_jars,
        natives_dir,
        assets_dir,
    })
}

pub fn verify_file_sha1(path: &Path, expected_sha1: Option<&str>) -> bool {
    if !path.exists() {
        return false;
    }
    let Some(expected) = expected_sha1 else {
        return path.metadata().map(|m| m.len() > 0).unwrap_or(false);
    };
    let Ok(mut file) = File::open(path) else {
        return false;
    };
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 32768];
    loop {
        let Ok(n) = file.read(&mut buf) else {
            return false;
        };
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    let digest = format!("{:x}", hasher.finalize());
    digest.eq_ignore_ascii_case(expected)
}

fn url_host_label(url: &str) -> &str {
    url.strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .and_then(|s| s.split('/').next())
        .unwrap_or(url)
}

fn dest_download_lock(dest: &Path) -> Arc<Mutex<()>> {
    static DEST_LOCKS: OnceLock<Mutex<HashMap<PathBuf, Arc<Mutex<()>>>>> = OnceLock::new();
    let key = std::path::absolute(dest).unwrap_or_else(|_| dest.to_path_buf());
    let map_mutex = DEST_LOCKS.get_or_init(|| Mutex::new(HashMap::new()));
    let mut map = map_mutex.lock().unwrap_or_else(|p| p.into_inner());
    Arc::clone(map.entry(key).or_insert_with(|| Arc::new(Mutex::new(()))))
}

pub fn download_file_verified(
    client: &Client,
    url: &str,
    dest: &Path,
    expected_sha1: Option<&str>,
) -> Result<(), String> {
    let dest_lock = dest_download_lock(dest);
    let _dest_guard = dest_lock.lock().unwrap_or_else(|p| p.into_inner());
    if expected_sha1.is_some() && verify_file_sha1(dest, expected_sha1) {
        return Ok(());
    }
    if let Some(parent) = dest.parent() {
        if !parent.exists() {
            fs::create_dir_all(parent).map_err(|e| e.to_string())?;
        }
    }

    static PART_SEQ: AtomicUsize = AtomicUsize::new(0);
    let candidates = download_candidate_urls(url);
    let max_attempts = (candidates.len() * 2).clamp(4, 6);
    let mut last_err = "không có phản hồi".to_string();

    for attempt in 0..max_attempts {
        let target_url = &candidates[attempt % candidates.len()];
        let host = url_host_label(target_url);
        let resp_res = client
            .get(target_url)
            .header("User-Agent", crate::updater::app_user_agent())
            .timeout(Duration::from_secs(90))
            .send();

        match resp_res {
            Ok(mut resp) if resp.status().is_success() => {
                let expected_len = resp.content_length();
                let seq = PART_SEQ.fetch_add(1, Ordering::Relaxed);
                let tmp_path = dest.with_extension(format!("{}.{}.part", std::process::id(), seq));
                let file = File::create(&tmp_path).map_err(|e| e.to_string())?;
                let mut writer = std::io::BufWriter::with_capacity(65536, file);
                let mut hasher = Sha1::new();
                let mut buf = [0u8; 65536];
                let mut copy_err: Option<String> = None;
                let mut written: u64 = 0;
                loop {
                    match resp.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if let Err(e) = writer.write_all(&buf[..n]) {
                                copy_err = Some(format!("lỗi ghi đĩa ({}): {}", host, e));
                                break;
                            }
                            written += n as u64;
                            if expected_sha1.is_some() {
                                hasher.update(&buf[..n]);
                            }
                        }
                        Err(e) => {
                            copy_err = Some(format!("đứt luồng tải từ {}: {}", host, e));
                            break;
                        }
                    }
                }
                let flush_res = writer.flush();
                drop(writer);
                if let Some(ce) = copy_err {
                    let _ = fs::remove_file(&tmp_path);
                    last_err = ce;
                } else if let Err(fe) = flush_res {
                    let _ = fs::remove_file(&tmp_path);
                    last_err = format!("lỗi ghi đệm đĩa: {}", fe);
                } else if written == 0 || expected_len.is_some_and(|e| e > 0 && written != e) {
                    let _ = fs::remove_file(&tmp_path);
                    last_err = format!(
                        "tải thiếu dữ liệu ({}/{} bytes) từ {}",
                        written,
                        expected_len.unwrap_or(0),
                        host
                    );
                } else {
                    let hash_ok = match expected_sha1 {
                        Some(exp) => format!("{:x}", hasher.finalize()).eq_ignore_ascii_case(exp),
                        None => true,
                    };
                    if !hash_ok {
                        let _ = fs::remove_file(&tmp_path);
                        last_err = format!("sai mã SHA-1 từ {}", host);
                    } else {
                        if dest.exists() {
                            let _ = fs::remove_file(dest);
                        }
                        if let Err(e) = fs::rename(&tmp_path, dest) {
                            let _ = fs::remove_file(&tmp_path);
                            return Err(format!(
                                "Không ghi được file '{}' (có thể đang được tiến trình khác mở): {}",
                                dest.display(),
                                e
                            ));
                        }
                        return Ok(());
                    }
                }
            }
            Ok(resp) => {
                last_err = format!("HTTP {} từ {}", resp.status(), host);
            }
            Err(e) => {
                last_err = format!("lỗi kết nối ({}): {}", host, e);
            }
        }

        if attempt + 1 < max_attempts {
            let backoff_ms = 250u64 << attempt.min(3);
            thread::sleep(Duration::from_millis(backoff_ms));
        }
    }

    Err(format!(
        "Không thể tải file từ URL: {} (Chi tiết: {})",
        url, last_err
    ))
}

/// Verifies that `dir` is writable and has at least `required_bytes` free disk space.
pub fn ensure_writable_and_space(dir: &Path, required_bytes: u64) -> Result<(), String> {
    if !dir.exists() {
        fs::create_dir_all(dir).map_err(|e| {
            format!(
                "Không thể tạo thư mục '{}': {} (kiểm tra quyền ghi).",
                dir.display(),
                e
            )
        })?;
    }
    let probe = dir.join(format!(".vn_write_probe_{}.tmp", std::process::id()));
    File::create(&probe)
        .and_then(|mut f| f.write_all(b"ok"))
        .map_err(|e| {
            format!(
                "Thư mục '{}' không có quyền ghi: {}",
                dir.display(),
                e
            )
        })?;
    let _ = fs::remove_file(&probe);

    #[cfg(windows)]
    if required_bytes > 0 {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "kernel32")]
        extern "system" {
            fn GetDiskFreeSpaceExW(
                lpDirectoryName: *const u16,
                lpFreeBytesAvailableToCaller: *mut u64,
                lpTotalNumberOfBytes: *mut u64,
                lpTotalNumberOfFreeBytes: *mut u64,
            ) -> i32;
        }
        let mut wide: Vec<u16> = dir.as_os_str().encode_wide().collect();
        wide.push(0);
        let mut free_avail: u64 = 0;
        let ok = unsafe {
            GetDiskFreeSpaceExW(
                wide.as_ptr(),
                &mut free_avail as *mut u64,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            )
        };
        if ok != 0 && free_avail < required_bytes {
            let need_mb = required_bytes / (1024 * 1024);
            let avail_mb = free_avail / (1024 * 1024);
            return Err(format!(
                "Không đủ dung lượng ổ đĩa tại '{}': còn {} MB, cần tối thiểu {} MB.",
                dir.display(),
                avail_mb,
                need_mb
            ));
        }
    }
    Ok(())
}

/// Downloads a file with verified HTTP `Range` resume:
/// - Resumes ONLY when `.resume.part` + `.resume.meta` exist, server replies `206 Partial Content`,
///   `Content-Range` starts at the exact local offset, and `ETag`/`Last-Modified` matches.
/// - Otherwise discards partial data and downloads cleanly from byte 0.
/// - Never treats `.part`/`.tmp` as complete; atomic-renames only after full size + SHA-1 check.
pub fn download_with_verified_range(
    client: &Client,
    url: &str,
    dest: &Path,
    expected_sha1: Option<&str>,
    cancel: Option<&std::sync::atomic::AtomicBool>,
) -> Result<(), String> {
    use std::fs::OpenOptions;
    if let Some(parent) = dest.parent() {
        ensure_writable_and_space(parent, 0)?;
    }

    let part_path = dest.with_extension("resume.part");
    let meta_path = dest.with_extension("resume.meta");
    let mut last_err = "không có phản hồi".to_string();

    for attempt in 0..4 {
        if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
            return Err("Đã huỷ tải xuống theo yêu cầu người dùng.".into());
        }

        let mut resume_offset: u64 = 0;
        let mut saved_validator = String::new();
        if let (Ok(pmeta), Ok(mraw)) = (fs::metadata(&part_path), fs::read_to_string(&meta_path)) {
            let lines: Vec<&str> = mraw.lines().collect();
            if pmeta.len() > 0
                && lines.len() >= 2
                && lines[0] == url
                && !lines[1].trim().is_empty()
            {
                resume_offset = pmeta.len();
                saved_validator = lines[1].trim().to_string();
            }
        }

        let mut req = client
            .get(url)
            .header("User-Agent", crate::updater::app_user_agent())
            .timeout(Duration::from_secs(90));
        if resume_offset > 0 {
            req = req.header("Range", format!("bytes={}-", resume_offset));
        }

        match req.send() {
            Ok(mut resp) => {
                let status = resp.status().as_u16();
                let resp_validator = resp
                    .headers()
                    .get("etag")
                    .or_else(|| resp.headers().get("last-modified"))
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .trim()
                    .to_string();

                let content_range_ok = status == 206
                    && resume_offset > 0
                    && !saved_validator.is_empty()
                    && resp_validator == saved_validator
                    && resp
                        .headers()
                        .get("content-range")
                        .and_then(|v| v.to_str().ok())
                        .is_some_and(|cr| cr.starts_with(&format!("bytes {}-", resume_offset)));

                let append_mode = content_range_ok;
                if !append_mode {
                    let _ = fs::remove_file(&part_path);
                    let _ = fs::remove_file(&meta_path);
                    if status != 200 {
                        last_err = format!("HTTP {}", status);
                        if attempt + 1 < 4 {
                            thread::sleep(Duration::from_millis(200u64 << attempt));
                        }
                        continue;
                    }
                }

                if !resp_validator.is_empty() {
                    let _ = fs::write(&meta_path, format!("{}\n{}\n", url, resp_validator));
                }
                let expected_chunk_len = resp.content_length();
                let file = if append_mode {
                    OpenOptions::new().create(true).append(true).open(&part_path)
                } else {
                    File::create(&part_path)
                }
                .map_err(|e| e.to_string())?;

                let mut writer = std::io::BufWriter::with_capacity(65536, file);
                let mut buf = [0u8; 65536];
                let mut written_this_attempt: u64 = 0;
                let mut stream_err: Option<String> = None;
                loop {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        stream_err = Some("Đã huỷ tải xuống.".into());
                        break;
                    }
                    match resp.read(&mut buf) {
                        Ok(0) => break,
                        Ok(n) => {
                            if let Err(e) = writer.write_all(&buf[..n]) {
                                stream_err = Some(format!("lỗi ghi đĩa: {}", e));
                                break;
                            }
                            written_this_attempt += n as u64;
                        }
                        Err(e) => {
                            stream_err = Some(format!("đứt luồng tải: {}", e));
                            break;
                        }
                    }
                }
                let _ = writer.flush();
                drop(writer);

                if let Some(se) = stream_err {
                    last_err = se;
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        return Err("Đã huỷ tải xuống theo yêu cầu người dùng.".into());
                    }
                } else if expected_chunk_len.is_some_and(|e| e > 0 && written_this_attempt != e) {
                    last_err = format!(
                        "tải thiếu dữ liệu ({}/{} bytes)",
                        written_this_attempt,
                        expected_chunk_len.unwrap_or(0)
                    );
                } else {
                    let hash_ok = match expected_sha1 {
                        Some(exp) => verify_file_sha1(&part_path, Some(exp)),
                        None => fs::metadata(&part_path).map(|m| m.len() > 0).unwrap_or(false),
                    };
                    if !hash_ok {
                        let _ = fs::remove_file(&part_path);
                        let _ = fs::remove_file(&meta_path);
                        last_err = "sai mã kiểm tra SHA-1 hoặc file trống".into();
                    } else {
                        if dest.exists() {
                            let _ = fs::remove_file(dest);
                        }
                        fs::rename(&part_path, dest).map_err(|e| {
                            format!("Không ghi được file '{}': {}", dest.display(), e)
                        })?;
                        let _ = fs::remove_file(&meta_path);
                        return Ok(());
                    }
                }
            }
            Err(e) => {
                last_err = format!("lỗi kết nối: {}", e);
            }
        }

        if attempt + 1 < 4 {
            thread::sleep(Duration::from_millis(200u64 << attempt));
        }
    }

    Err(format!("Không thể tải '{}': {}", url, last_err))
}

fn extract_native_jar(jar_path: &Path, natives_dir: &Path) -> Result<(), String> {
    let file = File::open(jar_path).map_err(|e| e.to_string())?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| e.to_string())?;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        let Some(name) = entry.enclosed_name() else {
            continue;
        };
        let file_name = match name.file_name().and_then(|n| n.to_str()) {
            Some(n) => n.to_string(),
            None => continue,
        };
        let is_native_lib = if cfg!(target_os = "windows") {
            file_name.ends_with(".dll")
        } else if cfg!(target_os = "macos") {
            file_name.ends_with(".dylib") || file_name.ends_with(".jnilib")
        } else {
            file_name.ends_with(".so")
        };
        if is_native_lib {
            let out_path = natives_dir.join(&file_name);
            let need_extract = !out_path.exists()
                || out_path.metadata().map(|m| m.len() == 0).unwrap_or(true);
            if need_extract {
                let mut out = File::create(&out_path).map_err(|e| format!("Không giải nén được native '{}': {}", file_name, e))?;
                std::io::copy(&mut entry, &mut out).map_err(|e| format!("Lỗi ghi native '{}': {}", file_name, e))?;
            }
        }
    }
    Ok(())
}

fn set_status(status_log: &Arc<Mutex<String>>, msg: &str) {
    if let Ok(mut guard) = status_log.lock() {
        *guard = msg.to_string();
    }
}

/// Pure-Rust FIPS 180-4 SHA-256 digest in lowercase hex.
pub fn sha256_bytes_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4, 0xab1c5ed5,
        0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe, 0x9bdc06a7, 0xc19bf174,
        0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f, 0x4a7484aa, 0x5cb0a9dc, 0x76f988da,
        0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7, 0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967,
        0x27b70a85, 0x2e1b2138, 0x4d2c6dfc, 0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85,
        0xa2bfe8a1, 0xa81a664b, 0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070,
        0x19a4c116, 0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7, 0xc67178f2,
    ];
    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab, 0x5be0cd19,
    ];
    let bit_len = (data.len() as u64) * 8;
    let mut msg = Vec::with_capacity(data.len() + 72);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 64) != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(64) {
        let mut w = [0u32; 64];
        for i in 0..16 {
            w[i] = u32::from_be_bytes([chunk[i * 4], chunk[i * 4 + 1], chunk[i * 4 + 2], chunk[i * 4 + 3]]);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(64);
    for word in h {
        out.push_str(&format!("{:08x}", word));
    }
    out
}

/// Pure-Rust FIPS 180-4 SHA-512 digest in lowercase hex.
pub fn sha512_bytes_hex(data: &[u8]) -> String {
    const K: [u64; 80] = [
        0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
        0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
        0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
        0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
        0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
        0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
        0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
        0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
        0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
        0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
        0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
        0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
        0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
        0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
        0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
        0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
        0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
        0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
        0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
        0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
    ];
    let mut h: [u64; 8] = [
        0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
        0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
    ];
    let bit_len = (data.len() as u128) * 8;
    let mut msg = Vec::with_capacity(data.len() + 144);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while (msg.len() % 128) != 112 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.chunks_exact(128) {
        let mut w = [0u64; 80];
        for i in 0..16 {
            w[i] = u64::from_be_bytes([
                chunk[i * 8], chunk[i * 8 + 1], chunk[i * 8 + 2], chunk[i * 8 + 3],
                chunk[i * 8 + 4], chunk[i * 8 + 5], chunk[i * 8 + 6], chunk[i * 8 + 7],
            ]);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }
    let mut out = String::with_capacity(128);
    for word in h {
        out.push_str(&format!("{:016x}", word));
    }
    out
}

#[allow(dead_code)]
pub fn sha512_file_hex(path: &Path) -> Option<String> {
    let bytes = fs::read(path).ok()?;
    Some(sha512_bytes_hex(&bytes))
}

#[cfg(test)]
mod hash_tests {
    use super::*;

    #[test]
    fn test_fips180_4_sha256_and_sha512_abc() {
        assert_eq!(
            sha256_bytes_hex(b"abc"),
            "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
        );
        assert_eq!(
            sha512_bytes_hex(b"abc"),
            "ddaf35a193617abacc417349ae20413112e6fa4e89a97ea20a9eeee64b55d39a2192992a274fc1a836ba3c23a3feebbd454d4423643ce80e2a9ac94fa54ca49f"
        );
    }

    #[test]
    fn test_library_download_candidate_urls_include_bmclapi_maven_central_and_forge() {
        let cands = download_candidate_urls(
            "https://libraries.minecraft.net/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar",
        );
        assert_eq!(
            cands,
            vec![
                "https://libraries.minecraft.net/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar".to_string(),
                "https://bmclapi2.bangbang93.com/maven/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar".to_string(),
                "https://repo1.maven.org/maven2/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar".to_string(),
                "https://maven.minecraftforge.net/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar".to_string(),
            ]
        );
    }

    #[test]
    #[ignore]
    fn live_authlib_injector_and_lz4_java_mirrors() {
        let client = Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(60))
            .build()
            .expect("client");
        let base = std::env::temp_dir().join(format!("vn_launcher_dl_check_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).expect("create temp dir");

        let authlib_res = crate::auth::ensure_authlib_injector(&client, &base);
        match &authlib_res {
            Ok(p) => {
                let bytes = fs::read(p).expect("read authlib-injector.jar");
                assert!(bytes.len() > 100_000 && bytes.starts_with(b"PK\x03\x04"));
            }
            Err(e) => {
                let _ = fs::remove_dir_all(&base);
                panic!("ensure_authlib_injector failed: {}", e);
            }
        }

        let expected_sha1 = Some("f541d7f910fe3d76f38f799c507c48cc81b12ecb");
        for (idx, url) in [
            "https://libraries.minecraft.net/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar",
            "https://bmclapi2.bangbang93.com/maven/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar",
            "https://repo1.maven.org/maven2/at/yawk/lz4/lz4-java/1.10.1/lz4-java-1.10.1.jar",
        ]
        .iter()
        .enumerate()
        {
            let dest = base.join(format!("lz4-java-{}.jar", idx));
            if let Err(e) = download_file_verified(&client, url, &dest, expected_sha1) {
                let _ = fs::remove_dir_all(&base);
                panic!("download_file_verified failed for {}: {}", url, e);
            }
            let meta = fs::metadata(&dest).expect("lz4 stat");
            assert!(meta.len() > 500_000, "unexpected size for {}", url);
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_ensure_writable_and_space_and_verified_range_resume() {
        use std::io::Write as _;
        use std::net::TcpListener;

        let dir = std::env::temp_dir().join(format!("vn_mojang_range_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        ensure_writable_and_space(&dir, 1024).expect("temp dir should be writable and have >1KB free");

        let full_payload = b"VN_LAUNCHER_RANGE_PAYLOAD_0123456789ABCDEF";
        let mut hasher = Sha1::new();
        hasher.update(full_payload);
        let expected_sha1 = format!("{:x}", hasher.finalize());

        // Pre-seed 10 bytes as .resume.part with matching ETag
        let dest = dir.join("artifact.bin");
        let part = dest.with_extension("resume.part");
        let meta = dest.with_extension("resume.meta");
        fs::write(&part, &full_payload[..10]).unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let url = format!("http://127.0.0.1:{}/artifact.bin", port);
        fs::write(&meta, format!("{}\n\"etag-v1\"\n", url)).unwrap();

        let srv = thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 2048];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req_str = String::from_utf8_lossy(&req_buf[..n]);
                assert!(
                    req_str.to_ascii_lowercase().contains("range: bytes=10-"),
                    "Expected Range header, got: {}",
                    req_str
                );
                let rest = &full_payload[10..];
                let hdr = format!(
                    "HTTP/1.1 206 Partial Content\r\nContent-Length: {}\r\nContent-Range: bytes 10-{}/{}\r\nETag: \"etag-v1\"\r\nConnection: close\r\n\r\n",
                    rest.len(),
                    full_payload.len() - 1,
                    full_payload.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(rest);
            }
        });

        let client = build_http_client(5).unwrap();
        download_with_verified_range(&client, &url, &dest, Some(&expected_sha1), None)
            .expect("verified 206 resume should succeed");
        let _ = srv.join();

        assert_eq!(fs::read(&dest).unwrap(), full_payload);
        assert!(!part.exists());
        assert!(!meta.exists());

        let _ = fs::remove_dir_all(&dir);
    }
}
