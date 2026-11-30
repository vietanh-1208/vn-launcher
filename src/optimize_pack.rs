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

const MANIFEST_FILE: &str = ".vn_optimize_manifest.json";
const MODPACK_LOCK_FILE: &str = ".vn_modpack_lock.json";
const UNDO_DIR_NAME: &str = ".vn_optimize_undo";
const VERIFIED_CATALOG_FILE: &str = "optimize_catalog.json";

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
    pub nested_jars: Vec<(String, String)>,
    pub depends: HashMap<String, Vec<String>>,
    pub breaks: HashMap<String, Vec<String>>,
    pub conflicts: HashMap<String, Vec<String>>,
    pub req_java: Option<u32>,
    pub mixin_targets: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ManifestModRecord {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub version_id: String,
    #[serde(default)]
    pub mod_id: String,
    #[serde(default)]
    pub version_number: String,
    #[serde(default)]
    pub mc_version: String,
    #[serde(default)]
    pub loader: String,
    #[serde(default)]
    pub java_major: u32,
    #[serde(default)]
    pub dependencies: Vec<String>,
    #[serde(default)]
    pub sha1: String,
    #[serde(default)]
    pub filename: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct OptimizeManifest {
    pub mc_version: String,
    pub loader: String,
    #[serde(default)]
    pub java_major: u32,
    #[serde(default)]
    pub updated_at_epoch: u64,
    #[serde(default)]
    pub managed_entries: Vec<ManifestModRecord>,
    #[serde(default)]
    pub managed_files: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PinnedModSpec {
    pub project_id: String,
    pub slug: String,
    pub display_name: String,
    pub version_id: String,
    pub version_number: String,
    pub filename: String,
    pub sha1: String,
    #[serde(default)]
    pub dependencies: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ComboProfile {
    pub mc_version: String,
    pub loader: ModLoader,
    pub recommended_java_major: u32,
    pub verified: bool,
    pub verification_note: String,
    pub mods: Vec<PinnedModSpec>,
}

#[derive(Debug, Clone)]
pub enum OptimizeEligibility {
    Eligible(ComboProfile),
    DisabledOutOfScope { reason: String },
    DisabledVanilla { reason: String },
    DisabledModpack { pack_name: String, reason: String },
    DisabledUnsupported { reason: String },
    DisabledUnverified { reason: String },
}

#[derive(Debug, Clone)]
pub struct PreviewModChange {
    pub slug: String,
    pub display_name: String,
    pub mod_id: String,
    pub version_number: String,
    pub filename: String,
    pub channel: String,
    pub project_id: String,
    pub version_id: String,
    pub sha1: String,
    pub dependencies: Vec<String>,
    pub note: Option<String>,
    pub staged_path: PathBuf,
}

#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct PreviewModReplace {
    pub slug: String,
    pub display_name: String,
    pub old_filename: String,
    pub new_filename: String,
    pub new_mod: PreviewModChange,
}

#[derive(Debug, Clone)]
pub struct OptimizePreview {
    pub instance_id: String,
    pub context: InstanceOptimizeContext,
    pub combo_verified: bool,
    pub to_add: Vec<PreviewModChange>,
    pub to_replace: Vec<PreviewModReplace>,
    pub to_remove: Vec<String>,
    pub preserved_external: Vec<String>,
    pub skipped: Vec<SkippedOptimizeMod>,
    pub conflicts: Vec<ExternalConflict>,
    pub staging_dir: PathBuf,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UndoSnapshotMeta {
    pub timestamp_epoch: u64,
    pub previous_manifest: Option<OptimizeManifest>,
    pub applied_files: Vec<String>,
    pub backed_up_files: Vec<String>,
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
#[allow(dead_code)]
pub enum OptimizeOutcome {
    Completed(OptimizeReport),
    ExternalConflict(OptimizeReport),
    Failed(String),
}

#[derive(Debug, Clone)]
struct StagedCandidate {
    project_id: String,
    version_id: String,
    slug: String,
    display_name: String,
    channel: String,
    version_number: String,
    filename: String,
    sha1: String,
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
        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let line = if trimmed.starts_with('[') {
            trimmed.split('#').next().unwrap_or(trimmed).trim()
        } else {
            trimmed
        };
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
        nested_jars: Vec::new(),
        depends,
        breaks,
        conflicts: HashMap::new(),
        req_java,
        mixin_targets: Vec::new(),
    })
}

const LEGACY_NEOFORGE_LEVEL_EXTRACTOR_SIG: &str = "extractVisibleBlockEntities(Lnet/minecraft/client/Camera;FLnet/minecraft/client/renderer/state/level/LevelRenderState;Lnet/minecraft/client/renderer/culling/Frustum;)V";

fn scan_neoforge_mixin_abi_targets<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>) -> Vec<String> {
    let mut found = Vec::new();
    let needle = LEGACY_NEOFORGE_LEVEL_EXTRACTOR_SIG.as_bytes();
    let class_names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let entry = archive.by_index(i).ok()?;
            let name = entry.name().to_string();
            if name.ends_with(".class") && name.contains("platform/neoforge/") && entry.size() <= 512 * 1024 {
                Some(name)
            } else {
                None
            }
        })
        .collect();
    for cname in class_names {
        if let Ok(mut entry) = archive.by_name(&cname) {
            let mut bytes = Vec::new();
            if entry.read_to_end(&mut bytes).is_ok()
                && bytes.windows(needle.len()).any(|w| w == needle)
                && !found.iter().any(|s| s == LEGACY_NEOFORGE_LEVEL_EXTRACTOR_SIG)
            {
                found.push(LEGACY_NEOFORGE_LEVEL_EXTRACTOR_SIG.to_string());
            }
        }
    }
    found
}

fn read_manifest_impl_version<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>) -> Option<String> {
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

fn parse_archive_metadata<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    target_loader: Option<&str>,
    scan_nested: bool,
) -> Option<JarMetadata> {
    let mut out: Option<JarMetadata> = None;

    let try_fabric = |archive: &mut zip::ZipArchive<R>| -> Option<JarMetadata> {
        let mut entry = archive.by_name("fabric.mod.json").ok()?;
        let mut buf = String::new();
        entry.read_to_string(&mut buf).ok()?;
        let val = serde_json::from_str::<serde_json::Value>(&buf).ok()?;
        let mod_id = val.get("id").and_then(|v| v.as_str()).map(String::from)?;
        let version = val
            .get("version")
            .and_then(|v| v.as_str())
            .unwrap_or("unknown")
            .to_string();
        let provides: Vec<String> = val
            .get("provides")
            .and_then(|v| v.as_array())
            .map(|arr| arr.iter().filter_map(|x| x.as_str().map(|s| s.to_lowercase())).collect())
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

        Some(JarMetadata {
            mod_id,
            version,
            loader_kind: Some("fabric".to_string()),
            provides,
            nested_jars: Vec::new(),
            depends,
            breaks,
            conflicts,
            req_java,
            mixin_targets: Vec::new(),
        })
    };

    let try_toml = |archive: &mut zip::ZipArchive<R>, entry_name: &str, loader_lbl: &str| -> Option<JarMetadata> {
        let buf = {
            let mut entry = archive.by_name(entry_name).ok()?;
            let mut b = String::new();
            entry.read_to_string(&mut b).ok()?;
            b
        };
        let mut meta = parse_mods_toml_metadata(&buf, loader_lbl)?;
        if meta.version.contains("${") || meta.version == "unknown" {
            if let Some(v) = read_manifest_impl_version(archive) {
                meta.version = v;
            }
        }
        Some(meta)
    };

    let order: &[&str] = match target_loader {
        Some("neoforge") => &["neoforge", "forge", "fabric"],
        Some("forge") => &["forge", "neoforge", "fabric"],
        _ => &["fabric", "neoforge", "forge"],
    };
    for &kind in order {
        if out.is_some() {
            break;
        }
        out = match kind {
            "fabric" => try_fabric(archive),
            "neoforge" => try_toml(archive, "META-INF/neoforge.mods.toml", "neoforge"),
            "forge" => try_toml(archive, "META-INF/mods.toml", "forge"),
            _ => None,
        };
    }

    let mut meta = out?;
    if scan_nested {
        let nested_names: Vec<String> = (0..archive.len())
            .filter_map(|i| {
                let e = archive.by_index(i).ok()?;
                let n = e.name().replace('\\', "/");
                if (n.starts_with("META-INF/jars/") || n.starts_with("META-INF/jarjar/")) && n.ends_with(".jar") {
                    Some(n)
                } else {
                    None
                }
            })
            .collect();
        for nname in nested_names {
            if let Ok(mut ne) = archive.by_name(&nname) {
                let mut bytes = Vec::new();
                if ne.size() <= 8 * 1024 * 1024 && ne.read_to_end(&mut bytes).is_ok() {
                    if let Ok(mut sub_arch) = zip::ZipArchive::new(std::io::Cursor::new(bytes)) {
                        if let Some(sub_meta) = parse_archive_metadata(&mut sub_arch, target_loader, false) {
                            let sub_id = sub_meta.mod_id.to_lowercase();
                            let same_mod = sub_id == meta.mod_id.to_lowercase();
                            meta.nested_jars.push((sub_id, sub_meta.version.clone()));
                            for p in sub_meta.provides {
                                meta.nested_jars.push((p, sub_meta.version.clone()));
                            }
                            for (bid, bcons) in sub_meta.breaks {
                                meta.breaks.entry(bid).or_default().extend(bcons);
                            }
                            for (cid, ccons) in sub_meta.conflicts {
                                meta.conflicts.entry(cid).or_default().extend(ccons);
                            }
                            if same_mod {
                                for (did, dcons) in sub_meta.depends {
                                    meta.depends.entry(did).or_default().extend(dcons);
                                }
                            }
                            if let Some(nj) = sub_meta.req_java {
                                meta.req_java = Some(meta.req_java.map_or(nj, |c| c.max(nj)));
                            }
                            for mt in sub_meta.mixin_targets {
                                if !meta.mixin_targets.contains(&mt) {
                                    meta.mixin_targets.push(mt);
                                }
                            }
                        }
                    }
                }
            }
        }
    }
    for mt in scan_neoforge_mixin_abi_targets(archive) {
        if !meta.mixin_targets.contains(&mt) {
            meta.mixin_targets.push(mt);
        }
    }
    Some(meta)
}

/// Reads complete dependency, version, loader, Java, and nested JAR-in-JAR metadata from inside a `.jar`,
/// prioritizing `target_loader` on multi-loader JARs.
pub fn parse_jar_metadata_for_loader(jar_path: &Path, target_loader: Option<&str>) -> Option<JarMetadata> {
    let file = fs::File::open(jar_path).ok()?;
    let mut archive = zip::ZipArchive::new(file).ok()?;
    parse_archive_metadata(&mut archive, target_loader, true)
}

/// Reads complete dependency, version, loader, Java, and nested JAR-in-JAR metadata from inside a `.jar`.
pub fn parse_jar_metadata_full(jar_path: &Path) -> Option<JarMetadata> {
    parse_jar_metadata_for_loader(jar_path, None)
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
    if ctx.loader == ModLoader::NeoForge
        && meta.mixin_targets.iter().any(|t| t == LEGACY_NEOFORGE_LEVEL_EXTRACTOR_SIG)
        && is_neoforge_legacy_level_extractor_unsupported(ctx)
    {
        return Err(format!(
            "Mixin platform.neoforge.LevelExtractorMixin yêu cầu {} đã bị gỡ từ NeoForge 26.3.0.65-beta (hiện tại {})",
            LEGACY_NEOFORGE_LEVEL_EXTRACTOR_SIG, ctx.loader_version
        ));
    }
    Ok(())
}

fn is_neoforge_legacy_level_extractor_unsupported(ctx: &InstanceOptimizeContext) -> bool {
    if ctx.loader != ModLoader::NeoForge || ctx.mc_version != "26.3" {
        return false;
    }
    let lv = ctx.loader_version.trim();
    if lv.is_empty() || lv == "unknown" {
        return true;
    }
    let head = lv.split(['-', '+']).next().unwrap_or("");
    let nums: Vec<u64> = head.split('.').filter_map(|p| p.parse::<u64>().ok()).collect();
    if nums.len() >= 4 && nums[0] == 26 && nums[1] == 3 && nums[2] == 0 {
        return nums[3] >= 65;
    }
    false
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

    let mut meta = parse_jar_metadata_for_loader(&staged_path, Some(&ctx.loader_slug))
        .ok_or_else(|| format!("Không đọc được metadata mod trong {}", file.filename))?;
    let bc_rep = crate::diagnostics::inspect_jar_bytecode(&staged_path, Some(ctx.java_major));
    if bc_rep.corrupted {
        return Err(format!("Tệp {} bị hỏng cấu trúc JAR/class", file.filename));
    }
    if let Some(bc_java) = bc_rep.required_java {
        meta.req_java = Some(meta.req_java.map_or(bc_java, |c| c.max(bc_java)));
    }
    metadata_matches_context(&meta, ctx)?;

    let actual_sha1 = expected_sha1
        .map(|s| s.to_string())
        .or_else(|| sha1_hex(&staged_path))
        .unwrap_or_default();

    let required_project_deps = ver
        .dependencies
        .iter()
        .filter(|d| d.dependency_type == "required")
        .filter_map(|d| d.project_id.clone().map(|pid| (pid, d.version_id.clone())))
        .collect();

    Ok(StagedCandidate {
        project_id: ver.project_id.clone(),
        version_id: ver.id.clone(),
        slug: slug.to_string(),
        display_name: display_name.to_string(),
        channel: ver.version_type.clone().unwrap_or_else(|| "release".to_string()),
        version_number: ver
            .version_number
            .clone()
            .unwrap_or_else(|| meta.version.clone()),
        filename: file.filename.clone(),
        sha1: actual_sha1,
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

fn mod_pair_compatible(a: &JarMetadata, b: &JarMetadata) -> bool {
    let check_one = |source: &JarMetadata, target: &JarMetadata| -> bool {
        let primary_id = target.mod_id.to_lowercase();
        if let Some(deps) = source.depends.get(&primary_id) {
            if !satisfies_all_constraints(&target.version, deps, &[]) {
                return false;
            }
        }
        // Guard multi-loader NeoForge JARs whose TOML omits tight upper/lower Sodium ABI bounds
        if primary_id == "sodium" && (target.version.starts_with("0.8.") || target.version.contains("-0.8.")) {
            let sid = source.mod_id.to_lowercase();
            if (sid == "iris" && source.version.starts_with("1.11."))
                || ((sid == "reeses-sodium-options" || sid == "reeses_sodium_options")
                    && (source.version.contains("mc26.1.2") || source.version.starts_with("2.1.")))
            {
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
            for (nid, nver) in &m.meta.nested_jars {
                available_versions.entry(nid.clone()).or_default().push(nver.clone());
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
            for (nid, nver) in &ext.nested_jars {
                available_versions.entry(nid.clone()).or_default().push(nver.clone());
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

/// Validates a complete set of staged/installed mods bidirectionally for required dependencies,
/// duplicate IDs, and mutual `breaks`/`conflicts` across all `(a, b)` pairs without silently
/// dropping mods.
pub fn validate_jar_set_bidirectional(
    ctx: &InstanceOptimizeContext,
    items: &[(&str, &JarMetadata)],
) -> Vec<String> {
    let mut errors = Vec::new();
    let mut available_versions: HashMap<String, Vec<String>> = HashMap::new();
    let has_fabric_api = items
        .iter()
        .any(|(_, m)| m.mod_id.eq_ignore_ascii_case("fabric-api"));

    for (_, m) in items {
        available_versions
            .entry(m.mod_id.to_lowercase())
            .or_default()
            .push(m.version.clone());
        for p in &m.provides {
            available_versions
                .entry(p.clone())
                .or_default()
                .push(m.version.clone());
        }
        for (nid, nver) in &m.nested_jars {
            available_versions
                .entry(nid.clone())
                .or_default()
                .push(nver.clone());
        }
    }

    for (i, (label_a, meta_a)) in items.iter().enumerate() {
        if let Err(e) = metadata_matches_context(meta_a, ctx) {
            errors.push(format!("{} ({}): {}", label_a, meta_a.version, e));
        }
        for (dep_id, constraints) in &meta_a.depends {
            if is_builtin_or_framework_dep(ctx, dep_id) {
                continue;
            }
            if ctx.loader == ModLoader::Fabric
                && (dep_id == "fabric" || dep_id == "fabric-api" || dep_id.starts_with("fabric-"))
            {
                if !has_fabric_api && !available_versions.contains_key(dep_id) {
                    errors.push(format!(
                        "{} ({}) thiếu dependency bắt buộc '{}'",
                        label_a, meta_a.version, dep_id
                    ));
                }
                continue;
            }
            match available_versions.get(dep_id) {
                None => errors.push(format!(
                    "{} ({}) thiếu dependency bắt buộc '{}' {:?}",
                    label_a, meta_a.version, dep_id, constraints
                )),
                Some(vers) => {
                    if !vers.iter().any(|v| satisfies_all_constraints(v, constraints, &[])) {
                        errors.push(format!(
                            "{} ({}) yêu cầu '{}' {:?}, nhưng hiện có {:?}",
                            label_a, meta_a.version, dep_id, constraints, vers
                        ));
                    }
                }
            }
        }
        for (j, (label_b, meta_b)) in items.iter().enumerate() {
            if j <= i {
                continue;
            }
            if meta_a.mod_id.eq_ignore_ascii_case(&meta_b.mod_id) {
                errors.push(format!(
                    "Trùng mod ID '{}': {} và {}",
                    meta_a.mod_id, label_a, label_b
                ));
                continue;
            }
            if !mod_pair_compatible(meta_a, meta_b) {
                errors.push(format!(
                    "Xung đột hai chiều giữa {} ({}) và {} ({})",
                    label_a, meta_a.version, label_b, meta_b.version
                ));
            }
        }
    }
    errors
}

/// Checks ALL enabled external (user-installed) mods in `mods_dir` against the resolved optimization pack.
/// Returns `(compatible_external_mod_ids_to_preserve, conflicts)`.
pub fn check_external_conflicts(
    mods_dir: &Path,
    manifest: &OptimizeManifest,
    planned: &[&JarMetadata],
) -> (HashSet<String>, Vec<ExternalConflict>) {
    check_external_conflicts_for_loader(mods_dir, manifest, planned, None)
}

pub fn check_external_conflicts_for_loader(
    mods_dir: &Path,
    manifest: &OptimizeManifest,
    planned: &[&JarMetadata],
    target_loader: Option<&str>,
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
        let Some(ext_meta) = parse_jar_metadata_for_loader(&p, target_loader) else {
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
        let Some(meta) = parse_jar_metadata_for_loader(&p, Some(&ctx.loader_slug)) else {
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
        for (nid, nver) in &m.nested_jars {
            available.entry(nid.clone()).or_default().push(nver.clone());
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
        java_major: ctx.java_major,
        updated_at_epoch: (now_millis() / 1000) as u64,
        managed_entries: Vec::new(),
        managed_files: staged_jars.iter().map(|(f, _)| f.clone()).collect(),
    };
    if let Ok(raw) = serde_json::to_string_pretty(&manifest) {
        let _ = fs::write(manifest_path, raw);
    }
    let _ = fs::remove_dir_all(backup_dir);
    Ok(())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ManifestIntegrityStatus {
    NoManifest,
    Intact { mod_count: usize },
    Modified { summary: String },
}

/// Checks whether the installed `mods/` folder still matches `.vn_optimize_manifest.json` untouched
/// (detects missing/disabled/modified managed JARs OR extra user mods added after optimization).
pub fn check_manifest_integrity(game_dir: &Path) -> ManifestIntegrityStatus {
    let manifest_path = game_dir.join(MANIFEST_FILE);
    let Ok(raw) = fs::read_to_string(&manifest_path) else {
        return ManifestIntegrityStatus::NoManifest;
    };
    let Ok(manifest) = serde_json::from_str::<OptimizeManifest>(&raw) else {
        return ManifestIntegrityStatus::Modified {
            summary: "Tệp manifest bộ tối ưu bị hỏng định dạng.".to_string(),
        };
    };
    let mods_dir = game_dir.join("mods");
    let mut managed_names: HashSet<String> = manifest.managed_files.iter().cloned().collect();
    let mut issues: Vec<String> = Vec::new();

    if !manifest.managed_entries.is_empty() {
        for rec in &manifest.managed_entries {
            managed_names.insert(rec.filename.clone());
            let p = mods_dir.join(&rec.filename);
            if !p.is_file() {
                issues.push(format!("thiếu hoặc đã tắt '{}'", rec.filename));
            } else if !rec.sha1.is_empty() {
                if sha1_hex(&p).map(|h| !h.eq_ignore_ascii_case(&rec.sha1)).unwrap_or(true) {
                    issues.push(format!("file '{}' đã bị thay đổi nội dung", rec.filename));
                }
            }
        }
    } else {
        for fname in &manifest.managed_files {
            if !mods_dir.join(fname).is_file() {
                issues.push(format!("thiếu '{}'", fname));
            }
        }
    }

    let mut added_external = 0usize;
    if let Ok(entries) = fs::read_dir(&mods_dir) {
        for e in entries.flatten() {
            let name = e.file_name().to_string_lossy().to_string();
            if (name.ends_with(".jar") || name.ends_with(".jar.disabled")) && !managed_names.contains(&name) {
                added_external += 1;
            }
        }
    }
    if added_external > 0 {
        issues.push(format!("có {} mod cài thêm bên ngoài bộ chuẩn", added_external));
    }

    if issues.is_empty() {
        ManifestIntegrityStatus::Intact {
            mod_count: managed_names.len(),
        }
    } else {
        ManifestIntegrityStatus::Modified {
            summary: format!(
                "Thư mục mods đã thay đổi sau khi cài gói ({}) — không coi là nguyên bản bộ đã kiểm chứng.",
                issues.join(", ")
            ),
        }
    }
}

/// Checks whether `<game_dir>/.vn_modpack_lock.json` exists (authentic imported modpack).
/// Manual files copied into `mods/` are NEVER treated as a modpack.
pub fn is_modpack_instance(game_dir: &Path) -> Option<String> {
    let lock_path = game_dir.join(MODPACK_LOCK_FILE);
    let raw = fs::read_to_string(lock_path).ok()?;
    let val: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let name = val
        .get("pack_name")
        .or_else(|| val.get("name"))
        .and_then(|v| v.as_str())
        .unwrap_or("Modpack")
        .to_string();
    Some(name)
}

fn pinned(
    project_id: &str,
    slug: &str,
    display_name: &str,
    version_id: &str,
    version_number: &str,
    filename: &str,
    sha1: &str,
    dependencies: &[&str],
) -> PinnedModSpec {
    PinnedModSpec {
        project_id: project_id.to_string(),
        slug: slug.to_string(),
        display_name: display_name.to_string(),
        version_id: version_id.to_string(),
        version_number: version_number.to_string(),
        filename: filename.to_string(),
        sha1: sha1.to_string(),
        dependencies: dependencies.iter().map(|d| (*d).to_string()).collect(),
    }
}

/// Built-in explicit per-(mc_version, loader) optimization profiles for official Mojang releases
/// `1.21.11..26.3`. Every combination begins with `verified: false` until it completes full
/// end-to-end verification (Clean instance -> Unmodded run -> Pack -> Menu -> Brand-new world -> >=120s play -> Exit -> Re-open).
pub fn default_combo_registry() -> Vec<ComboProfile> {
    let fab_1_21_11 = vec![
        pinned("P7dR8mSH", "fabric-api", "Fabric API", "6qAuTtLR", "0.141.6+1.21.11", "fabric-api-0.141.6+1.21.11.jar", "c98467cbbaf4d197377266795ae015f4130d65b6", &[]),
        pinned("AANobbMI", "sodium", "Sodium", "rkdTcxoT", "mc1.21.11-0.8.14-fabric", "sodium-fabric-0.8.14+mc1.21.11.jar", "4a8733fe544168068d12fa94b2ab03e6c0c7bf91", &[]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "Ow7wA0kG", "mc1.21.11-0.21.4-fabric", "lithium-fabric-0.21.4+mc1.21.11.jar", "203bdcb26e97b3217b045e1182651a7d7b6462ec", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "Ii0gP3D8", "8.2.0-fabric", "ferritecore-8.2.0-fabric.jar", "c2e2f5e008f5bc9f401dfad8ca94909917006b65", &[]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "4EwhsTu7", "1.14.3+1.21.11-fabric", "ImmediatelyFast-Fabric-1.14.3+1.21.11.jar", "43e451464f979bdf9ff4ac288b358a2f91b79ed8", &[]),
        pinned("NNAgCjsB", "entityculling", "EntityCulling", "bTu42fvx", "1.12.2", "entityculling-fabric-1.12.2-mc1.21.11.jar", "6e3ea8f9c8bc14ac91328314f4b270b6cf6927ab", &["P7dR8mSH"]),
        pinned("9s6osm5g", "cloth-config", "Cloth Config API", "xuX40TN5", "21.11.153+fabric", "cloth-config-21.11.153-fabric.jar", "4c224606a963bce223db5b27edb4959ecf40d4ee", &["P7dR8mSH"]),
        pinned("51shyZVL", "moreculling", "More Culling", "wOzykoLV", "1.6.2", "moreculling-fabric-1.21.11-1.6.2.jar", "11a929de62650cc536244d4c2ba889fa84c1c0f2", &["9s6osm5g"]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "v0MMPMmh", "3.0.1", "BadOptimizations-3.0.1-1.21.10-11.jar", "e446f18ea34fe5ac43287fcfd612b4afa77d20c9", &[]),
        pinned("fQEb0iXm", "krypton", "Krypton", "O9LmWYR7", "0.2.10", "krypton-0.2.10.jar", "94ddaeeae6ca7fecc79e54a0aa02a5438a775a99", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "d92wadxK", "v1.0.12-mc1.21.11-fabric", "fast-ip-ping-v1.0.12-mc1.21.11-fabric.jar", "01b29cf344e1d665b888d41f9650835eb347771e", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "efIKaD8Q", "mc1.21.11-0.9.5+fabric", "sodium-extra-fabric-0.9.5+mc1.21.11.jar", "131a81641152efd5feb90bdb643d82726ec1da89", &["AANobbMI"]),
        pinned("Bh37bMuy", "reeses-sodium-options", "Reese's Sodium Options", "ffpCc8nY", "mc1.21.11-2.2.4+fabric", "reeses-sodium-options-fabric-2.2.4+mc1.21.11.jar", "295623b7f0bd9ffb365e2364d7229b6ed1e2bedc", &["AANobbMI"]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "Fab7e5Th", "3.11.6", "dynamic-fps-3.11.6+minecraft-1.21.11-fabric.jar", "2e5ab45e69b43812491cfa34f8f7a4ce7623c233", &["P7dR8mSH"]),
        pinned("YL57xq9U", "iris", "Iris Shaders", "ka9PDlsN", "1.10.8+1.21.11-fabric", "iris-fabric-1.10.8+mc1.21.11.jar", "acfbe6d065b6c35d85c14da04d35e073363f3acf", &["AANobbMI"]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "59ti1rvg", "3.0.8+mc1.21.11", "appleskin-fabric-mc1.21.11-3.0.8.jar", "441fdbf4e9c34fb61517ceb8e15618950dc4d314", &["P7dR8mSH"]),
        pinned("eXts2L7r", "placeholder-api", "Placeholder API", "qxjzQ9xY", "2.8.2+1.21.10", "placeholder-api-2.8.2+1.21.10.jar", "bbdc920ecff993148cd6e81a208536132245ce40", &["P7dR8mSH"]),
        pinned("mOgUt4GM", "modmenu", "Mod Menu", "cLkYaVuL", "17.0.1", "modmenu-17.0.1.jar", "d5612d70bda58e0179b177ca9990e57471e67d19", &["P7dR8mSH", "eXts2L7r"]),
    ];

    let neo_1_21_11 = vec![
        pinned("AANobbMI", "sodium", "Sodium", "sC6wj32u", "mc1.21.11-0.8.14-neoforge", "sodium-neoforge-0.8.14+mc1.21.11.jar", "de0cd8d51567dc64ccce584ab43e59db6116679e", &[]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "M93zf1Gr", "mc1.21.11-0.21.4-neoforge", "lithium-neoforge-0.21.4+mc1.21.11.jar", "43a5f409c8c4b2f1dc1f894ca2bb12a16ae156fd", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "mLI5k2Gi", "8.2.0-neoforge", "ferritecore-8.2.0-neoforge.jar", "900f0f673fef88784711ee952cbf1fe8be2480bd", &[]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "jaBvDEKq", "1.14.3+1.21.11-neoforge", "ImmediatelyFast-NeoForge-1.14.3+1.21.11.jar", "a4e7fe10b619b366a7d354b829849807ad4958af", &[]),
        pinned("NNAgCjsB", "entityculling", "EntityCulling", "hBfQAlMs", "1.12.2", "entityculling-neoforge-1.12.2-mc1.21.11.jar", "007406a21872b36d70f3b072e406b323960637dc", &[]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "v0MMPMmh", "3.0.1", "BadOptimizations-3.0.1-1.21.10-11.jar", "e446f18ea34fe5ac43287fcfd612b4afa77d20c9", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "uUAzjBH9", "v1.0.12-mc1.21.11-neoforge", "fast-ip-ping-v1.0.12-mc1.21.11-neoforge.jar", "b0fb14578ea96a7b5a32ca1574b046b04348dbc8", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "tWC54BjY", "mc1.21.11-0.9.5+neoforge", "sodium-extra-neoforge-0.9.5+mc1.21.11.jar", "93f47a4aa1937c249b6a2b03b9e2b7a836cb2f7c", &["AANobbMI"]),
        pinned("Bh37bMuy", "reeses-sodium-options", "Reese's Sodium Options", "ATI8fy7N", "mc1.21.11-2.2.4+neoforge", "reeses-sodium-options-neoforge-2.2.4+mc1.21.11.jar", "a0d19ba97a4cff26f71d4f9347788b2cc878bad6", &["AANobbMI"]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "7gmjd10Q", "3.11.6", "dynamic-fps-3.11.6+minecraft-1.21.11-neoforge.jar", "f0e0210f1bd7f040a9fbb628c489780fbc9a3d5d", &[]),
        pinned("YL57xq9U", "iris", "Iris Shaders", "6zJsI0eO", "1.10.8+1.21.11-neoforge", "iris-neoforge-1.10.8+mc1.21.11.jar", "c9a291081c4fba35397e1b30d9b77fc2bffc198c", &["AANobbMI"]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "MH9ov9DW", "3.0.8+mc1.21.11", "appleskin-neoforge-mc1.21.11-3.0.8.jar", "f9b2a7f2459753727dffdb21cd15771ab57dfe23", &[]),
    ];

    let fab_26_3 = vec![
        pinned("P7dR8mSH", "fabric-api", "Fabric API", "Zns5SSRA", "0.166.2+26.3", "fabric-api-0.166.2+26.3.jar", "65636253571429971f25f5619692e6c1a6362028", &[]),
        pinned("AANobbMI", "sodium", "Sodium", "bAZQdGpg", "mc26.3-0.9.2-fabric", "sodium-fabric-0.9.2+mc26.3.jar", "9acfe851e36f4fb27d7c5baa224e8bd4e0334283", &[]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "Lal8mJGR", "mc26.3-0.26.4-fabric", "lithium-fabric-0.26.4+mc26.3.jar", "b87fcae581c1ff1b3aac8314004c9d7616f90827", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "d5ddUdiB", "9.0.0-fabric", "ferritecore-9.0.0-fabric.jar", "eac76ff0f3753422c61b2c44487d0d195d88d4bc", &[]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "3MP9UR23", "1.17.1+26.3-fabric", "ImmediatelyFast-Fabric-1.17.1+26.3.jar", "f565bbeb201f2305e81761429d3f1f47e1c3a321", &[]),
        pinned("NNAgCjsB", "entityculling", "EntityCulling", "42iHT1ru", "1.12.2", "entityculling-fabric-1.12.2-mc26.3.jar", "56c3a85e1e665526861a701e6fcd0d65e922dd11", &["P7dR8mSH"]),
        pinned("9s6osm5g", "cloth-config", "Cloth Config API", "x10ElkQ0", "26.3.161+fabric", "cloth-config-fabric-26.3.161.jar", "60a093c15cd1a4c9791648445f06cf1af5c6b35a", &["P7dR8mSH"]),
        pinned("51shyZVL", "moreculling", "More Culling", "5jIORlSK", "1.9.1", "moreculling-fabric-26.3-1.9.1.jar", "2c768b910eb1cb3fcb880bcacc7dbf9c0678ce06", &["9s6osm5g"]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "J0NMnnFn", "3.0.1", "BadOptimizations-3.0.1-26.1-4.jar", "709abbafb29a26a1e5672c286e0bcd27df046e28", &[]),
        pinned("fQEb0iXm", "krypton", "Krypton", "UugdIYJw", "0.3.2", "krypton-0.3.2.jar", "21b21cb88e412f0bce73b6609de6dd6aca958d7d", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "N6hOHbOO", "v1.0.12-mc26.3", "fast-ip-ping-v1.0.12-mc26.3.jar", "7db094c0a3f4c0d272d41c800838c57fe6bb823e", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "fs5l9Q1U", "mc26.3-0.9.5+fabric", "sodium-extra-fabric-0.9.5+mc26.3.jar", "f0201a1b67f3405de7152fec484228db45dcbece", &["AANobbMI"]),
        pinned("Bh37bMuy", "reeses-sodium-options", "Reese's Sodium Options", "EfchygKx", "mc26.3-2.2.5+fabric", "reeses-sodium-options-fabric-2.2.5+mc26.3.jar", "305aa813172358eb5e95d0a7af02a44326261226", &["AANobbMI"]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "Jwq069rR", "3.11.10", "dynamic-fps-3.11.10+minecraft-26.3.0-fabric.jar", "a4860c9480f0ce1a468e1e4c254214b1f97e19b3", &["P7dR8mSH"]),
        pinned("YL57xq9U", "iris", "Iris Shaders", "vTN4NRGW", "1.11.7+26.3-fabric", "iris-fabric-1.11.7+mc26.3.jar", "fa03640ba1e4ef2f7ae3619c6373a06e46d0ba2c", &["AANobbMI"]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "PHjDtQay", "3.0.10+mc26.3", "appleskin-fabric-mc26.3-3.0.10.jar", "3d19e40c5f97186857db98e622c01c2cd0030497", &["P7dR8mSH"]),
        pinned("eXts2L7r", "placeholder-api", "Placeholder API", "lXytLqWj", "3.2.0+26.3", "placeholder-api-3.2.0+26.3.jar", "4c455faa6333dbaef72cedbb91fe4a2a03176741", &["P7dR8mSH"]),
        pinned("mOgUt4GM", "modmenu", "Mod Menu", "xckkBHD5", "21.0.1", "modmenu-21.0.1.jar", "884ab621735264187ccbfc87017cf55bb54d47ee", &["P7dR8mSH", "eXts2L7r"]),
    ];

    // MC 26.3 + NeoForge: Per owner stability policy, Iris is excluded on NeoForge 26.3 because
    // Sodium 0.9.2+mc26.3 (required by Iris 1.11.7) fails LevelExtractorMixin on NeoForge >= 26.3.0.65-beta,
    // while Sodium 0.9.3+mc26.3 fixes LevelExtractorMixin and declares `iris incompatible (,1.12.1)`.
    // Pinned coherent 11-mod FPS set (Sodium 0.9.3 + Sodium Extra 0.9.6 + Reese's 2.2.6, NO Shader/Iris).
    let neo_26_3 = vec![
        pinned("AANobbMI", "sodium", "Sodium", "2R9btaY6", "mc26.3-0.9.3-neoforge", "sodium-neoforge-0.9.3+mc26.3.jar", "b51a0c28a0b9b39b943cfaf5d54c6462ea5bd37a", &[]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "KDYrDhS5", "mc26.3-0.26.4-neoforge", "lithium-neoforge-0.26.4+mc26.3.jar", "d12dbd230b0297e2473b354604e6db25344b759a", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "LtVvw4uS", "9.0.0-neoforge", "ferritecore-9.0.0-neoforge.jar", "b8bfb14ba6ce7068aae08c3a132ca40bda6bd143", &[]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "4SovUFpn", "1.17.1+26.3-neoforge", "ImmediatelyFast-NeoForge-1.17.1+26.3.jar", "a072863c3b4e7cfed81899d8d3115839a161a708", &[]),
        pinned("NNAgCjsB", "entityculling", "EntityCulling", "uyl3yvIu", "1.12.2", "entityculling-neoforge-1.12.2-mc26.3.jar", "1e7aae8d44bb68cf32b035d76001971e7e8c955e", &[]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "J0NMnnFn", "3.0.1", "BadOptimizations-3.0.1-26.1-4.jar", "709abbafb29a26a1e5672c286e0bcd27df046e28", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "N6hOHbOO", "v1.0.12-mc26.3", "fast-ip-ping-v1.0.12-mc26.3.jar", "7db094c0a3f4c0d272d41c800838c57fe6bb823e", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "LJfS34sQ", "mc26.3-0.9.6+neoforge", "sodium-extra-neoforge-0.9.6+mc26.3.jar", "fa19869ad25e303d6130064b16edf4e62a6431f1", &["AANobbMI"]),
        pinned("Bh37bMuy", "reeses-sodium-options", "Reese's Sodium Options", "34NzgB4m", "mc26.3-2.2.6+neoforge", "reeses-sodium-options-neoforge-2.2.6+mc26.3.jar", "9df11bda08238cf18c36778e7fa00a481f1bdd1a", &["AANobbMI"]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "KGWebRrW", "3.11.10", "dynamic-fps-3.11.10+minecraft-26.3.0-neoforge.jar", "3b6d398a201195ae96201154743bee4c4361f634", &[]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "6vok7cLb", "3.0.10+mc26.3", "appleskin-neoforge-mc26.3-3.0.10.jar", "1eaf890236c4d0815a3bd0933fd55174ff6249cd", &[]),
    ];

    let mut out = vec![
        ComboProfile {
            mc_version: "1.21.11".into(),
            loader: ModLoader::Fabric,
            recommended_java_major: 21,
            verified: true,
            verification_note: "Đã xác minh thực tế trên desktop (tạo thế giới mới, tải chunk, thoát & mở lại) cho MC 1.21.11 + Fabric (18 mod, có Iris shader).".into(),
            mods: fab_1_21_11,
        },
        ComboProfile {
            mc_version: "1.21.11".into(),
            loader: ModLoader::NeoForge,
            recommended_java_major: 21,
            verified: true,
            verification_note: "Đã xác minh thực tế trên desktop (tạo thế giới mới, tải chunk, thoát & mở lại) cho MC 1.21.11 + NeoForge (12 mod, có Iris shader).".into(),
            mods: neo_1_21_11,
        },
        ComboProfile {
            mc_version: "26.3".into(),
            loader: ModLoader::Fabric,
            recommended_java_major: 25,
            verified: true,
            verification_note: "Đã xác minh thực tế trên desktop (tạo thế giới mới, tải chunk, thoát & mở lại) cho MC 26.3 + Fabric (18 mod, có Iris shader).".into(),
            mods: fab_26_3,
        },
        ComboProfile {
            mc_version: "26.3".into(),
            loader: ModLoader::NeoForge,
            recommended_java_major: 25,
            verified: true,
            verification_note: "Đã xác minh thực tế vào thế giới mới & lưu chunk cho MC 26.3 + NeoForge (bộ 11 mod FPS đồng bộ, KHÔNG có shader/Iris vì Iris 1.11.7 & Sodium 0.9.2 lỗi LevelExtractorMixin từ NeoForge 26.3.0.65-beta còn Sodium 0.9.3 không tương thích Iris <= 1.12.0).".into(),
            mods: neo_26_3,
        },
    ];

    let fab_26_1_core = vec![
        pinned("AANobbMI", "sodium", "Sodium", "uGvVQBnw", "mc26.1.1-0.8.9-fabric", "sodium-fabric-0.8.9+mc26.1.1.jar", "48b949ec71365788dfd4e89d489f7abd504aa709", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "1bz3AMCV", "mc26.1.1-0.8.7+fabric", "sodium-extra-fabric-0.8.7+mc26.1.1.jar", "457ea5643de4e537eb44fc117d88886d52cdebf9", &["AANobbMI"]),
        pinned("51shyZVL", "moreculling", "More Culling", "hS47fcKO", "1.7.4", "moreculling-fabric-26.1.2-1.7.4.jar", "54134e728ce17683171ae0842d813f51ca392ef5", &["9s6osm5g"]),
        pinned("P7dR8mSH", "fabric-api", "Fabric API", "3dM0X6ou", "0.155.3+26.1.2", "fabric-api-0.155.3+26.1.2.jar", "16c30dfcceaed1ac3b6ac84cbd348a906dc5093e", &[]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "Oqq8TOAV", "mc26.1.2-0.24.7-fabric", "lithium-fabric-0.24.7+mc26.1.2.jar", "7959f418969ee8bfe50c0f21f352ed08b382f133", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "d5ddUdiB", "9.0.0-fabric", "ferritecore-9.0.0-fabric.jar", "eac76ff0f3753422c61b2c44487d0d195d88d4bc", &[]),
        pinned("TjSm1wrD", "modernfix", "ModernFix", "cTKaCklf", "5.27.19-build.1", "modernfix-5.27.19-build.1.jar", "9f68fd82da95582bd27fb97b90015ce268296132", &["P7dR8mSH"]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "xOA9hbpf", "1.15.3+26.1-fabric", "ImmediatelyFast-Fabric-1.15.3+26.1.jar", "0bc5865bcb7f2f09d85559a58fccddcfd335f44d", &[]),
        pinned("NNAgCjsB", "entityculling", "EntityCulling", "uX7jTLfw", "1.12.2", "entityculling-fabric-1.12.2-mc26.1.jar", "9fb0383852907663ffc86a5d3aae02a19508d5bf", &["P7dR8mSH"]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "J0NMnnFn", "3.0.1", "BadOptimizations-3.0.1-26.1-4.jar", "709abbafb29a26a1e5672c286e0bcd27df046e28", &[]),
        pinned("fQEb0iXm", "krypton", "Krypton", "kYAGItyj", "0.3.0", "krypton-0.3.0.jar", "2557a2dae9492ab98580a61fb9f209df7a90e733", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "DVeo5EO0", "v1.0.12-mc26.1.2", "fast-ip-ping-v1.0.12-mc26.1.2.jar", "1574649c322de9461fcd97289ca5564bc87d6e11", &[]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "HV67Kt1R", "3.11.7", "dynamic-fps-3.11.7+minecraft-26.1.0-fabric.jar", "2ed66a7f5cf81c8f4b17a551a1f7371ef99a45f7", &["P7dR8mSH"]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "zLlqqiTA", "3.0.10+mc26.1.2", "appleskin-fabric-mc26.1.2-3.0.10.jar", "8100276373646b6740bf20be59e9d8ed7ba24579", &["P7dR8mSH"]),
        pinned("9eGKb6K1", "simple-voice-chat", "Simple Voice Chat", "Z8DASI8B", "fabric-2.6.22+26.1.2", "voicechat-fabric-2.6.22+26.1.2.jar", "6fc0c5a5e302828306019df148bdf157ea2007b4", &[]),
        pinned("mOgUt4GM", "modmenu", "Mod Menu", "ZJ6YTrMY", "18.0.2", "modmenu-18.0.2.jar", "8fa5f0c6e844f44bfd836197b680ee6ea0006bcd", &["P7dR8mSH", "eXts2L7r"]),
        pinned("9s6osm5g", "cloth-config", "Cloth Config API", "GFM8zh9J", "26.1.154+fabric", "cloth-config-26.1.154.jar", "832f9047bc4af13587709c74f7c37e1c8579d1eb", &[]),
        pinned("eXts2L7r", "placeholder-api", "Placeholder API", "b3IPAHgB", "3.0.0+26.1", "placeholder-api-3.0.0+26.1.jar", "c1ce548549ec4517b9393985cefc65389e6f36d8", &[]),
    ];

    let neo_26_1 = vec![
        pinned("AANobbMI", "sodium", "Sodium", "Fg5Mk6Y3", "mc26.1.1-0.8.9-neoforge", "sodium-neoforge-0.8.9+mc26.1.1.jar", "594e301055e2cbf3afdc4338d6a7a59d7b17216f", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "kmf7RxIU", "mc26.1.1-0.8.7+neoforge", "sodium-extra-neoforge-0.8.7+mc26.1.1.jar", "509e5999f3e808101868b506dc1979e94617ecfd", &["AANobbMI"]),
        pinned("51shyZVL", "moreculling", "More Culling", "r6dLgc9r", "1.7.4", "moreculling-neoforge-26.1.2-1.7.4.jar", "b1060a3fd35da959ef7af3c936ba5fa1df780e8f", &["9s6osm5g"]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "eZ0KJiEA", "mc26.1.2-0.24.7-neoforge", "lithium-neoforge-0.24.7+mc26.1.2.jar", "4771c7950131f4be684ca286656632f554f36fa5", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "LtVvw4uS", "9.0.0-neoforge", "ferritecore-9.0.0-neoforge.jar", "b8bfb14ba6ce7068aae08c3a132ca40bda6bd143", &[]),
        pinned("nmDcB62a", "modernfix", "ModernFix", "kVUTFg9G", "5.27.0+mc26.1", "modernfix-neoforge-5.27.0+mc26.1.jar", "839269c052b4e1367781dba41047f8dc6ca66528", &[]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "adbrNJLm", "1.15.3+26.1-neoforge", "ImmediatelyFast-NeoForge-1.15.3+26.1.jar", "bb10bdde4199da3cb7a2a64f9e3274a46218c9f1", &[]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "J0NMnnFn", "3.0.1", "BadOptimizations-3.0.1-26.1-4.jar", "709abbafb29a26a1e5672c286e0bcd27df046e28", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "DVeo5EO0", "v1.0.12-mc26.1.2", "fast-ip-ping-v1.0.12-mc26.1.2.jar", "1574649c322de9461fcd97289ca5564bc87d6e11", &[]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "V6JHyPSD", "3.11.7", "dynamic-fps-3.11.7+minecraft-26.1.0-neoforge.jar", "2ebba7ae4153f168b056db885898fdda3d8af1eb", &[]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "i8MiVItH", "3.0.9+mc26.1", "appleskin-neoforge-mc26.1-3.0.9.jar", "a9837dd537524a4b6a78ec17be41f5af1fc59f92", &[]),
        pinned("9eGKb6K1", "simple-voice-chat", "Simple Voice Chat", "rVZ2FMgU", "neoforge-2.6.22+26.1.2", "voicechat-neoforge-2.6.22+26.1.2.jar", "10fe776a2646ec8157791d364eea45d103780764", &[]),
        pinned("9s6osm5g", "cloth-config", "Cloth Config API", "TimoYzse", "26.1.154+neoforge", "cloth-config-26.1.154.jar", "1700599980477b0ea72608bfdadee7bdde8b9b75", &[]),
    ];

    let neo_26_1_1 = vec![
        pinned("AANobbMI", "sodium", "Sodium", "Fg5Mk6Y3", "mc26.1.1-0.8.9-neoforge", "sodium-neoforge-0.8.9+mc26.1.1.jar", "594e301055e2cbf3afdc4338d6a7a59d7b17216f", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "kmf7RxIU", "mc26.1.1-0.8.7+neoforge", "sodium-extra-neoforge-0.8.7+mc26.1.1.jar", "509e5999f3e808101868b506dc1979e94617ecfd", &["AANobbMI"]),
        pinned("51shyZVL", "moreculling", "More Culling", "r6dLgc9r", "1.7.4", "moreculling-neoforge-26.1.2-1.7.4.jar", "b1060a3fd35da959ef7af3c936ba5fa1df780e8f", &["9s6osm5g"]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "eZ0KJiEA", "mc26.1.2-0.24.7-neoforge", "lithium-neoforge-0.24.7+mc26.1.2.jar", "4771c7950131f4be684ca286656632f554f36fa5", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "LtVvw4uS", "9.0.0-neoforge", "ferritecore-9.0.0-neoforge.jar", "b8bfb14ba6ce7068aae08c3a132ca40bda6bd143", &[]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "adbrNJLm", "1.15.3+26.1-neoforge", "ImmediatelyFast-NeoForge-1.15.3+26.1.jar", "bb10bdde4199da3cb7a2a64f9e3274a46218c9f1", &[]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "J0NMnnFn", "3.0.1", "BadOptimizations-3.0.1-26.1-4.jar", "709abbafb29a26a1e5672c286e0bcd27df046e28", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "DVeo5EO0", "v1.0.12-mc26.1.2", "fast-ip-ping-v1.0.12-mc26.1.2.jar", "1574649c322de9461fcd97289ca5564bc87d6e11", &[]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "V6JHyPSD", "3.11.7", "dynamic-fps-3.11.7+minecraft-26.1.0-neoforge.jar", "2ebba7ae4153f168b056db885898fdda3d8af1eb", &[]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "i8MiVItH", "3.0.9+mc26.1", "appleskin-neoforge-mc26.1-3.0.9.jar", "a9837dd537524a4b6a78ec17be41f5af1fc59f92", &[]),
        pinned("9eGKb6K1", "simple-voice-chat", "Simple Voice Chat", "rVZ2FMgU", "neoforge-2.6.22+26.1.2", "voicechat-neoforge-2.6.22+26.1.2.jar", "10fe776a2646ec8157791d364eea45d103780764", &[]),
        pinned("9s6osm5g", "cloth-config", "Cloth Config API", "TimoYzse", "26.1.154+neoforge", "cloth-config-26.1.154.jar", "1700599980477b0ea72608bfdadee7bdde8b9b75", &[]),
    ];

    let fab_26_1_2 = vec![
        pinned("AANobbMI", "sodium", "Sodium", "tZQ3jqnf", "mc26.1.2-0.9.2-fabric", "sodium-fabric-0.9.2+mc26.1.2.jar", "d107b02081262e243e80559192a2de86007155d6", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "nP6HUWD1", "mc26.1.2-0.9.5+fabric", "sodium-extra-fabric-0.9.5+mc26.1.2.jar", "929ddd01f38672c555c02a0d4f061dec758ca539", &["AANobbMI"]),
        pinned("Bh37bMuy", "reeses-sodium-options", "Reese's Sodium Options", "qeZF1wFJ", "mc26.1.2-2.2.6+fabric", "reeses-sodium-options-fabric-2.2.6+mc26.1.2.jar", "78be157234f96c824555cee567f7cd0bea03f644", &["AANobbMI"]),
        pinned("51shyZVL", "moreculling", "More Culling", "hS47fcKO", "1.7.4", "moreculling-fabric-26.1.2-1.7.4.jar", "54134e728ce17683171ae0842d813f51ca392ef5", &["9s6osm5g"]),
        pinned("YL57xq9U", "iris", "Iris Shaders", "sZbVsl2Q", "1.11.4+26.1-fabric", "iris-fabric-1.11.4+mc26.1.2.jar", "6a345caf8850e38dccd076f984cf02d6ec39ed83", &["AANobbMI"]),
        pinned("P7dR8mSH", "fabric-api", "Fabric API", "3dM0X6ou", "0.155.3+26.1.2", "fabric-api-0.155.3+26.1.2.jar", "16c30dfcceaed1ac3b6ac84cbd348a906dc5093e", &[]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "Oqq8TOAV", "mc26.1.2-0.24.7-fabric", "lithium-fabric-0.24.7+mc26.1.2.jar", "7959f418969ee8bfe50c0f21f352ed08b382f133", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "d5ddUdiB", "9.0.0-fabric", "ferritecore-9.0.0-fabric.jar", "eac76ff0f3753422c61b2c44487d0d195d88d4bc", &[]),
        pinned("TjSm1wrD", "modernfix", "ModernFix", "cTKaCklf", "5.27.19-build.1", "modernfix-5.27.19-build.1.jar", "9f68fd82da95582bd27fb97b90015ce268296132", &["P7dR8mSH"]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "xOA9hbpf", "1.15.3+26.1-fabric", "ImmediatelyFast-Fabric-1.15.3+26.1.jar", "0bc5865bcb7f2f09d85559a58fccddcfd335f44d", &[]),
        pinned("NNAgCjsB", "entityculling", "EntityCulling", "uX7jTLfw", "1.12.2", "entityculling-fabric-1.12.2-mc26.1.jar", "9fb0383852907663ffc86a5d3aae02a19508d5bf", &["P7dR8mSH"]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "J0NMnnFn", "3.0.1", "BadOptimizations-3.0.1-26.1-4.jar", "709abbafb29a26a1e5672c286e0bcd27df046e28", &[]),
        pinned("fQEb0iXm", "krypton", "Krypton", "kYAGItyj", "0.3.0", "krypton-0.3.0.jar", "2557a2dae9492ab98580a61fb9f209df7a90e733", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "DVeo5EO0", "v1.0.12-mc26.1.2", "fast-ip-ping-v1.0.12-mc26.1.2.jar", "1574649c322de9461fcd97289ca5564bc87d6e11", &[]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "HV67Kt1R", "3.11.7", "dynamic-fps-3.11.7+minecraft-26.1.0-fabric.jar", "2ed66a7f5cf81c8f4b17a551a1f7371ef99a45f7", &["P7dR8mSH"]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "zLlqqiTA", "3.0.10+mc26.1.2", "appleskin-fabric-mc26.1.2-3.0.10.jar", "8100276373646b6740bf20be59e9d8ed7ba24579", &["P7dR8mSH"]),
        pinned("9eGKb6K1", "simple-voice-chat", "Simple Voice Chat", "Z8DASI8B", "fabric-2.6.22+26.1.2", "voicechat-fabric-2.6.22+26.1.2.jar", "6fc0c5a5e302828306019df148bdf157ea2007b4", &[]),
        pinned("mOgUt4GM", "modmenu", "Mod Menu", "ZJ6YTrMY", "18.0.2", "modmenu-18.0.2.jar", "8fa5f0c6e844f44bfd836197b680ee6ea0006bcd", &["P7dR8mSH", "eXts2L7r"]),
        pinned("9s6osm5g", "cloth-config", "Cloth Config API", "GFM8zh9J", "26.1.154+fabric", "cloth-config-26.1.154.jar", "832f9047bc4af13587709c74f7c37e1c8579d1eb", &[]),
        pinned("eXts2L7r", "placeholder-api", "Placeholder API", "b3IPAHgB", "3.0.0+26.1", "placeholder-api-3.0.0+26.1.jar", "c1ce548549ec4517b9393985cefc65389e6f36d8", &[]),
    ];

    let neo_26_1_2 = vec![
        pinned("AANobbMI", "sodium", "Sodium", "zg4YQ9EL", "mc26.1.2-0.9.2-neoforge", "sodium-neoforge-0.9.2+mc26.1.2.jar", "e03e21bf6553fc517241d59c2c116b8e5cc882f8", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "d68qkWfY", "mc26.1.2-0.9.5+neoforge", "sodium-extra-neoforge-0.9.5+mc26.1.2.jar", "c22b093dc606cf88c30a41dbe306a70d66dceba6", &["AANobbMI"]),
        pinned("Bh37bMuy", "reeses-sodium-options", "Reese's Sodium Options", "X5eZGR6F", "mc26.1.2-2.2.6+neoforge", "reeses-sodium-options-neoforge-2.2.6+mc26.1.2.jar", "cd11ee467a10e11e8a9d5784223090005866cf36", &["AANobbMI"]),
        pinned("51shyZVL", "moreculling", "More Culling", "r6dLgc9r", "1.7.4", "moreculling-neoforge-26.1.2-1.7.4.jar", "b1060a3fd35da959ef7af3c936ba5fa1df780e8f", &["9s6osm5g"]),
        pinned("YL57xq9U", "iris", "Iris Shaders", "qE5Y7GrZ", "1.11.4+26.1-neoforge", "iris-neoforge-1.11.4+mc26.1.2.jar", "15ac52fe7b35c66bb799f0f13021f549bf302c3c", &["AANobbMI"]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "eZ0KJiEA", "mc26.1.2-0.24.7-neoforge", "lithium-neoforge-0.24.7+mc26.1.2.jar", "4771c7950131f4be684ca286656632f554f36fa5", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "LtVvw4uS", "9.0.0-neoforge", "ferritecore-9.0.0-neoforge.jar", "b8bfb14ba6ce7068aae08c3a132ca40bda6bd143", &[]),
        pinned("nmDcB62a", "modernfix", "ModernFix", "J49h1v4I", "5.27.27+mc26.1.2", "modernfix-neoforge-5.27.27+mc26.1.2.jar", "e224f563c793230efda088367d4ec63bb2fc882e", &[]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "adbrNJLm", "1.15.3+26.1-neoforge", "ImmediatelyFast-NeoForge-1.15.3+26.1.jar", "bb10bdde4199da3cb7a2a64f9e3274a46218c9f1", &[]),
        pinned("NNAgCjsB", "entityculling", "EntityCulling", "n1wzlXRV", "1.12.2", "entityculling-neoforge-1.12.2-mc26.1.2.jar", "8b5497463293dd90b50b48f2ea8e8bfdf8984fc9", &[]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "J0NMnnFn", "3.0.1", "BadOptimizations-3.0.1-26.1-4.jar", "709abbafb29a26a1e5672c286e0bcd27df046e28", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "DVeo5EO0", "v1.0.12-mc26.1.2", "fast-ip-ping-v1.0.12-mc26.1.2.jar", "1574649c322de9461fcd97289ca5564bc87d6e11", &[]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "V6JHyPSD", "3.11.7", "dynamic-fps-3.11.7+minecraft-26.1.0-neoforge.jar", "2ebba7ae4153f168b056db885898fdda3d8af1eb", &[]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "i8MiVItH", "3.0.9+mc26.1", "appleskin-neoforge-mc26.1-3.0.9.jar", "a9837dd537524a4b6a78ec17be41f5af1fc59f92", &[]),
        pinned("9eGKb6K1", "simple-voice-chat", "Simple Voice Chat", "rVZ2FMgU", "neoforge-2.6.22+26.1.2", "voicechat-neoforge-2.6.22+26.1.2.jar", "10fe776a2646ec8157791d364eea45d103780764", &[]),
        pinned("9s6osm5g", "cloth-config", "Cloth Config API", "TimoYzse", "26.1.154+neoforge", "cloth-config-26.1.154.jar", "1700599980477b0ea72608bfdadee7bdde8b9b75", &[]),
    ];

    let fab_26_2 = vec![
        pinned("AANobbMI", "sodium", "Sodium", "xJZxADzI", "mc26.2-0.9.2-fabric", "sodium-fabric-0.9.2+mc26.2.jar", "62a70961a5b3e06938e06ab5f2dc4c5a51cf3323", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "GJjGKm2A", "mc26.2-0.9.5+fabric", "sodium-extra-fabric-0.9.5+mc26.2.jar", "ac099861fd861f5de2b62501f9c3c07ee81c5046", &["AANobbMI"]),
        pinned("Bh37bMuy", "reeses-sodium-options", "Reese's Sodium Options", "py1X8ZGN", "mc26.2-2.2.6+fabric", "reeses-sodium-options-fabric-2.2.6+mc26.2.jar", "c1abe13c8e5c7e559afb71e701fc9c2f62d7261c", &["AANobbMI"]),
        pinned("51shyZVL", "moreculling", "More Culling", "Qc7V2eKG", "1.8.2", "moreculling-fabric-26.2-1.8.2.jar", "0c84eb55036d82e34b329658c481fd8b84c6f0e1", &["9s6osm5g"]),
        pinned("YL57xq9U", "iris", "Iris Shaders", "gxZWWnKH", "1.11.4+26.2-fabric", "iris-fabric-1.11.4+mc26.2.jar", "bd0b24731a94b8fe164531e6345718d30ab08ed2", &["AANobbMI"]),
        pinned("P7dR8mSH", "fabric-api", "Fabric API", "ewUK83HI", "0.161.0+26.2", "fabric-api-0.161.0+26.2.jar", "332da34ebb72171e603a0c538de17f4c54ea9e29", &[]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "f7vZ0VWU", "mc26.2-0.25.3-fabric", "lithium-fabric-0.25.3+mc26.2.jar", "435ad0289209bb72195e7a423756a03f5dfa5a9a", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "d5ddUdiB", "9.0.0-fabric", "ferritecore-9.0.0-fabric.jar", "eac76ff0f3753422c61b2c44487d0d195d88d4bc", &[]),
        pinned("TjSm1wrD", "modernfix", "ModernFix", "50uUra83", "5.27.19-build.2", "modernfix-5.27.19-build.2.jar", "a14d2ba0fd0d56d12d48bb9f1c44fd3d345bf5e2", &["P7dR8mSH"]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "pMWERcSu", "1.16.5+26.2-fabric", "ImmediatelyFast-Fabric-1.16.5+26.2.jar", "0286260261591fe77ba0d332d5d5a2d2e868c2c6", &[]),
        pinned("NNAgCjsB", "entityculling", "EntityCulling", "M8qoBSI5", "1.12.2", "entityculling-fabric-1.12.2-mc26.2.jar", "4dc4395072d3f0b239c918ec20949ef443a97439", &["P7dR8mSH"]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "J0NMnnFn", "3.0.1", "BadOptimizations-3.0.1-26.1-4.jar", "709abbafb29a26a1e5672c286e0bcd27df046e28", &[]),
        pinned("fQEb0iXm", "krypton", "Krypton", "5WeL0Nkz", "0.3.1", "krypton-0.3.1.jar", "c83ed92c0f9f8523d7e6096151e74222fea91e96", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "uA3MAgMy", "v1.0.12-mc26.2", "fast-ip-ping-v1.0.12-mc26.2.jar", "94fd6ea5f9f70bd385b2f0174e3856ca688b519f", &[]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "pC2JjFw1", "3.11.9", "dynamic-fps-3.11.9+minecraft-26.2.0-fabric.jar", "e8cd9e4fbc6d42091faffc873b0801f1189ed6a5", &["P7dR8mSH"]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "uo5bAN1Y", "3.0.10+mc26.2", "appleskin-fabric-mc26.2-3.0.10.jar", "03a635bae2c5a5e66825a35ff130242752054b32", &["P7dR8mSH"]),
        pinned("9eGKb6K1", "simple-voice-chat", "Simple Voice Chat", "DKSq5wO6", "fabric-2.6.22+26.2", "voicechat-fabric-2.6.22+26.2.jar", "f36fca7d4d091421e55f2a22d4e3cd0f462082b9", &[]),
        pinned("mOgUt4GM", "modmenu", "Mod Menu", "iRo7AZXf", "20.0.3", "modmenu-20.0.3.jar", "9fc381627b471c18d67156e846228f51ff2ea5b4", &["eXts2L7r", "P7dR8mSH"]),
        pinned("9s6osm5g", "cloth-config", "Cloth Config API", "Nv3xnWXd", "26.2.155+fabric", "cloth-config-26.2.155.jar", "babcf16dbd15e09d326e21ffe85ab3f7d843ef9e", &[]),
        pinned("eXts2L7r", "placeholder-api", "Placeholder API", "NDqH16LT", "3.1.0-beta.1+26.2", "placeholder-api-3.1.0-beta.1+26.2.jar", "99b57ccc1d4323c4ef71887828dac25ce4ce2103", &[]),
    ];

    let neo_26_2 = vec![
        pinned("AANobbMI", "sodium", "Sodium", "DmnNKsfS", "mc26.2-0.9.2-neoforge", "sodium-neoforge-0.9.2+mc26.2.jar", "e0a7838c8f733fecf0f2cb729e3439f70c21809f", &[]),
        pinned("PtjYWJkn", "sodium-extra", "Sodium Extra", "cjm84uVp", "mc26.2-0.9.5+neoforge", "sodium-extra-neoforge-0.9.5+mc26.2.jar", "1c66398bd4c222b9ef67f98cf856325b787ef99a", &["AANobbMI"]),
        pinned("Bh37bMuy", "reeses-sodium-options", "Reese's Sodium Options", "jsrugKF4", "mc26.2-2.2.6+neoforge", "reeses-sodium-options-neoforge-2.2.6+mc26.2.jar", "d27dc441d109d1baf26c8c6834ede2d0a8586990", &["AANobbMI"]),
        pinned("51shyZVL", "moreculling", "More Culling", "jpqwGkKH", "1.8.2", "moreculling-neoforge-26.2-1.8.2.jar", "86b9d60eaa77965d22de6162a569c7c63ba5152c", &["9s6osm5g"]),
        pinned("YL57xq9U", "iris", "Iris Shaders", "k55HdONq", "1.11.4+26.2-neoforge", "iris-neoforge-1.11.4+mc26.2.jar", "decfbe06505849620da8f1381c88af1e122ecdd3", &["AANobbMI"]),
        pinned("gvQqBUqZ", "lithium", "Lithium", "J9CowDXK", "mc26.2-0.25.3-neoforge", "lithium-neoforge-0.25.3+mc26.2.jar", "e834dc970751b97605e2d06565b8998e22dd543a", &[]),
        pinned("uXXizFIs", "ferrite-core", "FerriteCore", "LtVvw4uS", "9.0.0-neoforge", "ferritecore-9.0.0-neoforge.jar", "b8bfb14ba6ce7068aae08c3a132ca40bda6bd143", &[]),
        pinned("TjSm1wrD", "modernfix", "ModernFix", "dyZhmjnd", "5.27.21+mc26.2", "modernfix-neoforge-5.27.21+mc26.2.jar", "6f4ac871338ecf0c51103f30d1327846854eca90", &[]),
        pinned("5ZwdcRci", "immediatelyfast", "ImmediatelyFast", "4C8Vb9ab", "1.16.5+26.2-neoforge", "ImmediatelyFast-NeoForge-1.16.5+26.2.jar", "60c34a439f8ac6153b0820a23fa1004d8820025b", &[]),
        pinned("NNAgCjsB", "entityculling", "EntityCulling", "BT8q1fll", "1.12.2", "entityculling-neoforge-1.12.2-mc26.2.jar", "45def60c4ae7a1210d822ca6279037aedb048276", &[]),
        pinned("g96Z4WVZ", "badoptimizations", "BadOptimizations", "J0NMnnFn", "3.0.1", "BadOptimizations-3.0.1-26.1-4.jar", "709abbafb29a26a1e5672c286e0bcd27df046e28", &[]),
        pinned("9mtu0sUO", "fast-ip-ping", "Fast IP Ping", "uA3MAgMy", "v1.0.12-mc26.2", "fast-ip-ping-v1.0.12-mc26.2.jar", "94fd6ea5f9f70bd385b2f0174e3856ca688b519f", &[]),
        pinned("LQ3K71Q1", "dynamic-fps", "Dynamic FPS", "NIDCSqrK", "3.11.9", "dynamic-fps-3.11.9+minecraft-26.2.0-neoforge.jar", "32dfe949d65c30b963c52595a2eef69ab22a2fa5", &[]),
        pinned("EsAfCjCV", "appleskin", "AppleSkin", "slnk1Qah", "3.0.10+mc26.2", "appleskin-neoforge-mc26.2-3.0.10.jar", "f483838d9207591d0d38b12ef1f7a5af4936f79f", &[]),
        pinned("9eGKb6K1", "simple-voice-chat", "Simple Voice Chat", "VzbpJP1i", "neoforge-2.6.22+26.2", "voicechat-neoforge-2.6.22+26.2.jar", "91994fab60072ba6a3fa56636953c266119e7862", &[]),
        pinned("9s6osm5g", "cloth-config", "Cloth Config API", "zErG1kOw", "26.2.155+neoforge", "cloth-config-26.2.155.jar", "6ea13f34b0fcdcc9299b766efa199dcc7cb73878", &[]),
    ];

    for (mc, ldr, mods) in [
        ("26.1", ModLoader::Fabric, fab_26_1_core.clone()),
        ("26.1", ModLoader::NeoForge, neo_26_1),
        ("26.1.1", ModLoader::Fabric, fab_26_1_core),
        ("26.1.1", ModLoader::NeoForge, neo_26_1_1),
        ("26.1.2", ModLoader::Fabric, fab_26_1_2),
        ("26.1.2", ModLoader::NeoForge, neo_26_1_2),
        ("26.2", ModLoader::Fabric, fab_26_2),
        ("26.2", ModLoader::NeoForge, neo_26_2),
    ] {
        let has_iris = mods.iter().any(|m| m.slug == "iris");
        let shader_note = if has_iris {
            "có Iris shader"
        } else {
            "KHÔNG có shader/Iris"
        };
        out.push(ComboProfile {
            mc_version: mc.into(),
            loader: ldr,
            recommended_java_major: 25,
            verified: true,
            verification_note: format!(
                "Đã ghim {} mod tương thích và kiểm thử vào thế giới mới trên desktop cho MC {} + {} ({}).",
                mods.len(),
                mc,
                ldr.label(),
                shader_note
            ),
            mods,
        });
    }
    for mc in ["1.21.11", "26.1", "26.1.1", "26.1.2", "26.2", "26.3"] {
        out.push(ComboProfile {
            mc_version: mc.into(),
            loader: ModLoader::Forge,
            recommended_java_major: if mc == "1.21.11" { 21 } else { 25 },
            verified: false,
            verification_note: format!(
                "Forge ({}) chưa có bộ mod tối ưu Sodium/Iris xác minh. Launcher không tự chuyển sang Fabric khi bạn chưa chọn đồng ý.",
                mc
            ),
            mods: Vec::new(),
        });
    }
    out
}

/// Loads integrity-checked `shared/optimize_catalog.json` when paired with matching
/// `shared/optimize_catalog.json.sha256`. Invalid, missing-hash, or tampered files are ignored.
pub fn load_verified_catalog_override(shared_dir: &Path) -> Result<Option<Vec<ComboProfile>>, String> {
    let catalog_path = shared_dir.join(VERIFIED_CATALOG_FILE);
    if !catalog_path.exists() {
        return Ok(None);
    }
    let sha_path = shared_dir.join(format!("{}.sha256", VERIFIED_CATALOG_FILE));
    let expected_sha = fs::read_to_string(&sha_path)
        .map_err(|_| "Thiếu tệp kiểm tra tính toàn vẹn optimize_catalog.json.sha256".to_string())?;
    let expected_hex = expected_sha
        .split_whitespace()
        .next()
        .unwrap_or("")
        .trim()
        .to_lowercase();
    if expected_hex.len() != 64 {
        return Err("Định dạng SHA-256 trong optimize_catalog.json.sha256 không hợp lệ".to_string());
    }
    let bytes = fs::read(&catalog_path)
        .map_err(|e| format!("Không đọc được optimize_catalog.json: {}", e))?;
    let actual_hex = crate::mojang::sha256_bytes_hex(&bytes);
    if actual_hex != expected_hex {
        return Err("Tệp optimize_catalog.json sai mã kiểm tra SHA-256 — đã từ chối để đảm bảo an toàn".to_string());
    }
    let parsed: Vec<ComboProfile> = serde_json::from_slice(&bytes)
        .map_err(|e| format!("Lỗi cấu trúc optimize_catalog.json: {}", e))?;
    Ok(Some(parsed))
}

pub fn lookup_combo_profile(shared_dir: &Path, mc_version: &str, loader: ModLoader) -> Option<ComboProfile> {
    let mut reg = default_combo_registry();
    if let Ok(Some(ext)) = load_verified_catalog_override(shared_dir) {
        for item in ext {
            if let Some(slot) = reg
                .iter_mut()
                .find(|c| c.mc_version == item.mc_version && c.loader == item.loader)
            {
                *slot = item;
            } else {
                reg.push(item);
            }
        }
    }
    reg.into_iter()
        .find(|c| c.mc_version == mc_version && c.loader == loader)
}

/// Evaluates whether the selected instance is eligible for "Tự động cài mod tối ưu" under v2.6.0 rules.
pub fn evaluate_optimize_eligibility(
    config: &LauncherConfig,
    live_versions: Option<&[(String, String)]>,
    inst: &InstanceConfig,
) -> OptimizeEligibility {
    let game_dir = config.instance_game_dir(&inst.id);
    if let Some(pack_name) = is_modpack_instance(&game_dir) {
        return OptimizeEligibility::DisabledModpack {
            pack_name: pack_name.clone(),
            reason: format!(
                "Instance đang dùng Modpack đã nhập ('{}') có bộ mod riêng — không tự chồng gói tối ưu của launcher lên.",
                pack_name
            ),
        };
    }

    match crate::mojang::resolve_optimize_version_scope(&config.shared_dir(), live_versions, &inst.mc_version) {
        crate::mojang::OptimizeVersionScope::InSupportedReleaseRange => {}
        crate::mojang::OptimizeVersionScope::OutOfRangeRelease => {
            return OptimizeEligibility::DisabledOutOfScope {
                reason: format!(
                    "MC {} nằm ngoài phạm vi tự động cài mod tối ưu (chỉ hỗ trợ bản phát hành chính thức 1.21.11 – 26.3). Bạn vẫn chạy Vanilla/Loader và cài mod tương thích ở tab Nội dung bình thường.",
                    inst.mc_version
                ),
            };
        }
        crate::mojang::OptimizeVersionScope::NotOfficialRelease(_) => {
            return OptimizeEligibility::DisabledOutOfScope {
                reason: format!(
                    "MC {} là bản snapshot / pre-release / RC — chức năng tự động cài mod tối ưu chỉ hỗ trợ bản phát hành chính thức trong khoảng 1.21.11 – 26.3.",
                    inst.mc_version
                ),
            };
        }
        crate::mojang::OptimizeVersionScope::UnknownVersion => {
            return OptimizeEligibility::DisabledOutOfScope {
                reason: format!(
                    "Chưa xác định được '{}' là bản phát hành chính thức từ metadata Mojang (chỉ bật trong 1.21.11 – 26.3).",
                    inst.mc_version
                ),
            };
        }
    }

    if inst.loader == ModLoader::Vanilla {
        return OptimizeEligibility::DisabledVanilla {
            reason: "Instance đang ở chế độ Vanilla. Hãy chọn Fabric hoặc NeoForge nếu muốn dùng mod tối ưu (launcher không tự ý đổi loader).".to_string(),
        };
    }

    if inst.loader == ModLoader::Forge {
        return OptimizeEligibility::DisabledUnsupported {
            reason: format!(
                "Forge ({}) chưa được hỗ trợ tự động cài mod tối ưu (Modrinth không có Sodium/Embeddium cho Forge 1.21.11–26.3). Bạn vẫn cài mod Forge thủ công ở bên dưới bình thường.",
                inst.mc_version
            ),
        };
    }

    match lookup_combo_profile(&config.shared_dir(), &inst.mc_version, inst.loader) {
        Some(combo) if combo.verified && !combo.mods.is_empty() => OptimizeEligibility::Eligible(combo),
        Some(combo) if combo.mods.is_empty() => OptimizeEligibility::DisabledUnsupported {
            reason: combo.verification_note,
        },
        Some(combo) => OptimizeEligibility::DisabledUnverified {
            reason: combo.verification_note,
        },
        None => OptimizeEligibility::DisabledUnsupported {
            reason: format!(
                "Tổ hợp MC {} + {} chưa có manifest hỗ trợ — không dùng chung danh sách của phiên bản khác.",
                inst.mc_version,
                inst.loader.label()
            ),
        },
    }
}

#[derive(Debug, Clone)]
pub struct ContentPackItemView {
    pub slug: String,
    pub display_name: String,
    pub desc: String,
}

#[derive(Debug, Clone)]
pub struct ContentPackViewModel {
    pub unsupported: bool,
    pub out_of_scope: bool,
    pub no_shader_reason: Option<String>,
    pub required_mods: Vec<ContentPackItemView>,
    pub optional_mods: Vec<ContentPackItemView>,
}

/// Returns `false` when an active `(mc_version, loader)` combo profile explicitly excludes `iris`
/// (e.g. `MC 26.3 NeoForge`, `MC 26.1 NeoForge`, `MC 26.1.1 NeoForge`) or is `Forge`.
pub fn profile_supports_iris(shared_dir: &Path, mc_version: &str, loader: ModLoader) -> bool {
    if loader == ModLoader::Forge || loader == ModLoader::Vanilla {
        return false;
    }
    match lookup_combo_profile(shared_dir, mc_version, loader) {
        Some(combo) => !combo.mods.is_empty() && combo.mods.iter().any(|m| m.slug == "iris"),
        None => true,
    }
}

fn describe_pinned_slug(slug: &str, fallback_name: &str) -> (String, String) {
    if let Some((_, label)) = crate::modrinth::FPS_PACK.iter().find(|(s, _)| *s == slug) {
        if let Some((t, d)) = label.split_once(" – ") {
            return (t.to_string(), d.to_string());
        }
        return (label.to_string(), "Mod tối ưu trong bộ ghim".to_string());
    }
    match slug {
        "cloth-config" => (
            "Cloth Config API".to_string(),
            "Thư viện cấu hình phụ thuộc cho Mod Menu / Sodium Extra".to_string(),
        ),
        "placeholder-api" => (
            "Placeholder API".to_string(),
            "Thư viện phụ thuộc cho Mod Menu".to_string(),
        ),
        _ => (fallback_name.to_string(), "Mod tối ưu theo profile ghim".to_string()),
    }
}

/// Checks whether an installed mod entry matches a pinned profile slug (handling aliases like `simple-voice-chat` / `voicechat`).
pub fn installed_matches_pinned_slug(item: &crate::modrinth::InstalledItem, slug: &str) -> bool {
    if crate::modrinth::matches_mod_slug(&item.name, slug) {
        return true;
    }
    if slug == "simple-voice-chat"
        && (crate::modrinth::matches_mod_slug(&item.name, "voicechat")
            || item
                .mod_id
                .as_deref()
                .map(|id| id.eq_ignore_ascii_case("voicechat"))
                .unwrap_or(false))
    {
        return true;
    }
    if let Some(ref mid) = item.mod_id {
        let mclean = mid.to_lowercase().replace(['-', '_', '.'], "");
        let sclean = slug.to_lowercase().replace(['-', '_', '.'], "");
        if mclean == sclean || (slug == "cloth-config" && mclean == "clothconfig2") {
            return true;
        }
    }
    false
}

/// Builds the Content tab optimization list strictly from the `(mc_version, loader)` combo manifest,
/// keeping optional add-ons separate and avoiding wrong-loader/legacy `FPS_PACK` leaks on unsupported profiles.
pub fn build_content_pack_view(shared_dir: &Path, mc_version: &str, loader: ModLoader) -> ContentPackViewModel {
    let mut optional_mods = Vec::new();
    if loader != ModLoader::Forge {
        optional_mods.push(ContentPackItemView {
            slug: crate::modrinth::DH_SLUG.to_string(),
            display_name: "Distant Horizons".to_string(),
            desc: "Tuỳ chọn mở rộng tầm nhìn LOD 1024 chunk (không tính vào bộ tối ưu bắt buộc)".to_string(),
        });
    }
    if loader == ModLoader::Fabric {
        optional_mods.push(ContentPackItemView {
            slug: "bobby".to_string(),
            display_name: "Bobby".to_string(),
            desc: "Tuỳ chọn lưu chunk client-side cho Fabric (không nên bật chung với Distant Horizons)".to_string(),
        });
    }

    if loader == ModLoader::Forge || loader == ModLoader::Vanilla {
        return ContentPackViewModel {
            unsupported: loader == ModLoader::Forge,
            out_of_scope: false,
            no_shader_reason: None,
            required_mods: Vec::new(),
            optional_mods,
        };
    }

    match lookup_combo_profile(shared_dir, mc_version, loader) {
        Some(combo) if !combo.mods.is_empty() => {
            let has_iris = combo.mods.iter().any(|m| m.slug == "iris");
            let no_shader_reason = if !has_iris {
                Some(format!(
                    "Gói FPS cho MC {} · {} KHÔNG bao gồm Shader (đã loại Iris để tránh xung đột ABI với Sodium và ưu tiên chạy ổn định).",
                    mc_version,
                    loader.label()
                ))
            } else {
                None
            };
            let required_mods = combo
                .mods
                .iter()
                .map(|m| {
                    let (t, d) = describe_pinned_slug(&m.slug, &m.display_name);
                    ContentPackItemView {
                        slug: m.slug.clone(),
                        display_name: t,
                        desc: d,
                    }
                })
                .collect();
            ContentPackViewModel {
                unsupported: false,
                out_of_scope: false,
                no_shader_reason,
                required_mods,
                optional_mods,
            }
        }
        Some(_) => ContentPackViewModel {
            unsupported: true,
            out_of_scope: false,
            no_shader_reason: None,
            required_mods: Vec::new(),
            optional_mods,
        },
        None => ContentPackViewModel {
            unsupported: false,
            out_of_scope: true,
            no_shader_reason: None,
            required_mods: Vec::new(),
            optional_mods,
        },
    }
}

/// Checks whether an undo snapshot from a previous Auto-Optimize run is available.
pub fn can_undo_optimize(game_dir: &Path) -> bool {
    game_dir.join(UNDO_DIR_NAME).join("undo_meta.json").exists()
}

/// Restores the instance's `mods/` and `.vn_optimize_manifest.json` from the most recent
/// Auto-Optimize undo snapshot, leaving all external user mods intact.
pub fn undo_last_optimize(game_dir: &Path) -> Result<String, String> {
    let undo_dir = game_dir.join(UNDO_DIR_NAME);
    let meta_path = undo_dir.join("undo_meta.json");
    let raw = fs::read_to_string(&meta_path)
        .map_err(|_| "Không có lịch sử cài gói tối ưu gần đây để hoàn tác.".to_string())?;
    let meta: UndoSnapshotMeta = serde_json::from_str(&raw)
        .map_err(|e| format!("Lỗi đọc dữ liệu hoàn tác: {}", e))?;

    let mods_dir = game_dir.join("mods");
    let _ = fs::create_dir_all(&mods_dir);

    let mut removed_count = 0usize;
    for fname in &meta.applied_files {
        let p = mods_dir.join(fname);
        if p.exists() && fs::remove_file(&p).is_ok() {
            removed_count += 1;
        }
    }

    let backup_jars = undo_dir.join("backup_jars");
    let mut restored_count = 0usize;
    for fname in &meta.backed_up_files {
        let bak = backup_jars.join(fname);
        if bak.exists() {
            fs::copy(&bak, mods_dir.join(fname))
                .map_err(|e| format!("Không khôi phục được '{}': {}", fname, e))?;
            restored_count += 1;
        }
    }

    let manifest_path = game_dir.join(MANIFEST_FILE);
    match &meta.previous_manifest {
        Some(prev) => {
            if let Ok(json) = serde_json::to_string_pretty(prev) {
                fs::write(&manifest_path, json)
                    .map_err(|e| format!("Không khôi phục được manifest trước đó: {}", e))?;
            }
        }
        None => {
            if manifest_path.exists() {
                let _ = fs::remove_file(&manifest_path);
            }
        }
    }

    let _ = fs::remove_dir_all(&undo_dir);
    Ok(format!(
        "↩ Đã hoàn tác bộ mod tối ưu (gỡ {} mod mới, khôi phục {} mod cũ; giữ nguyên mod người dùng).",
        removed_count, restored_count
    ))
}

/// Cleans up a discarded preview's staging directory without modifying `mods/`.
pub fn abort_optimize_preview(preview: &OptimizePreview) {
    if preview.staging_dir.exists() {
        let _ = fs::remove_dir_all(&preview.staging_dir);
    }
}

fn to_preview_change(c: &StagedCandidate, note: Option<String>) -> PreviewModChange {
    PreviewModChange {
        slug: c.slug.clone(),
        display_name: c.display_name.clone(),
        mod_id: c.meta.mod_id.clone(),
        version_number: c.version_number.clone(),
        filename: c.filename.clone(),
        channel: c.channel.clone(),
        project_id: c.project_id.clone(),
        version_id: c.version_id.clone(),
        sha1: c.sha1.clone(),
        dependencies: c
            .required_project_deps
            .iter()
            .map(|(pid, _)| pid.clone())
            .collect(),
        note,
        staged_path: c.staged_path.clone(),
    }
}

/// Builds a non-destructive preview (`to_add`, `to_replace`, `to_remove`) from an explicit
/// `ComboProfile` after downloading, verifying hashes + JAR metadata + dependencies + external conflicts in staging.
pub fn prepare_optimize_preview_with_profile(
    client: &Client,
    config: &LauncherConfig,
    inst: &InstanceConfig,
    combo: &ComboProfile,
    status: &Arc<Mutex<String>>,
) -> Result<OptimizePreview, String> {
    if inst.loader == ModLoader::Vanilla {
        return Err("Instance đang là Vanilla (chưa chọn bộ nạp mod).".to_string());
    }
    let ctx = detect_instance_context(Some(client), config, inst, status)?;
    if combo.mods.is_empty() {
        return Err(format!(
            "Tổ hợp MC {} · {} chưa có danh sách mod ghim phiên bản.",
            ctx.mc_version,
            ctx.loader.label()
        ));
    }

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
    fs::create_dir_all(&staging_dir).map_err(|e| format!("Không tạo được vùng tạm: {}", e))?;
    let cache_dir = cache_dir_for_context(config, &ctx);

    let mut staged_selected: Vec<StagedCandidate> = Vec::new();
    let mut skipped: Vec<SkippedOptimizeMod> = Vec::new();

    for spec in &combo.mods {
        set_status(status, &format!("🔎 Kiểm tra bản ghim {} ({})...", spec.display_name, spec.version_number));
        match fetch_version_by_id(client, &spec.version_id) {
            Ok(ver) => {
                if !ver.id.is_empty() && ver.id != spec.version_id {
                    skipped.push(SkippedOptimizeMod {
                        slug: spec.slug.clone(),
                        display_name: spec.display_name.clone(),
                        reason: format!("Version ID không khớp ({} != {})", ver.id, spec.version_id),
                    });
                    continue;
                }
                if !spec.project_id.is_empty() && !ver.project_id.is_empty() && ver.project_id != spec.project_id {
                    skipped.push(SkippedOptimizeMod {
                        slug: spec.slug.clone(),
                        display_name: spec.display_name.clone(),
                        reason: format!("Project ID không khớp ({} != {})", ver.project_id, spec.project_id),
                    });
                    continue;
                }
                if !spec.sha1.is_empty() {
                    let primary = ver.files.iter().find(|f| f.primary.unwrap_or(false)).or_else(|| ver.files.first());
                    if let Some(pf) = primary {
                        if let Some(ref s1) = pf.hashes.as_ref().and_then(|h| h.sha1.as_ref()) {
                            if !s1.eq_ignore_ascii_case(&spec.sha1) {
                                skipped.push(SkippedOptimizeMod {
                                    slug: spec.slug.clone(),
                                    display_name: spec.display_name.clone(),
                                    reason: format!("Hash SHA-1 của bản ghim {} không khớp", spec.version_number),
                                });
                                continue;
                            }
                        }
                    }
                }
                match stage_version_file(client, &spec.slug, &spec.display_name, &ver, &ctx, &cache_dir, &staging_dir, status) {
                    Ok(cand) => staged_selected.push(cand),
                    Err(e) => skipped.push(SkippedOptimizeMod {
                        slug: spec.slug.clone(),
                        display_name: spec.display_name.clone(),
                        reason: e,
                    }),
                }
            }
            Err(e) => {
                skipped.push(SkippedOptimizeMod {
                    slug: spec.slug.clone(),
                    display_name: spec.display_name.clone(),
                    reason: format!("Không tải được metadata bản ghim {}: {}", spec.version_id, e),
                });
            }
        }
    }

    let managed_set: HashSet<&str> = manifest.managed_files.iter().map(|s| s.as_str()).collect();
    let mut ext_metas: Vec<JarMetadata> = Vec::new();
    let mut preserved_external: Vec<String> = Vec::new();
    if let Ok(entries) = fs::read_dir(&mods_dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            let Some(fname) = p.file_name().and_then(|n| n.to_str()).map(|s| s.to_string()) else {
                continue;
            };
            if !p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("jar")).unwrap_or(false) {
                continue;
            }
            if managed_set.contains(fname.as_str()) {
                continue;
            }
            preserved_external.push(fname);
            if let Some(m) = parse_jar_metadata_for_loader(&p, Some(&ctx.loader_slug)) {
                ext_metas.push(m);
            }
        }
    }
    let ext_refs: Vec<&JarMetadata> = ext_metas.iter().collect();
    if !skipped.is_empty() {
        let _ = fs::remove_dir_all(&staging_dir);
        let reasons: Vec<String> = skipped
            .iter()
            .map(|s| format!("{} ({})", s.display_name, s.reason))
            .collect();
        return Err(format!(
            "Bộ mod ghim cho MC {} · {} thiếu hoặc lỗi kiểm tra bản ghim: {}",
            ctx.mc_version,
            ctx.loader.label(),
            reasons.join("; ")
        ));
    }
    let pinned_pairs: Vec<(&str, &JarMetadata)> = staged_selected
        .iter()
        .map(|s| (s.display_name.as_str(), &s.meta))
        .collect();
    let internal_errors = validate_jar_set_bidirectional(&ctx, &pinned_pairs);
    if !internal_errors.is_empty() {
        let _ = fs::remove_dir_all(&staging_dir);
        return Err(format!(
            "Bộ mod ghim cho MC {} · {} có xung đột/thiếu dependency nội bộ: {}",
            ctx.mc_version,
            ctx.loader.label(),
            internal_errors.join("; ")
        ));
    }
    check_pack_consistency(&ctx, &mut staged_selected, &ext_refs, &mut skipped);

    let planned_metas: Vec<&JarMetadata> = staged_selected.iter().map(|s| &s.meta).collect();
    let (keep_ext_ids, conflicts) =
        check_external_conflicts_for_loader(&mods_dir, &manifest, &planned_metas, Some(&ctx.loader_slug));

    let final_selected: Vec<StagedCandidate> = staged_selected
        .into_iter()
        .filter(|c| !keep_ext_ids.contains(&c.meta.mod_id.to_lowercase()))
        .collect();

    let mut old_by_mod_id: HashMap<String, String> = HashMap::new();
    for rec in &manifest.managed_entries {
        if !rec.mod_id.is_empty() && !rec.filename.is_empty() {
            old_by_mod_id.insert(rec.mod_id.to_lowercase(), rec.filename.clone());
        }
    }
    for fname in &manifest.managed_files {
        if let Some(meta) = parse_jar_metadata_for_loader(&mods_dir.join(fname), Some(&ctx.loader_slug)) {
            old_by_mod_id.entry(meta.mod_id.to_lowercase()).or_insert_with(|| fname.clone());
        }
    }

    let mut to_add = Vec::new();
    let mut to_replace = Vec::new();
    let mut retained_old_files: HashSet<String> = HashSet::new();
    for cand in &final_selected {
        let change = to_preview_change(cand, None);
        if let Some(old_fname) = old_by_mod_id.get(&cand.meta.mod_id.to_lowercase()) {
            if old_fname != &cand.filename || !mods_dir.join(old_fname).exists() {
                retained_old_files.insert(old_fname.clone());
                to_replace.push(PreviewModReplace {
                    slug: cand.slug.clone(),
                    display_name: cand.display_name.clone(),
                    old_filename: old_fname.clone(),
                    new_filename: cand.filename.clone(),
                    new_mod: change,
                });
            }
        } else if !mods_dir.join(&cand.filename).exists() {
            to_add.push(change);
        }
    }

    let new_filenames: HashSet<&str> = final_selected.iter().map(|c| c.filename.as_str()).collect();
    let to_remove: Vec<String> = manifest
        .managed_files
        .iter()
        .filter(|old| !new_filenames.contains(old.as_str()) && !retained_old_files.contains(*old))
        .cloned()
        .collect();

    Ok(OptimizePreview {
        instance_id: ctx.instance_id.clone(),
        context: ctx,
        combo_verified: combo.verified,
        to_add,
        to_replace,
        to_remove,
        preserved_external,
        skipped,
        conflicts,
        staging_dir,
    })
}

/// Applies an approved `OptimizePreview`, saving a `.vn_optimize_undo` snapshot and rich `OptimizeManifest`.
pub fn commit_optimize_preview(
    config: &LauncherConfig,
    preview: &OptimizePreview,
) -> Result<OptimizeReport, String> {
    if !preview.conflicts.is_empty() {
        return Err("Còn xung đột với mod người dùng cài ngoài — hãy xử lý trước khi áp dụng.".to_string());
    }
    let game_dir = config.instance_game_dir(&preview.instance_id);
    let mods_dir = game_dir.join("mods");
    let manifest_path = game_dir.join(MANIFEST_FILE);
    let previous_manifest: Option<OptimizeManifest> = fs::read_to_string(&manifest_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok());
    let prev_managed_files: Vec<String> = previous_manifest
        .as_ref()
        .map(|m| m.managed_files.clone())
        .unwrap_or_default();

    let mut staged_items: Vec<&PreviewModChange> = Vec::new();
    for item in &preview.to_add {
        staged_items.push(item);
    }
    for rep in &preview.to_replace {
        staged_items.push(&rep.new_mod);
    }

    // Reconstruct full target managed list (keeping unchanged previously managed mods if any)
    let replaced_old: HashSet<&str> = preview.to_replace.iter().map(|r| r.old_filename.as_str()).collect();
    let removed_old: HashSet<&str> = preview.to_remove.iter().map(|s| s.as_str()).collect();
    let mut final_staged_pairs: Vec<(String, PathBuf)> = Vec::new();
    let mut final_records: Vec<ManifestModRecord> = Vec::new();
    let mut undo_backed_up: Vec<String> = Vec::new();

    for old_f in &prev_managed_files {
        if !replaced_old.contains(old_f.as_str()) && !removed_old.contains(old_f.as_str()) {
            let existing = mods_dir.join(old_f);
            if existing.exists() {
                final_staged_pairs.push((old_f.clone(), existing.clone()));
                if let Some(prev_rec) = previous_manifest
                    .as_ref()
                    .and_then(|m| m.managed_entries.iter().find(|r| &r.filename == old_f))
                {
                    final_records.push(prev_rec.clone());
                }
            }
        }
    }

    // Prepare 1-click Undo snapshot before modifying mods/
    let undo_dir = game_dir.join(UNDO_DIR_NAME);
    let undo_backup_jars = undo_dir.join("backup_jars");
    let _ = fs::remove_dir_all(&undo_dir);
    fs::create_dir_all(&undo_backup_jars)
        .map_err(|e| format!("Không tạo được thư mục hoàn tác: {}", e))?;

    for fname in &prev_managed_files {
        if replaced_old.contains(fname.as_str()) || removed_old.contains(fname.as_str()) {
            let src = mods_dir.join(fname);
            if src.exists() {
                fs::copy(&src, undo_backup_jars.join(fname))
                    .map_err(|e| format!("Không sao lưu được '{}' cho hoàn tác: {}", fname, e))?;
                undo_backed_up.push(fname.clone());
            }
        }
    }

    let mut applied_files: Vec<String> = Vec::new();
    for ch in &staged_items {
        final_staged_pairs.push((ch.filename.clone(), ch.staged_path.clone()));
        applied_files.push(ch.filename.clone());
        final_records.push(ManifestModRecord {
            project_id: ch.project_id.clone(),
            version_id: ch.version_id.clone(),
            mod_id: ch.mod_id.clone(),
            version_number: ch.version_number.clone(),
            mc_version: preview.context.mc_version.clone(),
            loader: preview.context.loader_slug.clone(),
            java_major: preview.context.java_major,
            dependencies: ch.dependencies.clone(),
            sha1: ch.sha1.clone(),
            filename: ch.filename.clone(),
        });
    }

    let files_to_replace: Vec<String> = prev_managed_files
        .iter()
        .filter(|f| mods_dir.join(f.as_str()).exists())
        .cloned()
        .collect();
    let tx_backup = config
        .shared_dir()
        .join("staging")
        .join(format!("txbak_{}_{}", std::process::id(), now_millis()));

    if let Err(e) = apply_staged_pack_transactional(
        &mods_dir,
        &manifest_path,
        &tx_backup,
        &files_to_replace,
        &final_staged_pairs,
        &preview.context,
        None,
    ) {
        let _ = fs::remove_dir_all(&undo_dir);
        return Err(e);
    }

    let rich_manifest = OptimizeManifest {
        mc_version: preview.context.mc_version.clone(),
        loader: preview.context.loader_slug.clone(),
        java_major: preview.context.java_major,
        updated_at_epoch: (now_millis() / 1000) as u64,
        managed_entries: final_records,
        managed_files: final_staged_pairs.iter().map(|(f, _)| f.clone()).collect(),
    };
    if let Ok(raw) = serde_json::to_string_pretty(&rich_manifest) {
        let _ = fs::write(&manifest_path, raw);
    }

    let undo_meta = UndoSnapshotMeta {
        timestamp_epoch: (now_millis() / 1000) as u64,
        previous_manifest,
        applied_files,
        backed_up_files: undo_backed_up,
    };
    if let Ok(raw) = serde_json::to_string_pretty(&undo_meta) {
        let _ = fs::write(undo_dir.join("undo_meta.json"), raw);
    }

    if preview.staging_dir.exists() {
        let _ = fs::remove_dir_all(&preview.staging_dir);
    }

    let installed: Vec<InstalledOptimizeMod> = staged_items
        .into_iter()
        .map(|ch| InstalledOptimizeMod {
            slug: ch.slug.clone(),
            mod_id: ch.mod_id.clone(),
            display_name: ch.display_name.clone(),
            version: ch.version_number.clone(),
            filename: ch.filename.clone(),
            channel: ch.channel.clone(),
            note: ch.note.clone(),
        })
        .collect();

    let summary_message = format!(
        "✓ Đã cài {} mod cho MC {} · {} ({}) · {}",
        installed.len(),
        preview.context.mc_version,
        preview.context.loader.label(),
        preview.context.loader_version,
        preview.context.java_source
    );

    Ok(OptimizeReport {
        instance_id: preview.instance_id.clone(),
        context: preview.context.clone(),
        installed,
        skipped: preview.skipped.clone(),
        conflicts: Vec::new(),
        verified: preview.combo_verified,
        summary_message,
    })
}

/// Full end-to-end Auto-Optimize entrypoint enforcing v2.6.0 official release scope & verified-combo gates.
pub fn run_auto_optimize(
    client: &Client,
    config: &LauncherConfig,
    inst: &InstanceConfig,
    slugs: &[(&str, &str)],
    status: &Arc<Mutex<String>>,
) -> OptimizeOutcome {
    let combo = match evaluate_optimize_eligibility(config, None, inst) {
        OptimizeEligibility::Eligible(c) => c,
        OptimizeEligibility::DisabledOutOfScope { reason }
        | OptimizeEligibility::DisabledVanilla { reason }
        | OptimizeEligibility::DisabledModpack { reason, .. }
        | OptimizeEligibility::DisabledUnsupported { reason }
        | OptimizeEligibility::DisabledUnverified { reason } => {
            set_status(status, &reason);
            return OptimizeOutcome::Failed(reason);
        }
    };
    let _ = slugs;

    set_status(status, &format!("🔍 Đang đọc cấu hình MC {} · {}...", inst.mc_version, inst.loader.label()));
    match prepare_optimize_preview_with_profile(client, config, inst, &combo, status) {
        Ok(preview) => {
            if !preview.conflicts.is_empty() {
                abort_optimize_preview(&preview);
                let msg = format!(
                    "Phát hiện {} mod cài ngoài xung đột với gói tối ưu (chưa thay đổi thư mục mods/).",
                    preview.conflicts.len()
                );
                return OptimizeOutcome::ExternalConflict(OptimizeReport {
                    instance_id: preview.instance_id,
                    context: preview.context,
                    installed: Vec::new(),
                    skipped: preview.skipped,
                    conflicts: preview.conflicts,
                    verified: combo.verified,
                    summary_message: msg,
                });
            }
            match commit_optimize_preview(config, &preview) {
                Ok(rep) => OptimizeOutcome::Completed(rep),
                Err(e) => {
                    abort_optimize_preview(&preview);
                    OptimizeOutcome::Failed(e)
                }
            }
        }
        Err(e) => OptimizeOutcome::Failed(e),
    }
}

/// Runs staged candidate resolution against explicit slugs (for Stage 7 verification testing of unverified candidate combos).
#[allow(dead_code)]
pub fn run_candidate_optimize_for_verification(
    client: &Client,
    config: &LauncherConfig,
    inst: &InstanceConfig,
    slugs: &[(&str, &str)],
    status: &Arc<Mutex<String>>,
) -> OptimizeOutcome {
    if inst.loader == ModLoader::Vanilla {
        return OptimizeOutcome::Failed(
            "Phiên bản đang là Vanilla (chưa có bộ nạp mod).".to_string(),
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
            if let Some(m) = parse_jar_metadata_for_loader(&p, Some(&ctx.loader_slug)) {
                ext_metas.push(m);
            }
        }
    }
    let ext_refs: Vec<&JarMetadata> = ext_metas.iter().collect();

    // 5. Cascade-prune unmet required dependencies & intra-pack conflicts
    check_pack_consistency(ctx, &mut selected, &ext_refs, &mut skipped);

    // 6. Check external mod conflicts non-destructively BEFORE modifying mods/
    let planned_metas: Vec<&JarMetadata> = selected.iter().map(|s| &s.meta).collect();
    let (keep_ext_ids, conflicts) =
        check_external_conflicts_for_loader(mods_dir, manifest, &planned_metas, Some(&ctx.loader_slug));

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

    let rich_manifest = OptimizeManifest {
        mc_version: ctx.mc_version.clone(),
        loader: ctx.loader_slug.clone(),
        java_major: ctx.java_major,
        updated_at_epoch: (now_millis() / 1000) as u64,
        managed_entries: final_selected
            .iter()
            .map(|c| ManifestModRecord {
                project_id: c.project_id.clone(),
                version_id: c.version_id.clone(),
                mod_id: c.meta.mod_id.clone(),
                version_number: c.version_number.clone(),
                mc_version: ctx.mc_version.clone(),
                loader: ctx.loader_slug.clone(),
                java_major: ctx.java_major,
                dependencies: c
                    .required_project_deps
                    .iter()
                    .map(|(pid, _)| pid.clone())
                    .collect(),
                sha1: c.sha1.clone(),
                filename: c.filename.clone(),
            })
            .collect(),
        managed_files: staged_pairs.iter().map(|(f, _)| f.clone()).collect(),
    };
    if let Ok(raw) = serde_json::to_string_pretty(&rich_manifest) {
        let _ = fs::write(manifest_path, raw);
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
                project_id: format!("pid_{}", slug),
                version_id: format!("vid_{}", ver),
                slug: slug.into(),
                display_name: slug.into(),
                channel: ch.into(),
                version_number: ver.into(),
                filename: format!("{}-{}.jar", slug, ver),
                sha1: String::new(),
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
                    nested_jars: Vec::new(),
                    mixin_targets: Vec::new(),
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
            project_id: "pid_sodium_extra".into(),
            version_id: "vid_0.5.0".into(),
            slug: "sodium-extra".into(),
            display_name: "Sodium Extra".into(),
            channel: "release".into(),
            version_number: "0.5.0".into(),
            filename: "sodium-extra.jar".into(),
            sha1: String::new(),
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
            ..Default::default()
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
            id: String::new(),
            project_id: String::new(),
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
                    ..Default::default()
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
            ..Default::default()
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
            id: String::new(),
            project_id: String::new(),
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
                    ..Default::default()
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

    #[test]
    fn test_optimize_eligibility_scope_modpack_vanilla_forge_and_unverified() {
        let base = std::env::temp_dir().join(format!("vn_opt_elig_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();

        // 1. Out-of-scope release (1.20.1, 1.21.1) -> DisabledOutOfScope
        let old_rel = InstanceConfig::new("Old", "1.20.1", ModLoader::Fabric);
        assert!(matches!(
            evaluate_optimize_eligibility(&cfg, None, &old_rel),
            OptimizeEligibility::DisabledOutOfScope { .. }
        ));
        let rel_1211 = InstanceConfig::new("1211", "1.21.1", ModLoader::Fabric);
        assert!(matches!(
            evaluate_optimize_eligibility(&cfg, None, &rel_1211),
            OptimizeEligibility::DisabledOutOfScope { .. }
        ));

        // 2. Snapshot / RC inside window -> DisabledOutOfScope
        let snap = InstanceConfig::new("Snap", "26.3-rc1", ModLoader::Fabric);
        assert!(matches!(
            evaluate_optimize_eligibility(&cfg, None, &snap),
            OptimizeEligibility::DisabledOutOfScope { .. }
        ));

        // 3. Vanilla inside 1.21.11..26.3 -> DisabledVanilla
        let van = InstanceConfig::new("Van", "1.21.11", ModLoader::Vanilla);
        assert!(matches!(
            evaluate_optimize_eligibility(&cfg, None, &van),
            OptimizeEligibility::DisabledVanilla { .. }
        ));

        // 4. Forge inside 1.21.11..26.3 -> DisabledUnsupported (never auto-switched to Fabric)
        let frg = InstanceConfig::new("Frg", "1.21.11", ModLoader::Forge);
        match evaluate_optimize_eligibility(&cfg, None, &frg) {
            OptimizeEligibility::DisabledUnsupported { reason } => {
                assert!(reason.contains("Forge"));
            }
            other => panic!("Expected DisabledUnsupported for Forge, got {:?}", other),
        }
        // MC 26.3 NeoForge has coherent 11-mod non-shader FPS pack & is now verified -> Eligible
        let neo263 = InstanceConfig::new("Neo263", "26.3", ModLoader::NeoForge);
        match evaluate_optimize_eligibility(&cfg, None, &neo263) {
            OptimizeEligibility::Eligible(combo) => {
                assert_eq!(combo.mods.len(), 11);
                assert!(combo.verified);
                assert!(combo.verification_note.contains("KHÔNG có shader"));
            }
            other => panic!("Expected Eligible for MC 26.3 NeoForge, got {:?}", other),
        }

        // DisabledUnverified gate remains enforced when an override profile has verified=false
        let shared = cfg.shared_dir();
        fs::create_dir_all(&shared).unwrap();
        let mut reg_unv = default_combo_registry();
        for c in &mut reg_unv {
            if c.mc_version == "26.3" && c.loader == ModLoader::NeoForge {
                c.verified = false;
                c.verification_note = "Chưa xác minh test gate".into();
            }
        }
        let unv_bytes = serde_json::to_vec_pretty(&reg_unv).unwrap();
        fs::write(shared.join(VERIFIED_CATALOG_FILE), &unv_bytes).unwrap();
        let unv_sha = crate::mojang::sha256_bytes_hex(&unv_bytes);
        fs::write(shared.join(format!("{}.sha256", VERIFIED_CATALOG_FILE)), &unv_sha).unwrap();
        assert!(matches!(
            evaluate_optimize_eligibility(&cfg, None, &neo263),
            OptimizeEligibility::DisabledUnverified { .. }
        ));
        let _ = fs::remove_file(shared.join(VERIFIED_CATALOG_FILE));
        let _ = fs::remove_file(shared.join(format!("{}.sha256", VERIFIED_CATALOG_FILE)));

        // 5. Imported .mrpack modpack -> DisabledModpack (even when mods/ copy alone is NOT treated as modpack!)
        let mp = InstanceConfig::new("MP", "1.21.11", ModLoader::Fabric);
        let mp_gd = cfg.instance_game_dir(&mp.id);
        fs::create_dir_all(mp_gd.join("mods")).unwrap();
        make_fabric_jar(&mp_gd.join("mods").join("manual.jar"), r#"{"id":"manual","version":"1.0"}"#);
        assert!(is_modpack_instance(&mp_gd).is_none(), "Manual mods/ copy must NOT be treated as modpack");
        fs::write(mp_gd.join(MODPACK_LOCK_FILE), r#"{"pack_name":"Fabulously Optimized"}"#).unwrap();
        match evaluate_optimize_eligibility(&cfg, None, &mp) {
            OptimizeEligibility::DisabledModpack { pack_name, .. } => {
                assert_eq!(pack_name, "Fabulously Optimized");
            }
            other => panic!("Expected DisabledModpack, got {:?}", other),
        }

        // 6. Integrity-checked catalog override: tampered SHA-256 must be rejected, valid SHA-256 accepted
        let shared = cfg.shared_dir();
        fs::create_dir_all(&shared).unwrap();
        let mut reg = default_combo_registry();
        reg[0].verified = true;
        let json_bytes = serde_json::to_vec_pretty(&reg).unwrap();
        fs::write(shared.join(VERIFIED_CATALOG_FILE), &json_bytes).unwrap();
        fs::write(shared.join("optimize_catalog.json.sha256"), "0".repeat(64)).unwrap();
        assert!(load_verified_catalog_override(&shared).is_err(), "Tampered SHA-256 must fail");

        let real_sha = crate::mojang::sha256_bytes_hex(&json_bytes);
        fs::write(shared.join("optimize_catalog.json.sha256"), &real_sha).unwrap();
        let loaded = load_verified_catalog_override(&shared).unwrap().unwrap();
        assert!(loaded[0].verified);

        let eligible_inst = InstanceConfig::new("Fab12111", "1.21.11", ModLoader::Fabric);
        assert!(matches!(
            evaluate_optimize_eligibility(&cfg, None, &eligible_inst),
            OptimizeEligibility::Eligible(_)
        ));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_preview_commit_and_undo_preserves_external_mods_and_manifest_v2() {
        let base = std::env::temp_dir().join(format!("vn_opt_undo_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();

        let inst = InstanceConfig::new("UndoTest", "1.21.11", ModLoader::Fabric);
        let gd = cfg.instance_game_dir(&inst.id);
        let mods_dir = gd.join("mods");
        let staging_dir = base.join("staging_prev");
        fs::create_dir_all(&mods_dir).unwrap();
        fs::create_dir_all(&staging_dir).unwrap();

        // Pre-existing managed v1 + user external mod
        let old_managed = mods_dir.join("sodium-0.8.12.jar");
        make_fabric_jar(&old_managed, r#"{"id":"sodium","version":"0.8.12"}"#);
        let user_mod = mods_dir.join("user-minimap.jar");
        make_fabric_jar(&user_mod, r#"{"id":"user_minimap","version":"1.0.0"}"#);
        let prev_manifest = OptimizeManifest {
            mc_version: "1.21.11".into(),
            loader: "fabric".into(),
            java_major: 21,
            updated_at_epoch: 100,
            managed_entries: vec![ManifestModRecord {
                project_id: "AANobbMI".into(),
                version_id: "NFkjnzWE".into(),
                mod_id: "sodium".into(),
                version_number: "0.8.12".into(),
                mc_version: "1.21.11".into(),
                loader: "fabric".into(),
                java_major: 21,
                dependencies: Vec::new(),
                sha1: "oldsha1".into(),
                filename: "sodium-0.8.12.jar".into(),
            }],
            managed_files: vec!["sodium-0.8.12.jar".into()],
        };
        fs::write(gd.join(MANIFEST_FILE), serde_json::to_string_pretty(&prev_manifest).unwrap()).unwrap();

        let new_sod_staged = staging_dir.join("sodium-0.8.14.jar");
        let new_lit_staged = staging_dir.join("lithium-0.21.4.jar");
        make_fabric_jar(&new_sod_staged, r#"{"id":"sodium","version":"0.8.14","depends":{"java":">=21"}}"#);
        make_fabric_jar(&new_lit_staged, r#"{"id":"lithium","version":"0.21.4","depends":{"java":">=21"}}"#);

        let ctx = dummy_ctx("1.21.11", ModLoader::Fabric, 21);
        let preview = OptimizePreview {
            instance_id: inst.id.clone(),
            context: ctx,
            combo_verified: true,
            to_add: vec![PreviewModChange {
                slug: "lithium".into(),
                display_name: "Lithium".into(),
                mod_id: "lithium".into(),
                version_number: "0.21.4".into(),
                filename: "lithium-0.21.4.jar".into(),
                channel: "release".into(),
                project_id: "gvQqBUqZ".into(),
                version_id: "Ow7wA0kG".into(),
                sha1: sha1_hex(&new_lit_staged).unwrap(),
                dependencies: Vec::new(),
                note: None,
                staged_path: new_lit_staged,
            }],
            to_replace: vec![PreviewModReplace {
                slug: "sodium".into(),
                display_name: "Sodium".into(),
                old_filename: "sodium-0.8.12.jar".into(),
                new_filename: "sodium-0.8.14.jar".into(),
                new_mod: PreviewModChange {
                    slug: "sodium".into(),
                    display_name: "Sodium".into(),
                    mod_id: "sodium".into(),
                    version_number: "0.8.14".into(),
                    filename: "sodium-0.8.14.jar".into(),
                    channel: "release".into(),
                    project_id: "AANobbMI".into(),
                    version_id: "rkdTcxoT".into(),
                    sha1: sha1_hex(&new_sod_staged).unwrap(),
                    dependencies: Vec::new(),
                    note: None,
                    staged_path: new_sod_staged,
                },
            }],
            to_remove: Vec::new(),
            preserved_external: vec!["user-minimap.jar".into()],
            skipped: Vec::new(),
            conflicts: Vec::new(),
            staging_dir,
        };

        let rep = commit_optimize_preview(&cfg, &preview).unwrap();
        assert_eq!(rep.installed.len(), 2);
        assert!(can_undo_optimize(&gd));
        assert!(!old_managed.exists());
        assert!(mods_dir.join("sodium-0.8.14.jar").exists());
        assert!(mods_dir.join("lithium-0.21.4.jar").exists());
        assert!(user_mod.exists(), "External mod must survive commit");

        let rich_raw = fs::read_to_string(gd.join(MANIFEST_FILE)).unwrap();
        let rich_m: OptimizeManifest = serde_json::from_str(&rich_raw).unwrap();
        assert_eq!(rich_m.java_major, 21);
        assert_eq!(rich_m.managed_entries.len(), 2);
        assert!(rich_m.managed_entries.iter().any(|e| e.project_id == "AANobbMI" && e.version_id == "rkdTcxoT"));

        // Undo restores exact prior managed state while keeping external user mod untouched!
        let undo_msg = undo_last_optimize(&gd).unwrap();
        assert!(undo_msg.contains("hoàn tác"));
        assert!(!can_undo_optimize(&gd));
        assert!(old_managed.exists(), "Prior managed mod must be restored");
        assert!(!mods_dir.join("sodium-0.8.14.jar").exists());
        assert!(!mods_dir.join("lithium-0.21.4.jar").exists());
        assert!(user_mod.exists(), "External mod must NEVER be touched by undo");

        let restored_m: OptimizeManifest = serde_json::from_str(&fs::read_to_string(gd.join(MANIFEST_FILE)).unwrap()).unwrap();
        assert_eq!(restored_m.managed_files, vec!["sodium-0.8.12.jar".to_string()]);

        // Post-verify modification detection & nested JAR-in-JAR dependency check
        let nested_stage = base.join("nested_stage");
        fs::create_dir_all(&nested_stage).unwrap();
        let bundled_jar = nested_stage.join("main-with-nested.jar");
        {
            let mut sub_bytes = Vec::new();
            {
                let cur = std::io::Cursor::new(&mut sub_bytes);
                let mut szw = zip::ZipWriter::new(cur);
                let opts = zip::write::SimpleFileOptions::default();
                szw.start_file("fabric.mod.json", opts).unwrap();
                szw.write_all(br#"{"id":"bundled-api","version":"1.2.0","depends":{"java":">=21"}}"#).unwrap();
                szw.finish().unwrap();
            }
            let f = fs::File::create(&bundled_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("fabric.mod.json", opts).unwrap();
            zw.write_all(br#"{"id":"my-mod","version":"1.0.0","depends":{"bundled-api":">=1.0.0"}}"#).unwrap();
            zw.start_file("META-INF/jars/bundled-api-1.2.0.jar", opts).unwrap();
            zw.write_all(&sub_bytes).unwrap();
            zw.finish().unwrap();
        }
        let parsed_nested = parse_jar_metadata_full(&bundled_jar).unwrap();
        assert!(parsed_nested.nested_jars.iter().any(|(id, v)| id == "bundled-api" && v == "1.2.0"));
        assert_eq!(parsed_nested.req_java, Some(21));
        fs::copy(&bundled_jar, mods_dir.join("main-with-nested.jar")).unwrap();
        verify_mods_dir_consistency(&mods_dir, &dummy_ctx("1.21.11", ModLoader::Fabric, 21)).unwrap();

        match check_manifest_integrity(&gd) {
            ManifestIntegrityStatus::Modified { summary } => {
                assert!(summary.contains("mod cài thêm bên ngoài"));
            }
            other => panic!("Expected Modified after adding external mod, got {:?}", other),
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_all_supported_range_fabric_neoforge_profiles_are_pinned_and_unverified() {
        let reg = default_combo_registry();
        for mc in ["1.21.11", "26.1", "26.1.1", "26.1.2", "26.2", "26.3"] {
            for ldr in [ModLoader::Fabric, ModLoader::NeoForge] {
                let p = reg
                    .iter()
                    .find(|c| c.mc_version == mc && c.loader == ldr)
                    .unwrap_or_else(|| panic!("Missing profile for {} {:?}", mc, ldr));
                assert!(p.verified, "Profile {} {:?} must be verified=true for final 2.6.0 release", mc, ldr);
                assert!(!p.mods.is_empty(), "Profile {} {:?} must NOT have empty mods list", mc, ldr);
                for m in &p.mods {
                    assert_eq!(m.sha1.len(), 40, "Pinned mod {} in {} {:?} missing SHA-1", m.slug, mc, ldr);
                }
                if mc == "26.3" && ldr == ModLoader::NeoForge {
                    assert_eq!(p.mods.len(), 11, "MC 26.3 NeoForge keeps 11 coherent FPS mods without Iris");
                    assert!(!p.mods.iter().any(|m| m.slug == "iris"));
                    assert!(p.verification_note.contains("KHÔNG có shader"));
                }
            }
            let fp = reg
                .iter()
                .find(|c| c.mc_version == mc && c.loader == ModLoader::Forge)
                .unwrap();
            assert!(fp.mods.is_empty() && !fp.verified);
        }
    }

    #[test]
    fn test_fault_injection_locked_write_and_sodium_update_conflict() {
        let base = std::env::temp_dir().join(format!("vn_opt_fi_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mods_dir = base.join("mods");
        let bak_dir = base.join("bak");
        let stg_dir = base.join("stg");
        fs::create_dir_all(&mods_dir).unwrap();
        fs::create_dir_all(&stg_dir).unwrap();

        let make_jar = |p: &Path, json: &str| {
            let f = fs::File::create(p).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(json.as_bytes()).unwrap();
            zw.finish().unwrap();
        };

        // 1. User places older external Sodium 0.9.2 that conflicts with planned Sodium Extra (requires >=0.9.3)
        let ext_sod = mods_dir.join("user-sodium-0.9.2.jar");
        make_jar(&ext_sod, r#"{"id":"sodium","version":"0.9.2+mc26.3"}"#);
        let stg_extra = stg_dir.join("sodium-extra.jar");
        make_jar(&stg_extra, r#"{"id":"sodium-extra","version":"0.9.6+mc26.3","depends":{"sodium":">=0.9.3+mc26.3"}}"#);
        let meta_extra = parse_jar_metadata_for_loader(&stg_extra, Some("fabric")).unwrap();
        let (keep, conflicts) = check_external_conflicts_for_loader(&mods_dir, &OptimizeManifest::default(), &[&meta_extra], Some("fabric"));
        assert!(keep.is_empty());
        assert_eq!(conflicts.len(), 1);
        assert!(ext_sod.exists(), "Conflicting external Sodium must remain untouched");

        // 2. Simulated write/permission failure mid-commit must roll back cleanly leaving prior managed mod intact
        let _ = fs::remove_file(&ext_sod);
        let old_m = mods_dir.join("lithium-old.jar");
        make_jar(&old_m, r#"{"id":"lithium","version":"0.26.0"}"#);
        let man_path = base.join(MANIFEST_FILE);
        fs::write(&man_path, r#"{"mc_version":"26.3","loader":"fabric","java_major":25,"updated_at_epoch":1,"managed_files":["lithium-old.jar"]}"#).unwrap();

        let stg_new = stg_dir.join("lithium-new.jar");
        make_jar(&stg_new, r#"{"id":"lithium","version":"0.26.4"}"#);
        let err = apply_staged_pack_transactional(
            &mods_dir,
            &man_path,
            &bak_dir,
            &["lithium-old.jar".to_string()],
            &[("lithium-new.jar".to_string(), stg_new)],
            &dummy_ctx("26.3", ModLoader::Fabric, 25),
            Some(0),
        )
        .unwrap_err();
        assert!(!err.is_empty());
        assert!(old_m.exists(), "Rollback must restore old managed JAR");
        assert!(!mods_dir.join("lithium-new.jar").exists(), "Failed new JAR must not linger");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_real_subprocess_killed_mid_staging_and_commit_recovers_cleanly() {
        let base = std::env::temp_dir().join(format!("vn_opt_real_kill_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mods_dir = base.join("mods");
        let stg_dir = base.join("staging");
        let bak_dir = base.join("backup");
        fs::create_dir_all(&mods_dir).unwrap();
        fs::create_dir_all(&stg_dir).unwrap();

        let make_jar = |p: &Path, json: &str| {
            let f = fs::File::create(p).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(json.as_bytes()).unwrap();
            zw.finish().unwrap();
        };

        let old_m = mods_dir.join("sodium-0.9.2.jar");
        let user_m = mods_dir.join("user-mod.jar");
        make_jar(&old_m, r#"{"id":"sodium","version":"0.9.2"}"#);
        make_jar(&user_m, r#"{"id":"usermod","version":"1.0.0"}"#);
        let man_path = base.join(MANIFEST_FILE);
        fs::write(&man_path, r#"{"mc_version":"26.3","loader":"fabric","java_major":25,"updated_at_epoch":1,"managed_files":["sodium-0.9.2.jar"]}"#).unwrap();

        // 1. Spawn real OS subprocess writing partial staging file and kill it mid-staging!
        let part_file = stg_dir.join("sodium-0.9.3.jar.part");
        let mut child = std::process::Command::new("cmd")
            .current_dir(&stg_dir)
            .args(["/c", "echo partial_bytes>sodium-0.9.3.jar.part && ping -n 10 127.0.0.1 >nul"])
            .spawn()
            .expect("spawn staging worker subprocess");
        for _ in 0..40 {
            if part_file.exists() {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        assert!(part_file.exists(), "Subprocess must have started writing partial staging file");
        let _ = child.kill();
        let _ = child.wait();

        assert!(old_m.exists(), "Prior managed mod must survive mid-staging process kill");
        assert!(user_m.exists(), "User external mod must survive mid-staging process kill");

        // 2. Now simulate subprocess interruption during commit (orphaned backup_dir + clean recovery on re-apply)
        let stg_ok = stg_dir.join("sodium-0.9.3.jar");
        make_jar(&stg_ok, r#"{"id":"sodium","version":"0.9.3"}"#);
        let _ = fs::remove_file(&part_file);
        let mut commit_child = std::process::Command::new("cmd")
            .current_dir(&base)
            .args(["/c", "mkdir backup && ping -n 10 127.0.0.1 >nul"])
            .spawn()
            .expect("spawn commit marker subprocess");
        std::thread::sleep(Duration::from_millis(150));
        let _ = commit_child.kill();
        let _ = commit_child.wait();

        // Recovery apply succeeds cleanly despite prior killed staging/backup remnants
        apply_staged_pack_transactional(
            &mods_dir,
            &man_path,
            &bak_dir,
            &["sodium-0.9.2.jar".to_string()],
            &[("sodium-0.9.3.jar".to_string(), stg_ok)],
            &dummy_ctx("26.3", ModLoader::Fabric, 25),
            None,
        )
        .unwrap();
        assert!(!old_m.exists());
        assert!(mods_dir.join("sodium-0.9.3.jar").exists());
        assert!(user_m.exists(), "External mod must still be preserved after recovery");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_pinned_registry_integrity_no_known_404_and_valid_sha1() {
        let forbidden_404_vids = ["8c6qZ25t", "92n6kJ8S", "7yF6ZIXE", "X4kU3j7N"];
        let profiles = default_combo_registry();
        assert_eq!(profiles.len(), 18, "Must cover all 18 official 1.21.11..26.3 profiles (Fabric/NeoForge/Forge)");
        let fab_neo_count = profiles.iter().filter(|p| p.loader != ModLoader::Forge).count();
        assert_eq!(fab_neo_count, 12, "Must cover all 12 Fabric/NeoForge profiles");
        for profile in &profiles {
            if profile.loader == ModLoader::Forge {
                assert!(!profile.verified, "Forge profile {} must remain unverified/unsupported", profile.mc_version);
                assert!(profile.mods.is_empty(), "Forge profile {} must keep empty pinned mods", profile.mc_version);
                continue;
            }
            assert!(profile.verified, "Supported profile {} {:?} must be verified", profile.mc_version, profile.loader);
            if profile.mc_version == "26.3" && profile.loader == ModLoader::NeoForge {
                assert_eq!(profile.mods.len(), 11, "MC 26.3 NeoForge must have 11 coherent non-shader mods");
                let sod = profile.mods.iter().find(|m| m.slug == "sodium").unwrap();
                assert!(sod.version_number.contains("0.9.3"), "MC 26.3 NeoForge must pin 0.9.3 (no LevelExtractorMixin crash)");
                assert!(!profile.mods.iter().any(|m| m.slug == "iris"), "Iris must remain omitted on MC 26.3 NeoForge");
            } else {
                assert!(!profile.mods.is_empty(), "Profile {} {} must have pinned mods", profile.mc_version, profile.loader.label());
                if profile.mc_version == "26.3" {
                    let sod = profile.mods.iter().find(|m| m.slug == "sodium").unwrap();
                    assert!(
                        sod.version_number.contains("0.9.2"),
                        "MC 26.3 {:?} must pin compatible Sodium 0.9.2 alongside Iris 1.11.7, got {}",
                        profile.loader,
                        sod.version_number
                    );
                    assert!(profile.mods.iter().any(|m| m.slug == "iris"));
                }
            }
            let mut seen_slugs = std::collections::HashSet::new();
            for m in &profile.mods {
                assert!(!m.project_id.is_empty() && !m.version_id.is_empty() && !m.filename.is_empty());
                assert!(
                    !forbidden_404_vids.contains(&m.version_id.as_str()),
                    "Profile {} {} still references 404 version_id {}",
                    profile.mc_version,
                    profile.loader.label(),
                    m.version_id
                );
                assert_eq!(m.sha1.len(), 40, "SHA1 length must be 40 for {}", m.filename);
                assert!(m.sha1.chars().all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase()));
                assert!(seen_slugs.insert(m.slug.clone()), "Duplicate slug {} in {} {}", m.slug, profile.mc_version, profile.loader.label());
            }
        }
    }

    #[test]
    fn test_mod01_26_3_sodium_0_9_3_breaks_iris_1_11_7_rejected_and_0_9_2_passes() {
        let base = std::env::temp_dir().join(format!("vn_opt_mod01_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let sod_093 = base.join("sodium-0.9.3.jar");
        let sod_092 = base.join("sodium-0.9.2.jar");
        let iris_1117 = base.join("iris-1.11.7.jar");
        let ext_095 = base.join("sodium-extra-0.9.5.jar");
        let ree_225 = base.join("reeses-2.2.5.jar");
        let more_191 = base.join("moreculling-1.9.1.jar");
        let cloth_263 = base.join("cloth-config-26.3.161.jar");

        make_fabric_jar(
            &sod_093,
            r#"{"id":"sodium","version":"0.9.3+mc26.3","depends":{"minecraft":"26.3.x","fabricloader":">=0.16.0"},"breaks":{"iris":"<=1.12.0","moreculling":"<1.9.2","reeses-sodium-options":"<=2.2.0","sodium-extra":"<0.8.0"}}"#,
        );
        make_fabric_jar(
            &sod_092,
            r#"{"id":"sodium","version":"0.9.2+mc26.3","depends":{"minecraft":"26.3.x","fabricloader":">=0.16.0"},"breaks":{"iris":"<=1.11.2","moreculling":"<1.6.0-beta.2","reeses-sodium-options":"<=2.2.0","sodium-extra":"<0.8.0"}}"#,
        );
        make_fabric_jar(
            &iris_1117,
            r#"{"id":"iris","version":"1.11.7+mc26.3","depends":{"fabricloader":">=0.12.3","sodium":["0.9.x"]}}"#,
        );
        make_fabric_jar(
            &ext_095,
            r#"{"id":"sodium-extra","version":"0.9.5+mc26.3","depends":{"minecraft":"26.3","sodium":"0.9.2+mc26.3"}}"#,
        );
        make_fabric_jar(
            &ree_225,
            r#"{"id":"reeses-sodium-options","version":"2.2.5+mc26.3","depends":{"minecraft":"~26.3","sodium":"=0.9.2+mc26.3"}}"#,
        );
        make_fabric_jar(
            &more_191,
            r#"{"id":"moreculling","version":"1.9.1","depends":{"minecraft":">=26.3","cloth-config":">=16.0.0"},"breaks":{"sodium":"<=0.6.6"}}"#,
        );
        make_fabric_jar(
            &cloth_263,
            r#"{"id":"cloth-config","version":"26.3.161","depends":{"minecraft":">=26.3-"}}"#,
        );

        let m_093 = parse_jar_metadata_for_loader(&sod_093, Some("fabric")).unwrap();
        let m_092 = parse_jar_metadata_for_loader(&sod_092, Some("fabric")).unwrap();
        let m_iris = parse_jar_metadata_for_loader(&iris_1117, Some("fabric")).unwrap();
        let m_ext = parse_jar_metadata_for_loader(&ext_095, Some("fabric")).unwrap();
        let m_ree = parse_jar_metadata_for_loader(&ree_225, Some("fabric")).unwrap();
        let m_more = parse_jar_metadata_for_loader(&more_191, Some("fabric")).unwrap();
        let m_cloth = parse_jar_metadata_for_loader(&cloth_263, Some("fabric")).unwrap();

        let ctx_fab = dummy_ctx("26.3", ModLoader::Fabric, 25);

        // 1. Bidirectional validator MUST reject Sodium 0.9.3 + Iris 1.11.7
        let bad_errs = validate_jar_set_bidirectional(
            &ctx_fab,
            &[("Sodium", &m_093), ("Iris Shaders", &m_iris)],
        );
        assert!(
            bad_errs.iter().any(|e| e.contains("Sodium") && e.contains("Iris")),
            "Sodium 0.9.3 breaking Iris <=1.12.0 must be caught bidirectionally: {:?}",
            bad_errs
        );

        // 2. Coherent Sodium 0.9.2 + 0.9.5 + 2.2.5 + 1.9.1 + Iris 1.11.7 MUST pass with 0 violations
        let ok_errs = validate_jar_set_bidirectional(
            &ctx_fab,
            &[
                ("Sodium", &m_092),
                ("Iris Shaders", &m_iris),
                ("Sodium Extra", &m_ext),
                ("Reese's Sodium Options", &m_ree),
                ("More Culling", &m_more),
                ("Cloth Config API", &m_cloth),
            ],
        );
        assert!(ok_errs.is_empty(), "Expected 0 conflicts for 0.9.2+1.11.7 set: {:?}", ok_errs);

        // 3. solve_sodium_family must prefer Sodium 0.9.2 keeping Iris over 0.9.3 dropping Iris
        let mk_cand = |slug: &str, ch: &str, ver: &str, meta: JarMetadata| StagedCandidate {
            project_id: slug.into(),
            version_id: ver.into(),
            slug: slug.into(),
            display_name: slug.into(),
            channel: ch.into(),
            version_number: ver.into(),
            filename: format!("{}.jar", slug),
            sha1: String::new(),
            staged_path: PathBuf::new(),
            meta,
            required_project_deps: Vec::new(),
        };
        let sod_cands = vec![
            mk_cand("sodium", "release", "0.9.3", m_093),
            mk_cand("sodium", "release", "0.9.2", m_092),
        ];
        let ext_cands = vec![mk_cand("sodium-extra", "release", "0.9.5", m_ext)];
        let ree_cands = vec![mk_cand("reeses-sodium-options", "release", "2.2.5", m_ree)];
        let more_cands = vec![mk_cand("moreculling", "release", "1.9.1", m_more)];
        let iris_cands = vec![mk_cand("iris", "release", "1.11.7", m_iris)];
        let (picked_sod, picked_comp, _) = solve_sodium_family(
            &sod_cands,
            &[
                ("sodium-extra", &ext_cands),
                ("reeses-sodium-options", &ree_cands),
                ("moreculling", &more_cands),
                ("iris", &iris_cands),
            ],
        )
        .unwrap();
        assert_eq!(picked_sod.unwrap().version_number, "0.9.2");
        assert!(picked_comp.iter().any(|c| c.slug == "iris"), "Iris must be retained with 0.9.2");

        // 4. Nested Jar-in-Jar NeoForge incompatibility (sodium-neoforge 0.9.3 -> iris (,1.12.1)) MUST be detected
        let neo_sod_bad = base.join("sodium-neoforge-0.9.3.jar");
        let neo_iris = base.join("iris-neoforge-1.11.7.jar");
        {
            let f = fs::File::create(&neo_sod_bad).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(b"[[mods]]\nmodId=\"sodium\"\nversion=\"0.9.3+mc26.3\"\n").unwrap();
            let mut sub_buf = Vec::new();
            {
                let mut szw = zip::ZipWriter::new(std::io::Cursor::new(&mut sub_buf));
                szw.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
                szw.write_all(b"[[mods]]\nmodId=\"sodium\"\nversion=\"0.9.3+mc26.3\"\n[[dependencies.sodium]]\nmodId=\"iris\"\ntype=\"incompatible\"\nversionRange=\"(,1.12.1)\"\n").unwrap();
                szw.finish().unwrap();
            }
            zw.start_file("META-INF/jarjar/sodium-nested.jar", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(&sub_buf).unwrap();
            zw.finish().unwrap();
        }
        make_neoforge_jar(&neo_iris, "[[mods]]\nmodId=\"iris\"\nversion=\"1.11.7+mc26.3\"\n[[dependencies.iris]]\nmodId=\"sodium\"\ntype=\"required\"\nversionRange=\"[0.6,)\"\n", "1.11.7+mc26.3");

        let m_neo_sod = parse_jar_metadata_for_loader(&neo_sod_bad, Some("neoforge")).unwrap();
        let m_neo_iris = parse_jar_metadata_for_loader(&neo_iris, Some("neoforge")).unwrap();
        let ctx_neo = dummy_ctx("26.3", ModLoader::NeoForge, 25);
        let neo_errs = validate_jar_set_bidirectional(
            &ctx_neo,
            &[("Sodium", &m_neo_sod), ("Iris Shaders", &m_neo_iris)],
        );
        assert!(
            neo_errs.iter().any(|e| e.contains("Sodium") && e.contains("Iris")),
            "Nested NeoForge sodium incompatible iris (,1.12.1) must be caught: {:?}",
            neo_errs
        );

        // 5. MOD-02 regression: Sodium 0.9.2+mc26.3 nested LevelExtractorMixin targeting 4-arg extractVisibleBlockEntities
        // must fail static audit against NeoForge 26.3.0.118 while still matching NeoForge 26.2.0.95 & 26.3.0.64-beta.
        let neo_sod_092 = base.join("sodium-neoforge-0.9.2.jar");
        {
            let f = fs::File::create(&neo_sod_092).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(b"[[mods]]\nmodId=\"sodium\"\nversion=\"0.9.2+mc26.3\"\n[[dependencies.sodium]]\nmodId=\"neoforge\"\ntype=\"required\"\nversionRange=\"[26.1.2.10-beta,)\"\n").unwrap();
            let mut sub_buf = Vec::new();
            {
                let mut szw = zip::ZipWriter::new(std::io::Cursor::new(&mut sub_buf));
                szw.start_file("META-INF/neoforge.mods.toml", zip::write::SimpleFileOptions::default()).unwrap();
                szw.write_all(b"[[mods]]\nmodId=\"sodium\"\nversion=\"0.9.2+mc26.3\"\n").unwrap();
                szw.start_file("net/caffeinemc/mods/sodium/mixin/platform/neoforge/LevelExtractorMixin.class", zip::write::SimpleFileOptions::default()).unwrap();
                szw.write_all(LEGACY_NEOFORGE_LEVEL_EXTRACTOR_SIG.as_bytes()).unwrap();
                szw.finish().unwrap();
            }
            zw.start_file("META-INF/jarjar/net.caffeinemc.sodium-neoforge-0.9.2+mc26.3-mod.jar", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(&sub_buf).unwrap();
            zw.finish().unwrap();
        }
        let m_sod_092 = parse_jar_metadata_for_loader(&neo_sod_092, Some("neoforge")).unwrap();
        assert!(
            m_sod_092.mixin_targets.iter().any(|t| t == LEGACY_NEOFORGE_LEVEL_EXTRACTOR_SIG),
            "Nested LevelExtractorMixin ABI target must be parsed from JAR-in-JAR"
        );
        let mut ctx_26_3_118 = dummy_ctx("26.3", ModLoader::NeoForge, 25);
        ctx_26_3_118.loader_version = "26.3.0.118".into();
        let errs_118 = validate_jar_set_bidirectional(&ctx_26_3_118, &[("Sodium", &m_sod_092), ("Iris Shaders", &m_neo_iris)]);
        assert!(
            errs_118.iter().any(|e| e.contains("LevelExtractorMixin") && e.contains("26.3.0.65-beta")),
            "Sodium 0.9.2 LevelExtractorMixin must be rejected statically on NeoForge 26.3.0.118: {:?}",
            errs_118
        );
        let mut ctx_26_2_95 = dummy_ctx("26.2", ModLoader::NeoForge, 25);
        ctx_26_2_95.loader_version = "26.2.0.95".into();
        let errs_262 = validate_jar_set_bidirectional(&ctx_26_2_95, &[("Sodium", &m_sod_092), ("Iris Shaders", &m_neo_iris)]);
        assert!(errs_262.is_empty(), "Sodium 0.9.2 LevelExtractorMixin remains valid on NeoForge 26.2.0.95: {:?}", errs_262);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_ui04_content_pack_view_uses_combo_profile_count_and_hides_pack_when_unsupported() {
        let tmp = std::env::temp_dir().join(format!("vn_ui04_view_{}", std::process::id()));
        let _ = fs::remove_dir_all(&tmp);
        fs::create_dir_all(&tmp).unwrap();

        // 1. MC 1.21.11 Fabric pinned profile has 18 required mods + separate optional mods -> full 18 JARs must match 18/18
        let v_12111 = build_content_pack_view(&tmp, "1.21.11", ModLoader::Fabric);
        assert!(!v_12111.unsupported && !v_12111.out_of_scope);
        assert_eq!(v_12111.required_mods.len(), 18, "1.21.11 Fabric must display /18, not /19");
        assert!(v_12111.optional_mods.iter().any(|o| o.slug == "distanthorizons"));
        assert!(v_12111.optional_mods.iter().any(|o| o.slug == "bobby"));
        let fab_12111_profile = lookup_combo_profile(&tmp, "1.21.11", ModLoader::Fabric).unwrap();
        let fake_installed: Vec<crate::modrinth::InstalledItem> = fab_12111_profile
            .mods
            .iter()
            .map(|m| crate::modrinth::InstalledItem {
                name: m.filename.clone(),
                path: tmp.join(&m.filename),
                enabled: true,
                size_kb: 100,
                is_dir: false,
                mod_id: Some(m.slug.clone()),
                display_name: Some(m.display_name.clone()),
                version: Some(m.version_number.clone()),
                description: None,
                loader_hint: Some("Fabric".into()),
            })
            .collect();
        let matched = v_12111
            .required_mods
            .iter()
            .filter(|req| fake_installed.iter().any(|inst| installed_matches_pinned_slug(inst, &req.slug)))
            .count();
        assert_eq!(matched, 18, "Full 18 JARs for 1.21.11 Fabric must count 18/18, not 16/19");

        // 2. MC 26.1 NeoForge pinned profile has 13 required mods, zero Fabric API, zero Fabric-only Bobby
        let v_neo261 = build_content_pack_view(&tmp, "26.1", ModLoader::NeoForge);
        assert!(!v_neo261.unsupported);
        assert_eq!(v_neo261.required_mods.len(), 13);
        assert!(!v_neo261.required_mods.iter().any(|m| m.slug == "fabric-api"));
        assert!(!v_neo261.optional_mods.iter().any(|o| o.slug == "bobby"));

        // 3. MC 26.3 NeoForge keeps 11 coherent non-shader FPS mods (NO Iris, NO Fabric API) & Forge is unsupported
        let v_neo263 = build_content_pack_view(&tmp, "26.3", ModLoader::NeoForge);
        assert!(!v_neo263.unsupported);
        assert_eq!(v_neo263.required_mods.len(), 11);
        assert!(!v_neo263.required_mods.iter().any(|m| m.slug == "iris"));
        assert!(!v_neo263.required_mods.iter().any(|m| m.slug == "fabric-api"));
        assert!(v_neo263.no_shader_reason.as_deref().unwrap_or("").contains("KHÔNG bao gồm Shader"));
        assert!(!profile_supports_iris(&tmp, "26.3", ModLoader::NeoForge));
        assert!(profile_supports_iris(&tmp, "26.3", ModLoader::Fabric));

        let v_forge = build_content_pack_view(&tmp, "1.21.11", ModLoader::Forge);
        assert!(v_forge.unsupported);
        assert!(v_forge.required_mods.is_empty());

        // 4. Manual compatible mod search on MC 26.3 NeoForge must NOT be blocked
        let valid_manual_hit = crate::modrinth::SearchHit {
            slug: "jei".into(),
            title: "Just Enough Items (JEI)".into(),
            description: "Recipe viewer".into(),
            downloads: 1000,
            icon_url: None,
            project_id: "u6dRKJwZ".into(),
            author: "mezz".into(),
            latest_version: Some("26.3.0".into()),
            categories: vec!["neoforge".into()],
            versions: vec!["26.3".into()],
        };
        assert!(valid_manual_hit.supports_instance(crate::modrinth::ContentKind::Mod, "26.3", "neoforge"));

        let _ = fs::remove_dir_all(&tmp);
    }
}
