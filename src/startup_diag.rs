//! Early startup diagnostics, rotating `startup.log`, Win32 panic/error reporting,
//! Per-Monitor V2 DPI awareness, multi-monitor work-area bounds recovery, and
//! OpenGL/renderer fallback classification.

#![allow(dead_code)]

use std::fs::{self, OpenOptions};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};
use std::time::{SystemTime, UNIX_EPOCH};

pub const MAX_STARTUP_LOG_BYTES: u64 = 512 * 1024;
pub const DEFAULT_WINDOW_WIDTH: f32 = 1120.0;
pub const DEFAULT_WINDOW_HEIGHT: f32 = 720.0;
pub const DEFAULT_MIN_WINDOW_WIDTH: f32 = 960.0;
pub const DEFAULT_MIN_WINDOW_HEIGHT: f32 = 600.0;

static LOG_STATE: OnceLock<Mutex<Option<PathBuf>>> = OnceLock::new();
static SUPPRESS_DIALOGS: AtomicBool = AtomicBool::new(false);
static DIALOG_SHOWN: AtomicBool = AtomicBool::new(false);

fn log_state_slot() -> &'static Mutex<Option<PathBuf>> {
    LOG_STATE.get_or_init(|| Mutex::new(None))
}

/// Returns candidate paths for `startup.log` in preference order:
/// 1. `%APPDATA%\VNLauncher\logs\startup.log`
/// 2. `%LOCALAPPDATA%\VNLauncher\logs\startup.log`
/// 3. `%TEMP%\vn-launcher-logs\startup.log`
pub fn resolve_log_candidates() -> Vec<PathBuf> {
    let mut out = Vec::with_capacity(3);
    if let Some(cfg_dir) = dirs::config_dir() {
        out.push(cfg_dir.join("VNLauncher").join("logs").join("startup.log"));
    }
    if let Some(local_dir) = dirs::data_local_dir() {
        let p = local_dir.join("VNLauncher").join("logs").join("startup.log");
        if !out.contains(&p) {
            out.push(p);
        }
    }
    let tmp_p = std::env::temp_dir()
        .join("vn-launcher-logs")
        .join("startup.log");
    if !out.contains(&tmp_p) {
        out.push(tmp_p);
    }
    out
}

/// Picks the first candidate path whose parent directory can be created and file opened for append.
pub fn resolve_writable_log_path_from(candidates: &[PathBuf]) -> Option<PathBuf> {
    for candidate in candidates {
        if let Some(parent) = candidate.parent() {
            if !parent.as_os_str().is_empty() && fs::create_dir_all(parent).is_err() {
                continue;
            }
        }
        if OpenOptions::new()
            .create(true)
            .append(true)
            .open(candidate)
            .is_ok()
        {
            return Some(candidate.clone());
        }
    }
    None
}

/// Rotates `startup.log` -> `startup.log.1` when size reaches `max_bytes`.
pub fn rotate_log_if_needed(path: &Path, max_bytes: u64) -> Result<(), String> {
    let Ok(meta) = fs::metadata(path) else {
        return Ok(());
    };
    if meta.len() < max_bytes {
        return Ok(());
    }
    let backup = PathBuf::from(format!("{}.1", path.display()));
    if backup.exists() {
        let _ = fs::remove_file(&backup);
    }
    fs::rename(path, &backup)
        .map_err(|e| format!("Không xoay vòng được {}: {}", path.display(), e))
}

/// Formats `SystemTime` as `YYYY-MM-DD HH:MM:SS.mmm UTC` without external dependencies.
pub fn format_utc_timestamp(now: SystemTime) -> String {
    let dur = now.duration_since(UNIX_EPOCH).unwrap_or_default();
    let total_secs = dur.as_secs();
    let millis = dur.subsec_millis();
    let days = (total_secs / 86_400) as i64;
    let sod = total_secs % 86_400;
    let hour = sod / 3_600;
    let min = (sod % 3_600) / 60;
    let sec = sod % 60;

    // Howard Hinnant's civil-from-days algorithm (days since 1970-01-01)
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = (yoe as i64) + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = y + if m <= 2 { 1 } else { 0 };

    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} UTC",
        year, m, d, hour, min, sec, millis
    )
}

fn find_ascii_case_insensitive(haystack: &str, needle_lower: &str, from: usize) -> Option<usize> {
    let h_bytes = haystack.as_bytes();
    let n_bytes = needle_lower.as_bytes();
    if n_bytes.is_empty() || from + n_bytes.len() > h_bytes.len() {
        return None;
    }
    for i in from..=h_bytes.len() - n_bytes.len() {
        let mut matched = true;
        for j in 0..n_bytes.len() {
            if h_bytes[i + j].to_ascii_lowercase() != n_bytes[j] {
                matched = false;
                break;
            }
        }
        if matched {
            return Some(i);
        }
    }
    None
}

fn mask_prefix_value(s: &str, key_lower: &str, stop_at_space_only: bool) -> String {
    let mut out = String::with_capacity(s.len());
    let mut cursor = 0usize;
    while let Some(pos) = find_ascii_case_insensitive(s, key_lower, cursor) {
        let val_start = pos + key_lower.len();
        out.push_str(&s[cursor..val_start]);
        let rest = &s[val_start..];
        let mut val_len = rest.len();
        for (idx, ch) in rest.char_indices() {
            let stop = if stop_at_space_only {
                ch.is_whitespace() || ch == '"' || ch == '\'' || ch == ',' || ch == ';'
            } else {
                ch.is_whitespace()
                    || ch == '&'
                    || ch == '"'
                    || ch == '\''
                    || ch == ','
                    || ch == ';'
                    || ch == ')'
                    || ch == '}'
            };
            if stop {
                val_len = idx;
                break;
            }
        }
        out.push_str("[REDACTED]");
        cursor = val_start + val_len;
    }
    out.push_str(&s[cursor..]);
    out
}

fn mask_json_string_field(s: &str, key_lower: &str) -> String {
    let pattern = format!("\"{}\"", key_lower);
    let mut out = String::with_capacity(s.len());
    let mut cursor = 0usize;
    while let Some(pos) = find_ascii_case_insensitive(s, &pattern, cursor) {
        let after_key = pos + pattern.len();
        let rest = &s[after_key..];
        let mut scan = 0usize;
        while scan < rest.len() {
            let ch = rest[scan..].chars().next().unwrap_or('\0');
            if ch.is_whitespace() {
                scan += ch.len_utf8();
            } else {
                break;
            }
        }
        if rest[scan..].starts_with(':') {
            scan += 1;
            while scan < rest.len() {
                let ch = rest[scan..].chars().next().unwrap_or('\0');
                if ch.is_whitespace() {
                    scan += ch.len_utf8();
                } else {
                    break;
                }
            }
            if rest[scan..].starts_with('"') {
                let quote_open = after_key + scan;
                let inner_start = quote_open + 1;
                let mut escaped = false;
                let mut quote_close = None;
                for (i, ch) in s[inner_start..].char_indices() {
                    if escaped {
                        escaped = false;
                        continue;
                    }
                    if ch == '\\' {
                        escaped = true;
                    } else if ch == '"' {
                        quote_close = Some(inner_start + i);
                        break;
                    }
                }
                if let Some(close_idx) = quote_close {
                    out.push_str(&s[cursor..inner_start]);
                    out.push_str("[REDACTED]");
                    cursor = close_idx;
                    continue;
                }
            }
        }
        out.push_str(&s[cursor..after_key]);
        cursor = after_key;
    }
    out.push_str(&s[cursor..]);
    out
}

/// Redacts tokens, OAuth redirect codes, passwords, and JSON secret fields before writing to `startup.log`.
pub fn redact_line(input: &str) -> String {
    let mut s: String = input
        .chars()
        .map(|c| match c {
            '\r' | '\n' => ' ',
            '\0' => ' ',
            other => other,
        })
        .collect();

    s = mask_prefix_value(&s, "bearer ", true);

    for kv_prefix in [
        "access_token=",
        "refresh_token=",
        "id_token=",
        "client_secret=",
        "ms_client_id=",
        "password=",
        "ely_pass=",
        "token=",
        "code=",
        "authorization=",
        "x-api-key=",
        "x-api-key:",
        "$2a$10$",
    ] {
        s = mask_prefix_value(&s, kv_prefix, false);
    }

    for json_key in [
        "access_token",
        "refresh_token",
        "id_token",
        "ms_client_id",
        "client_secret",
        "password",
        "ely_pass",
        "ely_pass_input",
        "secret",
        "token",
        "authorization",
        "cookie",
    ] {
        s = mask_json_string_field(&s, json_key);
    }

    if let Some(pos) = find_ascii_case_insensitive(&s, "vn_ms_login_url:", 0) {
        let keep_end = pos + "vn_ms_login_url:".len();
        s.truncate(keep_end);
        s.push_str("[REDACTED]");
    }

    s
}

/// Initializes rotating `startup.log` at the best writable directory and writes the boot header.
pub fn init_startup_log() -> Option<PathBuf> {
    let candidates = resolve_log_candidates();
    let chosen = resolve_writable_log_path_from(&candidates)?;
    let _ = init_startup_log_at(&chosen);
    Some(chosen)
}

/// Initializes rotating `startup.log` at an explicit path (useful for deterministic tests).
pub fn init_startup_log_at(path: &Path) -> Result<PathBuf, String> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|e| format!("Không tạo được thư mục log ({}): {}", parent.display(), e))?;
        }
    }
    rotate_log_if_needed(path, MAX_STARTUP_LOG_BYTES)?;
    if let Ok(mut slot) = log_state_slot().lock() {
        *slot = Some(path.to_path_buf());
    }
    log_event(
        "BOOT",
        &format!(
            "version={} arch={} os={} pid={}",
            env!("CARGO_PKG_VERSION"),
            std::env::consts::ARCH,
            std::env::consts::OS,
            std::process::id()
        ),
    );
    Ok(path.to_path_buf())
}

/// Returns the active `startup.log` path if initialized.
pub fn log_path() -> Option<PathBuf> {
    log_state_slot().lock().ok().and_then(|g| g.clone())
}

/// Appends a sanitized milestone or error line to `startup.log` (never panics).
pub fn log_event(stage: &str, detail: &str) {
    let Some(path) = log_path() else {
        return;
    };
    let _ = rotate_log_if_needed(&path, MAX_STARTUP_LOG_BYTES);
    let ts = format_utc_timestamp(SystemTime::now());
    let clean_stage = redact_line(stage);
    let clean_detail = redact_line(detail);
    let line = format!("[{}] [{}] {}\n", ts, clean_stage, clean_detail);
    if let Ok(mut file) = OpenOptions::new().create(true).append(true).open(&path) {
        let _ = file.write_all(line.as_bytes());
        let _ = file.flush();
    }
}

/// Testable helper determining whether GUI error dialogs must be suppressed.
pub fn should_suppress_dialogs_for_args(args: &[String], is_test: bool) -> bool {
    if is_test {
        return true;
    }
    args.iter().any(|a| {
        a.eq_ignore_ascii_case("--uninstall")
            || a.eq_ignore_ascii_case("--ms-login")
            || a.eq_ignore_ascii_case("--headless")
            || a.eq_ignore_ascii_case("--no-dialog")
    })
}

/// Returns true when running under unit tests or headless/child CLI modes.
pub fn should_suppress_dialogs(args: &[String]) -> bool {
    should_suppress_dialogs_for_args(args, cfg!(test))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RendererErrorClass {
    OpenGlTooOldGdiGeneric,
    WgpuNoSuitableAdapter,
    WgpuDeviceOrSurfaceFailed,
    NoGlutinConfig,
    WglOrContextCreationFailed,
    ShaderOrGlProgramFailed,
    WindowOrEventLoopFailed,
    Other,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererErrorHint {
    pub class: RendererErrorClass,
    pub summary_vi: String,
    pub remediation_vi: String,
    pub summary_en: String,
    pub remediation_en: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererAttemptFailure {
    pub attempt_index: usize,
    pub label: String,
    pub stage: String,
    pub raw_error: String,
    pub error_class: RendererErrorClass,
}

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WgpuAdapterSummary {
    pub name: String,
    pub backend: String,
    pub device_type: String,
    pub is_cpu_software: bool,
    pub driver: String,
}

#[derive(Debug, Clone, Default)]
pub struct WgpuProbeReport {
    pub adapters: Vec<WgpuAdapterSummary>,
    pub has_hardware_adapter: bool,
    pub has_software_cpu_adapter: bool,
    pub selected_fallback_adapter: Option<String>,
    pub fallback_device_ok: bool,
    pub probe_error: Option<String>,
}

/// Probes available `wgpu 22.1.0` adapters (`DX12`, `Vulkan`, `GLES`) on the current machine
/// and tests whether a CPU/WARP fallback adapter + `downlevel_defaults()` device can be created.
pub fn probe_wgpu_environment() -> WgpuProbeReport {
    let mut report = WgpuProbeReport::default();
    let instance = wgpu::Instance::new(wgpu::InstanceDescriptor {
        backends: wgpu::Backends::all(),
        ..Default::default()
    });
    let enumerated = instance.enumerate_adapters(wgpu::Backends::all());
    for ad in &enumerated {
        let info = ad.get_info();
        let is_cpu = info.device_type == wgpu::DeviceType::Cpu;
        if is_cpu {
            report.has_software_cpu_adapter = true;
        } else {
            report.has_hardware_adapter = true;
        }
        report.adapters.push(WgpuAdapterSummary {
            name: info.name.clone(),
            backend: format!("{:?}", info.backend),
            device_type: format!("{:?}", info.device_type),
            is_cpu_software: is_cpu,
            driver: if info.driver_info.is_empty() {
                info.driver.clone()
            } else {
                format!("{} ({})", info.driver, info.driver_info)
            },
        });
    }

    let fallback_res = pollster_lite_block_on(instance.request_adapter(&wgpu::RequestAdapterOptions {
        power_preference: wgpu::PowerPreference::LowPower,
        compatible_surface: None,
        force_fallback_adapter: true,
    }));
    match fallback_res {
        Some(ad) => {
            let info = ad.get_info();
            report.selected_fallback_adapter = Some(format!(
                "{} [{:?}/{:?}]",
                info.name, info.backend, info.device_type
            ));
            let ad_limits = ad.limits();
            let req_limits = wgpu::Limits::downlevel_defaults().using_resolution(ad_limits);
            let dev_res = pollster_lite_block_on(ad.request_device(
                &wgpu::DeviceDescriptor {
                    label: Some("vn_launcher_probe_device"),
                    required_features: wgpu::Features::empty(),
                    required_limits: req_limits,
                    memory_hints: wgpu::MemoryHints::MemoryUsage,
                },
                None,
            ));
            match dev_res {
                Ok((_dev, _q)) => report.fallback_device_ok = true,
                Err(e) => report.probe_error = Some(format!("request_device: {e}")),
            }
        }
        None => {
            report.probe_error = Some("request_adapter(force_fallback_adapter=true): None".into());
        }
    }
    report
}

fn pollster_lite_block_on<F: std::future::Future>(fut: F) -> F::Output {
    use std::pin::Pin;
    use std::task::{Context, RawWaker, RawWakerVTable, Waker};
    fn noop(_: *const ()) {}
    fn clone(p: *const ()) -> RawWaker {
        RawWaker::new(p, &VTABLE)
    }
    static VTABLE: RawWakerVTable = RawWakerVTable::new(clone, noop, noop, noop);
    let waker = unsafe { Waker::from_raw(RawWaker::new(std::ptr::null(), &VTABLE)) };
    let mut cx = Context::from_waker(&waker);
    let mut pinned = std::pin::pin!(fut);
    loop {
        match Pin::as_mut(&mut pinned).poll(&mut cx) {
            std::task::Poll::Ready(v) => return v,
            std::task::Poll::Pending => std::thread::yield_now(),
        }
    }
}

/// Classifies OpenGL / WGPU / `eframe` / `glutin` / `winit` startup errors into clear Vietnamese & English guidance.
pub fn classify_renderer_error(err_text: &str) -> RendererErrorHint {
    let lower = err_text.to_ascii_lowercase();
    if lower.contains("no suitable adapter") || lower.contains("nosuitableadapterfound") {
        RendererErrorHint {
            class: RendererErrorClass::WgpuNoSuitableAdapter,
            summary_vi: "Không tìm thấy bộ điều hợp đồ họa (WGPU adapter) phù hợp cho DX12, Vulkan hoặc GLES (kể cả chế độ dự phòng).".into(),
            remediation_vi: "Phần cứng hoặc phiên bản Windows hiện tại có thể không hỗ trợ OpenGL 2.0+ lẫn DX12/WARP. Nếu phần cứng còn được hãng hỗ trợ, hãy kiểm tra driver chính hãng hoặc bật tăng tốc 3D trên máy ảo; lưu ý Minecraft bản mới cũng yêu cầu OpenGL riêng.".into(),
            summary_en: "No suitable WGPU graphics adapter was found across DX12, Vulkan, or GLES (including fallback mode).".into(),
            remediation_en: "This hardware or Windows version may lack OpenGL 2.0+ and DX12/WARP support. If your GPU is still vendor-supported, install the official driver or enable 3D acceleration in your VM. Note that modern Minecraft also requires OpenGL support.".into(),
        }
    } else if lower.contains("wgpu")
        && (lower.contains("surface")
            || lower.contains("request_device")
            || lower.contains("device")
            || lower.contains("swap")
            || lower.contains("nosurfaceformats"))
    {
        RendererErrorHint {
            class: RendererErrorClass::WgpuDeviceOrSurfaceFailed,
            summary_vi: "Tìm thấy adapter WGPU nhưng không tạo được thiết bị đồ họa (device) hoặc bề mặt hiển thị (surface/present).".into(),
            remediation_vi: "Đóng các ứng dụng overlay/chặn khung hình đang chạy, kiểm tra cấu hình màn hình/RDP hoặc gửi startup.log để chẩn đoán chi tiết.".into(),
            summary_en: "A WGPU adapter was found, but creating the graphics device or window surface failed.".into(),
            remediation_en: "Close conflicting screen overlays, check display/RDP session settings, or attach startup.log for diagnosis.".into(),
        }
    } else if lower.contains("requires opengl 2.0")
        || lower.contains("1.1.0")
        || lower.contains("gdi generic")
    {
        RendererErrorHint {
            class: RendererErrorClass::OpenGlTooOldGdiGeneric,
            summary_vi: "Hệ thống hiện chỉ báo OpenGL 1.1 (Microsoft GDI Generic), không đủ OpenGL 2.0+ cho backend OpenGL.".into(),
            remediation_vi: "Nếu card đồ họa còn được hãng hỗ trợ, cài driver chính hãng (Intel/AMD/NVIDIA) hoặc bật tăng tốc 3D nếu dùng máy ảo; tránh mở qua Remote Desktop thiếu OpenGL.".into(),
            summary_en: "The system only exposes OpenGL 1.1 (Microsoft GDI Generic), below the OpenGL 2.0+ required by the OpenGL backend.".into(),
            remediation_en: "If your GPU is still supported, install the official Intel/AMD/NVIDIA driver or enable 3D acceleration in your VM; avoid Remote Desktop sessions without OpenGL.".into(),
        }
    } else if lower.contains("noglutinconfigs")
        || lower.contains("choosepixelformat")
        || lower.contains("pixel format")
        || lower.contains("matching configuration")
    {
        RendererErrorHint {
            class: RendererErrorClass::NoGlutinConfig,
            summary_vi: "Không tìm thấy cấu hình ngữ cảnh OpenGL (pixel format) phù hợp.".into(),
            remediation_vi: "Kiểm tra lại cấu hình hiển thị/driver màn hình chính hãng hoặc thử khởi động lại máy.".into(),
            summary_en: "No suitable OpenGL pixel format configuration was found.".into(),
            remediation_en: "Check display settings / official GPU driver or restart Windows.".into(),
        }
    } else if lower.contains("wgl")
        || lower.contains("create_context")
        || lower.contains("createcontext")
        || lower.contains("make_current")
        || lower.contains("swap_buffers")
    {
        RendererErrorHint {
            class: RendererErrorClass::WglOrContextCreationFailed,
            summary_vi: "Không tạo được ngữ cảnh OpenGL (WGL context) cho cửa sổ launcher.".into(),
            remediation_vi: "Tắt các phần mềm overlay xung đột (RivaTuner/OBS hook cũ) hoặc kiểm tra cài đặt GPU.".into(),
            summary_en: "Failed to create an OpenGL (WGL) context for the launcher window.".into(),
            remediation_en: "Disable conflicting overlay hooks or check GPU display settings.".into(),
        }
    } else if lower.contains("shader")
        || lower.contains("compile")
        || lower.contains("link_program")
        || lower.contains("glsl")
    {
        RendererErrorHint {
            class: RendererErrorClass::ShaderOrGlProgramFailed,
            summary_vi: "Trình dựng hình gặp lỗi khi biên dịch shader giao diện.".into(),
            remediation_vi: "Kiểm tra driver đồ họa chính hãng (nếu còn hỗ trợ) hoặc gửi startup.log để kiểm tra.".into(),
            summary_en: "The graphics backend failed while compiling UI shaders.".into(),
            remediation_en: "Check official GPU drivers (if supported) or share startup.log for investigation.".into(),
        }
    } else if lower.contains("eventloop")
        || lower.contains("createwindow")
        || lower.contains("oserror")
        || lower.contains("window")
    {
        RendererErrorHint {
            class: RendererErrorClass::WindowOrEventLoopFailed,
            summary_vi: "Không khởi tạo được cửa sổ Windows hoặc vòng lặp sự kiện giao diện.".into(),
            remediation_vi: "Đảm bảo phiên Windows Desktop đang hoạt động bình thường và không bị phần mềm bảo mật chặn.".into(),
            summary_en: "Could not initialize the Windows window or UI event loop.".into(),
            remediation_en: "Ensure an active Windows desktop session and check that security software is not blocking the app.".into(),
        }
    } else {
        RendererErrorHint {
            class: RendererErrorClass::Other,
            summary_vi: "Không khởi tạo được giao diện đồ họa trên các phương án đã thử.".into(),
            remediation_vi: "Kiểm tra và gửi tệp startup.log để chẩn đoán chính xác nguyên nhân.".into(),
            summary_en: "Could not initialize the graphics interface across all attempted backends.".into(),
            remediation_en: "Inspect or attach startup.log for exact diagnosis.".into(),
        }
    }
}

/// Formats a multi-attempt startup failure report in Vietnamese or English, preserving ALL attempt errors
/// and `wgpu` adapter probe results without guessing unsupported causes.
pub fn format_all_attempts_error_message(
    title_hint: &str,
    failures: &[RendererAttemptFailure],
    probe: Option<&WgpuProbeReport>,
    log_path: Option<&Path>,
    is_en: bool,
) -> String {
    let combined_raw = failures
        .iter()
        .map(|f| format!("#{} [{}] ({}): {}", f.attempt_index, f.label, f.stage, redact_line(&f.raw_error)))
        .collect::<Vec<_>>()
        .join("\n");
    let primary_err = failures.last().map(|f| f.raw_error.as_str()).unwrap_or("");
    let hint = classify_renderer_error(primary_err);
    let log_str = log_path
        .map(|p| p.display().to_string())
        .unwrap_or_else(|| "%APPDATA%\\VNLauncher\\logs\\startup.log".to_string());

    let probe_line = if let Some(p) = probe {
        if p.adapters.is_empty() {
            if is_en {
                "WGPU adapters detected: none".to_string()
            } else {
                "Adapter WGPU phát hiện được: không có".to_string()
            }
        } else {
            let list = p
                .adapters
                .iter()
                .map(|a| format!("{} ({}/{})", a.name, a.backend, a.device_type))
                .collect::<Vec<_>>()
                .join("; ");
            if is_en {
                format!("WGPU adapters detected: {list}")
            } else {
                format!("Adapter WGPU phát hiện được: {list}")
            }
        }
    } else {
        String::new()
    };

    let short_attempts = if combined_raw.chars().count() > 520 {
        let mut s: String = combined_raw.chars().take(517).collect();
        s.push_str("...");
        s
    } else {
        combined_raw
    };

    if is_en {
        format!(
            "{title}\n\n\
             Likely cause: {summary}\n\
             Guidance: {remediation}\n\n\
             Attempted backends ({count}):\n{attempts}\n\
             {probe}\n\n\
             Startup log (attach this file when reporting): {log}\n\
             Note: If the app exits before writing startup.log (e.g. 0xC0000135 missing WebView2Loader.dll / VC++ Runtime), check Windows Event Viewer -> Windows Logs -> Application (Event ID 1000) or WER.",
            title = title_hint,
            summary = hint.summary_en,
            remediation = hint.remediation_en,
            count = failures.len(),
            attempts = short_attempts,
            probe = probe_line,
            log = log_str
        )
    } else {
        format!(
            "{title}\n\n\
             Nguyên nhân khả dĩ: {summary}\n\
             Hướng xử lý: {remediation}\n\n\
             Các phương án đã thử ({count}):\n{attempts}\n\
             {probe}\n\n\
             Nhật ký khởi động (gửi tệp này khi cần hỗ trợ): {log}\n\
             Lưu ý: Nếu launcher tắt ngay trước khi tạo được startup.log (lỗi loader 0xC0000135 thiếu WebView2Loader.dll / VC++ Runtime hoặc crash native), hãy kiểm tra Windows Event Viewer -> Windows Logs -> Application (Event ID 1000) hoặc Windows Error Reporting (WER).",
            title = title_hint,
            summary = hint.summary_vi,
            remediation = hint.remediation_vi,
            count = failures.len(),
            attempts = short_attempts,
            probe = probe_line,
            log = log_str
        )
    }
}

/// Builds a concise, user-friendly Vietnamese startup failure message including `startup.log`
/// and Windows Event Viewer / WER instructions for pre-`main()` loader crashes.
pub fn format_startup_error_message(
    title_hint: &str,
    technical_detail: &str,
    log_path: Option<&Path>,
) -> String {
    let hint = classify_renderer_error(technical_detail);
    let single = [RendererAttemptFailure {
        attempt_index: 1,
        label: "renderer".into(),
        stage: "init".into(),
        raw_error: technical_detail.to_string(),
        error_class: hint.class,
    }];
    format_all_attempts_error_message(title_hint, &single, None, log_path, false)
}

#[cfg(all(windows, not(test)))]
fn show_win32_message_box(title: &str, body: &str) {
    use std::iter::once;
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        MessageBoxW, MB_ICONERROR, MB_OK, MB_SETFOREGROUND, MB_SYSTEMMODAL,
    };
    let title_w: Vec<u16> = title.encode_utf16().chain(once(0)).collect();
    let body_w: Vec<u16> = body.encode_utf16().chain(once(0)).collect();
    unsafe {
        MessageBoxW(
            std::ptr::null_mut(),
            body_w.as_ptr(),
            title_w.as_ptr(),
            MB_OK | MB_ICONERROR | MB_SETFOREGROUND | MB_SYSTEMMODAL,
        );
    }
}

#[cfg(not(all(windows, not(test))))]
fn show_win32_message_box(_title: &str, _body: &str) {}

/// Displays a Vietnamese Win32 `MessageBoxW` error dialog unless suppressed (tests / headless CLI).
pub fn show_startup_error_dialog(title: &str, technical_detail: &str, log_path: Option<&Path>) {
    let body = format_startup_error_message(title, technical_detail, log_path);
    log_event("ERROR_DIALOG", &body);
    if SUPPRESS_DIALOGS.load(Ordering::SeqCst) {
        return;
    }
    show_win32_message_box(title, &body);
}

pub fn show_all_attempts_error_dialog(
    title: &str,
    failures: &[RendererAttemptFailure],
    probe: Option<&WgpuProbeReport>,
    log_path: Option<&Path>,
    is_en: bool,
) {
    let body = format_all_attempts_error_message(title, failures, probe, log_path, is_en);
    log_event("ERROR_DIALOG", &body);
    if SUPPRESS_DIALOGS.load(Ordering::SeqCst) {
        return;
    }
    show_win32_message_box(title, &body);
}

/// Installs an early `std::panic::set_hook` that writes redacted panic details to `startup.log`
/// and shows a Vietnamese Win32 `MessageBoxW` once in interactive GUI sessions.
pub fn install_panic_hook(suppress_dialogs: bool) {
    SUPPRESS_DIALOGS.store(suppress_dialogs, Ordering::SeqCst);
    std::panic::set_hook(Box::new(|info| {
        let payload = if let Some(s) = info.payload().downcast_ref::<&str>() {
            (*s).to_string()
        } else if let Some(s) = info.payload().downcast_ref::<String>() {
            s.clone()
        } else {
            "Unknown panic payload".to_string()
        };
        let loc = info
            .location()
            .map(|l| format!("{}:{}:{}", l.file(), l.line(), l.column()))
            .unwrap_or_else(|| "unknown location".to_string());
        let detail = format!("{} (tại {})", payload, loc);
        log_event("PANIC", &detail);
        if !SUPPRESS_DIALOGS.load(Ordering::SeqCst) && !DIALOG_SHOWN.swap(true, Ordering::SeqCst) {
            let lp = log_path();
            let body = format_startup_error_message(
                "VN Launcher gặp sự cố đột ngột khi khởi chạy",
                &detail,
                lp.as_deref(),
            );
            show_win32_message_box("VN Launcher — Lỗi khởi động", &body);
        }
    }));
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct MonitorWorkRect {
    pub left_px: i32,
    pub top_px: i32,
    pub right_px: i32,
    pub bottom_px: i32,
    pub scale_factor: f32,
    pub is_primary: bool,
}

impl MonitorWorkRect {
    pub fn width_px(&self) -> i32 {
        (self.right_px - self.left_px).max(0)
    }

    pub fn height_px(&self) -> i32 {
        (self.bottom_px - self.top_px).max(0)
    }

    pub fn sanitized_scale(&self) -> f32 {
        if self.scale_factor.is_finite() && self.scale_factor >= 0.5 && self.scale_factor <= 4.0 {
            self.scale_factor
        } else {
            1.0
        }
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct SavedWindowBounds {
    pub x: Option<f32>,
    pub y: Option<f32>,
    pub width: Option<f32>,
    pub height: Option<f32>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct RecoveredWindowBounds {
    pub position: Option<[f32; 2]>,
    pub inner_size: [f32; 2],
    pub min_inner_size: [f32; 2],
    pub centered: bool,
    pub recovered: bool,
    pub reason: String,
}

#[cfg(windows)]
mod win32_dpi_mon {
    use super::MonitorWorkRect;
    use std::ffi::c_void;
    use windows_sys::Win32::Foundation::{BOOL, LPARAM, RECT};

    #[repr(C)]
    #[allow(non_snake_case)]
    struct MONITORINFO {
        cbSize: u32,
        rcMonitor: RECT,
        rcWork: RECT,
        dwFlags: u32,
    }

    const MONITORINFOF_PRIMARY: u32 = 1;
    const MDT_EFFECTIVE_DPI: i32 = 0;

    type SetDpiCtxFn = unsafe extern "system" fn(*mut c_void) -> BOOL;
    type SetDpiAwareFn = unsafe extern "system" fn() -> BOOL;
    type GetDpiForMonitorFn = unsafe extern "system" fn(isize, i32, *mut u32, *mut u32) -> i32;
    type MonitorEnumProc = unsafe extern "system" fn(isize, isize, *mut RECT, LPARAM) -> BOOL;

    #[link(name = "kernel32")]
    extern "system" {
        fn GetModuleHandleW(lpModuleName: *const u16) -> isize;
        fn LoadLibraryW(lpLibFileName: *const u16) -> isize;
        fn GetProcAddress(hModule: isize, lpProcName: *const u8) -> *const c_void;
    }

    #[link(name = "user32")]
    extern "system" {
        fn EnumDisplayMonitors(
            hdc: isize,
            lprcClip: *const RECT,
            lpfnEnum: MonitorEnumProc,
            dwData: LPARAM,
        ) -> BOOL;
        fn GetMonitorInfoW(hMonitor: isize, lpmi: *mut MONITORINFO) -> BOOL;
    }

    fn utf16_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    pub fn ensure_per_monitor_dpi_aware() -> &'static str {
        unsafe {
            let user32_name = utf16_z("user32.dll");
            let mut user32 = GetModuleHandleW(user32_name.as_ptr());
            if user32 == 0 {
                user32 = LoadLibraryW(user32_name.as_ptr());
            }
            if user32 == 0 {
                return "user32_unavailable";
            }

            let ctx_ptr = GetProcAddress(user32, b"SetProcessDpiAwarenessContext\0".as_ptr());
            if !ctx_ptr.is_null() {
                let f: SetDpiCtxFn = std::mem::transmute(ctx_ptr);
                // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2 = -4
                if f((-4isize) as *mut c_void) != 0 {
                    return "PerMonitorV2";
                }
                // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE = -3
                if f((-3isize) as *mut c_void) != 0 {
                    return "PerMonitor";
                }
            }

            let legacy_ptr = GetProcAddress(user32, b"SetProcessDPIAware\0".as_ptr());
            if !legacy_ptr.is_null() {
                let f: SetDpiAwareFn = std::mem::transmute(legacy_ptr);
                if f() != 0 {
                    return "SystemAware";
                }
            }
            "Unchanged"
        }
    }

    struct EnumState {
        monitors: Vec<MonitorWorkRect>,
        get_dpi: Option<GetDpiForMonitorFn>,
    }

    unsafe extern "system" fn enum_proc(
        hmonitor: isize,
        _hdc: isize,
        _rect: *mut RECT,
        data: LPARAM,
    ) -> BOOL {
        let state = &mut *(data as *mut EnumState);
        let mut info: MONITORINFO = std::mem::zeroed();
        info.cbSize = std::mem::size_of::<MONITORINFO>() as u32;
        if GetMonitorInfoW(hmonitor, &mut info) != 0 {
            let mut dpi_x = 96u32;
            let mut dpi_y = 96u32;
            if let Some(get_dpi) = state.get_dpi {
                let hr = get_dpi(hmonitor, MDT_EFFECTIVE_DPI, &mut dpi_x, &mut dpi_y);
                if hr != 0 || dpi_x == 0 {
                    dpi_x = 96;
                }
            }
            state.monitors.push(MonitorWorkRect {
                left_px: info.rcWork.left,
                top_px: info.rcWork.top,
                right_px: info.rcWork.right,
                bottom_px: info.rcWork.bottom,
                scale_factor: (dpi_x as f32 / 96.0).clamp(0.5, 4.0),
                is_primary: (info.dwFlags & MONITORINFOF_PRIMARY) != 0,
            });
        }
        1
    }

    pub fn enumerate_active_monitors() -> Vec<MonitorWorkRect> {
        unsafe {
            let shcore_name = utf16_z("shcore.dll");
            let mut shcore = GetModuleHandleW(shcore_name.as_ptr());
            if shcore == 0 {
                shcore = LoadLibraryW(shcore_name.as_ptr());
            }
            let get_dpi: Option<GetDpiForMonitorFn> = if shcore != 0 {
                let p = GetProcAddress(shcore, b"GetDpiForMonitor\0".as_ptr());
                if p.is_null() {
                    None
                } else {
                    Some(std::mem::transmute(p))
                }
            } else {
                None
            };

            let mut state = EnumState {
                monitors: Vec::new(),
                get_dpi,
            };
            EnumDisplayMonitors(
                0,
                std::ptr::null(),
                enum_proc,
                (&mut state as *mut EnumState) as LPARAM,
            );
            state.monitors
        }
    }
}

/// Ensures Per-Monitor V2 DPI awareness on Windows before querying monitor bounds or showing dialogs,
/// aligning coordinate scaling with `winit`.
pub fn ensure_per_monitor_dpi_aware() -> &'static str {
    #[cfg(windows)]
    {
        win32_dpi_mon::ensure_per_monitor_dpi_aware()
    }
    #[cfg(not(windows))]
    {
        "non_windows"
    }
}

/// Enumerates currently connected active display monitors and their taskbar-excluded `rcWork` areas.
pub fn enumerate_active_monitors() -> Vec<MonitorWorkRect> {
    #[cfg(windows)]
    {
        win32_dpi_mon::enumerate_active_monitors()
    }
    #[cfg(not(windows))]
    {
        Vec::new()
    }
}

fn clamp_sizes_to_monitor(
    req_w: f32,
    req_h: f32,
    monitor: &MonitorWorkRect,
) -> ([f32; 2], [f32; 2]) {
    let scale = monitor.sanitized_scale();
    let work_w_logical = (monitor.width_px() as f32 / scale).max(320.0);
    let work_h_logical = (monitor.height_px() as f32 / scale).max(240.0);

    // Reserve minimal chrome margin for window frame (~16px) and caption (~40px)
    let max_inner_w = (work_w_logical - 16.0).max(320.0);
    let max_inner_h = (work_h_logical - 40.0).max(240.0);

    let min_w = DEFAULT_MIN_WINDOW_WIDTH.min(max_inner_w);
    let min_h = DEFAULT_MIN_WINDOW_HEIGHT.min(max_inner_h);

    let final_w = req_w.clamp(min_w, max_inner_w);
    let final_h = req_h.clamp(min_h, max_inner_h);
    ([final_w, final_h], [min_w, min_h])
}

fn is_valid_saved_coord(v: f32) -> bool {
    v.is_finite() && v > -16000.0 && v < 32000.0
}

/// Validates and recovers saved window bounds against active monitors' work areas (`rcWork`) and DPI.
/// Prevents offscreen launches after disconnecting a secondary monitor, `-32000` minimized sentinels,
/// NaN/corrupted values, and oversized min-sizes on small/high-DPI laptop displays.
pub fn recover_window_bounds_from_monitors(
    saved: &SavedWindowBounds,
    monitors: &[MonitorWorkRect],
) -> RecoveredWindowBounds {
    let req_w = saved
        .width
        .filter(|w| w.is_finite() && *w >= 64.0 && *w <= 16384.0)
        .unwrap_or(DEFAULT_WINDOW_WIDTH);
    let req_h = saved
        .height
        .filter(|h| h.is_finite() && *h >= 64.0 && *h <= 16384.0)
        .unwrap_or(DEFAULT_WINDOW_HEIGHT);

    if monitors.is_empty() {
        return RecoveredWindowBounds {
            position: None,
            inner_size: [
                req_w.max(DEFAULT_MIN_WINDOW_WIDTH),
                req_h.max(DEFAULT_MIN_WINDOW_HEIGHT),
            ],
            min_inner_size: [DEFAULT_MIN_WINDOW_WIDTH, DEFAULT_MIN_WINDOW_HEIGHT],
            centered: true,
            recovered: true,
            reason: "no_monitors_detected".into(),
        };
    }

    let primary = monitors
        .iter()
        .find(|m| m.is_primary)
        .unwrap_or(&monitors[0]);
    let primary_scale = primary.sanitized_scale();

    if let (Some(sx), Some(sy)) = (saved.x, saved.y) {
        if !is_valid_saved_coord(sx) || !is_valid_saved_coord(sy) {
            let (inner_size, min_inner_size) = clamp_sizes_to_monitor(req_w, req_h, primary);
            let outer_w_px = ((inner_size[0] + 16.0) * primary_scale).round() as i32;
            let outer_h_px = ((inner_size[1] + 40.0) * primary_scale).round() as i32;
            let cx_px = primary.left_px + ((primary.width_px() - outer_w_px).max(0) / 2);
            let cy_px = primary.top_px + ((primary.height_px() - outer_h_px).max(0) / 2);
            return RecoveredWindowBounds {
                position: Some([cx_px as f32 / primary_scale, cy_px as f32 / primary_scale]),
                inner_size,
                min_inner_size,
                centered: false,
                recovered: true,
                reason: format!("invalid_or_sentinel_pos({}, {})_recentered", sx, sy),
            };
        }

        // `egui_winit` multiplies ViewportBuilder position by primary monitor scale factor
        let win_x_px = (sx * primary_scale).round() as i32;
        let win_y_px = (sy * primary_scale).round() as i32;

        let mut best_match: Option<(i64, &MonitorWorkRect)> = None;
        for m in monitors {
            let m_scale = m.sanitized_scale();
            let (cand_size, _) = clamp_sizes_to_monitor(req_w, req_h, m);
            let win_w_px = ((cand_size[0] + 16.0) * m_scale).round() as i32;
            let grab_h_px = (40.0 * m_scale).round() as i32;
            let min_grab_w_px = (120.0 * m_scale).round() as i32;
            let min_grab_h_px = (24.0 * m_scale).round() as i32;

            let ov_l = win_x_px.max(m.left_px);
            let ov_t = win_y_px.max(m.top_px);
            let ov_r = (win_x_px + win_w_px).min(m.right_px);
            let ov_b = (win_y_px + grab_h_px).min(m.bottom_px);

            let ov_w = (ov_r - ov_l).max(0);
            let ov_h = (ov_b - ov_t).max(0);
            if ov_w >= min_grab_w_px && ov_h >= min_grab_h_px && win_y_px >= m.top_px - 8 {
                let area = (ov_w as i64) * (ov_h as i64);
                if best_match.map_or(true, |(best_area, _)| area > best_area) {
                    best_match = Some((area, m));
                }
            }
        }

        if let Some((_, target_mon)) = best_match {
            let t_scale = target_mon.sanitized_scale();
            let (inner_size, min_inner_size) = clamp_sizes_to_monitor(req_w, req_h, target_mon);
            let outer_w_px = ((inner_size[0] + 16.0) * t_scale).round() as i32;
            let outer_h_px = ((inner_size[1] + 40.0) * t_scale).round() as i32;

            let max_x_px = (target_mon.right_px - outer_w_px).max(target_mon.left_px);
            let max_y_px = (target_mon.bottom_px - outer_h_px).max(target_mon.top_px);
            let clamped_x_px = win_x_px.clamp(target_mon.left_px, max_x_px);
            let clamped_y_px = win_y_px.clamp(target_mon.top_px, max_y_px);
            let was_clamped = clamped_x_px != win_x_px
                || clamped_y_px != win_y_px
                || (inner_size[0] - req_w).abs() > 1.0
                || (inner_size[1] - req_h).abs() > 1.0;

            return RecoveredWindowBounds {
                position: Some([
                    clamped_x_px as f32 / primary_scale,
                    clamped_y_px as f32 / primary_scale,
                ]),
                inner_size,
                min_inner_size,
                centered: false,
                recovered: was_clamped,
                reason: if was_clamped {
                    "clamped_to_active_monitor_work_area".into()
                } else {
                    "preserved_valid_bounds".into()
                },
            };
        }

        // Saved coordinates were outside all currently connected monitors' work areas
        let (inner_size, min_inner_size) = clamp_sizes_to_monitor(req_w, req_h, primary);
        let outer_w_px = ((inner_size[0] + 16.0) * primary_scale).round() as i32;
        let outer_h_px = ((inner_size[1] + 40.0) * primary_scale).round() as i32;
        let cx_px = primary.left_px + ((primary.width_px() - outer_w_px).max(0) / 2);
        let cy_px = primary.top_px + ((primary.height_px() - outer_h_px).max(0) / 2);
        return RecoveredWindowBounds {
            position: Some([cx_px as f32 / primary_scale, cy_px as f32 / primary_scale]),
            inner_size,
            min_inner_size,
            centered: false,
            recovered: true,
            reason: format!("offscreen_pos({}, {})_recentered_to_primary", sx, sy),
        };
    }

    let (inner_size, min_inner_size) = clamp_sizes_to_monitor(req_w, req_h, primary);
    let outer_w_px = ((inner_size[0] + 16.0) * primary_scale).round() as i32;
    let outer_h_px = ((inner_size[1] + 40.0) * primary_scale).round() as i32;
    let cx_px = primary.left_px + ((primary.width_px() - outer_w_px).max(0) / 2);
    let cy_px = primary.top_px + ((primary.height_px() - outer_h_px).max(0) / 2);
    RecoveredWindowBounds {
        position: Some([cx_px as f32 / primary_scale, cy_px as f32 / primary_scale]),
        inner_size,
        min_inner_size,
        centered: false,
        recovered: false,
        reason: "default_centered_in_primary_work_area".into(),
    }
}

/// Enumerates live monitors and recovers safe window bounds for startup.
pub fn recover_window_bounds(saved: &SavedWindowBounds) -> RecoveredWindowBounds {
    let monitors = enumerate_active_monitors();
    recover_window_bounds_from_monitors(saved, &monitors)
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RendererAttemptProfile {
    pub attempt_index: usize,
    pub label: &'static str,
    /// `None` = Preferred, `Some(true)` = Required, `Some(false)` = Off
    pub hardware_acceleration: Option<bool>,
    pub vsync: bool,
    /// Bypasses `egui_glow::ShaderVersion::get` (and `.unwrap()` panic) with GLSL 1.20
    pub force_gl120: bool,
    /// Optional software OpenGL ICD path next to EXE for `GLUTIN_WGL_OPENGL_DLL`
    pub software_gl_dll: Option<PathBuf>,
    /// Fallback to `eframe::Renderer::Wgpu` (`dx12`, `vulkan`, or `gles`) when OpenGL 2.0+ is unavailable
    pub use_wgpu: bool,
    /// Restrict WGPU to DX12 only (targets Windows DX12 / WARP when Vulkan/GL fail)
    pub wgpu_dx12_only: bool,
    /// Whether this profile intentionally targets software/CPU rendering
    pub is_software_cpu: bool,
}

/// Checks if a software OpenGL 2.0+ ICD (e.g. Mesa `opengl32sw.dll`) is placed next to the EXE.
pub fn find_local_software_gl_dll(exe_dir: &Path) -> Option<PathBuf> {
    let candidates = [
        exe_dir.join("opengl32sw.dll"),
        exe_dir.join("mesa").join("opengl32.dll"),
        exe_dir.join("mesa3d").join("opengl32.dll"),
        exe_dir.join("swgl").join("opengl32.dll"),
    ];
    candidates.into_iter().find(|p| p.is_file())
}

/// Checks if a local `libEGL.dll` (e.g. ANGLE/SwiftShader) sits beside the EXE.
pub fn has_local_egl_dll(exe_dir: &Path) -> bool {
    exe_dir.join("libEGL.dll").is_file()
}

/// Builds the ordered renderer retry plan:
/// 1. Standard `Preferred` + `vsync=true`
/// 2. Safe `Preferred` + `vsync=false` + `force_gl120=true`
/// 3. `HardwareAcceleration::Off` ONLY when a local software GL 2.0+ / EGL DLL is present
///    (raw WGL `Off` without one hits Microsoft GDI Generic GL 1.1 which `egui_glow` always rejects).
pub fn build_renderer_attempt_plan(exe_dir: &Path) -> Vec<RendererAttemptProfile> {
    let mut plan = vec![
        RendererAttemptProfile {
            attempt_index: 1,
            label: "default_preferred",
            hardware_acceleration: None,
            vsync: true,
            force_gl120: false,
            software_gl_dll: None,
            use_wgpu: false,
            wgpu_dx12_only: false,
            is_software_cpu: false,
        },
        RendererAttemptProfile {
            attempt_index: 2,
            label: "safe_gl120_novsync",
            hardware_acceleration: None,
            vsync: false,
            force_gl120: true,
            software_gl_dll: None,
            use_wgpu: false,
            wgpu_dx12_only: false,
            is_software_cpu: false,
        },
    ];
    let sw_dll = find_local_software_gl_dll(exe_dir);
    if sw_dll.is_some() || has_local_egl_dll(exe_dir) {
        plan.push(RendererAttemptProfile {
            attempt_index: plan.len() + 1,
            label: "local_software_gl",
            hardware_acceleration: Some(false),
            vsync: false,
            force_gl120: true,
            software_gl_dll: sw_dll,
            use_wgpu: false,
            wgpu_dx12_only: false,
            is_software_cpu: true,
        });
    }
    plan.push(RendererAttemptProfile {
        attempt_index: plan.len() + 1,
        label: "wgpu_primary_downlevel",
        hardware_acceleration: None,
        vsync: false,
        force_gl120: false,
        software_gl_dll: None,
        use_wgpu: true,
        wgpu_dx12_only: false,
        is_software_cpu: false,
    });
    plan.push(RendererAttemptProfile {
        attempt_index: plan.len() + 1,
        label: "wgpu_dx12_warp",
        hardware_acceleration: Some(false),
        vsync: false,
        force_gl120: false,
        software_gl_dll: None,
        use_wgpu: true,
        wgpu_dx12_only: true,
        is_software_cpu: true,
    });
    plan
}

/// Summarizes non-secret environment context for `startup.log`.
pub fn collect_environment_summary(exe_dir: &Path, dpi_mode: &str, monitors: &[MonitorWorkRect]) -> String {
    let has_wv2_dll = exe_dir.join("WebView2Loader.dll").is_file();
    let has_sw_gl = find_local_software_gl_dll(exe_dir).is_some();
    let gl_override = std::env::var("GLUTIN_WGL_OPENGL_DLL").unwrap_or_default();
    format!(
        "dpi_mode={} monitors={} webview2_dll={} local_sw_gl={} gl_env={}",
        dpi_mode,
        monitors.len(),
        has_wv2_dll,
        has_sw_gl,
        if gl_override.is_empty() { "<unset>" } else { &gl_override }
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_redact_line_masks_tokens_passwords_urls_and_newlines() {
        let raw = "Auth Bearer eyJhbGciOiJIUzI1NiJ9.abc\n\
                   https://login.live.com/oauth20_desktop.srf?code=M.R3_BAY.12345&lc=1033\r\n\
                   {\"access_token\":\"secret_tok\",\"refresh_token\":\"ref_999\",\"ms_client_id\":\"cid-123\",\"username\":\"Vanh\"}\n\
                   VN_MS_LOGIN_URL:https://login.live.com/oauth20_desktop.srf?code=abc\n\
                   password=mySecret!123&next=1";
        let clean = redact_line(raw);
        assert!(!clean.contains('\n'));
        assert!(!clean.contains('\r'));
        assert!(!clean.contains("eyJhbGciOiJIUzI1NiJ9"));
        assert!(!clean.contains("M.R3_BAY.12345"));
        assert!(!clean.contains("secret_tok"));
        assert!(!clean.contains("ref_999"));
        assert!(!clean.contains("cid-123"));
        assert!(!clean.contains("mySecret!123"));
        assert!(clean.contains("\"username\":\"Vanh\""));
        assert!(clean.contains("[REDACTED]"));
    }

    #[test]
    fn test_rotating_startup_log_falls_back_and_rotates_at_threshold() {
        let dir = std::env::temp_dir().join(format!("vn_startup_log_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let blocker = dir.join("blocked_parent");
        fs::write(&blocker, "not a directory").unwrap();
        let bad_candidate = blocker.join("logs").join("startup.log");
        let good_candidate = dir.join("fallback").join("startup.log");

        let chosen = resolve_writable_log_path_from(&[bad_candidate, good_candidate.clone()])
            .expect("fallback candidate must succeed");
        assert_eq!(chosen, good_candidate);

        init_startup_log_at(&chosen).unwrap();
        assert!(chosen.is_file());

        // Write > 512KB and verify rotation produces .1 and truncates active startup.log
        let big = vec![b'X'; (MAX_STARTUP_LOG_BYTES as usize) + 1024];
        fs::write(&chosen, &big).unwrap();
        rotate_log_if_needed(&chosen, MAX_STARTUP_LOG_BYTES).unwrap();
        let rotated = PathBuf::from(format!("{}.1", chosen.display()));
        assert!(rotated.is_file());
        assert!(!chosen.exists());

        log_event("AFTER_ROTATE", "Bearer super_secret_token");
        let content = fs::read_to_string(&chosen).unwrap();
        assert!(content.contains("[AFTER_ROTATE]"));
        assert!(!content.contains("super_secret_token"));

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_recover_window_bounds_handles_disconnected_monitor_sentinels_and_small_dpi() {
        let single_1080p = vec![MonitorWorkRect {
            left_px: 0,
            top_px: 0,
            right_px: 1920,
            bottom_px: 1032,
            scale_factor: 1.0,
            is_primary: true,
        }];

        // 1. Disconnected left/right monitor coordinates (-1920 or +2200) -> recentered onto primary
        let left_off = recover_window_bounds_from_monitors(
            &SavedWindowBounds {
                x: Some(-1920.0),
                y: Some(120.0),
                width: Some(1120.0),
                height: Some(720.0),
            },
            &single_1080p,
        );
        assert!(left_off.recovered);
        let pos = left_off.position.unwrap();
        assert!(pos[0] >= 0.0 && pos[0] < 1920.0);
        assert!(pos[1] >= 0.0 && pos[1] < 1032.0);

        let right_off = recover_window_bounds_from_monitors(
            &SavedWindowBounds {
                x: Some(2200.0),
                y: Some(100.0),
                width: Some(1120.0),
                height: Some(720.0),
            },
            &single_1080p,
        );
        assert!(right_off.recovered);
        assert!(right_off.position.unwrap()[0] < 1920.0);

        // 2. Minimized -32000 or NaN sentinel -> recentered
        let min_sentinel = recover_window_bounds_from_monitors(
            &SavedWindowBounds {
                x: Some(-32000.0),
                y: Some(-32000.0),
                width: Some(1120.0),
                height: Some(720.0),
            },
            &single_1080p,
        );
        assert!(min_sentinel.recovered);
        assert!(min_sentinel.reason.contains("sentinel"));

        let nan_bounds = recover_window_bounds_from_monitors(
            &SavedWindowBounds {
                x: Some(f32::NAN),
                y: Some(100.0),
                width: Some(f32::INFINITY),
                height: Some(-50.0),
            },
            &single_1080p,
        );
        assert!(nan_bounds.recovered);
        assert_eq!(nan_bounds.inner_size, [1120.0, 720.0]);

        // 3. Connected secondary monitor on the left preserves valid negative bounds
        let dual = vec![
            MonitorWorkRect {
                left_px: 0,
                top_px: 0,
                right_px: 1920,
                bottom_px: 1032,
                scale_factor: 1.0,
                is_primary: true,
            },
            MonitorWorkRect {
                left_px: -1920,
                top_px: 0,
                right_px: 0,
                bottom_px: 1032,
                scale_factor: 1.0,
                is_primary: false,
            },
        ];
        let on_second = recover_window_bounds_from_monitors(
            &SavedWindowBounds {
                x: Some(-1600.0),
                y: Some(120.0),
                width: Some(1120.0),
                height: Some(720.0),
            },
            &dual,
        );
        assert!(!on_second.recovered);
        assert_eq!(on_second.position, Some([-1600.0, 120.0]));

        // 4. Small laptop 1366x768 @ 125% DPI (`rcWork` 1366x720 px -> ~1092x576 logical) clamps cleanly
        let small_125 = vec![MonitorWorkRect {
            left_px: 0,
            top_px: 0,
            right_px: 1366,
            bottom_px: 720,
            scale_factor: 1.25,
            is_primary: true,
        }];
        let clamped = recover_window_bounds_from_monitors(&SavedWindowBounds::default(), &small_125);
        assert!(clamped.inner_size[0] <= (1366.0 / 1.25) - 16.0 + 0.1);
        assert!(clamped.inner_size[1] <= (720.0 / 1.25) - 40.0 + 0.1);
        assert!(clamped.min_inner_size[1] <= clamped.inner_size[1]);
    }

    #[test]
    fn test_renderer_plan_and_error_classification() {
        let dir = std::env::temp_dir().join(format!("vn_gl_plan_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let plan_no_sw = build_renderer_attempt_plan(&dir);
        assert_eq!(plan_no_sw.len(), 4);
        assert_eq!(plan_no_sw[0].label, "default_preferred");
        assert_eq!(plan_no_sw[1].label, "safe_gl120_novsync");
        assert!(plan_no_sw[1].force_gl120);
        assert_eq!(plan_no_sw[2].label, "wgpu_primary_downlevel");
        assert!(plan_no_sw[2].use_wgpu && !plan_no_sw[2].wgpu_dx12_only);
        assert_eq!(plan_no_sw[3].label, "wgpu_dx12_warp");
        assert!(plan_no_sw[3].use_wgpu && plan_no_sw[3].wgpu_dx12_only && plan_no_sw[3].is_software_cpu);

        fs::write(dir.join("opengl32sw.dll"), b"stub").unwrap();
        let plan_with_sw = build_renderer_attempt_plan(&dir);
        assert_eq!(plan_with_sw.len(), 5);
        assert_eq!(plan_with_sw[2].hardware_acceleration, Some(false));
        assert!(plan_with_sw[2].software_gl_dll.is_some());
        assert_eq!(plan_with_sw[3].label, "wgpu_primary_downlevel");
        assert_eq!(plan_with_sw[4].label, "wgpu_dx12_warp");

        let gl11 = classify_renderer_error("OpenGL: egui_glow requires opengl 2.0+. ");
        assert_eq!(gl11.class, RendererErrorClass::OpenGlTooOldGdiGeneric);

        let noglutin = classify_renderer_error("NoGlutinConfigs(..., NotFound)");
        assert_eq!(noglutin.class, RendererErrorClass::NoGlutinConfig);

        let no_ad = classify_renderer_error("WGPU error: Failed to create wgpu adapter, no suitable adapter found.");
        assert_eq!(no_ad.class, RendererErrorClass::WgpuNoSuitableAdapter);

        let dev_fail = classify_renderer_error("WGPU error: request_device failed on surface");
        assert_eq!(dev_fail.class, RendererErrorClass::WgpuDeviceOrSurfaceFailed);

        let all_fails = vec![
            RendererAttemptFailure {
                attempt_index: 1,
                label: "default_preferred".into(),
                stage: "init".into(),
                raw_error: "OpenGL: egui_glow requires opengl 2.0+.".into(),
                error_class: RendererErrorClass::OpenGlTooOldGdiGeneric,
            },
            RendererAttemptFailure {
                attempt_index: 4,
                label: "wgpu_dx12_warp".into(),
                stage: "adapter".into(),
                raw_error: "WGPU error: Failed to create wgpu adapter, no suitable adapter found.".into(),
                error_class: RendererErrorClass::WgpuNoSuitableAdapter,
            },
        ];
        let msg_vi = format_all_attempts_error_message("Test", &all_fails, None, None, false);
        assert!(msg_vi.contains("default_preferred"));
        assert!(msg_vi.contains("wgpu_dx12_warp"));
        assert!(msg_vi.contains("no suitable adapter found"));
        let msg_en = format_all_attempts_error_message("Test", &all_fails, None, None, true);
        assert!(msg_en.contains("Likely cause:"));
        assert!(msg_en.contains("Attempted backends (2)"));

        let msg = format_startup_error_message("Test", "OpenGL: egui_glow requires opengl 2.0+.", None);
        assert!(msg.contains("Event Viewer"));
        assert!(msg.contains("0xC0000135"));

        // Live Windows WGPU probe check (enumerates real DX12/Vulkan/GLES adapters + tests WARP/fallback device)
        let probe = probe_wgpu_environment();
        assert!(!probe.adapters.is_empty(), "Expected at least one WGPU adapter on Windows 11");

        assert!(should_suppress_dialogs_for_args(&["vn.exe".into(), "--ms-login".into()], false));
        assert!(!should_suppress_dialogs_for_args(&["vn.exe".into()], false));
        assert!(should_suppress_dialogs_for_args(&["vn.exe".into()], true));

        let _ = fs::remove_dir_all(&dir);
    }
}
