use crate::config::{InstanceConfig, LauncherConfig, ModLoader};
use crate::modrinth::{list_installed, ContentKind};
use std::collections::HashMap;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MAX_ZIP_ENTRIES: usize = 12_000;
const MAX_CLASS_FILES: usize = 2_500;
const MAX_NESTED_DEPTH: usize = 2;
const MAX_NESTED_BYTES: u64 = 24 * 1024 * 1024;

#[derive(Debug)]
pub struct DiagnosticReport {
    pub safe_ram_mb: u32,
    pub warnings: Vec<String>,
    pub broken_libraries: Vec<PathBuf>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BytecodeInspectReport {
    pub required_java: Option<u32>,
    pub scanned_classes: usize,
    pub truncated: bool,
    pub corrupted: bool,
    pub limit_note: Option<String>,
    pub java_evidence: Option<String>,
}

/// Runs pre-launch diagnostics before starting Minecraft:
/// 1. Duplicate/conflicting mod IDs or invalid Java module names (e.g. `_1._20._1`)
/// 2. Loader mismatch (e.g. Fabric mod in Forge instance)
/// 3. Available system RAM check (prevents OOM/freeze on weak PCs)
/// Computes clamped safe RAM when `requested_mb` exceeds `avail_mb - 768`.
pub fn clamp_ram_to_available(requested_mb: u32, avail_mb: u32) -> Option<u32> {
    if avail_mb > 0 && requested_mb > avail_mb.saturating_sub(768) {
        let clamped = avail_mb.saturating_sub(1024).max(1024).min(requested_mb);
        if clamped < requested_mb {
            return Some(clamped);
        }
    }
    None
}

pub fn run_pre_launch_checks(
    config: &LauncherConfig,
    instance: &InstanceConfig,
    required_java_major: u32,
    java_exe: &Path,
    status: &Arc<Mutex<String>>,
) -> Result<DiagnosticReport, String> {
    let mut warnings = Vec::new();
    let game_dir = config.instance_game_dir(&instance.id);

    // 1. Check Java executable exists
    if !java_exe.exists() {
        return Err(format!(
            "Không tìm thấy Java {} tại: {}",
            required_java_major,
            java_exe.display()
        ));
    }

    // 2. Check available RAM on host (protect potato PCs / iGPU systems)
    let mut sys = sysinfo::System::new();
    sys.refresh_memory();
    let avail_mb = (sys.available_memory() / (1024 * 1024)) as u32;
    let total_mb = (sys.total_memory() / (1024 * 1024)) as u32;
    let mut safe_ram_mb = instance.ram_mb;

    if let Some(clamped) = clamp_ram_to_available(instance.ram_mb, avail_mb) {
        warnings.push(format!(
            "RAM trống hiện tại ({} MB / {} MB) thấp hơn mức cấp phát ({} MB). Tự động hạ xuống {} MB để tránh treo máy.",
            avail_mb, total_mb, instance.ram_mb, clamped
        ));
        safe_ram_mb = clamped;
    }

    // 3. Scan enabled mods for duplicate mod_ids, invalid module names (e.g. _1._20._1), and loader mismatches
    let installed = list_installed(ContentKind::Mod, &game_dir);
    let mut seen_ids: HashMap<String, String> = HashMap::new();

    for item in installed.iter().filter(|m| m.enabled) {
        let lower_name = item.name.to_lowercase();

        // Catch malformed filenames that Java JPMS turns into invalid automatic module names like `_1._20._1`
        if let Some(stem) = lower_name.strip_suffix(".jar") {
            let trimmed = stem.trim_start_matches(|c: char| !c.is_ascii_alphanumeric());
            if trimmed.starts_with("1.") || stem.starts_with('_') || stem.chars().all(|c| c.is_ascii_digit() || c == '.' || c == '_' || c == '-') {
                warnings.push(format!(
                    "File mod '{}' có tên không hợp lệ (dễ gây lỗi module Java như _1._20._1). Hãy đổi tên hoặc tắt mod này.",
                    item.name
                ));
            }
        }

        if let Some(ref mid) = item.mod_id {
            let key = mid.to_lowercase();
            if let Some(prev) = seen_ids.get(&key) {
                return Err(format!(
                    "Phát hiện 2 file mod trùng ID '{}': '{}' và '{}'. Hãy tắt hoặc xóa bớt 1 file trong tab Nội dung.",
                    mid, prev, item.name
                ));
            }
            seen_ids.insert(key, item.name.clone());
        }

        let declared_java = crate::modrinth::jar_required_java_major(&item.path);
        let bc_report = inspect_jar_bytecode_for_context(
            &item.path,
            Some(required_java_major),
            Some(instance.loader),
            Some(&instance.mc_version),
        );
        if bc_report.corrupted {
            return Err(format!(
                "File mod '{}' bị hỏng cấu trúc JAR/class ({}). Hãy tải lại hoặc tắt mod này trong tab Nội dung.",
                item.name,
                bc_report.limit_note.as_deref().unwrap_or("ZIP/bytecode lỗi")
            ));
        }
        if bc_report.truncated {
            warnings.push(format!(
                "Mod '{}': {} — chưa thể khẳng định 100% toàn bộ các class còn lại tương thích Java {}.",
                item.name,
                bc_report.limit_note.as_deref().unwrap_or("đạt giới hạn quét class"),
                required_java_major
            ));
        }
        let effective_req = match (declared_java, bc_report.required_java) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        if let Some(req_java) = effective_req {
            if req_java > required_java_major {
                // Forge/NeoForge `modLoader="lowcodefml"` packs datapacks/resources without loading Java classes.
                // Some creators bundle an unused stub `Main.class` compiled with a newer JDK (e.g. JDK 21 on 1.20.1).
                let codeless_on_fml = matches!(instance.loader, ModLoader::Forge | ModLoader::NeoForge)
                    && is_codeless_lowcode_mod(&item.path);
                if codeless_on_fml {
                    warnings.push(format!(
                        "Mod '{}' dùng lowcodefml (gói dữ liệu) nhưng chứa class mẫu biên dịch bằng Java {}; bỏ qua chặn để chạy trên Java {}.",
                        item.name, req_java, required_java_major
                    ));
                } else {
                    let evidence_note = match (declared_java, bc_report.java_evidence.as_deref()) {
                        (Some(a), Some(ev)) => format!("Bằng chứng: metadata khai báo Java {}+ và {}.", a, ev),
                        (Some(a), None) => format!("Bằng chứng: metadata mod khai báo depends.java >= {}.", a),
                        (None, Some(ev)) => format!("Bằng chứng: {}.", ev),
                        (None, None) => "Bằng chứng: bytecode bên trong JAR yêu cầu phiên bản Java cao hơn.".to_string(),
                    };
                    return Err(format!(
                        "Minecraft {} đang dùng Java {}, nhưng mod '{}' (hoặc thành phần bên trong) yêu cầu Java {}+. {}\n\
Lựa chọn xử lý:\n\
• Giữ Java {}: vào Mod & Gói -> Đã cài để tắt hoặc gỡ '{}' (hoặc tự chọn bản khác đã xác minh tương thích Java {}).\n\
• Hoặc dùng Java {}+ riêng cho phiên bản này: mở Cài đặt phiên bản -> Nâng cao -> Java riêng (các phiên bản khác giữ nguyên; cần kiểm tra các mod còn lại có tương thích Java {} không).",
                        instance.mc_version,
                        required_java_major,
                        item.name,
                        req_java,
                        evidence_note,
                        required_java_major,
                        item.name,
                        required_java_major,
                        req_java,
                        req_java
                    ));
                }
            }
        }

        let supported_loaders = crate::modrinth::detect_jar_supported_loaders(&item.path);
        let mismatch_label: Option<String> = if !supported_loaders.is_empty() {
            let target_key = match instance.loader {
                ModLoader::Fabric => "fabric",
                ModLoader::Forge => "forge",
                ModLoader::NeoForge => "neoforge",
                ModLoader::Vanilla => "vanilla",
            };
            if instance.loader == ModLoader::Vanilla || !supported_loaders.iter().any(|l| l == target_key) {
                Some(supported_loaders.join("/"))
            } else {
                None
            }
        } else if let Some(ref detected_loader) = item.loader_hint {
            let mismatch = match instance.loader {
                ModLoader::Forge => detected_loader == "fabric",
                ModLoader::NeoForge => detected_loader == "fabric",
                ModLoader::Fabric => detected_loader == "forge" || detected_loader == "neoforge",
                ModLoader::Vanilla => true,
            };
            if mismatch {
                Some(detected_loader.clone())
            } else {
                None
            }
        } else {
            None
        };
        if let Some(detected_loader) = mismatch_label {
            warnings.push(format!(
                "Mod '{}' dành cho {} nhưng phiên bản này đang dùng {}.",
                item.name,
                detected_loader,
                instance.loader.label()
            ));
        }
    }

    // 4. Read-only scan of shared/libraries for 0-byte or bad-magic JARs without deleting active/locked downloads
    let mut broken_libraries = Vec::new();
    let lib_dir = config.shared_dir().join("libraries");
    if lib_dir.exists() {
        check_broken_jars_recursive(&lib_dir, 0, &mut warnings, &mut broken_libraries);
    }

    if let Ok(mut s) = status.lock() {
        if let Some(first_warn) = warnings.first() {
            *s = format!("⚠ Kiểm tra trước khi chạy: {}", first_warn);
        }
    }

    Ok(DiagnosticReport {
        safe_ram_mb,
        warnings,
        broken_libraries,
    })
}

pub(crate) fn is_codeless_lowcode_mod(jar_path: &Path) -> bool {
    let Ok(file) = fs::File::open(jar_path) else {
        return false;
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return false;
    };
    for meta_path in ["META-INF/mods.toml", "META-INF/neoforge.mods.toml"] {
        if let Ok(mut entry) = archive.by_name(meta_path) {
            let mut buf = String::new();
            if entry.read_to_string(&mut buf).is_ok() {
                let normalized: String = buf.chars().filter(|c| !c.is_whitespace()).collect();
                let lower = normalized.to_ascii_lowercase();
                if lower.contains("modloader=\"lowcodefml\"") || lower.contains("modloader='lowcodefml'") {
                    return true;
                }
            }
        }
    }
    false
}

fn parse_multi_release_bucket(entry_name: &str) -> Option<u32> {
    let rest = entry_name.strip_prefix("META-INF/versions/")?;
    let ver_seg = rest.split('/').next()?;
    ver_seg.parse::<u32>().ok()
}

#[derive(Clone, Copy)]
struct LoaderClassFilter {
    target_loader: ModLoader,
    jar_supports_target: bool,
    skip_neoforge_fml: bool,
}

/// Skips loader-specific package subtrees of other loaders in universal multi-loader JARs
/// (for example NeoForge 26+ `fancy_mod_loader` Java 25 classes when launching Forge 1.20.1 on Java 17).
fn should_skip_loader_class(entry_name: &str, filter: &LoaderClassFilter) -> bool {
    if !filter.jar_supports_target {
        return false;
    }
    let normalized = entry_name.replace('\\', "/");
    let pkg_path = if let Some(rest) = normalized.strip_prefix("META-INF/versions/") {
        rest.split_once('/').map(|(_, tail)| tail).unwrap_or(rest)
    } else {
        normalized.as_str()
    };
    let Some((dir_only, _)) = pkg_path.rsplit_once('/') else {
        return false;
    };
    for seg in dir_only.split('/') {
        let s = seg.to_ascii_lowercase();
        match filter.target_loader {
            ModLoader::Forge => {
                if matches!(s.as_str(), "neoforge" | "fabric" | "quilt" | "fancy_mod_loader") {
                    return true;
                }
            }
            ModLoader::Fabric => {
                if matches!(
                    s.as_str(),
                    "forge" | "forgelike" | "lexforge" | "neoforge" | "quilt" | "modlauncher" | "fancy_mod_loader"
                ) {
                    return true;
                }
            }
            ModLoader::NeoForge => {
                if matches!(s.as_str(), "forge" | "lexforge" | "fabric" | "quilt") {
                    return true;
                }
                if filter.skip_neoforge_fml && s == "fancy_mod_loader" {
                    return true;
                }
            }
            ModLoader::Vanilla => {}
        }
    }
    false
}

fn parse_nested_fabric_java_req<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> Option<(Option<String>, u32)> {
    let mut entry = archive.by_name("fabric.mod.json").ok()?;
    let mut raw = String::new();
    entry.read_to_string(&mut raw).ok()?;
    let v: serde_json::Value = serde_json::from_str(&raw).ok()?;
    let sub_id = v.get("id").and_then(|x| x.as_str()).map(str::to_string);
    let java_val = v.get("depends").and_then(|d| d.get("java"))?;
    let parse_one = |s: &str| -> Option<u32> {
        let digits: String = s.chars().skip_while(|c| !c.is_ascii_digit()).take_while(|c| c.is_ascii_digit()).collect();
        digits.parse::<u32>().ok().filter(|&n| (8..=99).contains(&n))
    };
    let req = match java_val {
        serde_json::Value::String(s) => parse_one(s),
        serde_json::Value::Array(arr) => arr.iter().filter_map(|x| x.as_str().and_then(parse_one)).max(),
        _ => None,
    }?;
    Some((sub_id, req))
}

fn inspect_archive_bytecode<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    target_java: Option<u32>,
    filter: Option<LoaderClassFilter>,
    depth: usize,
    source_hint: Option<&str>,
    budget_bytes: &mut u64,
    total_classes: &mut usize,
    total_entries: &mut usize,
    max_java: &mut Option<u32>,
    truncated: &mut bool,
    corrupted: &mut bool,
    note: &mut Option<String>,
    java_evidence: &mut Option<String>,
) {
    let mut nested_sub_id: Option<String> = None;
    if depth > 0 {
        if let Some((sub_id, dep_java)) = parse_nested_fabric_java_req(archive) {
            nested_sub_id = sub_id.clone();
            if target_java.is_none_or(|tj| dep_java > tj)
                && max_java.is_none_or(|cur| dep_java > cur)
            {
                *max_java = Some(dep_java);
                let jar_lbl = source_hint.unwrap_or("nested.jar");
                let sub_lbl = sub_id.as_deref().unwrap_or("sub-mod");
                *java_evidence = Some(format!(
                    "sub-mod '{}' trong '{}' khai báo depends.java >= {}",
                    sub_lbl, jar_lbl, dep_java
                ));
            }
        }
    }
    for i in 0..archive.len() {
        *total_entries += 1;
        if *total_entries > MAX_ZIP_ENTRIES || *total_classes >= MAX_CLASS_FILES {
            *truncated = true;
            if note.is_none() {
                *note = Some(format!(
                    "vượt giới hạn kiểm tra ({} class / {} mục)",
                    *total_classes, *total_entries
                ));
            }
            break;
        }
        let Ok(mut entry) = archive.by_index(i) else {
            *corrupted = true;
            if note.is_none() {
                *note = Some("lỗi đọc mục trong file JAR".to_string());
            }
            break;
        };
        let name = entry.name().to_string();
        if entry.is_dir() {
            continue;
        }

        if depth < MAX_NESTED_DEPTH
            && (name.starts_with("META-INF/jars/") || name.starts_with("META-INF/jarjar/"))
            && name.ends_with(".jar")
        {
            let entry_sz = entry.size();
            if entry_sz > 0 && entry_sz <= *budget_bytes {
                *budget_bytes -= entry_sz;
                let mut nested_buf = Vec::new();
                if entry.take(entry_sz + 1).read_to_end(&mut nested_buf).is_ok() {
                    if let Ok(mut nested_zip) = zip::ZipArchive::new(std::io::Cursor::new(nested_buf)) {
                        inspect_archive_bytecode(
                            &mut nested_zip,
                            target_java,
                            filter,
                            depth + 1,
                            Some(&name),
                            budget_bytes,
                            total_classes,
                            total_entries,
                            max_java,
                            truncated,
                            corrupted,
                            note,
                            java_evidence,
                        );
                    } else {
                        *corrupted = true;
                        if note.is_none() {
                            *note = Some(format!("JAR lồng '{}' bị hỏng", name));
                        }
                    }
                }
            } else if entry_sz > *budget_bytes {
                *truncated = true;
                if note.is_none() {
                    *note = Some(format!("JAR lồng '{}' vượt giới hạn dung lượng đọc", name));
                }
            }
            continue;
        }

        if !name.ends_with(".class") || name == "module-info.class" {
            continue;
        }
        if let Some(f) = filter {
            if should_skip_loader_class(&name, &f) {
                continue;
            }
        }

        let mr_bucket = parse_multi_release_bucket(&name);
        if name.starts_with("META-INF/versions/") && mr_bucket.is_none() {
            continue;
        }
        // JEP 238 Multi-Release semantics: optional classes under META-INF/versions/<N>/ are only
        // loaded when running on Java >= N. When evaluating against `target_java`, skip buckets > target_java.
        if let (Some(bucket), Some(tj)) = (mr_bucket, target_java) {
            if bucket > tj {
                continue;
            }
        }

        let mut hdr = [0u8; 8];
        match entry.read_exact(&mut hdr) {
            Ok(()) if hdr[0..4] == [0xCA, 0xFE, 0xBA, 0xBE] => {
                let class_major = u16::from_be_bytes([hdr[6], hdr[7]]) as u32;
                if class_major >= 45 {
                    let java_major = class_major - 44;
                    let counts_as_required = match (mr_bucket, target_java) {
                        (None, _) => true,
                        (Some(_), Some(_)) => true, // Already filtered to bucket <= tj above
                        (Some(bucket), None) => java_major > bucket, // Only flag mislabeled higher bytecode in lower bucket
                    };
                    if counts_as_required {
                        let prev = *max_java;
                        let next = prev.map_or(java_major, |c| c.max(java_major));
                        *max_java = Some(next);
                        if prev.is_none_or(|p| java_major > p) || java_evidence.is_none() {
                            *java_evidence = Some(if let Some(jar_name) = source_hint {
                                if let Some(ref sid) = nested_sub_id {
                                    format!(
                                        "sub-mod '{}' trong '{}' (bytecode Java {}, vd: {})",
                                        sid, jar_name, java_major, name
                                    )
                                } else {
                                    format!(
                                        "JAR lồng '{}' (bytecode Java {}, vd: {})",
                                        jar_name, java_major, name
                                    )
                                }
                            } else {
                                format!("class gốc '{}' (bytecode Java {})", name, java_major)
                            });
                        }
                    }
                } else {
                    *corrupted = true;
                    if note.is_none() {
                        *note = Some(format!("class '{}' có phiên bản header không hợp lệ ({})", name, class_major));
                    }
                }
                *total_classes += 1;
            }
            _ => {
                *corrupted = true;
                if note.is_none() {
                    *note = Some(format!("class '{}' bị hỏng header bytecode", name));
                }
                break;
            }
        }
    }
}

/// Inspects JAR bytecode scoped to an instance's loader and Minecraft version,
/// skipping inactive platform subtrees inside universal multi-loader JARs.
pub fn inspect_jar_bytecode_for_context(
    jar_path: &Path,
    target_java: Option<u32>,
    target_loader: Option<ModLoader>,
    target_mc: Option<&str>,
) -> BytecodeInspectReport {
    static CACHE: OnceLock<Mutex<HashMap<String, BytecodeInspectReport>>> = OnceLock::new();
    let cache_key = fs::metadata(jar_path).ok().map(|m| {
        let mtime = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!(
            "{}|{}|{}|{:?}|{:?}|{}",
            jar_path.to_string_lossy().to_lowercase(),
            m.len(),
            mtime,
            target_java,
            target_loader.map(|l| l.label()),
            target_mc.unwrap_or("")
        )
    });
    if let Some(ref key) = cache_key {
        let map = CACHE.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap();
        if let Some(hit) = map.get(key) {
            return hit.clone();
        }
    }

    let report = (|| -> BytecodeInspectReport {
        let Ok(file) = fs::File::open(jar_path) else {
            return BytecodeInspectReport {
                required_java: None,
                scanned_classes: 0,
                truncated: false,
                corrupted: true,
                limit_note: Some("không mở được tệp JAR".to_string()),
                java_evidence: None,
            };
        };
        let Ok(mut archive) = zip::ZipArchive::new(file) else {
            return BytecodeInspectReport {
                required_java: None,
                scanned_classes: 0,
                truncated: false,
                corrupted: true,
                limit_note: Some("cấu trúc ZIP/JAR bị hỏng".to_string()),
                java_evidence: None,
            };
        };
        let filter = target_loader.map(|tl| {
            let (detected_loaders, has_modlauncher_pkg) =
                crate::modrinth::detect_archive_loaders(&mut archive);
            let target_key = match tl {
                ModLoader::Fabric => "fabric",
                ModLoader::Forge => "forge",
                ModLoader::NeoForge => "neoforge",
                ModLoader::Vanilla => "vanilla",
            };
            let jar_supports_target = detected_loaders.iter().any(|l| l == target_key);
            let skip_neoforge_fml = matches!(tl, ModLoader::NeoForge)
                && jar_supports_target
                && has_modlauncher_pkg
                && (target_mc.is_some_and(|mc| mc.starts_with("1."))
                    || target_java.unwrap_or(99) < 25);
            LoaderClassFilter {
                target_loader: tl,
                jar_supports_target,
                skip_neoforge_fml,
            }
        });
        let mut budget_bytes = MAX_NESTED_BYTES;
        let mut total_classes = 0usize;
        let mut total_entries = 0usize;
        let mut max_java: Option<u32> = None;
        let mut truncated = false;
        let mut corrupted = false;
        let mut note: Option<String> = None;
        let mut java_evidence: Option<String> = None;
        inspect_archive_bytecode(
            &mut archive,
            target_java,
            filter,
            0,
            None,
            &mut budget_bytes,
            &mut total_classes,
            &mut total_entries,
            &mut max_java,
            &mut truncated,
            &mut corrupted,
            &mut note,
            &mut java_evidence,
        );
        BytecodeInspectReport {
            required_java: max_java,
            scanned_classes: total_classes,
            truncated,
            corrupted,
            limit_note: note,
            java_evidence,
        }
    })();

    if let Some(key) = cache_key {
        let mut map = CACHE.get_or_init(|| Mutex::new(HashMap::new())).lock().unwrap();
        if map.len() > 2048 {
            map.clear();
        }
        map.insert(key, report.clone());
    }
    report
}

/// Inspects JAR bytecode (all classes up to generous resource bounds, nested JARs, and JEP-238 multi-release semantics), cached by `(path, len, mtime, target_java)`.
pub fn inspect_jar_bytecode(jar_path: &Path, target_java: Option<u32>) -> BytecodeInspectReport {
    inspect_jar_bytecode_for_context(jar_path, target_java, None, None)
}

/// Returns `(required_java, evidence_summary)` if the mod JAR requires a Java major version
/// higher than `target_java`. Safe to call from UI threads because `inspect_jar_bytecode_for_context`
/// is memoized by `(path, len, mtime, target_java, loader, mc)`.
pub fn inspect_mod_java_requirement(
    jar_path: &Path,
    target_java: u32,
    loader: ModLoader,
    mc_version: &str,
) -> Option<(u32, Option<String>)> {
    let declared = crate::modrinth::jar_required_java_major(jar_path);
    let bc = inspect_jar_bytecode_for_context(jar_path, Some(target_java), Some(loader), Some(mc_version));
    let req = match (declared, bc.required_java) {
        (Some(a), Some(b)) => Some(a.max(b)),
        (a, b) => a.or(b),
    }?;
    if req <= target_java {
        return None;
    }
    let ev = match (declared, bc.java_evidence) {
        (Some(a), Some(b)) => Some(format!("metadata Java {}+ và {}", a, b)),
        (Some(a), None) => Some(format!("metadata depends.java >= {}", a)),
        (None, Some(b)) => Some(b),
        (None, None) => None,
    };
    Some((req, ev))
}

/// Inspects JAR bytecode headers (including nested JARs, respecting multi-release semantics) to detect required Java version.
pub fn jar_bytecode_java_major(jar_path: &Path) -> Option<u32> {
    inspect_jar_bytecode(jar_path, None).required_java
}

fn is_library_active_or_locked(path: &Path) -> bool {
    let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
    if let Some(parent) = path.parent() {
        for ext in [".part", ".tmp", ".lock"] {
            if parent.join(format!("{}{}", fname, ext)).exists() {
                return true;
            }
        }
    }
    if let Ok(meta) = fs::metadata(path) {
        if let Ok(mtime) = meta.modified() {
            if SystemTime::now().duration_since(mtime).unwrap_or(Duration::from_secs(999)) < Duration::from_secs(30) {
                return true;
            }
        }
    }
    // Probe write access without truncating to avoid touching files held exclusively by another process
    fs::OpenOptions::new().write(true).open(path).is_err()
}

/// Safely quarantines a stale corrupted/0-byte shared library to `.broken` ONLY if no active writer holds or recently touched it.
pub fn quarantine_stale_broken_library(path: &Path) -> Result<bool, String> {
    if !path.is_file() {
        return Ok(false);
    }
    if is_library_active_or_locked(path) {
        return Err(format!(
            "Thư viện '{}' đang được tác vụ/tiến trình khác tải hoặc khóa — không tự xóa.",
            path.display()
        ));
    }
    let broken_path = PathBuf::from(format!(
        "{}.broken_{}",
        path.display(),
        SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0)
    ));
    fs::rename(path, &broken_path)
        .map(|_| true)
        .map_err(|e| format!("Không thể cách ly thư viện hỏng '{}': {}", path.display(), e))
}

fn check_broken_jars_recursive(
    dir: &Path,
    depth: usize,
    warnings: &mut Vec<String>,
    broken_libraries: &mut Vec<PathBuf>,
) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            check_broken_jars_recursive(&p, depth + 1, warnings, broken_libraries);
        } else if p.extension().and_then(|e| e.to_str()) == Some("jar") {
            let is_broken = match entry.metadata() {
                Ok(meta) if meta.len() == 0 => true,
                Ok(meta) if meta.len() < 22 => true,
                Ok(_) => {
                    let mut magic = [0u8; 2];
                    match fs::File::open(&p).and_then(|mut f| f.read_exact(&mut magic)) {
                        Ok(()) => magic != [0x50, 0x4B],
                        Err(_) => false,
                    }
                }
                Err(_) => false,
            };
            if is_broken {
                if is_library_active_or_locked(&p) {
                    warnings.push(format!(
                        "Thư viện '{}' đang được tiến trình khác tải hoặc sử dụng (bỏ qua can thiệp).",
                        p.display()
                    ));
                } else {
                    broken_libraries.push(p.clone());
                    warnings.push(format!("Phát hiện thư viện hỏng/rỗng cần phục hồi: {}", p.display()));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{InstanceConfig, ModLoader};
    use std::io::Write;
    use std::path::PathBuf;

    fn write_fabric_jar(path: &Path, json_body: &str) {
        let f = fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        zw.start_file("fabric.mod.json", opts).unwrap();
        zw.write_all(json_body.as_bytes()).unwrap();
        zw.finish().unwrap();
    }

    #[test]
    fn test_diagnostics_blocks_java25_mod_and_duplicate_id() {
        let base = std::env::temp_dir().join("vn_launcher_diag_test");
        let _ = fs::remove_dir_all(&base);
        let inst = InstanceConfig::new("DiagTest", "1.21.1", ModLoader::Fabric);
        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let mods_dir = cfg.instance_game_dir(&inst.id).join("mods");
        fs::create_dir_all(&mods_dir).unwrap();

        let status = Arc::new(Mutex::new(String::new()));
        let fake_java = PathBuf::from(file!()); // existing file path for test

        // 1. Java 25 mod on Java 21 instance must error
        let j25 = mods_dir.join("c2me-0.4.0.jar");
        write_fabric_jar(&j25, r#"{"id":"c2me","version":"0.4.0","depends":{"java":">=25"}}"#);
        let err = run_pre_launch_checks(&cfg, &inst, 21, &fake_java, &status).unwrap_err();
        assert!(err.contains("Java 25+"), "Unexpected error: {}", err);
        let _ = fs::remove_file(&j25);

        // 1b. Bytecode-only Java 25 class header (no fabric.mod.json depends.java) must ALSO be blocked on Java 21
        let j25_bc = mods_dir.join("undeclared-java25.jar");
        {
            let f = fs::File::create(&j25_bc).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("fabric.mod.json", opts).unwrap();
            zw.write_all(br#"{"id":"undeclared25","version":"1.0.0"}"#).unwrap();
            zw.start_file("net/example/Main.class", opts).unwrap();
            // CAFEBABE minor=0 major=69 (Java 25 = 44 + 25)
            zw.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 69]).unwrap();
            zw.finish().unwrap();
        }
        let err_bc = run_pre_launch_checks(&cfg, &inst, 21, &fake_java, &status).unwrap_err();
        assert!(err_bc.contains("Java 25+"), "Bytecode Java 25 must be caught even without metadata depends.java: {}", err_bc);
        let _ = fs::remove_file(&j25_bc);

        // 2. Duplicate mod_id must error
        write_fabric_jar(&mods_dir.join("sodium-a.jar"), r#"{"id":"sodium","version":"0.6.0"}"#);
        write_fabric_jar(&mods_dir.join("sodium-b.jar"), r#"{"id":"sodium","version":"0.6.1"}"#);
        let err2 = run_pre_launch_checks(&cfg, &inst, 21, &fake_java, &status).unwrap_err();
        assert!(err2.contains("trùng ID 'sodium'"), "Unexpected error: {}", err2);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_deterministic_ram_clamping() {
        assert_eq!(clamp_ram_to_available(3072, 6000), None);
        assert_eq!(clamp_ram_to_available(4096, 2500), Some(1476));
        assert_eq!(clamp_ram_to_available(4096, 1500), Some(1024));
        assert_eq!(clamp_ram_to_available(1024, 1500), None);
    }

    #[test]
    fn test_bytecode_beyond_8_classes_multirelease_nested_corrupt_and_safe_lib_scan() {
        let base = std::env::temp_dir().join(format!("vn_diag_deep_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        // 1. Incompatible Java 25 class located AFTER 12 benign Java 17 classes must still be caught!
        let late_jar = base.join("late-j25.jar");
        {
            let f = fs::File::create(&late_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            for idx in 0..12 {
                zw.start_file(format!("pkg/C{}.class", idx), opts).unwrap();
                zw.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 61]).unwrap(); // Java 17
            }
            zw.start_file("pkg/C12Late.class", opts).unwrap();
            zw.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 69]).unwrap(); // Java 25
            zw.finish().unwrap();
        }
        assert_eq!(jar_bytecode_java_major(&late_jar), Some(25));
        let rep_late = inspect_jar_bytecode(&late_jar, Some(21));
        assert_eq!(rep_late.required_java, Some(25));
        assert_eq!(rep_late.scanned_classes, 13);
        assert!(!rep_late.corrupted);

        // 2. Multi-release JAR: root classes Java 17 + optional META-INF/versions/21/Mod.class (Java 21) -> OK on Java 17!
        let mr_ok = base.join("multirelease-ok.jar");
        {
            let f = fs::File::create(&mr_ok).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("pkg/Base.class", opts).unwrap();
            zw.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 61]).unwrap();
            zw.start_file("META-INF/versions/21/pkg/Modern.class", opts).unwrap();
            zw.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 65]).unwrap(); // Java 21 optional
            zw.finish().unwrap();
        }
        let mr_on_17 = inspect_jar_bytecode(&mr_ok, Some(17));
        assert_eq!(mr_on_17.required_java, Some(17), "Optional Java 21 MR class must NOT block Java 17");
        let mr_on_21 = inspect_jar_bytecode(&mr_ok, Some(21));
        assert_eq!(mr_on_21.required_java, Some(21));

        // 3. Mislabeled Java 25 bytecode inside META-INF/versions/17/ -> MUST block Java 17
        let mr_bad = base.join("multirelease-bad.jar");
        {
            let f = fs::File::create(&mr_bad).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("META-INF/versions/17/pkg/Bad.class", opts).unwrap();
            zw.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 69]).unwrap(); // Java 25 inside v17 bucket!
            zw.finish().unwrap();
        }
        assert_eq!(inspect_jar_bytecode(&mr_bad, Some(17)).required_java, Some(25));

        // 4. Nested JAR under META-INF/jars/ compiled for Java 25 -> caught!
        let nested_jar = base.join("nested-j25.jar");
        {
            let mut sub_bytes = Vec::new();
            {
                let mut szw = zip::ZipWriter::new(std::io::Cursor::new(&mut sub_bytes));
                let opts = zip::write::SimpleFileOptions::default();
                szw.start_file("sub/Inner25.class", opts).unwrap();
                szw.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 69]).unwrap();
                szw.finish().unwrap();
            }
            let f = fs::File::create(&nested_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("pkg/Main17.class", opts).unwrap();
            zw.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 61]).unwrap();
            zw.start_file("META-INF/jars/inner.jar", opts).unwrap();
            zw.write_all(&sub_bytes).unwrap();
            zw.finish().unwrap();
        }
        assert_eq!(jar_bytecode_java_major(&nested_jar), Some(25));

        // 5. Corrupted JAR / header -> corrupted=true
        let bad_zip = base.join("corrupt.jar");
        fs::write(&bad_zip, b"not_a_zip").unwrap();
        let bad_rep = inspect_jar_bytecode(&bad_zip, Some(21));
        assert!(bad_rep.corrupted);

        // 6. check_broken_jars_recursive must NEVER delete an active/locked .part library
        let libs = base.join("libs");
        fs::create_dir_all(&libs).unwrap();
        let active_lib = libs.join("downloading.jar");
        fs::write(&active_lib, b"").unwrap();
        fs::write(libs.join("downloading.jar.part"), b"partial").unwrap();
        let mut warns = Vec::new();
        let mut broken = Vec::new();
        check_broken_jars_recursive(&libs, 0, &mut warns, &mut broken);
        assert!(active_lib.exists(), "Preflight must NEVER delete an actively downloading JAR");
        assert!(broken.is_empty(), "Active .part sibling must not be queued for deletion");
        assert!(warns.iter().any(|w| w.contains("đang được tiến trình khác tải")));

        // 7. Forge `modLoader="lowcodefml"` codeless datapack JAR with unused Java 21 stub Main.class must NOT block 1.20.1 (Java 17)
        let inst_forge = InstanceConfig::new("LowcodeTest", "1.20.1", ModLoader::Forge);
        let mut cfg_lc = LauncherConfig::default();
        cfg_lc.custom_data_dir = base.to_string_lossy().to_string();
        let lc_mods_dir = cfg_lc.instance_game_dir(&inst_forge.id).join("mods");
        fs::create_dir_all(&lc_mods_dir).unwrap();
        let lc_jar = lc_mods_dir.join("ATi Structures Default V1.4.2 (1.20+).jar");
        {
            let f = fs::File::create(&lc_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("META-INF/mods.toml", opts).unwrap();
            zw.write_all(b"modLoader=\"lowcodefml\"\nloaderVersion=\"[1,)\"\n[[mods]]\nmodId=\"atistructures\"\nversion=\"1.4.0\"\n").unwrap();
            zw.start_file("ati/structures/Main.class", opts).unwrap();
            zw.write_all(&[0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 65]).unwrap(); // Java 21 stub
            zw.finish().unwrap();
        }
        let fake_java = PathBuf::from(file!());
        let status = Arc::new(Mutex::new(String::new()));
        let diag_ok = run_pre_launch_checks(&cfg_lc, &inst_forge, 17, &fake_java, &status)
            .expect("lowcodefml codeless mod should warn instead of blocking Java 17 launch");
        assert!(diag_ok.warnings.iter().any(|w| w.contains("lowcodefml")));

        // 8. Two separate Forge mods whose [[dependencies.*]] mention modId="forge" must NEVER trigger false duplicate ID 'forge'
        let lb_jar = lc_mods_dir.join("Loot Beams Refork-forge-1.20.1-3.4.7.jar");
        let tc_jar = lc_mods_dir.join("Tooltips Core-forge-1.20.1-0.1.0.jar");
        for (p, mid, name) in [
            (&lb_jar, "lootbeams", "Loot Beams Refork"),
            (&tc_jar, "tooltipscore", "Tooltips Core"),
        ] {
            let f = fs::File::create(p).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("META-INF/mods.toml", opts).unwrap();
            let toml = format!(
                "modLoader=\"javafml\"\nloaderVersion=\"[47,)\"\n[[dependencies.{0}]]\nmodId=\"forge\"\nmandatory=true\nversionRange=\"[47,)\"\n[[mods]]\nmodId=\"{0}\" #mandatory\nversion=\"1.0.0\"\ndisplayName=\"{1}\"\n",
                mid, name
            );
            zw.write_all(toml.as_bytes()).unwrap();
            zw.finish().unwrap();
        }
        let diag_multi_forge = run_pre_launch_checks(&cfg_lc, &inst_forge, 17, &fake_java, &status)
            .expect("Separate Forge mods mentioning modId='forge' in dependencies must pass duplicate modId check");
        assert!(diag_multi_forge.warnings.iter().any(|w| w.contains("lowcodefml")));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_universal_multiloader_jar_preloading_tricks_layout_and_single_loader_block() {
        let base = std::env::temp_dir().join("vn_diag_universal_multiloader_test");
        let _ = fs::remove_dir_all(&base);
        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let fake_java = PathBuf::from(file!());
        let status = Arc::new(Mutex::new(String::new()));

        let make_class = |major: u16| -> Vec<u8> {
            let mut cls = vec![0xCA, 0xFE, 0xBA, 0xBE, 0, 0, 0, 0];
            cls[6..8].copy_from_slice(&major.to_be_bytes());
            cls
        };
        // Nested Java 8 library jar inside META-INF/jars/
        let mut nested_buf = std::io::Cursor::new(Vec::new());
        {
            let mut nz = zip::ZipWriter::new(&mut nested_buf);
            nz.start_file(
                "net/lenni0451/reflect/Reflect.class",
                zip::write::SimpleFileOptions::default(),
            )
            .unwrap();
            nz.write_all(&make_class(52)).unwrap(); // Java 8
            nz.finish().unwrap();
        }
        let nested_bytes = nested_buf.into_inner();

        let write_universal = |dir: &Path, name: &str| {
            fs::create_dir_all(dir).unwrap();
            let f = fs::File::create(dir.join(name)).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opt = zip::write::SimpleFileOptions::default();
            z.start_file("fabric.mod.json", opt).unwrap();
            z.write_all(br#"{"id":"preloading_tricks","version":"3.7.3","depends":{"fabricloader":">=0.19","minecraft":">=1.20.1","fabric-api":"*"}}"#).unwrap();
            z.start_file("META-INF/neoforge.mods.toml", opt).unwrap();
            z.write_all(b"modLoader=\"javafml\"\n[[mods]]\nmodId=\"preloading_tricks\"\nversion=\"3.7.3\"\n").unwrap();
            z.start_file("META-INF/services/net.minecraftforge.forgespi.locating.IModLocator", opt).unwrap();
            z.write_all(b"settingdust.preloading_tricks.forge.ForgeLocator\n").unwrap();
            z.start_file("META-INF/services/net.neoforged.neoforgespi.locating.IModLocator", opt).unwrap();
            z.write_all(b"settingdust.preloading_tricks.neoforge.modlauncher.NeoLocator\n").unwrap();

            for cls_path in [
                "settingdust/preloading_tricks/api/Api.class",
                "settingdust/preloading_tricks/util/Util.class",
                "settingdust/preloading_tricks/fabric/FabricInit.class",
                "settingdust/preloading_tricks/forge/ForgeLocator.class",
                "settingdust/preloading_tricks/forgelike/BaseLocator.class",
                "settingdust/preloading_tricks/modlauncher/CommonML.class",
            ] {
                z.start_file(cls_path, opt).unwrap();
                z.write_all(&make_class(61)).unwrap(); // Java 17
            }
            z.start_file("settingdust/preloading_tricks/neoforge/modlauncher/NeoLocator.class", opt).unwrap();
            z.write_all(&make_class(65)).unwrap(); // Java 21
            z.start_file("settingdust/preloading_tricks/neoforge/fancy_mod_loader/Fml26Locator.class", opt).unwrap();
            z.write_all(&make_class(69)).unwrap(); // Java 25
            z.start_file("META-INF/jars/Reflect-1.6.3.jar", opt).unwrap();
            z.write_all(&nested_bytes).unwrap();
            z.finish().unwrap();
        };

        // 1. Forge 1.20.1 (Java 17) must PASS with 0 errors and 0 loader/Java mismatch warnings
        let mut inst_forge = InstanceConfig::new("MC 1.20.1 Forge", "1.20.1", ModLoader::Forge);
        inst_forge.ram_mb = 512;
        let forge_jar = cfg.instance_game_dir(&inst_forge.id).join("mods").join("preloading-tricks-3.7.3.jar");
        write_universal(forge_jar.parent().unwrap(), "preloading-tricks-3.7.3.jar");
        assert_eq!(
            crate::modrinth::detect_jar_supported_loaders(&forge_jar),
            vec!["fabric".to_string(), "forge".to_string(), "neoforge".to_string()]
        );
        let rep_forge = run_pre_launch_checks(&cfg, &inst_forge, 17, &fake_java, &status)
            .expect("Universal multi-loader JAR must pass Forge 1.20.1 Java 17 pre-launch check");
        assert!(
            !rep_forge.warnings.iter().any(|w| w.contains("dành cho ") || w.contains("Java")),
            "Universal JAR supporting Forge should have no loader/Java mismatch warnings, got: {:?}",
            rep_forge.warnings
        );

        // 2. NeoForge 1.21.11 (Java 21) must PASS (keeps neoforge/modlauncher Java 21, skips neoforge/fancy_mod_loader Java 25)
        let mut inst_neo = InstanceConfig::new("MC 1.21.11 NeoForge", "1.21.11", ModLoader::NeoForge);
        inst_neo.ram_mb = 512;
        write_universal(
            &cfg.instance_game_dir(&inst_neo.id).join("mods"),
            "preloading-tricks-3.7.3.jar",
        );
        let rep_neo = run_pre_launch_checks(&cfg, &inst_neo, 21, &fake_java, &status)
            .expect("Universal multi-loader JAR must pass NeoForge 1.21.11 Java 21 without Java 25 FML block");
        assert!(
            !rep_neo.warnings.iter().any(|w| w.contains("dành cho ") || w.contains("Java")),
            "Unexpected NeoForge warnings: {:?}",
            rep_neo.warnings
        );

        // 3. Fabric 1.20.1 (Java 17) must PASS
        let mut inst_fabric = InstanceConfig::new("MC 1.20.1 Fabric", "1.20.1", ModLoader::Fabric);
        inst_fabric.ram_mb = 512;
        write_universal(
            &cfg.instance_game_dir(&inst_fabric.id).join("mods"),
            "preloading-tricks-3.7.3.jar",
        );
        let rep_fabric = run_pre_launch_checks(&cfg, &inst_fabric, 17, &fake_java, &status)
            .expect("Universal multi-loader JAR must pass Fabric 1.20.1 Java 17");
        assert!(
            !rep_fabric.warnings.iter().any(|w| w.contains("dành cho ") || w.contains("Java")),
            "Unexpected Fabric warnings: {:?}",
            rep_fabric.warnings
        );

        // 4. Single-loader Forge Java 25 mod on Forge 1.20.1 (Java 17) MUST STILL BLOCK
        let inst_bad_forge = InstanceConfig::new("Bad Forge", "1.20.1", ModLoader::Forge);
        let bad_mods = cfg.instance_game_dir(&inst_bad_forge.id).join("mods");
        fs::create_dir_all(&bad_mods).unwrap();
        {
            let f = fs::File::create(bad_mods.join("forge-java25-only.jar")).unwrap();
            let mut z = zip::ZipWriter::new(f);
            let opt = zip::write::SimpleFileOptions::default();
            z.start_file("META-INF/mods.toml", opt).unwrap();
            z.write_all(b"modLoader=\"javafml\"\n[[mods]]\nmodId=\"forgejava25\"\nversion=\"1.0\"\n").unwrap();
            z.start_file("com/example/forge/OnlyForge25.class", opt).unwrap();
            z.write_all(&make_class(69)).unwrap(); // Java 25
            z.finish().unwrap();
        }
        let err_bad = run_pre_launch_checks(&cfg, &inst_bad_forge, 17, &fake_java, &status)
            .expect_err("Real Java 25 Forge-only mod on Java 17 must still be blocked");
        assert!(err_bad.contains("Java 25+"), "Unexpected error message: {err_bad}");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_diagnostics_nested_submod_java25_and_instance_isolation() {
        use std::io::Write;
        let base = std::env::temp_dir().join(format!("vn_diag_nested_j25_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();

        let make_class = |major: u16| -> Vec<u8> {
            let mut b = vec![0xCA, 0xFE, 0xBA, 0xBE, 0x00, 0x00];
            b.extend_from_slice(&major.to_be_bytes());
            b
        };

        let mut inst_a = InstanceConfig::new("MC 1.21.11 A", "1.21.11", ModLoader::Fabric);
        inst_a.ram_mb = 512;
        let mut inst_b = InstanceConfig::new("MC 1.21.11 B", "1.21.11", ModLoader::Fabric);
        inst_b.ram_mb = 512;
        let mods_a = cfg.instance_game_dir(&inst_a.id).join("mods");
        fs::create_dir_all(&mods_a).unwrap();

        // 1. Outer metadata Java 21, root class Java 21, nested sub-mod Java 25 (like C2ME)
        let nested_jar_bytes = {
            let mut cur = std::io::Cursor::new(Vec::new());
            {
                let mut zw = zip::ZipWriter::new(&mut cur);
                let opt = zip::write::SimpleFileOptions::default();
                zw.start_file("fabric.mod.json", opt).unwrap();
                zw.write_all(br#"{"schemaVersion":1,"id":"c2me-opts-natives-math","version":"0.4.0","depends":{"java":">=25"}}"#).unwrap();
                zw.start_file("com/ishland/c2me/opts/natives_math/ModuleEntryPoint.class", opt).unwrap();
                zw.write_all(&make_class(69)).unwrap();
                zw.finish().unwrap();
            }
            cur.into_inner()
        };
        let c2me_like = mods_a.join("c2me-like.jar");
        {
            let f = fs::File::create(&c2me_like).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opt = zip::write::SimpleFileOptions::default();
            zw.start_file("fabric.mod.json", opt).unwrap();
            zw.write_all(br#"{"schemaVersion":1,"id":"c2me","version":"0.4.0","depends":{"java":">=21","minecraft":"=1.21.11"}}"#).unwrap();
            zw.start_file("com/ishland/c2me/C2MEMod.class", opt).unwrap();
            zw.write_all(&make_class(65)).unwrap(); // Java 21
            zw.start_file("META-INF/jars/c2me-fabric-opts-natives-math.jar", opt).unwrap();
            zw.write_all(&nested_jar_bytes).unwrap();
            zw.finish().unwrap();
        }

        let fake_java = base.join("javaw.exe");
        fs::write(&fake_java, b"stub").unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let err = run_pre_launch_checks(&cfg, &inst_a, 21, &fake_java, &status)
            .expect_err("Nested Java 25 sub-mod must block Java 21 launch");
        assert!(err.contains("Minecraft 1.21.11 đang dùng Java 21"), "Got: {err}");
        assert!(err.contains("Java 25+"), "Got: {err}");
        assert!(err.contains("c2me-opts-natives-math"), "Must show sub-mod evidence: {err}");
        assert!(!err.contains("sai bản Minecraft"), "Must not blame MC version: {err}");
        assert!(!err.contains("thay bản cũ hơn"), "Must not promise older version: {err}");

        // 2. Multi-release JAR (root Java 21 + META-INF/versions/25/Opt.class) must PASS on Java 21
        let mr_jar = mods_a.join("mr-ok.jar");
        {
            let f = fs::File::create(&mr_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opt = zip::write::SimpleFileOptions::default();
            zw.start_file("pkg/Main.class", opt).unwrap();
            zw.write_all(&make_class(65)).unwrap();
            zw.start_file("META-INF/versions/25/pkg/Opt.class", opt).unwrap();
            zw.write_all(&make_class(69)).unwrap();
            zw.finish().unwrap();
        }
        assert!(
            inspect_mod_java_requirement(&mr_jar, 21, ModLoader::Fabric, "1.21.11").is_none(),
            "Multi-release Java 25 optional class must pass on Java 21"
        );

        // 3. Normal Java 21 mod passes on Java 21
        let j21_jar = mods_a.join("normal-j21.jar");
        {
            let f = fs::File::create(&j21_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opt = zip::write::SimpleFileOptions::default();
            zw.start_file("fabric.mod.json", opt).unwrap();
            zw.write_all(br#"{"schemaVersion":1,"id":"normal21","version":"1.0","depends":{"java":">=21"}}"#).unwrap();
            zw.start_file("pkg/Normal.class", opt).unwrap();
            zw.write_all(&make_class(65)).unwrap();
            zw.finish().unwrap();
        }
        assert!(
            inspect_mod_java_requirement(&j21_jar, 21, ModLoader::Fabric, "1.21.11").is_none(),
            "Java 21 mod must pass on Java 21"
        );

        // 4. Per-instance custom Java path on inst_a must NOT affect inst_b
        let fake_j25_dir = cfg.runtimes_dir().join("java-25").join("bin");
        fs::create_dir_all(&fake_j25_dir).unwrap();
        let fake_j25 = fake_j25_dir.join("javaw.exe");
        fs::write(&fake_j25, b"stub").unwrap();
        inst_a.java_path = fake_j25.to_string_lossy().to_string();
        let (maj_b, _) = crate::java::resolve_instance_java_info(
            &cfg.runtimes_dir(),
            &cfg.shared_dir(),
            &inst_b.mc_version,
            &inst_b.java_path,
            &cfg.custom_java_path,
        );
        assert_eq!(maj_b, 21, "Other instance must remain on default Java 21");

        let _ = fs::remove_dir_all(&base);
    }
}
