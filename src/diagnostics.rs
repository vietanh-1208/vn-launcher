use crate::config::{InstanceConfig, LauncherConfig, ModLoader};
use crate::modrinth::{list_installed, ContentKind};
use std::collections::HashMap;
use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

pub struct DiagnosticReport {
    pub safe_ram_mb: u32,
    pub warnings: Vec<String>,
}

/// Runs pre-launch diagnostics before starting Minecraft:
/// 1. Duplicate/conflicting mod IDs or invalid Java module names (e.g. `_1._20._1`)
/// 2. Loader mismatch (e.g. Fabric mod in Forge instance)
/// 3. Available system RAM check (prevents OOM/freeze on weak PCs)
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

    if avail_mb > 0 && instance.ram_mb > avail_mb.saturating_sub(768) {
        let clamped = avail_mb.saturating_sub(1024).max(1024).min(instance.ram_mb);
        if clamped < instance.ram_mb {
            warnings.push(format!(
                "RAM trống hiện tại ({} MB / {} MB) thấp hơn mức cấp phát ({} MB). Tự động hạ xuống {} MB để tránh treo máy.",
                avail_mb, total_mb, instance.ram_mb, clamped
            ));
            safe_ram_mb = clamped;
        }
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

        if let Some(req_java) = crate::modrinth::jar_required_java_major(&item.path) {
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

    // 4. Scan libraries/ for leftover broken `_1._20._1` or empty 0-byte jars
    let lib_dir = config.shared_dir().join("libraries");
    if lib_dir.exists() {
        check_broken_jars_recursive(&lib_dir, 0, &mut warnings);
    }

    if let Ok(mut s) = status.lock() {
        if let Some(first_warn) = warnings.first() {
            *s = format!("⚠ Kiểm tra trước khi chạy: {}", first_warn);
        }
    }

    Ok(DiagnosticReport {
        safe_ram_mb,
        warnings,
    })
}

fn check_broken_jars_recursive(dir: &Path, depth: usize, warnings: &mut Vec<String>) {
    if depth > 6 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            check_broken_jars_recursive(&p, depth + 1, warnings);
        } else if p.extension().and_then(|e| e.to_str()) == Some("jar") {
            if let Ok(meta) = entry.metadata() {
                if meta.len() == 0 {
                    let _ = fs::remove_file(&p);
                    warnings.push(format!("Đã tự xóa file thư viện rỗng bị lỗi: {}", p.display()));
                }
            }
        }
    }
}
