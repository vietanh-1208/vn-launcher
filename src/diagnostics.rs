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
        let bc_report = inspect_jar_bytecode(&item.path, Some(required_java_major));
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
                return Err(format!(
                    "Mod '{}' yêu cầu Java {}+, nhưng phiên bản {} đang dùng Java {}. Hãy tắt hoặc thay bản cũ hơn của mod này trong tab Nội dung.",
                    item.name, req_java, instance.mc_version, required_java_major
                ));
            }
        }

        if let Some(ref detected_loader) = item.loader_hint {
            let mismatch = match instance.loader {
                ModLoader::Forge => detected_loader == "fabric",
                ModLoader::NeoForge => detected_loader == "fabric",
                ModLoader::Fabric => detected_loader == "forge" || detected_loader == "neoforge",
                ModLoader::Vanilla => true,
            };
            if mismatch {
                warnings.push(format!(
                    "Mod '{}' dành cho {} nhưng phiên bản này đang dùng {}.",
                    item.name,
                    detected_loader,
                    instance.loader.label()
                ));
            }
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

fn parse_multi_release_bucket(entry_name: &str) -> Option<u32> {
    let rest = entry_name.strip_prefix("META-INF/versions/")?;
    let ver_seg = rest.split('/').next()?;
    ver_seg.parse::<u32>().ok()
}

fn inspect_archive_bytecode<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    target_java: Option<u32>,
    depth: usize,
    budget_bytes: &mut u64,
    total_classes: &mut usize,
    total_entries: &mut usize,
    max_java: &mut Option<u32>,
    truncated: &mut bool,
    corrupted: &mut bool,
    note: &mut Option<String>,
) {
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
                            depth + 1,
                            budget_bytes,
                            total_classes,
                            total_entries,
                            max_java,
                            truncated,
                            corrupted,
                            note,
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
                        *max_java = Some(max_java.map_or(java_major, |c| c.max(java_major)));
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

/// Inspects JAR bytecode (all classes up to generous resource bounds, nested JARs, and JEP-238 multi-release semantics), cached by `(path, len, mtime, target_java)`.
pub fn inspect_jar_bytecode(jar_path: &Path, target_java: Option<u32>) -> BytecodeInspectReport {
    static CACHE: OnceLock<Mutex<HashMap<String, BytecodeInspectReport>>> = OnceLock::new();
    let cache_key = fs::metadata(jar_path).ok().map(|m| {
        let mtime = m
            .modified()
            .ok()
            .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        format!(
            "{}|{}|{}|{:?}",
            jar_path.to_string_lossy().to_lowercase(),
            m.len(),
            mtime,
            target_java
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
            };
        };
        let Ok(mut archive) = zip::ZipArchive::new(file) else {
            return BytecodeInspectReport {
                required_java: None,
                scanned_classes: 0,
                truncated: false,
                corrupted: true,
                limit_note: Some("cấu trúc ZIP/JAR bị hỏng".to_string()),
            };
        };
        let mut budget_bytes = MAX_NESTED_BYTES;
        let mut total_classes = 0usize;
        let mut total_entries = 0usize;
        let mut max_java: Option<u32> = None;
        let mut truncated = false;
        let mut corrupted = false;
        let mut note: Option<String> = None;
        inspect_archive_bytecode(
            &mut archive,
            target_java,
            0,
            &mut budget_bytes,
            &mut total_classes,
            &mut total_entries,
            &mut max_java,
            &mut truncated,
            &mut corrupted,
            &mut note,
        );
        BytecodeInspectReport {
            required_java: max_java,
            scanned_classes: total_classes,
            truncated,
            corrupted,
            limit_note: note,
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

        let _ = fs::remove_dir_all(&base);
    }
}
