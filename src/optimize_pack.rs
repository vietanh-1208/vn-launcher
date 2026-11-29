use crate::config::{InstanceConfig, LauncherConfig, ModLoader};
use crate::fabric::resolve_fabric_loader_version;
use crate::java::resolve_instance_java_info;
use crate::modloader::{resolve_forge_version, resolve_neoforge_version};
use crate::modrinth::{
    fetch_version_by_id, fetch_versions, order_versions_by_stability, parse_java_major_constraint,
    satisfies_all_constraints, ProjectVersion,
};
use crate::mojang::download_file_verified;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const CF_INVENTORY_HUD_API: &str = "https://api.cfwidget.com/357540";
const MANIFEST_FILE: &str = ".vn_optimize_manifest.json";

#[derive(Debug, Clone)]
pub struct InstanceOptimizeContext {
    pub instance_id: String,
    pub mc_version: String,
    pub loader: ModLoader,
    pub loader_slug: String,
    pub loader_version: String,
    pub java_major: u32,
    pub java_source: String,
}

#[derive(Debug, Clone, Default)]
pub struct JarMetadata {
    pub mod_id: String,
    pub version: String,
    pub loader_kind: Option<String>,
    pub provides: Vec<String>,
    pub depends: HashMap<String, Vec<String>>,
    pub breaks: HashMap<String, Vec<String>>,
    pub conflicts: HashMap<String, Vec<String>>,
    pub req_java: Option<u32>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OptimizeManifest {
    pub mc_version: String,
    pub loader: String,
    pub managed_files: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct InstalledOptimizeMod {
    pub slug: String,
    pub mod_id: String,
    pub display_name: String,
    pub version: String,
    pub filename: String,
    pub channel: String,
    pub note: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SkippedOptimizeMod {
    pub slug: String,
    pub display_name: String,
    pub reason: String,
}

#[derive(Debug, Clone)]
pub struct ExternalConflict {
    pub filename: String,
    pub mod_id: Option<String>,
    pub reason: String,
    pub suggestion: String,
}

#[derive(Debug, Clone)]
pub struct OptimizeReport {
    pub instance_id: String,
    pub context: InstanceOptimizeContext,
    pub installed: Vec<InstalledOptimizeMod>,
    pub skipped: Vec<SkippedOptimizeMod>,
    pub conflicts: Vec<ExternalConflict>,
    pub verified: bool,
    pub summary_message: String,
}

#[derive(Debug, Clone)]
pub enum OptimizeOutcome {
    Completed(OptimizeReport),
    ExternalConflict(OptimizeReport),
    Failed(String),
}

#[derive(Debug, Clone)]
struct StagedCandidate {
    slug: String,
    display_name: String,
    channel: String,
    version_number: String,
    filename: String,
    staged_path: PathBuf,
    meta: JarMetadata,
    required_project_deps: Vec<(String, Option<String>)>,
}

fn set_status(status: &Arc<Mutex<String>>, msg: &str) {
    if let Ok(mut g) = status.lock() {
        *g = msg.to_string();
    }
}

fn now_millis() -> u128 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0)
}

fn clean_display_name(label: &str) -> String {
    label
        .split_once(" – ")
        .map(|(a, _)| a.trim().to_string())
        .unwrap_or_else(|| label.to_string())
}

/// Resolves exact MC version, loader + loader_version, and actual Java major for the selected instance.
pub fn detect_instance_context(
    client: Option<&Client>,
    config: &LauncherConfig,
    inst: &InstanceConfig,
    status: &Arc<Mutex<String>>,
) -> Result<InstanceOptimizeContext, String> {
    let shared_dir = config.shared_dir();
    let runtimes_dir = config.runtimes_dir();
    let (java_major, java_source) = resolve_instance_java_info(
        &runtimes_dir,
        &shared_dir,
        &inst.mc_version,
        &inst.java_path,
        &config.custom_java_path,
    );

    let loader_version = match inst.loader {
        ModLoader::Vanilla => "vanilla".to_string(),
        ModLoader::Fabric => {
            if let Some(ref v) = inst.loader_version {
                if !v.trim().is_empty() {
                    v.trim().to_string()
                } else if let Some(c) = client {
                    resolve_fabric_loader_version(c, &shared_dir, &inst.mc_version, None, status)?
                } else {
                    "unknown".to_string()
                }
            } else if let Some(c) = client {
                resolve_fabric_loader_version(c, &shared_dir, &inst.mc_version, None, status)?
            } else {
                "unknown".to_string()
            }
        }
        ModLoader::NeoForge => {
            if let Some(ref v) = inst.loader_version {
                if !v.trim().is_empty() {
                    v.trim().to_string()
                } else if let Some(c) = client {
                    resolve_neoforge_version(c, &inst.mc_version)?
                } else {
                    "unknown".to_string()
                }
            } else if let Some(c) = client {
                resolve_neoforge_version(c, &inst.mc_version)?
            } else {
                "unknown".to_string()
            }
        }
        ModLoader::Forge => {
            if let Some(ref v) = inst.loader_version {
                if !v.trim().is_empty() {
                    v.trim().to_string()
                } else if let Some(c) = client {
                    resolve_forge_version(c, &inst.mc_version)?
                } else {
                    "unknown".to_string()
                }
            } else if let Some(c) = client {
                resolve_forge_version(c, &inst.mc_version)?
            } else {
                "unknown".to_string()
            }
        }
    };

    Ok(InstanceOptimizeContext {
        instance_id: inst.id.clone(),
        mc_version: inst.mc_version.clone(),
        loader: inst.loader,
        loader_slug: inst.loader.modrinth_slug().to_string(),
        loader_version,
        java_major,
        java_source,
    })
}

fn push_json_constraints(val: &serde_json::Value, out: &mut HashMap<String, Vec<String>>) {
    let Some(obj) = val.as_object() else { return };
    for (k, v) in obj {
        let mut list = Vec::new();
        if let Some(s) = v.as_str() {
            list.push(s.to_string());
        } else if let Some(arr) = v.as_array() {
            for item in arr {
                if let Some(s) = item.as_str() {
                    list.push(s.to_string());
                }
            }
        }
        if !list.is_empty() {
            out.entry(k.to_lowercase()).or_default().extend(list);
        }
    }
}

/// Converts Maven version ranges like `[21,)` or `[1.21.1,1.21.2)` into Fabric-style range tokens.
pub fn maven_range_to_constraints(raw: &str) -> Vec<String> {
    let s = raw.trim();
    if s.is_empty() || s == "*" {
        return Vec::new();
    }
    if !(s.starts_with('[') || s.starts_with('(')) {
        return vec![s.to_string()];
    }
    let left_inc = s.starts_with('[');
    let right_inc = s.ends_with(']');
    let inner = &s[1..s.len().saturating_sub(1)];
    if !inner.contains(',') {
        let exact = inner.trim();
        return if exact.is_empty() { vec![] } else { vec![exact.to_string()] };
    }
    let mut parts = inner.splitn(2, ',');
    let lo = parts.next().unwrap_or("").trim();
    let hi = parts.next().unwrap_or("").trim();
    let mut tokens = Vec::new();
    if !lo.is_empty() {
        tokens.push(format!("{}{}", if left_inc { ">=" } else { ">" }, lo));
    }
    if !hi.is_empty() {
        tokens.push(format!("{}{}", if right_inc { "<=" } else { "<" }, hi));
    }
    if tokens.is_empty() {
        Vec::new()
    } else {
        vec![tokens.join(" ")]
    }
}

fn strip_toml_val(raw: &str) -> String {
    let no_comment = raw.split('#').next().unwrap_or("").trim();
    no_comment.trim_matches(['"', '\'']).trim().to_string()
}

fn parse_mods_toml_metadata(raw: &str, default_loader: &str) -> Option<JarMetadata> {
    #[derive(Default)]
    struct DepEntry {
        mod_id: String,
        version_range: String,
        dep_type: String,
        mandatory: bool,
    }

    let mut in_first_mod = false;
    let mut seen_first_mod = false;
    let mut in_dep = false;
    let mut mod_id = String::new();
    let mut version = "unknown".to_string();
    let mut deps: Vec<DepEntry> = Vec::new();
    let mut cur_dep = DepEntry::default();

    for raw_line in raw.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if line.starts_with('[') {
            if in_dep && !cur_dep.mod_id.is_empty() {
                deps.push(std::mem::take(&mut cur_dep));
            }
            in_first_mod = false;
            in_dep = false;
            let header = line.trim_matches(['[', ']', ' ']);
            if header == "mods" && !seen_first_mod {
                in_first_mod = true;
                seen_first_mod = true;
            } else if header.starts_with("dependencies.") {
                in_dep = true;
                cur_dep = DepEntry::default();
            }
            continue;
        }
        let Some((k_raw, v_raw)) = line.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val = strip_toml_val(v_raw);
        if in_first_mod {
            if key == "modId" {
                mod_id = val;
            } else if key == "version" {
                version = val;
            }
        } else if in_dep {
            match key {
                "modId" => cur_dep.mod_id = val.to_lowercase(),
                "versionRange" => cur_dep.version_range = val,
                "type" => cur_dep.dep_type = val.to_lowercase(),
                "mandatory" => cur_dep.mandatory = val.eq_ignore_ascii_case("true"),
                _ => {}
            }
        }
    }
    if in_dep && !cur_dep.mod_id.is_empty() {
        deps.push(cur_dep);
    }

    if mod_id.is_empty() {
        return None;
    }

    let mut depends: HashMap<String, Vec<String>> = HashMap::new();
    let mut breaks: HashMap<String, Vec<String>> = HashMap::new();
    let mut req_java: Option<u32> = None;

    for dep in deps {
        let mandatory = dep.mandatory || dep.dep_type == "required";
        let incompatible = dep.dep_type == "incompatible";
        let constraints = maven_range_to_constraints(&dep.version_range);
        if dep.mod_id == "java" && mandatory {
            for c in &constraints {
                for part in c.split(' ') {
                    if let Some(m) = parse_java_major_constraint(part) {
                        req_java = Some(req_java.map_or(m, |cur| cur.max(m)));
                    }
                }
            }
        }
        if incompatible {
            breaks.entry(dep.mod_id).or_default().extend(if constraints.is_empty() {
                vec!["*".to_string()]
            } else {
                constraints
            });
        } else if mandatory {
            depends.entry(dep.mod_id).or_default().extend(if constraints.is_empty() {
                vec!["*".to_string()]
            } else {
                constraints
            });
        }
    }

    Some(JarMetadata {
        mod_id,
        version,
        loader_kind: Some(default_loader.to_string()),
        provides: Vec::new(),
        depends,
        breaks,
        conflicts: HashMap::new(),
        req_java,
    })
}

fn read_manifest_impl_version(archive: &mut zip::ZipArchive<fs::File>) -> Option<String> {
    let mut mf = archive.by_name("META-INF/MANIFEST.MF").ok()?;
    let mut buf = String::new();
    mf.read_to_string(&mut buf).ok()?;
    for line in buf.lines() {
        if let Some(v) = line.strip_prefix("Implementation-Version:") {
            let trimmed = v.trim();
            if !trimmed.is_empty() {
                return Some(trimmed.to_string());
            }
        }
    }
    None
}

/// Reads complete dependency, version, loader, and Java metadata from inside a `.jar`.
pub fn parse_jar_metadata_full(jar_path: &Path) -> Option<JarMetadata> {
    let file = fs::File::open(jar_path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;

    if let Ok(mut entry) = archive.by_name("fabric.mod.json") {
        let mut buf = String::new();
        if entry.read_to_string(&mut buf).is_ok() {
            if let Ok(val) = serde_json::from_str::<serde_json::Value>(&buf) {
                let mod_id = val.get("id").and_then(|v| v.as_str())?.to_string();
                let version = val
                    .get("version")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown")
                    .to_string();
                let provides: Vec<String> = val
                    .get("provides")
                    .and_then(|v| v.as_array())
                    .map(|arr| {
                        arr.iter()
                            .filter_map(|x| x.as_str().map(|s| s.to_lowercase()))
                            .collect()
                    })
                    .unwrap_or_default();

                let mut depends = HashMap::new();
                let mut breaks = HashMap::new();
                let mut conflicts = HashMap::new();
                if let Some(d) = val.get("depends") {
                    push_json_constraints(d, &mut depends);
                }
                if let Some(b) = val.get("breaks") {
                    push_json_constraints(b, &mut breaks);
                }
                if let Some(c) = val.get("conflicts") {
                    push_json_constraints(c, &mut conflicts);
                }

                let req_java = depends.get("java").and_then(|list| {
                    list.iter()
                        .flat_map(|c| c.split(' '))
                        .filter_map(parse_java_major_constraint)
                        .max()
                });

                return Some(JarMetadata {
                    mod_id,
                    version,
                    loader_kind: Some("fabric".to_string()),
                    provides,
                    depends,
                    breaks,
                    conflicts,
                    req_java,
                });
            }
        }
    }

    let neoforge_buf = {
        if let Ok(mut entry) = archive.by_name("META-INF/neoforge.mods.toml") {
            let mut buf = String::new();
            if entry.read_to_string(&mut buf).is_ok() { Some(buf) } else { None }
        } else {
            None
        }
    };
    if let Some(buf) = neoforge_buf {
        if let Some(mut meta) = parse_mods_toml_metadata(&buf, "neoforge") {
            if meta.version.contains("${") || meta.version == "unknown" {
                if let Some(v) = read_manifest_impl_version(&mut archive) {
                    meta.version = v;
                }
            }
            return Some(meta);
        }
    }

    let forge_buf = {
        if let Ok(mut entry) = archive.by_name("META-INF/mods.toml") {
            let mut buf = String::new();
            if entry.read_to_string(&mut buf).is_ok() { Some(buf) } else { None }
        } else {
            None
        }
    };
    if let Some(buf) = forge_buf {
        if let Some(mut meta) = parse_mods_toml_metadata(&buf, "forge") {
            if meta.version.contains("${") || meta.version == "unknown" {
                if let Some(v) = read_manifest_impl_version(&mut archive) {
                    meta.version = v;
                }
            }
            return Some(meta);
        }
    }

    None
}

fn sha1_hex(path: &Path) -> Option<String> {
    let mut f = fs::File::open(path).ok()?;
    let mut hasher = Sha1::new();
    let mut buf = [0u8; 65536];
    loop {
        let n = f.read(&mut buf).ok()?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Some(format!("{:x}", hasher.finalize()))
}

fn metadata_matches_context(meta: &JarMetadata, ctx: &InstanceOptimizeContext) -> Result<(), String> {
    let loader_ok = match ctx.loader {
        ModLoader::Fabric => meta.loader_kind.as_deref() == Some("fabric"),
        ModLoader::NeoForge => matches!(meta.loader_kind.as_deref(), Some("neoforge") | Some("forge")),
        ModLoader::Forge => meta.loader_kind.as_deref() == Some("forge"),
        ModLoader::Vanilla => false,
    };
    if !loader_ok {
        return Err(format!(
            "Metadata JAR ({:?}) không khớp loader {}",
            meta.loader_kind.as_deref().unwrap_or("unknown"),
            ctx.loader.label()
        ));
    }
    if let Some(req_j) = meta.req_java {
        if req_j > ctx.java_major {
            return Err(format!(
                "Yêu cầu Java {}+ (instance đang dùng Java {})",
                req_j, ctx.java_major
            ));
        }
    }
    if let Some(mc_constraints) = meta.depends.get("minecraft") {
        if !satisfies_all_constraints(&ctx.mc_version, mc_constraints, &[]) {
            return Err(format!(
                "Metadata yêu cầu Minecraft {:?}, không khớp {}",
                mc_constraints, ctx.mc_version
            ));
        }
    }
    if ctx.loader == ModLoader::Fabric && ctx.loader_version != "unknown" {
        if let Some(fl_constraints) = meta.depends.get("fabricloader") {
            if !satisfies_all_constraints(&ctx.loader_version, fl_constraints, &[]) {
                return Err(format!(
                    "Yêu cầu Fabric Loader {:?}, hiện tại {}",
                    fl_constraints, ctx.loader_version
                ));
            }
        }
    }
    Ok(())
}

fn is_builtin_or_framework_dep(ctx: &InstanceOptimizeContext, dep_id: &str) -> bool {
    if matches!(dep_id, "java" | "minecraft" | "fabricloader" | "neoforge" | "forge") {
        return true;
    }
    if ctx.loader == ModLoader::Fabric && dep_id == "mixinextras" {
        return true;
    }
    false
}

fn cache_dir_for_context(config: &LauncherConfig, ctx: &InstanceOptimizeContext) -> PathBuf {
    config
        .shared_dir()
        .join("mod_cache")
        .join(&ctx.loader_slug)
        .join(&ctx.mc_version)
}

fn stage_version_file(
    client: &Client,
    slug: &str,
    display_name: &str,
    ver: &ProjectVersion,
    ctx: &InstanceOptimizeContext,
    cache_dir: &Path,
    staging_dir: &Path,
    status: &Arc<Mutex<String>>,
) -> Result<StagedCandidate, String> {
    if !ver.loaders.is_empty() && !ver.loaders.iter().any(|l| l.eq_ignore_ascii_case(&ctx.loader_slug)) {
        return Err(format!("Bản trên Modrinth không gắn tag loader {}", ctx.loader.label()));
    }
    if !ver.game_versions.is_empty() && !ver.game_versions.iter().any(|g| g == &ctx.mc_version) {
        return Err(format!("Bản trên Modrinth không gắn tag MC {}", ctx.mc_version));
    }
    let file = ver
        .files
        .iter()
        .find(|f| f.primary.unwrap_or(false))
        .or_else(|| ver.files.first())
        .ok_or_else(|| format!("'{}' không có file tải về", slug))?;

    let expected_sha1 = file.hashes.as_ref().and_then(|h| h.sha1.as_deref());
    let staged_path = staging_dir.join(&file.filename);
    let cached_path = cache_dir.join(&file.filename);

    if !staged_path.exists() {
        if cached_path.exists() {
            let cache_valid = match expected_sha1 {
                Some(exp) => sha1_hex(&cached_path)
                    .map(|got| got.eq_ignore_ascii_case(exp))
                    .unwrap_or(false),
                None => true,
            };
            if cache_valid {
                let _ = fs::copy(&cached_path, &staged_path);
            } else {
                let _ = fs::remove_file(&cached_path);
            }
        }
        if !staged_path.exists() {
            set_status(status, &format!("⬇ Đang tải vào vùng tạm: {}...", file.filename));
            download_file_verified(client, &file.url, &staged_path, expected_sha1)?;
            let _ = fs::create_dir_all(cache_dir);
            let _ = fs::copy(&staged_path, &cached_path);
        }
    }

    let meta = parse_jar_metadata_full(&staged_path)
        .ok_or_else(|| format!("Không đọc được metadata mod trong {}", file.filename))?;
    metadata_matches_context(&meta, ctx)?;

    let required_project_deps = ver
        .dependencies
        .iter()
        .filter(|d| d.dependency_type == "required")
        .filter_map(|d| d.project_id.clone().map(|pid| (pid, d.version_id.clone())))
        .collect();

    Ok(StagedCandidate {
        slug: slug.to_string(),
        display_name: display_name.to_string(),
        channel: ver.version_type.clone().unwrap_or_else(|| "release".to_string()),
        version_number: ver
            .version_number
            .clone()
            .unwrap_or_else(|| meta.version.clone()),
        filename: file.filename.clone(),
        staged_path,
        meta,
        required_project_deps,
    })
}

fn fetch_exact_candidates_for_slug(
    client: &Client,
    slug: &str,
    ctx: &InstanceOptimizeContext,
) -> Vec<ProjectVersion> {
    let loaders = format!("[\"{}\"]", ctx.loader_slug);
    let mut versions = fetch_versions(client, slug, Some(&loaders), Some(&ctx.mc_version)).unwrap_or_default();
    if versions.is_empty() && slug == "modernfix" {
        versions = fetch_versions(client, "modernfix-mvus", Some(&loaders), Some(&ctx.mc_version)).unwrap_or_default();
    }
    versions
        .into_iter()
        .filter(|v| {
            (v.loaders.is_empty() || v.loaders.iter().any(|l| l.eq_ignore_ascii_case(&ctx.loader_slug)))
                && (v.game_versions.is_empty() || v.game_versions.iter().any(|g| g == &ctx.mc_version))
        })
        .collect()
}

fn stage_inventory_hud_candidate(
    client: &Client,
    ctx: &InstanceOptimizeContext,
    cache_dir: &Path,
    staging_dir: &Path,
    status: &Arc<Mutex<String>>,
) -> Result<StagedCandidate, String> {
    #[derive(Deserialize)]
    struct CfWidget {
        files: Vec<CfFile>,
    }
    #[derive(Deserialize)]
    struct CfFile {
        id: u64,
        name: String,
        #[serde(default)]
        versions: Vec<String>,
    }

    let resp = client
        .get(CF_INVENTORY_HUD_API)
        .header("User-Agent", "VN-Launcher/2.5.1")
        .timeout(Duration::from_secs(15))
        .send()
        .map_err(|e| format!("Không kết nối được CurseForge: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("CurseForge HTTP {}", resp.status()));
    }
    let mut files = resp
        .json::<CfWidget>()
        .map_err(|e| format!("Lỗi đọc CurseForge JSON: {}", e))?
        .files;
    files.sort_by(|a, b| b.id.cmp(&a.id));

    let ldr = ctx.loader_slug.to_lowercase();
    let mc_token = format!(".{}-", ctx.mc_version);
    let file = files
        .into_iter()
        .find(|f| {
            let n = f.name.to_lowercase();
            let has_loader = n.contains(&format!(".{}.", ldr)) || f.versions.iter().any(|v| v.eq_ignore_ascii_case(&ldr));
            let has_mc = n.contains(&mc_token) || f.versions.iter().any(|v| v == &ctx.mc_version);
            has_loader && has_mc
        })
        .ok_or_else(|| format!("Chưa có bản cho MC {} ({})", ctx.mc_version, ctx.loader.label()))?;

    let staged_path = staging_dir.join(&file.name);
    let cached_path = cache_dir.join(&file.name);
    if !staged_path.exists() {
        if cached_path.exists() {
            let _ = fs::copy(&cached_path, &staged_path);
        }
        if !staged_path.exists() {
            set_status(status, &format!("⬇ Đang tải vào vùng tạm: {}...", file.name));
            let url = format!(
                "https://edge.forgecdn.net/files/{}/{}/{}",
                file.id / 1000,
                file.id % 1000,
                file.name
            );
            download_file_verified(client, &url, &staged_path, None)?;
            let _ = fs::create_dir_all(cache_dir);
            let _ = fs::copy(&staged_path, &cached_path);
        }
    }

    let meta = parse_jar_metadata_full(&staged_path)
        .ok_or_else(|| format!("Không đọc được metadata mod trong {}", file.name))?;
    metadata_matches_context(&meta, ctx)?;

    Ok(StagedCandidate {
        slug: "inventoryhud".to_string(),
        display_name: "Inventory HUD+".to_string(),
        channel: "release".to_string(),
        version_number: meta.version.clone(),
        filename: file.name,
        staged_path,
        meta,
        required_project_deps: Vec::new(),
    })
}

fn mod_pair_compatible(a: &JarMetadata, b: &JarMetadata) -> bool {
    let check_one = |source: &JarMetadata, target: &JarMetadata| -> bool {
        let primary_id = target.mod_id.to_lowercase();
        if let Some(deps) = source.depends.get(&primary_id) {
            if !satisfies_all_constraints(&target.version, deps, &[]) {
                return false;
            }
        }
        let mut target_ids = vec![primary_id];
        target_ids.extend(target.provides.iter().cloned());

        for tid in &target_ids {
            if let Some(brks) = source.breaks.get(tid) {
                if !satisfies_all_constraints(&target.version, &[], brks) {
                    return false;
                }
            }
            if let Some(cnfs) = source.conflicts.get(tid) {
                if !satisfies_all_constraints(&target.version, &[], cnfs) {
                    return false;
                }
            }
        }
        true
    };
    check_one(a, b) && check_one(b, a)
}

/// Solves `(sodium, sodium-extra, reeses-sodium-options, moreculling, iris)` jointly across release & beta candidates.
fn solve_sodium_family<'a>(
    sodium_cands: &'a [StagedCandidate],
    companions: &[(&str, &'a [StagedCandidate])],
) -> Option<(Option<&'a StagedCandidate>, Vec<&'a StagedCandidate>, HashMap<String, String>)> {
    if sodium_cands.is_empty() {
        return None;
    }

    let mut best_score: Option<(usize, usize, usize)> = None;
    let mut best_pick: Option<(&StagedCandidate, Vec<&StagedCandidate>)> = None;

    for sod in sodium_cands {
        let mut chosen: Vec<&StagedCandidate> = Vec::new();
        for (_slug, cands) in companions {
            if let Some(match_cand) = cands.iter().find(|c| {
                mod_pair_compatible(&sod.meta, &c.meta)
                    && chosen.iter().all(|prev| mod_pair_compatible(&prev.meta, &c.meta))
            }) {
                chosen.push(match_cand);
            }
        }
        let sod_is_rel = if sod.channel == "release" { 1 } else { 0 };
        let rel_companions = chosen.iter().filter(|c| c.channel == "release").count();
        let score = (chosen.len(), sod_is_rel, rel_companions);
        if best_score.map_or(true, |b| score > b) {
            best_score = Some(score);
            best_pick = Some((sod, chosen));
        }
    }

    let (sod, chosen) = best_pick?;
    let mut notes = HashMap::new();
    let had_release_sodium = sodium_cands.iter().any(|c| c.channel == "release");
    if sod.channel != "release" {
        let reason = if had_release_sodium {
            format!("Dùng bản {} để khớp bộ dependency (Sodium Extra / Reese's / More Culling)", sod.channel)
        } else {
            format!("Chỉ có bản {} khả dụng cho phiên bản này", sod.channel)
        };
        notes.insert(sod.slug.clone(), reason);
    }
    Some((Some(sod), chosen, notes))
}

fn check_pack_consistency(
    ctx: &InstanceOptimizeContext,
    selected: &mut Vec<StagedCandidate>,
    external_mods: &[&JarMetadata],
    skipped: &mut Vec<SkippedOptimizeMod>,
) {
    loop {
        let mut available_versions: HashMap<String, Vec<String>> = HashMap::new();
        let has_fabric_api = selected.iter().any(|m| m.meta.mod_id.eq_ignore_ascii_case("fabric-api"))
            || external_mods.iter().any(|m| m.mod_id.eq_ignore_ascii_case("fabric-api"));

        for m in selected.iter() {
            available_versions
                .entry(m.meta.mod_id.to_lowercase())
                .or_default()
                .push(m.meta.version.clone());
            for p in &m.meta.provides {
                available_versions.entry(p.clone()).or_default().push(m.meta.version.clone());
            }
        }
        for ext in external_mods {
            available_versions
                .entry(ext.mod_id.to_lowercase())
                .or_default()
                .push(ext.version.clone());
            for p in &ext.provides {
                available_versions.entry(p.clone()).or_default().push(ext.version.clone());
            }
        }

        let mut remove_indices: Vec<(usize, String)> = Vec::new();
        for (idx, item) in selected.iter().enumerate() {
            // Check duplicate mod_id inside selected pack itself
            if selected[..idx]
                .iter()
                .any(|prev| prev.meta.mod_id.eq_ignore_ascii_case(&item.meta.mod_id))
            {
                remove_indices.push((idx, format!("Trùng mod ID '{}'", item.meta.mod_id)));
                continue;
            }

            // Check required dependencies
            let mut dep_err: Option<String> = None;
            for (dep_id, constraints) in &item.meta.depends {
                if is_builtin_or_framework_dep(ctx, dep_id) {
                    continue;
                }
                if ctx.loader == ModLoader::Fabric && (dep_id == "fabric" || dep_id == "fabric-api" || dep_id.starts_with("fabric-")) {
                    if !has_fabric_api && !available_versions.contains_key(dep_id) {
                        dep_err = Some(format!("Thiếu dependency bắt buộc: {}", dep_id));
                        break;
                    }
                    continue;
                }
                match available_versions.get(dep_id) {
                    None => {
                        dep_err = Some(format!("Thiếu dependency bắt buộc: {}", dep_id));
                        break;
                    }
                    Some(vers) => {
                        if !vers.iter().any(|v| satisfies_all_constraints(v, constraints, &[])) {
                            dep_err = Some(format!(
                                "Dependency '{}' không khớp phiên bản yêu cầu {:?}",
                                dep_id, constraints
                            ));
                            break;
                        }
                    }
                }
            }
            if let Some(reason) = dep_err {
                remove_indices.push((idx, reason));
                continue;
            }

            // Check mutual breaks/conflicts among selected mods
            for (j, other) in selected.iter().enumerate() {
                if j < idx && !mod_pair_compatible(&item.meta, &other.meta) {
                    remove_indices.push((
                        idx,
                        format!("Xung đột dependency với '{}'", other.display_name),
                    ));
                    break;
                }
            }
        }

        if remove_indices.is_empty() {
            break;
        }
        remove_indices.sort_by(|a, b| b.0.cmp(&a.0));
        remove_indices.dedup_by_key(|x| x.0);
        for (idx, reason) in remove_indices {
            let removed = selected.remove(idx);
            skipped.push(SkippedOptimizeMod {
                slug: removed.slug,
                display_name: removed.display_name,
                reason,
            });
        }
    }
}

/// Checks ALL enabled external (user-installed) mods in `mods_dir` against the resolved optimization pack.
/// Returns `(compatible_external_mod_ids_to_preserve, conflicts)`.
pub fn check_external_conflicts(
    mods_dir: &Path,
    manifest: &OptimizeManifest,
    planned: &[&JarMetadata],
) -> (HashSet<String>, Vec<ExternalConflict>) {
    let managed_set: HashSet<&str> = manifest.managed_files.iter().map(|s| s.as_str()).collect();
    let mut keep_ids = HashSet::new();
    let mut conflicts = Vec::new();

    let Ok(entries) = fs::read_dir(mods_dir) else {
        return (keep_ids, conflicts);
    };

    for entry in entries.flatten() {
        let p = entry.path();
        let Some(fname) = p.file_name().and_then(|n| n.to_str()).map(|s| s.to_string()) else {
            continue;
        };
        if !p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("jar"))
            .unwrap_or(false)
        {
            continue;
        }
        if managed_set.contains(fname.as_str()) {
            continue;
        }
        let Some(ext_meta) = parse_jar_metadata_full(&p) else {
            continue;
        };

        let mut conflicted = false;
        for target in planned {
            if target.mod_id.eq_ignore_ascii_case(&ext_meta.mod_id) {
                // External mod provides the same mod ID. Check if it breaks anything in the pack!
                let breaks_pack = planned.iter().any(|other| {
                    !other.mod_id.eq_ignore_ascii_case(&ext_meta.mod_id) && !mod_pair_compatible(other, &ext_meta)
                });
                if breaks_pack {
                    conflicts.push(ExternalConflict {
                        filename: fname.clone(),
                        mod_id: Some(ext_meta.mod_id.clone()),
                        reason: format!(
                            "Bản cài ngoài '{} ({})' không tương thích với bộ mod tối ưu mới",
                            ext_meta.mod_id, ext_meta.version
                        ),
                        suggestion: format!(
                            "Vào tab Nội dung -> Tắt hoặc xóa '{}' trước khi cài gói tối ưu",
                            fname
                        ),
                    });
                    conflicted = true;
                } else {
                    keep_ids.insert(ext_meta.mod_id.to_lowercase());
                }
                break;
            } else if !mod_pair_compatible(target, &ext_meta) {
                conflicts.push(ExternalConflict {
                    filename: fname.clone(),
                    mod_id: Some(ext_meta.mod_id.clone()),
                    reason: format!(
                        "Xung đột trực tiếp với '{}' ({}) trong gói tối ưu",
                        target.mod_id, target.version
                    ),
                    suggestion: format!(
                        "Vào tab Nội dung -> Tắt hoặc xóa '{}' trước khi tiếp tục",
                        fname
                    ),
                });
                conflicted = true;
                break;
            }
        }
        let _ = conflicted;
    }

    (keep_ids, conflicts)
}

/// Validates ALL enabled JARs inside `mods_dir` after apply (duplicate mod IDs, Java level, loader, depends/breaks).
pub fn verify_mods_dir_consistency(mods_dir: &Path, ctx: &InstanceOptimizeContext) -> Result<(), String> {
    let entries = fs::read_dir(mods_dir).map_err(|e| format!("Không đọc được mods/: {}", e))?;
    let mut parsed: Vec<(String, JarMetadata)> = Vec::new();
    let mut seen_ids: HashMap<String, String> = HashMap::new();

    for entry in entries.flatten() {
        let p = entry.path();
        if !p
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("jar"))
            .unwrap_or(false)
        {
            continue;
        }
        let fname = p
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();
        let Some(meta) = parse_jar_metadata_full(&p) else {
            return Err(format!("File '{}' không có metadata hợp lệ", fname));
        };
        let key = meta.mod_id.to_lowercase();
        if let Some(prev) = seen_ids.get(&key) {
            return Err(format!("Phát hiện JAR trùng mod ID '{}': '{}' và '{}'", meta.mod_id, prev, fname));
        }
        metadata_matches_context(&meta, ctx).map_err(|e| format!("{}: {}", fname, e))?;
        seen_ids.insert(key, fname.clone());
        parsed.push((fname, meta));
    }

    let mut available: HashMap<String, Vec<String>> = HashMap::new();
    let has_fabric_api = parsed.iter().any(|(_, m)| m.mod_id.eq_ignore_ascii_case("fabric-api"));
    for (_, m) in &parsed {
        available.entry(m.mod_id.to_lowercase()).or_default().push(m.version.clone());
        for p in &m.provides {
            available.entry(p.clone()).or_default().push(m.version.clone());
        }
    }

    for (fname, m) in &parsed {
        for (dep_id, constraints) in &m.depends {
            if is_builtin_or_framework_dep(ctx, dep_id) {
                continue;
            }
            if ctx.loader == ModLoader::Fabric && (dep_id == "fabric" || dep_id == "fabric-api" || dep_id.starts_with("fabric-")) {
                if !has_fabric_api && !available.contains_key(dep_id) {
                    return Err(format!("{} thiếu dependency bắt buộc '{}'", fname, dep_id));
                }
                continue;
            }
            match available.get(dep_id) {
                None => return Err(format!("{} thiếu dependency bắt buộc '{}'", fname, dep_id)),
                Some(vers) if !vers.iter().any(|v| satisfies_all_constraints(v, constraints, &[])) => {
                    return Err(format!(
                        "{} yêu cầu '{}' {:?} nhưng chỉ có {:?}",
                        fname, dep_id, constraints, vers
                    ));
                }
                _ => {}
            }
        }
        for (other_name, other) in &parsed {
            if fname != other_name && !mod_pair_compatible(m, other) {
                return Err(format!("{} xung đột với {}", fname, other_name));
            }
        }
    }
    Ok(())
}

/// Applies staged JARs transactionally with backup and automatic rollback on any copy/verification error.
pub fn apply_staged_pack_transactional(
    mods_dir: &Path,
    manifest_path: &Path,
    backup_dir: &Path,
    files_to_replace: &[String],
    staged_jars: &[(String, PathBuf)],
    ctx: &InstanceOptimizeContext,
    simulate_copy_error_at: Option<usize>,
) -> Result<(), String> {
    fs::create_dir_all(mods_dir).map_err(|e| format!("Không tạo được thư mục mods: {}", e))?;
    fs::create_dir_all(backup_dir).map_err(|e| format!("Không tạo được thư mục sao lưu: {}", e))?;

    // 1. Back up all managed files slated for replacement
    let mut backed_up: Vec<String> = Vec::new();
    for fname in files_to_replace {
        let src = mods_dir.join(fname);
        if src.exists() {
            if let Err(e) = fs::copy(&src, backup_dir.join(fname)) {
                let _ = fs::remove_dir_all(backup_dir);
                return Err(format!("Không sao lưu được '{}': {}", fname, e));
            }
            backed_up.push(fname.clone());
        }
    }

    let rollback = |copied: &[PathBuf]| {
        for p in copied {
            let _ = fs::remove_file(p);
        }
        for fname in &backed_up {
            let bak = backup_dir.join(fname);
            if bak.exists() {
                let _ = fs::copy(&bak, mods_dir.join(fname));
            }
        }
    };

    // 2. Remove replaced managed files
    for fname in &backed_up {
        if let Err(e) = fs::remove_file(mods_dir.join(fname)) {
            rollback(&[]);
            let _ = fs::remove_dir_all(backup_dir);
            return Err(format!("Không thay thế được '{}': {}", fname, e));
        }
    }

    // 3. Copy staged files into mods/
    let mut copied_paths: Vec<PathBuf> = Vec::new();
    for (idx, (fname, staged_src)) in staged_jars.iter().enumerate() {
        if simulate_copy_error_at == Some(idx) {
            rollback(&copied_paths);
            let _ = fs::remove_dir_all(backup_dir);
            return Err("Lỗi giả lập ghi file giữa chừng (đã khôi phục bản sao lưu)".to_string());
        }
        let dest = mods_dir.join(fname);
        if let Err(e) = fs::copy(staged_src, &dest) {
            rollback(&copied_paths);
            let _ = fs::remove_dir_all(backup_dir);
            return Err(format!("Lỗi chép '{}' vào mods/: {} (đã khôi phục)", fname, e));
        }
        copied_paths.push(dest);
    }

    // 4. Verify complete mods/ consistency BEFORE finalizing
    if let Err(e) = verify_mods_dir_consistency(mods_dir, ctx) {
        rollback(&copied_paths);
        let _ = fs::remove_dir_all(backup_dir);
        return Err(format!("Kiểm tra sau khi cài thất bại (đã khôi phục): {}", e));
    }

    // 5. Persist updated manifest & delete backup
    let manifest = OptimizeManifest {
        mc_version: ctx.mc_version.clone(),
        loader: ctx.loader_slug.clone(),
        managed_files: staged_jars.iter().map(|(f, _)| f.clone()).collect(),
    };
    if let Ok(raw) = serde_json::to_string_pretty(&manifest) {
        let _ = fs::write(manifest_path, raw);
    }
    let _ = fs::remove_dir_all(backup_dir);
    Ok(())
}

/// Full end-to-end Auto-Optimize pipeline for a selected instance.
pub fn run_auto_optimize(
    client: &Client,
    config: &LauncherConfig,
    inst: &InstanceConfig,
    slugs: &[(&str, &str)],
    status: &Arc<Mutex<String>>,
) -> OptimizeOutcome {
    if inst.loader == ModLoader::Vanilla {
        return OptimizeOutcome::Failed(
            "Phiên bản đang là Vanilla (chưa có bộ nạp mod). Hãy chọn bộ nạp mod trước khi tối ưu.".to_string(),
        );
    }

    set_status(status, &format!("🔍 Đang đọc cấu hình MC {} · {}...", inst.mc_version, inst.loader.label()));
    let ctx = match detect_instance_context(Some(client), config, inst, status) {
        Ok(c) => c,
        Err(e) => return OptimizeOutcome::Failed(e),
    };

    let game_dir = config.instance_game_dir(&inst.id);
    let mods_dir = game_dir.join("mods");
    let _ = fs::create_dir_all(&mods_dir);
    let manifest_path = game_dir.join(MANIFEST_FILE);
    let manifest: OptimizeManifest = fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let session_tag = format!("opt_{}_{}", std::process::id(), now_millis());
    let staging_dir = config.shared_dir().join("staging").join(&session_tag);
    let backup_dir = config.shared_dir().join("staging").join(format!("{}_bak", session_tag));
    if let Err(e) = fs::create_dir_all(&staging_dir) {
        return OptimizeOutcome::Failed(format!("Không tạo được vùng tạm: {}", e));
    }
    let cache_dir = cache_dir_for_context(config, &ctx);

    let result = execute_staged_optimize(
        client,
        &ctx,
        &mods_dir,
        &manifest_path,
        &manifest,
        &cache_dir,
        &staging_dir,
        &backup_dir,
        slugs,
        status,
    );

    let _ = fs::remove_dir_all(&staging_dir);
    result
}

fn execute_staged_optimize(
    client: &Client,
    ctx: &InstanceOptimizeContext,
    mods_dir: &Path,
    manifest_path: &Path,
    manifest: &OptimizeManifest,
    cache_dir: &Path,
    staging_dir: &Path,
    backup_dir: &Path,
    slugs: &[(&str, &str)],
    status: &Arc<Mutex<String>>,
) -> OptimizeOutcome {
    let mut skipped: Vec<SkippedOptimizeMod> = Vec::new();
    let label_map: HashMap<&str, String> = slugs
        .iter()
        .map(|(s, l)| (*s, clean_display_name(l)))
        .collect();

    set_status(
        status,
        &format!(
            "🧩 Đang tìm tổ hợp mod cho MC {} · {} ({}) · {}...",
            ctx.mc_version,
            ctx.loader.label(),
            ctx.loader_version,
            ctx.java_source
        ),
    );

    // 1. Stage & co-solve core Sodium family (`sodium`, `sodium-extra`, `reeses-sodium-options`, `moreculling`, `iris`)
    let core_companion_slugs = ["sodium-extra", "reeses-sodium-options", "moreculling", "iris"];
    let mut core_staged: HashMap<String, Vec<StagedCandidate>> = HashMap::new();
    let mut core_fail_reasons: HashMap<String, String> = HashMap::new();

    for core_slug in ["sodium", "sodium-extra", "reeses-sodium-options", "moreculling", "iris"] {
        if !label_map.contains_key(core_slug) {
            continue;
        }
        let dname = label_map.get(core_slug).cloned().unwrap_or_else(|| core_slug.to_string());
        let raw_versions = fetch_exact_candidates_for_slug(client, core_slug, ctx);
        if raw_versions.is_empty() {
            core_fail_reasons.insert(
                core_slug.to_string(),
                format!("Chưa có bản cho MC {} ({})", ctx.mc_version, ctx.loader.label()),
            );
            continue;
        }
        let ordered = order_versions_by_stability(&raw_versions);
        let mut rel_left = 2usize;
        let mut pre_left = 2usize;
        let mut picked_cands = Vec::new();
        let mut last_err = String::new();

        for ver in ordered {
            let is_rel = ver.version_type.as_deref() == Some("release");
            if is_rel && rel_left == 0 {
                continue;
            }
            if !is_rel && pre_left == 0 {
                continue;
            }
            match stage_version_file(client, core_slug, &dname, ver, ctx, cache_dir, staging_dir, status) {
                Ok(cand) => {
                    if is_rel {
                        rel_left -= 1;
                    } else {
                        pre_left -= 1;
                    }
                    picked_cands.push(cand);
                }
                Err(e) => {
                    last_err = e;
                }
            }
            if rel_left == 0 && pre_left == 0 {
                break;
            }
        }
        if picked_cands.is_empty() {
            core_fail_reasons.insert(
                core_slug.to_string(),
                if last_err.is_empty() {
                    format!("Không có bản tương thích MC {} / Java {}", ctx.mc_version, ctx.java_major)
                } else {
                    last_err
                },
            );
        } else {
            core_staged.insert(core_slug.to_string(), picked_cands);
        }
    }

    let mut selected: Vec<StagedCandidate> = Vec::new();
    let mut channel_notes: HashMap<String, String> = HashMap::new();

    if let Some(sod_cands) = core_staged.get("sodium") {
        let companion_vecs: Vec<(&str, &[StagedCandidate])> = core_companion_slugs
            .iter()
            .filter_map(|s| core_staged.get(*s).map(|v| (*s, v.as_slice())))
            .collect();
        if let Some((Some(sod), comps, notes)) = solve_sodium_family(sod_cands, &companion_vecs) {
            channel_notes.extend(notes);
            selected.push(sod.clone());
            let picked_comp_slugs: HashSet<String> = comps.iter().map(|c| c.slug.clone()).collect();
            for c in comps {
                if c.channel != "release" {
                    channel_notes.insert(
                        c.slug.clone(),
                        format!("Dùng bản {} để tương thích Sodium {}", c.channel, sod.version_number),
                    );
                }
                selected.push(c.clone());
            }
            for s in core_companion_slugs {
                if label_map.contains_key(s) && !picked_comp_slugs.contains(s) {
                    let reason = core_fail_reasons.remove(s).unwrap_or_else(|| {
                        format!("Không có bản tương thích với Sodium {}", sod.version_number)
                    });
                    skipped.push(SkippedOptimizeMod {
                        slug: s.to_string(),
                        display_name: label_map.get(s).cloned().unwrap_or_else(|| s.to_string()),
                        reason,
                    });
                }
            }
        }
    } else if label_map.contains_key("sodium") {
        let reason = core_fail_reasons
            .remove("sodium")
            .unwrap_or_else(|| format!("Chưa có Sodium cho MC {} ({})", ctx.mc_version, ctx.loader.label()));
        skipped.push(SkippedOptimizeMod {
            slug: "sodium".to_string(),
            display_name: label_map.get("sodium").cloned().unwrap_or_else(|| "Sodium".to_string()),
            reason: reason.clone(),
        });
        for s in core_companion_slugs {
            if label_map.contains_key(s) {
                let comp_reason = core_fail_reasons
                    .remove(s)
                    .unwrap_or_else(|| "Thiếu dependency bắt buộc: sodium".to_string());
                skipped.push(SkippedOptimizeMod {
                    slug: s.to_string(),
                    display_name: label_map.get(s).cloned().unwrap_or_else(|| s.to_string()),
                    reason: comp_reason,
                });
            }
        }
    }

    // 2. Stage remaining optimization mods strictly for `(mc_version, loader, java)`
    let core_all: HashSet<&str> = ["sodium", "sodium-extra", "reeses-sodium-options", "moreculling", "iris"]
        .into_iter()
        .collect();
    for &(slug, label) in slugs {
        if core_all.contains(slug) {
            continue;
        }
        let dname = clean_display_name(label);
        if slug == "inventoryhud" {
            match stage_inventory_hud_candidate(client, ctx, cache_dir, staging_dir, status) {
                Ok(cand) => selected.push(cand),
                Err(e) => skipped.push(SkippedOptimizeMod {
                    slug: slug.to_string(),
                    display_name: dname,
                    reason: e,
                }),
            }
            continue;
        }

        let raw = fetch_exact_candidates_for_slug(client, slug, ctx);
        if raw.is_empty() {
            skipped.push(SkippedOptimizeMod {
                slug: slug.to_string(),
                display_name: dname,
                reason: format!("Chưa có bản cho MC {} ({})", ctx.mc_version, ctx.loader.label()),
            });
            continue;
        }
        let ordered = order_versions_by_stability(&raw);
        let mut chosen: Option<StagedCandidate> = None;
        let mut last_err = String::new();
        for ver in ordered.into_iter().take(6) {
            match stage_version_file(client, slug, &dname, ver, ctx, cache_dir, staging_dir, status) {
                Ok(cand) => {
                    chosen = Some(cand);
                    break;
                }
                Err(e) => {
                    last_err = e;
                }
            }
        }
        if let Some(cand) = chosen {
            if cand.channel != "release" {
                channel_notes.insert(
                    cand.slug.clone(),
                    format!("Bản {} (chưa có release tương thích cho MC {})", cand.channel, ctx.mc_version),
                );
            }
            selected.push(cand);
        } else {
            skipped.push(SkippedOptimizeMod {
                slug: slug.to_string(),
                display_name: dname,
                reason: if last_err.is_empty() {
                    format!("Không tương thích MC {} / Java {}", ctx.mc_version, ctx.java_major)
                } else {
                    last_err
                },
            });
        }
    }

    // 3. Stage any required transitive Modrinth project dependencies not already selected
    let mut visited_dep_projects: HashSet<String> = selected.iter().map(|m| m.slug.clone()).collect();
    let mut i = 0;
    while i < selected.len() {
        let reqs = selected[i].required_project_deps.clone();
        let parent_id = selected[i].meta.mod_id.clone();
        for (dep_pid, dep_vid) in reqs {
            if visited_dep_projects.contains(&dep_pid)
                || selected.iter().any(|m| m.meta.mod_id.eq_ignore_ascii_case(&dep_pid))
            {
                continue;
            }
            visited_dep_projects.insert(dep_pid.clone());
            let staged_dep = if let Some(vid) = dep_vid {
                fetch_version_by_id(client, &vid).and_then(|v| {
                    stage_version_file(client, &dep_pid, &dep_pid, &v, ctx, cache_dir, staging_dir, status)
                })
            } else {
                let raw = fetch_exact_candidates_for_slug(client, &dep_pid, ctx);
                let ordered = order_versions_by_stability(&raw);
                let mut picked = Err(format!("Chưa có dependency '{}' cho MC {}", dep_pid, ctx.mc_version));
                for ver in ordered.into_iter().take(4) {
                    if let Ok(c) = stage_version_file(client, &dep_pid, &dep_pid, ver, ctx, cache_dir, staging_dir, status) {
                        picked = Ok(c);
                        break;
                    }
                }
                picked
            };
            if let Ok(mut cand) = staged_dep {
                if cand.display_name == dep_pid && !cand.meta.mod_id.is_empty() {
                    cand.display_name = format!("{} (dependency)", cand.meta.mod_id);
                }
                if !selected.iter().any(|m| m.meta.mod_id.eq_ignore_ascii_case(&cand.meta.mod_id)) {
                    selected.push(cand);
                }
            } else {
                let _ = parent_id;
            }
        }
        i += 1;
    }

    // 4. Inspect existing external mods in mods/ before pruning & applying
    let mut ext_metas: Vec<JarMetadata> = Vec::new();
    let managed_set: HashSet<&str> = manifest.managed_files.iter().map(|s| s.as_str()).collect();
    if let Ok(entries) = fs::read_dir(mods_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let Some(fname) = p.file_name().and_then(|n| n.to_str()) else { continue };
            if !p
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.eq_ignore_ascii_case("jar"))
                .unwrap_or(false)
            {
                continue;
            }
            if managed_set.contains(fname) {
                continue;
            }
            if let Some(m) = parse_jar_metadata_full(&p) {
                ext_metas.push(m);
            }
        }
    }
    let ext_refs: Vec<&JarMetadata> = ext_metas.iter().collect();

    // 5. Cascade-prune unmet required dependencies & intra-pack conflicts
    check_pack_consistency(ctx, &mut selected, &ext_refs, &mut skipped);

    // 6. Check external mod conflicts non-destructively BEFORE modifying mods/
    let planned_metas: Vec<&JarMetadata> = selected.iter().map(|s| &s.meta).collect();
    let (keep_ext_ids, conflicts) = check_external_conflicts(mods_dir, manifest, &planned_metas);

    if !conflicts.is_empty() {
        let msg = format!(
            "Phát hiện {} mod cài ngoài xung đột với gói tối ưu (chưa thay đổi thư mục mods/). Xem chi tiết cách xử lý bên dưới.",
            conflicts.len()
        );
        set_status(status, &msg);
        return OptimizeOutcome::ExternalConflict(OptimizeReport {
            instance_id: ctx.instance_id.clone(),
            context: ctx.clone(),
            installed: Vec::new(),
            skipped,
            conflicts,
            verified: false,
            summary_message: msg,
        });
    }

    // Remove mods from staged install where a compatible external mod with the same mod_id is already installed
    let mut final_selected: Vec<StagedCandidate> = Vec::new();
    let mut extra_notes = channel_notes;
    for cand in selected {
        if keep_ext_ids.contains(&cand.meta.mod_id.to_lowercase()) {
            extra_notes.insert(cand.slug.clone(), "Giữ bản cài ngoài tương thích hiện có".to_string());
            continue;
        }
        final_selected.push(cand);
    }

    let staged_pairs: Vec<(String, PathBuf)> = final_selected
        .iter()
        .map(|c| (c.filename.clone(), c.staged_path.clone()))
        .collect();

    set_status(status, &format!("📦 Đang áp dụng và xác minh {} mod vào thư mục mods/...", staged_pairs.len()));
    if let Err(e) = apply_staged_pack_transactional(
        mods_dir,
        manifest_path,
        backup_dir,
        &manifest.managed_files,
        &staged_pairs,
        ctx,
        None,
    ) {
        return OptimizeOutcome::Failed(e);
    }

    let installed: Vec<InstalledOptimizeMod> = final_selected
        .into_iter()
        .map(|c| {
            let note = extra_notes.remove(&c.slug);
            InstalledOptimizeMod {
                slug: c.slug,
                mod_id: c.meta.mod_id,
                display_name: c.display_name,
                version: c.version_number,
                filename: c.filename,
                channel: c.channel,
                note,
            }
        })
        .collect();

    let summary_message = if skipped.is_empty() {
        format!(
            "✓ Đã cài & xác minh {} mod cho MC {} · {} ({}) · {}",
            installed.len(),
            ctx.mc_version,
            ctx.loader.label(),
            ctx.loader_version,
            ctx.java_source
        )
    } else {
        format!(
            "✓ Đã cài & xác minh {} mod (bỏ qua {} mod chưa hỗ trợ) cho MC {} · {}",
            installed.len(),
            skipped.len(),
            ctx.mc_version,
            ctx.loader.label()
        )
    };
    set_status(status, &summary_message);

    OptimizeOutcome::Completed(OptimizeReport {
        instance_id: ctx.instance_id.clone(),
        context: ctx.clone(),
        installed,
        skipped,
        conflicts: Vec::new(),
        verified: true,
        summary_message,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_fabric_jar(path: &Path, json_body: &str) {
        let f = fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("fabric.mod.json", opts).unwrap();
        zw.write_all(json_body.as_bytes()).unwrap();
        zw.finish().unwrap();
    }

    fn make_neoforge_jar(path: &Path, toml_body: &str, impl_ver: &str) {
        let f = fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("META-INF/neoforge.mods.toml", opts).unwrap();
        zw.write_all(toml_body.as_bytes()).unwrap();
        zw.start_file("META-INF/MANIFEST.MF", opts).unwrap();
        zw.write_all(format!("Manifest-Version: 1.0\nImplementation-Version: {}\n", impl_ver).as_bytes())
            .unwrap();
        zw.finish().unwrap();
    }

    fn dummy_ctx(mc: &str, loader: ModLoader, java: u32) -> InstanceOptimizeContext {
        InstanceOptimizeContext {
            instance_id: "test-inst".into(),
            mc_version: mc.into(),
            loader,
            loader_slug: loader.modrinth_slug().into(),
            loader_version: "0.20.1".into(),
            java_major: java,
            java_source: format!("Java {}", java),
        }
    }

    #[test]
    fn test_solve_sodium_family_prefers_compatible_beta_over_broken_release() {
        let mk_cand = |slug: &str, ch: &str, ver: &str, deps: Vec<(&str, &str)>, breaks: Vec<(&str, &str)>| {
            let mut dep_map = HashMap::new();
            for (k, v) in deps {
                dep_map.insert(k.to_string(), vec![v.to_string()]);
            }
            let mut brk_map = HashMap::new();
            for (k, v) in breaks {
                brk_map.insert(k.to_string(), vec![v.to_string()]);
            }
            StagedCandidate {
                slug: slug.into(),
                display_name: slug.into(),
                channel: ch.into(),
                version_number: ver.into(),
                filename: format!("{}-{}.jar", slug, ver),
                staged_path: PathBuf::from(format!("{}.jar", slug)),
                meta: JarMetadata {
                    mod_id: slug.into(),
                    version: ver.into(),
                    loader_kind: Some("fabric".into()),
                    provides: Vec::new(),
                    depends: dep_map,
                    breaks: brk_map,
                    conflicts: HashMap::new(),
                    req_java: Some(21),
                },
                required_project_deps: Vec::new(),
            }
        };

        let sodium_cands = vec![
            mk_cand("sodium", "release", "0.9.2+mc26.3", vec![], vec![]),
            mk_cand("sodium", "beta", "0.9.3+mc26.3", vec![], vec![]),
        ];
        let extra_cands = vec![mk_cand("sodium-extra", "release", "0.9.6+mc26.3", vec![("sodium", "0.9.3+mc26.3")], vec![])];
        let reese_cands = vec![mk_cand("reeses-sodium-options", "release", "2.2.6+mc26.3", vec![("sodium", "0.9.3+mc26.3")], vec![])];
        let culling_cands = vec![mk_cand("moreculling", "release", "1.9.2", vec![], vec![("sodium", "<=0.9.3-beta.1")])];

        let companions = vec![
            ("sodium-extra", extra_cands.as_slice()),
            ("reeses-sodium-options", reese_cands.as_slice()),
            ("moreculling", culling_cands.as_slice()),
        ];
        let (sod, comps, notes) = solve_sodium_family(&sodium_cands, &companions).unwrap();
        assert_eq!(sod.unwrap().version_number, "0.9.3+mc26.3");
        assert_eq!(comps.len(), 3);
        assert!(notes.contains_key("sodium"));
    }

    #[test]
    fn test_cascade_skip_on_missing_dependency_and_neoforge_toml_parse() {
        let tmp = std::env::temp_dir().join("vn_opt_toml_test.jar");
        let toml = r#"
[[mods]]
modId="ferritecore"
version="${file.jarVersion}"
[[dependencies.ferritecore]]
modId="java"
type="required"
versionRange="[21,)"
[[dependencies.ferritecore]]
modId="minecraft"
type="required"
versionRange="[1.21.1,1.21.2)"
"#;
        make_neoforge_jar(&tmp, toml, "7.0.3");
        let meta = parse_jar_metadata_full(&tmp).unwrap();
        let _ = fs::remove_file(&tmp);
        assert_eq!(meta.mod_id, "ferritecore");
        assert_eq!(meta.version, "7.0.3");
        assert_eq!(meta.loader_kind.as_deref(), Some("neoforge"));
        assert_eq!(meta.req_java, Some(21));

        // Cascade skip: sodium-extra requires missing sodium
        let ctx = dummy_ctx("1.20.1", ModLoader::Forge, 17);
        let mut dep_map = HashMap::new();
        dep_map.insert("sodium".into(), vec![">=0.5.0".into()]);
        let mut selected = vec![StagedCandidate {
            slug: "sodium-extra".into(),
            display_name: "Sodium Extra".into(),
            channel: "release".into(),
            version_number: "0.5.0".into(),
            filename: "sodium-extra.jar".into(),
            staged_path: PathBuf::from("sodium-extra.jar"),
            meta: JarMetadata {
                mod_id: "sodium-extra".into(),
                version: "0.5.0".into(),
                loader_kind: Some("forge".into()),
                depends: dep_map,
                ..Default::default()
            },
            required_project_deps: Vec::new(),
        }];
        let mut skipped = Vec::new();
        check_pack_consistency(&ctx, &mut selected, &[], &mut skipped);
        assert!(selected.is_empty());
        assert_eq!(skipped.len(), 1);
        assert!(skipped[0].reason.contains("sodium"));
    }

    #[test]
    fn test_external_conflict_preserves_user_mod_and_transactional_rollback_works() {
        let base = std::env::temp_dir().join(format!("vn_opt_tx_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mods_dir = base.join("mods");
        let staging_dir = base.join("staging");
        let backup_dir = base.join("backup");
        let manifest_path = base.join(MANIFEST_FILE);
        fs::create_dir_all(&mods_dir).unwrap();
        fs::create_dir_all(&staging_dir).unwrap();

        let ctx = dummy_ctx("1.21.1", ModLoader::Fabric, 21);

        // Prepare valid staged sodium 0.8.13 + sodium-extra 0.9.5
        let sod_staged = staging_dir.join("sodium-0.8.13.jar");
        let ext_staged = staging_dir.join("sodium-extra-0.9.5.jar");
        make_fabric_jar(&sod_staged, r#"{"id":"sodium","version":"0.8.13","depends":{"java":">=21"}}"#);
        make_fabric_jar(&ext_staged, r#"{"id":"sodium-extra","version":"0.9.5","depends":{"sodium":">=0.8.13"}}"#);

        // User installed conflicting external mod: sodium-0.5.0.jar (unmanaged)
        let user_ext = mods_dir.join("user-sodium-0.5.0.jar");
        make_fabric_jar(&user_ext, r#"{"id":"sodium","version":"0.5.0"}"#);
        let meta_sod = parse_jar_metadata_full(&sod_staged).unwrap();
        let meta_ext = parse_jar_metadata_full(&ext_staged).unwrap();
        let (_, conflicts) = check_external_conflicts(&mods_dir, &OptimizeManifest::default(), &[&meta_sod, &meta_ext]);
        assert_eq!(conflicts.len(), 1);
        assert_eq!(conflicts[0].filename, "user-sodium-0.5.0.jar");
        assert!(user_ext.exists(), "External mod must NEVER be deleted");
        let _ = fs::remove_file(&user_ext);

        // First clean install succeeds
        apply_staged_pack_transactional(
            &mods_dir,
            &manifest_path,
            &backup_dir,
            &[],
            &[
                ("sodium-0.8.13.jar".into(), sod_staged.clone()),
                ("sodium-extra-0.9.5.jar".into(), ext_staged.clone()),
            ],
            &ctx,
            None,
        )
        .unwrap();
        assert!(mods_dir.join("sodium-0.8.13.jar").exists());

        // Simulated mid-copy failure on re-install (replacing sodium-0.8.13 -> sodium-0.8.14) must roll back cleanly!
        let sod_new = staging_dir.join("sodium-0.8.14.jar");
        make_fabric_jar(&sod_new, r#"{"id":"sodium","version":"0.8.14"}"#);
        let err = apply_staged_pack_transactional(
            &mods_dir,
            &manifest_path,
            &backup_dir,
            &["sodium-0.8.13.jar".into(), "sodium-extra-0.9.5.jar".into()],
            &[
                ("sodium-0.8.14.jar".into(), sod_new.clone()),
                ("sodium-extra-0.9.5.jar".into(), ext_staged.clone()),
            ],
            &ctx,
            Some(1),
        )
        .unwrap_err();
        assert!(err.contains("khôi phục"));
        assert!(mods_dir.join("sodium-0.8.13.jar").exists(), "Original sodium must be restored on rollback");
        assert!(mods_dir.join("sodium-extra-0.9.5.jar").exists());
        assert!(!mods_dir.join("sodium-0.8.14.jar").exists(), "Partial new jar must be removed on rollback");

        // Clean re-install without error replaces without leaving duplicates
        apply_staged_pack_transactional(
            &mods_dir,
            &manifest_path,
            &backup_dir,
            &["sodium-0.8.13.jar".into(), "sodium-extra-0.9.5.jar".into()],
            &[
                ("sodium-0.8.14.jar".into(), sod_new),
                ("sodium-extra-0.9.5.jar".into(), ext_staged),
            ],
            &ctx,
            None,
        )
        .unwrap();
        assert!(!mods_dir.join("sodium-0.8.13.jar").exists());
        assert!(mods_dir.join("sodium-0.8.14.jar").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_mid_download_failure_and_reinstall_clean() {
        use std::io::Write as _;
        use std::net::TcpListener;

        let base = std::env::temp_dir().join(format!("vn_opt_netdrop_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mods_dir = base.join("mods");
        let staging_dir = base.join("staging");
        let cache_dir = base.join("cache");
        let backup_dir = base.join("backup");
        let manifest_path = base.join(MANIFEST_FILE);
        fs::create_dir_all(&mods_dir).unwrap();
        fs::create_dir_all(&staging_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();

        let ctx = dummy_ctx("1.21.1", ModLoader::Fabric, 21);

        // Build valid old managed mod + user external mod in mods/
        let old_managed = mods_dir.join("sodium-0.8.12.jar");
        make_fabric_jar(&old_managed, r#"{"id":"sodium","version":"0.8.12"}"#);
        let user_mod = mods_dir.join("my-custom-mod.jar");
        make_fabric_jar(&user_mod, r#"{"id":"custom_user_mod","version":"1.0.0"}"#);
        let manifest = OptimizeManifest {
            mc_version: "1.21.1".into(),
            loader: "fabric".into(),
            managed_files: vec!["sodium-0.8.12.jar".into()],
        };
        fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();

        // Build valid new JAR bytes + SHA1 for healthy second attempt
        let valid_new_src = base.join("src_sodium_new.jar");
        make_fabric_jar(&valid_new_src, r#"{"id":"sodium","version":"0.8.13","depends":{"java":">=21"}}"#);
        let valid_bytes = fs::read(&valid_new_src).unwrap();
        let valid_sha1 = sha1_hex(&valid_new_src).unwrap();

        // Local HTTP server: drops all 4 retry attempts mid-stream, then serves full valid JAR on user retry
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let bytes_clone = valid_bytes.clone();
        std::thread::spawn(move || {
            for attempt in 0..5 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 1024];
                    let _ = stream.read(&mut req_buf);
                    if attempt < 4 {
                        // Simulate network drop / truncated response mid-transfer
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes_clone.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&bytes_clone[..bytes_clone.len().min(64)]);
                        let _ = stream.flush();
                    } else {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            bytes_clone.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&bytes_clone);
                        let _ = stream.flush();
                    }
                }
            }
        });

        let client = Client::builder().timeout(Duration::from_secs(10)).build().unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let ver = ProjectVersion {
            version_number: Some("0.8.13".into()),
            version_type: Some("release".into()),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            files: vec![crate::modrinth::VersionFile {
                url: format!("http://{}/sodium-0.8.13.jar", addr),
                filename: "sodium-0.8.13.jar".into(),
                primary: Some(true),
                hashes: Some(crate::modrinth::Hashes {
                    sha1: Some(valid_sha1),
                }),
            }],
            dependencies: Vec::new(),
        };

        // Attempt 1: mid-download drop MUST fail cleanly, NOT touch mods/, NOT cache partial file
        let err = stage_version_file(&client, "sodium", "Sodium", &ver, &ctx, &cache_dir, &staging_dir, &status)
            .unwrap_err();
        assert!(!err.is_empty());
        assert!(old_managed.exists(), "Old managed mod must remain intact after failed staging download");
        assert!(user_mod.exists(), "External mod must remain intact");
        assert!(!mods_dir.join("sodium-0.8.13.jar").exists());
        assert!(!mods_dir.join("sodium-0.8.13.jar.part").exists());
        assert!(!cache_dir.join("sodium-0.8.13.jar").exists(), "Corrupted/partial download must not enter cache");

        // Attempt 2: network restored -> clean re-install replaces old managed mod without duplicates
        let cand = stage_version_file(&client, "sodium", "Sodium", &ver, &ctx, &cache_dir, &staging_dir, &status)
            .expect("Healthy retry must succeed");
        apply_staged_pack_transactional(
            &mods_dir,
            &manifest_path,
            &backup_dir,
            &manifest.managed_files,
            &[(cand.filename.clone(), cand.staged_path.clone())],
            &ctx,
            None,
        )
        .unwrap();

        assert!(!old_managed.exists(), "Old managed jar must be replaced cleanly on retry");
        assert!(mods_dir.join("sodium-0.8.13.jar").exists());
        assert!(user_mod.exists(), "External mod must still be preserved after re-install");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_abrupt_process_kill_mid_staging_preserves_mods() {
        use std::io::Write as _;
        use std::net::TcpListener;

        let base = std::env::temp_dir().join(format!("vn_opt_kill_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mods_dir = base.join("mods");
        let staging_dir = base.join("staging");
        let cache_dir = base.join("cache");
        let backup_dir = base.join("backup");
        let manifest_path = base.join(MANIFEST_FILE);
        fs::create_dir_all(&mods_dir).unwrap();
        fs::create_dir_all(&staging_dir).unwrap();
        fs::create_dir_all(&cache_dir).unwrap();

        let ctx = dummy_ctx("1.21.1", ModLoader::Fabric, 21);
        let old_managed = mods_dir.join("sodium-0.8.12.jar");
        make_fabric_jar(&old_managed, r#"{"id":"sodium","version":"0.8.12"}"#);
        let user_mod = mods_dir.join("user-external.jar");
        make_fabric_jar(&user_mod, r#"{"id":"user_ext","version":"1.0.0"}"#);
        let manifest = OptimizeManifest {
            mc_version: "1.21.1".into(),
            loader: "fabric".into(),
            managed_files: vec!["sodium-0.8.12.jar".into()],
        };
        fs::write(&manifest_path, serde_json::to_string(&manifest).unwrap()).unwrap();

        let valid_new_src = base.join("src_sodium_new.jar");
        make_fabric_jar(&valid_new_src, r#"{"id":"sodium","version":"0.8.13","depends":{"java":">=21"}}"#);
        let valid_bytes = fs::read(&valid_new_src).unwrap();
        let valid_sha1 = sha1_hex(&valid_new_src).unwrap();

        // Simulate abrupt cancel / process termination by dropping a stalled child-like worker thread mid-stream
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req = [0u8; 512];
                let _ = stream.read(&mut req);
                let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", valid_bytes.len());
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&valid_bytes[..32]);
                let _ = stream.flush();
                let _ = started_tx.send(());
                std::thread::sleep(Duration::from_secs(2));
            }
        });

        let client = Client::builder().timeout(Duration::from_secs(1)).build().unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let ver = ProjectVersion {
            version_number: Some("0.8.13".into()),
            version_type: Some("release".into()),
            game_versions: vec!["1.21.1".into()],
            loaders: vec!["fabric".into()],
            files: vec![crate::modrinth::VersionFile {
                url: format!("http://{}/sodium-0.8.13.jar", addr),
                filename: "sodium-0.8.13.jar".into(),
                primary: Some(true),
                hashes: Some(crate::modrinth::Hashes {
                    sha1: Some(valid_sha1),
                }),
            }],
            dependencies: Vec::new(),
        };

        let res = stage_version_file(&client, "sodium", "Sodium", &ver, &ctx, &cache_dir, &staging_dir, &status);
        let _ = started_rx.recv_timeout(Duration::from_secs(1));
        assert!(res.is_err());
        assert!(old_managed.exists());
        assert!(user_mod.exists());
        assert!(!mods_dir.join("sodium-0.8.13.jar.part").exists());
        assert!(!backup_dir.exists());

        let _ = fs::remove_dir_all(&base);
    }
}
