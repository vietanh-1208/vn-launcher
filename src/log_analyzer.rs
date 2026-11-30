use crate::auth::AccountKind;
use crate::config::InstanceConfig;
use crate::modrinth::InstalledItem;
use crate::updater::APP_VERSION;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogViewMode {
    VietnameseExplained,
    OriginalRaw,
}

impl LogViewMode {
    pub fn label(&self) -> &'static str {
        match self {
            LogViewMode::VietnameseExplained => "Tiếng Việt — giải thích",
            LogViewMode::OriginalRaw => "Nguyên bản — không dịch",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogSeverity {
    Info,
    Warning,
    NonFatalError,
    FatalCrash,
}

impl LogSeverity {
    pub fn label(&self) -> &'static str {
        match self {
            LogSeverity::Info => "INFO",
            LogSeverity::Warning => "Cảnh báo",
            LogSeverity::NonFatalError => "Lỗi không nghiêm trọng",
            LogSeverity::FatalCrash => "Lỗi kết thúc game",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LogDiagnosticGroup {
    DependencyOrLoader,
    MixinOrModuleConflict,
    JavaVmOrMemory,
    AuthOrRealms,
    DriverNativeOrDll,
    DownloadOrArchive,
    Unrecognized,
}

#[derive(Debug, Clone)]
pub struct LogEntryExplained {
    pub timestamp: Option<String>,
    pub severity: LogSeverity,
    pub group: LogDiagnosticGroup,
    pub title_vi: String,
    pub explanation_vi: String,
    pub suggestion_vi: String,
    pub related_component: Option<String>,
    pub error_code: Option<String>,
    pub raw_excerpt: String,
    pub stack_trace: Vec<String>,
}

#[derive(Debug, Clone)]
pub struct LogAnalysisSummary {
    pub crashed: bool,
    pub insufficient_evidence: bool,
    pub headline_vi: String,
    pub findings: Vec<LogEntryExplained>,
}

fn extract_timestamp(line: &str) -> Option<String> {
    let trimmed = line.trim_start();
    if let Some(rest) = trimmed.strip_prefix('[') {
        if let Some((ts, _)) = rest.split_once(']') {
            let t = ts.trim();
            if t.contains(':') && t.len() <= 20 {
                return Some(t.to_string());
            }
        }
    }
    None
}

fn map_class_version_to_java(ver: u32) -> Option<u32> {
    if ver >= 45 {
        Some(ver - 44)
    } else {
        None
    }
}

fn extract_class_file_java(lower: &str) -> Option<(u32, u32)> {
    // Pattern: "class file version 69.0" or "class file version 65.0"
    let idx = lower.find("class file version ")?;
    let rest = &lower[idx + "class file version ".len()..];
    let token = rest.split(|c: char| !c.is_ascii_digit() && c != '.').next()?;
    let major_str = token.split('.').next()?;
    let class_major = major_str.parse::<u32>().ok()?;
    let java_major = map_class_version_to_java(class_major)?;
    Some((class_major, java_major))
}

fn extract_mod_hint(line: &str) -> Option<String> {
    for marker in ["mod '", "Mod '", "from mod ", "for mod ", "modid=", "modId="] {
        if let Some(idx) = line.find(marker) {
            let after = &line[idx + marker.len()..];
            let token: String = after
                .chars()
                .take_while(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | '.'))
                .collect();
            if !token.is_empty() {
                return Some(token);
            }
        }
    }
    None
}

fn collect_stack_trace(lines: &[String], start_idx: usize) -> Vec<String> {
    let mut trace = Vec::new();
    for line in lines.iter().skip(start_idx + 1).take(18) {
        let t = line.trim_start();
        if t.starts_with("at ") || t.starts_with("Caused by:") || t.starts_with("... ") || t.starts_with("Suppressed:") {
            trace.push(line.clone());
        } else if !trace.is_empty() {
            break;
        }
    }
    trace
}

fn is_pure_stack_frame_line(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with("at ")
        || (t.starts_with("... ") && t.ends_with(" more"))
        || t.starts_with("Suppressed:")
}

fn is_real_mixin_conflict_line(lower: &str) -> bool {
    if lower.contains("mixinapplyerror")
        || lower.contains("mixintransformererror")
        || lower.contains("critical injection failure")
        || lower.contains("inaccessibleobjectexception")
        || lower.contains("resolutionexception")
        || lower.contains("invalid module name")
        || lower.contains("reads package")
    {
        return true;
    }
    // Strip NeoForge transformer metadata suffix (`{neoforge:mixin[...]}`) so package paths like
    // `resource_pack_conflict_handling.MixinMinecraft` on unrelated exceptions never trigger MixinError.
    let head = lower.split("{neoforge:").next().unwrap_or(lower);
    head.contains("mixin") && (head.contains("failed") || head.contains("conflict"))
}

/// Analyzes raw Minecraft stdout/stderr lines and exit code without ever modifying the raw log lines.
/// Never treats `[ERROR]` alone as a crash, states `"Chưa đủ thông tin"` when evidence is lacking,
/// and preserves unrecognized errors verbatim without inventing explanations.
fn classify_windows_native_exit(exit_code: Option<i32>, lines: &[String]) -> Option<(String, String)> {
    let mut detected_u32: Option<u32> = exit_code.and_then(|c| {
        let u = c as u32;
        if (0xC000_0000..=0xCFFF_FFFF).contains(&u) || u == 0x8000_0003 {
            Some(u)
        } else {
            None
        }
    });

    if detected_u32.is_none() {
        for line in lines {
            let low = line.to_lowercase();
            if low.contains("0xc0000005") || low.contains("-1073741819") || low.contains("3221225477") {
                detected_u32 = Some(0xC000_0005);
                break;
            }
            if low.contains("0xc0000409") || low.contains("-1073740791") || low.contains("3221226505") {
                detected_u32 = Some(0xC000_0409);
                break;
            }
            if low.contains("0xc00000fd") || low.contains("-1073741571") || low.contains("3221225725") {
                detected_u32 = Some(0xC000_00FD);
                break;
            }
            if low.contains("0xc000001d") || low.contains("-1073741795") || low.contains("3221225501") {
                detected_u32 = Some(0xC000_001D);
                break;
            }
            if low.contains("0xc0000006") || low.contains("-1073741818") || low.contains("3221225478") {
                detected_u32 = Some(0xC000_0006);
                break;
            }
        }
    }

    let code_u32 = detected_u32?;
    let hex = format!("0x{:08X}", code_u32);
    let signed = code_u32 as i32;
    let desc = match code_u32 {
        0xC000_0005 => format!(
            "Tiến trình thoát đột ngột ở tầng native với mã Windows {} (signed {}, unsigned {} — Access Violation).",
            hex, signed, code_u32
        ),
        0xC000_00FD => format!(
            "Tiến trình thoát đột ngột ở tầng native với mã Windows {} (signed {} — Stack Overflow).",
            hex, signed
        ),
        0xC000_0409 => format!(
            "Tiến trình thoát đột ngột ở tầng native với mã Windows {} (signed {} — Stack Buffer Overrun / Fast-Fail).",
            hex, signed
        ),
        0xC000_001D => format!(
            "Tiến trình thoát đột ngột ở tầng native với mã Windows {} (signed {} — Illegal Instruction).",
            hex, signed
        ),
        0xC000_0006 => format!(
            "Tiến trình thoát đột ngột ở tầng native với mã Windows {} (signed {} — In-Page I/O Error).",
            hex, signed
        ),
        _ => format!(
            "Tiến trình thoát đột ngột ở tầng native với mã Windows {} (signed {}, unsigned {}).",
            hex, signed, code_u32
        ),
    };
    Some((hex, desc))
}

fn is_real_native_crash_line(lower: &str) -> bool {
    // Explicit fatal JVM native crash or OpenGL initialization failure markers
    if lower.contains("glfw error")
        || lower.contains("pixel format not accelerated")
        || lower.contains("exception_access_violation")
        || lower.contains("a fatal error has been detected by the java runtime")
        || lower.contains("hs_err_pid")
        || lower.contains("unsatisfiedlinkerror")
    {
        return true;
    }

    // Benign informational probe/adapter lines mentioning ICD DLL paths (e.g. Sodium-GraphicsAdapterProbe)
    // must NEVER trigger a fatal NativeCrash finding unless paired with real crash/failure markers.
    let is_info_probe = lower.contains("/info]")
        || lower.contains("found graphics adapter")
        || lower.contains("adapterinfo{")
        || lower.contains("openglicdfilepath")
        || lower.starts_with("[launch] ");
    if is_info_probe && !lower.contains("crash") && !lower.contains("fatal") && !lower.contains("failed to load") {
        return false;
    }

    let mentions_tracked_dll = lower.contains("nvoglv64.dll")
        || lower.contains("atio6axx.dll")
        || lower.contains("igxelpicd64.dll")
        || lower.contains("webview2loader.dll")
        || lower.contains(".dll");
    if !mentions_tracked_dll {
        return false;
    }

    let has_crash_or_load_failure = lower.contains("problematic frame")
        || lower.contains("exception_")
        || lower.contains("sigsegv")
        || lower.contains("sigabrt")
        || lower.contains("access violation")
        || lower.contains("fatal")
        || lower.contains("crash")
        || lower.contains("wgl:")
        || lower.contains("missing")
        || lower.contains("not found")
        || lower.contains("error loading")
        || lower.contains("failed to load")
        || lower.contains("cannot load")
        || lower.contains("could not load")
        || lower.contains("unable to load")
        || lower.contains("no such file");
    has_crash_or_load_failure
}

/// Extracts specific `depends` and `breaks` / `incompatible` conflict details from Fabric/FML
/// ModResolution sections around `idx` (such as Sodium `breaks` Iris `<=1.12.0` alongside Iris
/// `depends` Sodium `0.9.x`), returning `(title_vi, explanation_vi, suggestion_vi)` without inventing
/// missing causes.
fn extract_mod_resolution_details(lines: &[String], idx: usize) -> Option<(String, String, String)> {
    let start = idx.saturating_sub(8);
    let end = (idx + 25).min(lines.len());
    let window = &lines[start..end];
    let joined = window.join("\n");
    let low = joined.to_lowercase();

    let mut depends_clauses: Vec<String> = Vec::new();
    let mut breaks_clauses: Vec<String> = Vec::new();
    let mut is_sodium_iris = false;

    for raw in window {
        let l = raw.trim();
        let ll = l.to_lowercase();

        // Fabric trace lines: e.g.
        // HARD_DEP iris 1.11.7+mc26.3 {depends sodium @ [0.9.x]}
        // NEG_HARD_DEP sodium 0.9.3+mc26.3 {breaks iris @ [<=1.12.0]}
        if let Some(pos) = l.find("HARD_DEP ") {
            let mut scan_idx = pos;
            loop {
                let is_neg = scan_idx >= 4 && &l[scan_idx - 4..scan_idx] == "NEG_";
                let after = &l[scan_idx + "HARD_DEP ".len()..];
                if let (Some(lb), Some(rb)) = (after.find('{'), after.find('}')) {
                    if rb > lb {
                        let subject = after[..lb].trim();
                        let inner = after[lb + 1..rb].trim();
                        let clause_low = format!("{} {}", subject, inner).to_lowercase();
                        if clause_low.contains("sodium") && clause_low.contains("iris") {
                            is_sodium_iris = true;
                        }
                        if is_neg || inner.to_lowercase().starts_with("breaks ") || inner.to_lowercase().starts_with("conflicts ") {
                            breaks_clauses.push(format!("{} ({})", subject, inner));
                        } else if inner.to_lowercase().starts_with("depends ") {
                            depends_clauses.push(format!("{} ({})", subject, inner));
                        }
                        let next_abs = scan_idx + "HARD_DEP ".len() + rb + 1;
                        if let Some(rel) = l[next_abs..].find("HARD_DEP ") {
                            scan_idx = next_abs + rel;
                            continue;
                        }
                    }
                }
                break;
            }
        }

        // FormattedException line:
        // "Mod 'Sodium' (sodium) 0.9.3+mc26.3 is incompatible with version 1.12.0 or earlier of mod 'Iris' (iris), yet a conflicting version is present: 1.11.7+mc26.3!"
        if ll.contains("is incompatible with") {
            let clean = l.trim_start_matches('-').trim();
            if ll.contains("sodium") && ll.contains("iris") {
                is_sodium_iris = true;
            }
            if !clean.is_empty() && !breaks_clauses.iter().any(|b| b.contains(clean)) {
                breaks_clauses.push(clean.to_string());
            }
        }
    }

    if depends_clauses.is_empty() && breaks_clauses.is_empty() {
        return None;
    }

    let title_vi = if is_sodium_iris {
        "Xung đột phiên bản Sodium và Iris Shaders (depends / breaks)".to_string()
    } else if !breaks_clauses.is_empty() {
        "Xung đột tương thích phiên bản mod (breaks / depends)".to_string()
    } else {
        "Thiếu hoặc không khớp phiên bản dependency bắt buộc".to_string()
    };

    let mut parts = Vec::new();
    if !depends_clauses.is_empty() {
        parts.push(format!("Yêu cầu phụ thuộc (depends): {}", depends_clauses.join("; ")));
    }
    if !breaks_clauses.is_empty() {
        parts.push(format!("Xung đột không tương thích (breaks): {}", breaks_clauses.join("; ")));
    }
    if parts.is_empty() && low.contains("sodium") && low.contains("iris") {
        parts.push("Sodium và Iris đang khai báo xung đột phiên bản với nhau trong metadata.".to_string());
    }
    let explanation_vi = format!(
        "Loader phát hiện xung đột ràng buộc hai chiều giữa các mod: {}. Đây là xung đột phiên bản cụ thể, không phải thiếu file mod thông thường.",
        parts.join(" | ")
    );

    let suggestion_vi = if is_sodium_iris {
        "Không chỉ cài thêm dependency một chiều: hãy đồng bộ đúng cặp phiên bản Sodium và Iris tương thích hai chiều với nhau (ví dụ trên MC 26.3 dùng Sodium 0.9.2+mc26.3 với Iris 1.11.7+mc26.3 vì Sodium 0.9.3+mc26.3 khai báo breaks Iris <=1.12.0), hoặc tắt tạm Iris nếu chỉ cần chạy Sodium.".to_string()
    } else if !breaks_clauses.is_empty() {
        "Kiểm tra đúng hai mod xung đột được nêu nguyên văn ở nhật ký bên dưới để hạ/nâng về cặp phiên bản tương thích hai chiều hoặc tắt bớt 1 mod.".to_string()
    } else {
        "Cài đúng phiên bản dependency được nêu trong thông báo gốc bên dưới (khớp MC version và loader hiện tại).".to_string()
    };

    Some((title_vi, explanation_vi, suggestion_vi))
}

pub fn analyze_logs(lines: &[String], exit_code: Option<i32>, account_kind: &AccountKind) -> LogAnalysisSummary {
    let non_zero_exit = matches!(exit_code, Some(c) if c != 0);
    let native_exit_info = classify_windows_native_exit(exit_code, lines);
    let mut findings: Vec<LogEntryExplained> = Vec::new();
    let mut seen_keys: Vec<String> = Vec::new();

    for (idx, line) in lines.iter().enumerate() {
        if is_pure_stack_frame_line(line) {
            continue;
        }
        let trimmed_low = line.trim_start().to_lowercase();
        let is_caused_by = trimmed_low.starts_with("caused by:");
        let lower = line.to_lowercase();
        let ts = extract_timestamp(line);
        let is_warn = lower.contains("/warn]") || lower.starts_with("warning:");
        let is_err_tag = lower.contains("/error]") || lower.contains("/fatal]") || lower.contains("exception");
        let under_unrecognized_cap = findings.len() < 12;

        let mut push_unique = |key: &str, mut entry: LogEntryExplained| {
            if seen_keys.iter().any(|k| k == key) {
                return;
            }
            seen_keys.push(key.to_string());
            if entry.stack_trace.is_empty() {
                entry.stack_trace = collect_stack_trace(lines, idx);
            }
            findings.push(entry);
        };

        // Ignore non-fatal refmap / mod update-check / benign warnings before checking fatal patterns
        if is_warn
            && (lower.contains("refmap")
                || lower.contains("reference map")
                || lower.contains("failed to check for updates")
                || lower.contains("update check")
                || lower.contains("version check")
                || lower.contains("failed to find mojang logo"))
        {
            continue;
        }

        // Group 1: Missing dependency / Wrong loader / Duplicate mod
        if lower.contains("modresolutionexception")
            || lower.contains("incompatible mods found")
            || lower.contains("could not find required mod")
            || lower.contains("missing or unsupported mandatory dependencies")
            || lower.contains("duplicate mod")
            || lower.contains("provides the same mod id")
            || (lower.contains("requires") && lower.contains("any version of") && lower.contains("mod"))
        {
            let sev = if non_zero_exit || lower.contains("fatal") || lower.contains("incompatible mods found") {
                LogSeverity::FatalCrash
            } else {
                LogSeverity::NonFatalError
            };
            let (title_vi, explanation_vi, suggestion_vi) = extract_mod_resolution_details(lines, idx)
                .unwrap_or_else(|| {
                    (
                        "Thiếu dependency, sai loader hoặc trùng mod".into(),
                        "Bộ nạp mod báo thiếu thư viện phụ thuộc (dependency), mod dành cho loader/phiên bản khác, hoặc có 2 file cùng mod ID.".into(),
                        "Mở tab Mod & Gói -> kiểm tra mod báo lỗi trong thông báo gốc, cài thêm dependency còn thiếu hoặc tắt/xóa bớt mod trùng.".into(),
                    )
                });
            push_unique(
                "dep_loader",
                LogEntryExplained {
                    timestamp: ts,
                    severity: sev,
                    group: LogDiagnosticGroup::DependencyOrLoader,
                    title_vi,
                    explanation_vi,
                    suggestion_vi,
                    related_component: extract_mod_hint(line),
                    error_code: Some("ModResolution".into()),
                    raw_excerpt: line.clone(),
                    stack_trace: Vec::new(),
                },
            );
            continue;
        }

        // Group 2: Mixin / Transformer / JPMS module & package conflicts
        if lower.contains("invalidinjectionexception")
            || lower.contains("could not find any targets matching")
            || (lower.contains("mixin") && lower.contains("could not find target"))
        {
            let sev = if non_zero_exit
                || lower.contains("critical injection failure")
                || lower.contains("invalidinjectionexception")
            {
                LogSeverity::FatalCrash
            } else {
                LogSeverity::NonFatalError
            };
            let mod_hint = extract_mod_hint(line);
            let hint_label = mod_hint.as_deref().unwrap_or("một mod");
            push_unique(
                "mixin_module",
                LogEntryExplained {
                    timestamp: ts,
                    severity: sev,
                    group: LogDiagnosticGroup::MixinOrModuleConflict,
                    title_vi: format!("Lỗi Mixin không khớp ABI game/loader ({})", hint_label),
                    explanation_vi: format!(
                        "Mod {} tiêm Mixin thất bại vì hàm/chữ ký mục tiêu trong mã Minecraft hoặc loader (NeoForge/Fabric) không tồn tại ở bản build đang chạy — đây là bất đồng ABI mod-loader, không phải lỗi Java.",
                        hint_label
                    ),
                    suggestion_vi: "Kiểm tra mod và phiên bản NeoForge/Fabric đang dùng (ví dụ bản mod cũ dùng hook NeoForge đã bị gỡ ở bản mới hơn), cập nhật/gỡ mod lệch ABI rồi thử lại.".into(),
                    related_component: mod_hint,
                    error_code: Some("MixinInvalidInjection".into()),
                    raw_excerpt: line.clone(),
                    stack_trace: Vec::new(),
                },
            );
            continue;
        }
        if is_real_mixin_conflict_line(&lower) {
            let sev = if non_zero_exit || lower.contains("mixintransformererror") || lower.contains("critical injection failure") {
                LogSeverity::FatalCrash
            } else {
                LogSeverity::NonFatalError
            };
            push_unique(
                "mixin_module",
                LogEntryExplained {
                    timestamp: ts,
                    severity: sev,
                    group: LogDiagnosticGroup::MixinOrModuleConflict,
                    title_vi: "Xung đột Mixin / Transformer hoặc Module Java".into(),
                    explanation_vi: "Một mod không tiêm (inject) được Mixin vào mã game hoặc hai thư viện/mod xung đột package module Java (JPMS).".into(),
                    suggestion_vi: "Xem tên mod và đường dẫn lớp trong stack trace bên dưới để cập nhật bản khớp phiên bản MC hoặc tắt thử mod gây xung đột.".into(),
                    related_component: extract_mod_hint(line),
                    error_code: if lower.contains("mixin") { Some("MixinError".into()) } else { Some("ModuleConflict".into()) },
                    raw_excerpt: line.clone(),
                    stack_trace: Vec::new(),
                },
            );
            continue;
        }

        // Group 3: Wrong Java / Unsupported JVM flags / Out-of-Memory
        if lower.contains("unsupportedclassversionerror")
            || lower.contains("unrecognized vm option")
            || lower.contains("improperly specified vm option")
            || lower.contains("could not reserve enough space")
            || lower.contains("invalid maximum heap size")
            || lower.contains("outofmemoryerror")
        {
            let (code, title, expl, sug) = if lower.contains("unsupportedclassversionerror") {
                let ver_hint = extract_class_file_java(&lower)
                    .map(|(cf, j)| format!(" (class version {} yêu cầu Java {}+)", cf, j))
                    .unwrap_or_default();
                (
                    "UnsupportedClassVersionError",
                    "Sai phiên bản Java cho game hoặc mod".to_string(),
                    format!("Phiên bản Java đang chạy cũ hơn mức class biên dịch yêu cầu{}.", ver_hint),
                    "Kiểm tra mục Java ở Cài đặt hoặc tắt mod yêu cầu Java cao hơn phiên bản Minecraft này.".to_string(),
                )
            } else if lower.contains("vm option") {
                (
                    "InvalidJvmFlag",
                    "Tham số JVM không được Java hỗ trợ".to_string(),
                    "Có cờ JVM trong cấu hình không tương thích với bản Java đang chạy (đây KHÔNG phải lỗi hỏng file Java).".into(),
                    "Mở Trang chủ -> Nâng cao -> xóa cờ lạ ở 'Tham số JVM thêm' hoặc kiểm tra lại tùy chọn ZGC/Java.".into(),
                )
            } else {
                (
                    "OutOfMemory",
                    "Thiếu bộ nhớ RAM cho JVM".to_string(),
                    "JVM không cấp phát đủ RAM theo mức -Xmx hoặc hết bộ nhớ heap khi đang chạy game.".into(),
                    "Giảm bớt RAM cấp cho game nếu vượt RAM trống của máy, hoặc tăng nhẹ -Xmx nếu dùng nhiều mod nặng và máy còn RAM.".into(),
                )
            };
            push_unique(
                code,
                LogEntryExplained {
                    timestamp: ts,
                    severity: LogSeverity::FatalCrash,
                    group: LogDiagnosticGroup::JavaVmOrMemory,
                    title_vi: title,
                    explanation_vi: expl,
                    suggestion_vi: sug,
                    related_component: extract_mod_hint(line).or_else(|| Some("Java VM".into())),
                    error_code: Some(code.into()),
                    raw_excerpt: line.clone(),
                    stack_trace: Vec::new(),
                },
            );
            continue;
        }

        // Group 4: Auth 401 / Realms (tailored to Offline vs Microsoft/Ely.by)
        let nearby_is_auth_401 = lower.contains("failed to fetch user properties")
            && lines.iter().skip(idx + 1).take(10).any(|next| {
                let nl = next.to_lowercase();
                nl.contains("status: 401") || nl.contains("invalidcredentialsexception")
            });
        if lower.contains("http 401")
            || lower.contains("status code: 401")
            || lower.contains("status: 401")
            || lower.contains("returned 401")
            || lower.contains("invalid session")
            || lower.contains("invalidsessionexception")
            || lower.contains("failed to verify username")
            || lower.contains("signedjwt: 0")
            || lower.contains("realms authentication error")
            || lower.contains("couldn't connect to realms")
            || lower.contains("failed to fetch realms feature flags")
            || nearby_is_auth_401
            || (lower.contains("realms") && (lower.contains("401") || lower.contains("403") || lower.contains("error")))
        {
            let (expl, sug) = match account_kind {
                AccountKind::Offline => (
                    "Tài khoản hiện tại là Offline nên dịch vụ Mojang Session/Realms trả về mã 401 (từ chối xác thực online). Điều này là bình thường nếu chỉ thông báo nền khi vào menu; game Offline vẫn chơi đơn và vào server crack/LAN được.",
                    "Không cần sửa nếu bạn chơi Offline/LAN. Nếu muốn vào Realms hoặc server bản quyền (online-mode=true), hãy đăng nhập tài khoản Microsoft Premium ở tab Tài khoản.",
                ),
                AccountKind::Microsoft | AccountKind::ElyBy => (
                    "Phiên đăng nhập (Access Token) với máy chủ xác thực / Realms bị hết hạn hoặc không hợp lệ (HTTP 401).",
                    "Vào tab Tài khoản -> bấm làm mới / đăng nhập lại tài khoản Microsoft hoặc Ely.by rồi khởi chạy lại.",
                ),
            };
            push_unique(
                "auth_401",
                LogEntryExplained {
                    timestamp: ts,
                    severity: if matches!(account_kind, AccountKind::Offline) {
                        if is_err_tag {
                            LogSeverity::NonFatalError
                        } else {
                            LogSeverity::Warning
                        }
                    } else if native_exit_info.is_some() || (is_err_tag && !non_zero_exit) {
                        LogSeverity::NonFatalError
                    } else if non_zero_exit {
                        LogSeverity::FatalCrash
                    } else {
                        LogSeverity::Warning
                    },
                    group: LogDiagnosticGroup::AuthOrRealms,
                    title_vi: "Thông báo xác thực 401 / Realms".into(),
                    explanation_vi: expl.into(),
                    suggestion_vi: sug.into(),
                    related_component: Some("Mojang Session / Realms".into()),
                    error_code: Some("401".into()),
                    raw_excerpt: line.clone(),
                    stack_trace: Vec::new(),
                },
            );
            continue;
        }

        // Group 5: Driver / OpenGL / Native crash & missing DLL (requires actual crash/failure context)
        if is_real_native_crash_line(&lower) {
            push_unique(
                "native_gl_dll",
                LogEntryExplained {
                    timestamp: ts,
                    severity: LogSeverity::FatalCrash,
                    group: LogDiagnosticGroup::DriverNativeOrDll,
                    title_vi: "Lỗi Driver GPU / OpenGL / Native hoặc thiếu DLL".into(),
                    explanation_vi: "Trình điều khiển đồ họa OpenGL hoặc thư viện native (.dll) gặp sự cố truy cập bộ nhớ hoặc không tải được.".into(),
                    suggestion_vi: "Cập nhật driver GPU (NVIDIA/AMD/Intel), đóng phần mềm overlay (RivaTuner/MSI Afterburner) hoặc kiểm tra file natives / WebView2Loader.dll.".into(),
                    related_component: Some("OpenGL / Native / DLL".into()),
                    error_code: if lower.contains("65542") { Some("GLFW 65542".into()) } else { Some("NativeCrash".into()) },
                    raw_excerpt: line.clone(),
                    stack_trace: Vec::new(),
                },
            );
            continue;
        }

        // Group 6: Download failure / Hash mismatch / Corrupt archive
        if lower.contains("zipexception")
            || lower.contains("invalid cen header")
            || lower.contains("end of central directory")
            || lower.contains("sai mã kiểm tra sha")
            || lower.contains("checksum mismatch")
            || (lower.contains("incompatible magic value") && lower.contains(".jar"))
            || (lower.contains("failed to download") || lower.contains("không thể tải"))
        {
            push_unique(
                "download_archive",
                LogEntryExplained {
                    timestamp: ts,
                    severity: if non_zero_exit { LogSeverity::FatalCrash } else { LogSeverity::NonFatalError },
                    group: LogDiagnosticGroup::DownloadOrArchive,
                    title_vi: "Lỗi tải file, sai hash hoặc file nén .jar/.zip bị hỏng".into(),
                    explanation_vi: "Một file thư viện, asset hoặc mod JAR bị tải dở, sai mã SHA hoặc hỏng cấu trúc ZIP.".into(),
                    suggestion_vi: "Kiểm tra kết nối mạng, tắt tạm VPN/chặn kết nối rồi thử tải lại file hoặc kiểm tra lại thư mục mods/libraries.".into(),
                    related_component: extract_mod_hint(line),
                    error_code: Some("ArchiveOrDownload".into()),
                    raw_excerpt: line.clone(),
                    stack_trace: Vec::new(),
                },
            );
            continue;
        }

        // Unrecognized explicit error/exception: NEVER invent fake translation; preserve verbatim & note limitation
        // Skip exception continuation (`Caused by:`) lines so one exception never spawns duplicate raw cards.
        if !is_caused_by && (is_err_tag || (is_warn && lower.contains("failed"))) && under_unrecognized_cap {
            push_unique(
                &format!("raw_{}", idx),
                LogEntryExplained {
                    timestamp: ts,
                    severity: if is_warn {
                        LogSeverity::Warning
                    } else {
                        LogSeverity::NonFatalError
                    },
                    group: LogDiagnosticGroup::Unrecognized,
                    title_vi: "Thông báo lỗi chưa nằm trong mẫu nhận diện tự động".into(),
                    explanation_vi: "Bộ phân tích giữ nguyên thông báo gốc vì chưa đủ quy tắc nhận diện chắc chắn nguyên nhân của dòng này (không tự đoán).".into(),
                    suggestion_vi: "Xem nguyên văn dòng log và stack trace bên dưới, hoặc dùng 'Xuất báo cáo hỗ trợ' để đối chiếu.".into(),
                    related_component: extract_mod_hint(line),
                    error_code: None,
                    raw_excerpt: line.clone(),
                    stack_trace: Vec::new(),
                },
            );
        }
    }

    if let Some((ref hex_code, ref native_desc)) = native_exit_info {
        let has_hs_err = lines.iter().any(|l| {
            let low = l.to_lowercase();
            low.contains("hs_err_pid")
                || low.contains("a fatal error has been detected by the java runtime")
                || low.contains("exception_access_violation")
        });
        if !seen_keys.iter().any(|k| k == "native_gl_dll") {
            let raw_tail = lines
                .iter()
                .rev()
                .find(|l| !l.trim().is_empty())
                .cloned()
                .unwrap_or_else(|| format!("Exit code: {} ({})", exit_code.map(|c| c.to_string()).unwrap_or_else(|| hex_code.clone()), hex_code));
            let expl = if has_hs_err {
                format!("{} Kiểm tra file hs_err_pid / frame lỗi ở nhật ký gốc bên dưới.", native_desc)
            } else {
                format!(
                    "{} Log không có file hs_err_pid*.log hay stack trace native đi kèm nên NGUYÊN NHÂN CỤ THỂ CHƯA XÁC ĐỊNH ĐƯỢC (không kết luận do hỏng Java, mod hay thông báo 401/Realms).",
                    native_desc
                )
            };
            findings.insert(
                0,
                LogEntryExplained {
                    timestamp: lines.iter().rev().find_map(|l| extract_timestamp(l)),
                    severity: LogSeverity::FatalCrash,
                    group: LogDiagnosticGroup::DriverNativeOrDll,
                    title_vi: format!(
                        "Crash Native Windows ({}){}",
                        hex_code,
                        if has_hs_err { "" } else { " — nguyên nhân chưa xác định" }
                    ),
                    explanation_vi: expl,
                    suggestion_vi: "Kiểm tra Windows Event Viewer (Application 1000/1001) hoặc WER Report.wer để xem Faulting module (ví dụ jvm.dll, nvoglv64.dll); thử chạy lại để kiểm tra lỗi có tái hiện hay chỉ xảy ra đơn lẻ và dùng 'Xuất báo cáo hỗ trợ'.".into(),
                    related_component: Some("Windows Native / JVM".into()),
                    error_code: Some(hex_code.clone()),
                    raw_excerpt: raw_tail,
                    stack_trace: Vec::new(),
                },
            );
        }
    }

    findings.sort_by_key(|f| {
        let sev_rank = match f.severity {
            LogSeverity::FatalCrash => 0u8,
            LogSeverity::NonFatalError => 1u8,
            LogSeverity::Warning => 2u8,
            LogSeverity::Info => 3u8,
        };
        let grp_rank = match f.group {
            LogDiagnosticGroup::DriverNativeOrDll => 0u8,
            LogDiagnosticGroup::DependencyOrLoader => 1u8,
            LogDiagnosticGroup::MixinOrModuleConflict => 2u8,
            LogDiagnosticGroup::JavaVmOrMemory => 3u8,
            LogDiagnosticGroup::DownloadOrArchive => 4u8,
            LogDiagnosticGroup::AuthOrRealms => 5u8,
            LogDiagnosticGroup::Unrecognized => 6u8,
        };
        (sev_rank, grp_rank)
    });

    if findings.is_empty() && lines.iter().any(|l| l.to_lowercase().contains("/info]")) {
        if let Some(info_line) = lines.iter().find(|l| l.to_lowercase().contains("/info]")) {
            findings.push(LogEntryExplained {
                timestamp: extract_timestamp(info_line),
                severity: LogSeverity::Info,
                group: LogDiagnosticGroup::Unrecognized,
                title_vi: "Nhật ký thông tin hoạt động bình thường (INFO)".into(),
                explanation_vi: "Phiên bản game đang ghi nhận các dòng INFO chuẩn; chưa phát hiện cảnh báo hay lỗi trong nhật ký hiện tại.".into(),
                suggestion_vi: "Không cần xử lý thêm nếu game đang vào menu hoặc thế giới bình thường.".into(),
                related_component: Some("Minecraft Runtime".into()),
                error_code: None,
                raw_excerpt: info_line.clone(),
                stack_trace: Vec::new(),
            });
        }
    }

    let fatal_sig = native_exit_info.is_some()
        || lines.iter().any(|l| {
            let low = l.to_lowercase();
            low.contains("minecraft crash report")
                || low.contains("a fatal error has been detected by the java runtime")
                || low.contains("exception_access_violation")
                || low.contains("hs_err_pid")
                || low.contains("game bị lỗi và đã thoát")
        });
    let crashed = non_zero_exit || fatal_sig;

    let has_specific_diagnostic = findings
        .iter()
        .any(|f| f.group != LogDiagnosticGroup::Unrecognized);

    let insufficient_evidence = crashed && !has_specific_diagnostic;

    let headline_vi = if lines.is_empty() && exit_code.is_none() {
        "Chưa có nhật ký phiên chạy.".to_string()
    } else if !crashed && findings.iter().any(|f| f.severity != LogSeverity::Info) {
        let non_info_count = findings.iter().filter(|f| f.severity != LogSeverity::Info).count();
        format!(
            "Game không ghi nhận thoát lỗi (mã thoát {}). Có {} dòng ERROR/cảnh báo không làm sập game — không kết luận game crash chỉ từ chữ ERROR.",
            exit_code.map(|c| c.to_string()).unwrap_or_else(|| "đang chạy/0".into()),
            non_info_count
        )
    } else if !crashed {
        "Không phát hiện dấu hiệu crash. Log đang ở trạng thái bình thường.".to_string()
    } else if insufficient_evidence {
        format!(
            "Chưa đủ thông tin để xác định chắc chắn nguyên nhân crash (mã thoát {}). Bấm 'Xuất báo cáo hỗ trợ' để gom nhật ký gốc cuối, file crash-reports và hs_err nếu có.",
            exit_code.map(|c| c.to_string()).unwrap_or_else(|| "không rõ".into())
        )
    } else {
        let mut main_titles: Vec<&str> = findings
            .iter()
            .filter(|f| f.severity == LogSeverity::FatalCrash && f.group != LogDiagnosticGroup::Unrecognized)
            .take(3)
            .map(|f| f.title_vi.as_str())
            .collect();
        if main_titles.is_empty() {
            main_titles = findings
                .iter()
                .filter(|f| f.group != LogDiagnosticGroup::Unrecognized)
                .take(3)
                .map(|f| f.title_vi.as_str())
                .collect();
        }
        format!(
            "Game đã kết thúc bất thường (mã thoát {}). Nhóm phát hiện: {}.",
            exit_code.map(|c| c.to_string()).unwrap_or_else(|| "không rõ".into()),
            main_titles.join(" · ")
        )
    };

    LogAnalysisSummary {
        crashed,
        insufficient_evidence,
        headline_vi,
        findings,
    }
}

/// Redacts all sensitive credentials/tokens/secrets before exporting a local support bundle.
pub fn redact_sensitive_text(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for (line_idx, raw_line) in input.lines().enumerate() {
        if line_idx > 0 {
            out.push('\n');
        }
        out.push_str(&redact_single_line(raw_line));
    }
    if input.ends_with('\n') {
        out.push('\n');
    }
    out
}

fn redact_single_line(line: &str) -> String {
    let mut s = line.to_string();

    // 1. CLI flags like --accessToken <val> or --uuid <val> session tokens
    for flag in ["--accessToken ", "--accessToken=", "--refreshToken ", "--xblToken="] {
        while let Some(pos) = s.find(flag) {
            let start = pos + flag.len();
            let rest = &s[start..];
            if rest.starts_with("[ĐÃ CHE]") {
                break;
            }
            let end_offset = rest.find(char::is_whitespace).unwrap_or(rest.len());
            s.replace_range(start..start + end_offset, "[ĐÃ CHE]");
        }
    }

    // 2. HTTP Bearer tokens
    let mut search_from = 0;
    while let Some(rel_pos) = s[search_from..].to_lowercase().find("bearer ") {
        let abs_pos = search_from + rel_pos + "bearer ".len();
        let rest = &s[abs_pos..];
        if rest.starts_with("[ĐÃ CHE]") {
            search_from = abs_pos + "[ĐÃ CHE]".len();
            continue;
        }
        let end_offset = rest
            .find(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | ',' | '}'))
            .unwrap_or(rest.len());
        if end_offset > 0 {
            s.replace_range(abs_pos..abs_pos + end_offset, "[ĐÃ CHE]");
        }
        search_from = (abs_pos + "[ĐÃ CHE]".len()).min(s.len());
    }

    // 3. Key-value / JSON secret keys
    for key in [
        "access_token",
        "refresh_token",
        "accessToken",
        "xbl_token",
        "mc_token",
        "client_secret",
        "password",
        "sessionId",
        "Session ID is token:",
    ] {
        let mut cursor = 0;
        while let Some(rel) = s[cursor..].find(key) {
            let after_key = cursor + rel + key.len();
            let rest = &s[after_key..];
            // Skip delimiters (`"`, `:`, `=`, space)
            let val_offset = rest
                .char_indices()
                .find(|&(_, c)| !matches!(c, '"' | '\'' | ':' | '=' | ' '))
                .map(|(i, _)| i)
                .unwrap_or(rest.len());
            let val_start = after_key + val_offset;
            let val_rest = &s[val_start..];
            if val_rest.starts_with("[ĐÃ CHE]") || val_rest.is_empty() {
                cursor = val_start;
                continue;
            }
            let val_end = val_rest
                .find(|c: char| matches!(c, '"' | '\'' | '&' | ',' | '}' | ' ' | '\t'))
                .unwrap_or(val_rest.len());
            if val_end > 0 {
                s.replace_range(val_start..val_start + val_end, "[ĐÃ CHE]");
                cursor = val_start + "[ĐÃ CHE]".len();
            } else {
                cursor = val_start;
            }
        }
    }

    // 4. OAuth redirect URL `?code=...` or `&code=...`
    for prefix in ["?code=", "&code="] {
        if let Some(pos) = s.find(prefix) {
            let start = pos + prefix.len();
            let rest = &s[start..];
            if !rest.starts_with("[ĐÃ CHE]") {
                let end = rest.find(|c: char| c == '&' || c.is_whitespace()).unwrap_or(rest.len());
                s.replace_range(start..start + end, "[ĐÃ CHE]");
            }
        }
    }

    // 5. Raw JWT tokens (eyJ...)
    let mut jwt_cursor = 0;
    while let Some(rel) = s[jwt_cursor..].find("eyJ") {
        let start = jwt_cursor + rel;
        let rest = &s[start..];
        let end = rest
            .find(|c: char| !c.is_ascii_alphanumeric() && !matches!(c, '.' | '_' | '-'))
            .unwrap_or(rest.len());
        let candidate = &rest[..end];
        if candidate.matches('.').count() == 2 && candidate.len() > 24 {
            s.replace_range(start..start + end, "[JWT_ĐÃ_CHE]");
            jwt_cursor = start + "[JWT_ĐÃ_CHE]".len();
        } else {
            jwt_cursor = start + 3;
        }
    }

    s
}

pub fn build_support_report(
    inst: &InstanceConfig,
    loader_version: &str,
    java_desc: &str,
    exit_code: Option<i32>,
    account_kind: &AccountKind,
    mods: &[InstalledItem],
    raw_lines: &[String],
) -> String {
    build_support_report_with_integrity(
        inst,
        loader_version,
        java_desc,
        exit_code,
        account_kind,
        mods,
        raw_lines,
        None,
    )
}

pub fn build_support_report_with_integrity(
    inst: &InstanceConfig,
    loader_version: &str,
    java_desc: &str,
    exit_code: Option<i32>,
    account_kind: &AccountKind,
    mods: &[InstalledItem],
    raw_lines: &[String],
    integrity_note: Option<&str>,
) -> String {
    let summary = analyze_logs(raw_lines, exit_code, account_kind);
    let mut report = String::new();
    report.push_str(&format!("=== BÁO CÁO HỖ TRỢ VN LAUNCHER v{} ===\n", APP_VERSION));
    report.push_str(&format!("Hệ điều hành: {} ({})\n", std::env::consts::OS, std::env::consts::ARCH));
    report.push_str(&format!("Instance: {} (ID: {})\n", inst.name, inst.id));
    report.push_str(&format!(
        "Minecraft: {} | Loader: {} ({})\n",
        inst.mc_version,
        inst.loader.label(),
        if loader_version.is_empty() { "mặc định" } else { loader_version }
    ));
    report.push_str(&format!("Java: {}\n", java_desc));
    if let Some(note) = integrity_note {
        report.push_str(&format!("Trạng thái bộ mod tối ưu: {}\n", note));
    }
    report.push_str(&format!("Loại tài khoản: {}\n", match account_kind {
        AccountKind::Offline => "Offline",
        AccountKind::Microsoft => "Microsoft",
        AccountKind::ElyBy => "Ely.by",
    }));
    report.push_str(&format!(
        "Mã thoát (Exit code): {}\n\n",
        exit_code.map(|c| c.to_string()).unwrap_or_else(|| "Chưa có / Đang chạy".into())
    ));

    report.push_str("--- TÓM TẮT CHẨN ĐOÁN TIẾNG VIỆT ---\n");
    report.push_str(&format!("{}\n", summary.headline_vi));
    for f in &summary.findings {
        report.push_str(&format!(
            "* [{}] {}{}{}\n  Giải thích: {}\n  Hướng xử lý: {}\n",
            f.severity.label(),
            f.title_vi,
            f.error_code.as_deref().map(|c| format!(" [Mã: {}]", c)).unwrap_or_default(),
            f.related_component.as_deref().map(|m| format!(" ({})", m)).unwrap_or_default(),
            f.explanation_vi,
            f.suggestion_vi,
        ));
    }

    report.push_str(&format!("\n--- DANH SÁCH MOD ({}) ---\n", mods.len()));
    if mods.is_empty() {
        report.push_str("(Không có mod cài trong thư mục mods/)\n");
    } else {
        for m in mods {
            let st = if m.enabled { "BẬT" } else { "TẮT" };
            let meta = m
                .mod_id
                .as_deref()
                .map(|id| format!(" [{} {}]", id, m.version.as_deref().unwrap_or("")))
                .unwrap_or_default();
            report.push_str(&format!("- [{}] {}{}\n", st, m.name, meta));
        }
    }

    report.push_str(&format!("\n--- NHẬT KÝ GỐC ĐÃ CHE DỮ LIỆU NHẠY CẢM ({} dòng) ---\n", raw_lines.len()));
    if !raw_lines.is_empty() {
        report.push_str(&redact_sensitive_text(&raw_lines.join("\n")));
        report.push('\n');
    }
    report
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_error_line_alone_does_not_claim_crash_and_unrecognized_honest() {
        let logs = vec![
            "[12:00:01] [Render thread/INFO]: Sound engine started".to_string(),
            "[12:00:02] [Render thread/ERROR]: Some completely proprietary unknown glitch xyz_9981".to_string(),
        ];
        let ok_res = analyze_logs(&logs, Some(0), &AccountKind::Offline);
        assert!(!ok_res.crashed, "Non-fatal [ERROR] with exit 0 must NOT conclude crash");
        assert!(!ok_res.insufficient_evidence);
        assert!(ok_res.headline_vi.contains("không kết luận game crash"));
        assert!(ok_res.findings.iter().any(|f| f.group == LogDiagnosticGroup::Unrecognized && f.raw_excerpt.contains("xyz_9981")));

        let unknown_crash = analyze_logs(&logs, Some(1), &AccountKind::Offline);
        assert!(unknown_crash.crashed);
        assert!(unknown_crash.insufficient_evidence);
        assert!(unknown_crash.headline_vi.contains("Chưa đủ thông tin"));
    }

    #[test]
    fn test_all_six_diagnostic_groups_and_auth_tailoring() {
        let sample = |line: &str, code: Option<i32>, acc: AccountKind| {
            analyze_logs(&[line.to_string()], code, &acc)
        };

        let r1 = sample("Incompatible mods found! net.fabricmc.loader.impl.FormattedException: Mod 'moreculling' requires any version of mod 'cloth-config'", Some(1), AccountKind::Offline);
        assert!(r1.findings.iter().any(|f| f.group == LogDiagnosticGroup::DependencyOrLoader));

        let r2 = sample("org.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: Critical injection failure in mod 'sodium'", Some(1), AccountKind::Offline);
        assert!(r2.findings.iter().any(|f| f.group == LogDiagnosticGroup::MixinOrModuleConflict));

        let r3 = sample("java.lang.UnsupportedClassVersionError: net/c2me has been compiled by a more recent version of the Java Runtime (class file version 69.0)", Some(1), AccountKind::Offline);
        assert!(r3.findings.iter().any(|f| f.group == LogDiagnosticGroup::JavaVmOrMemory && f.explanation_vi.contains("Java 25+")));

        let r4_off = sample("Realms authentication error returned 401", Some(0), AccountKind::Offline);
        let f_off = r4_off.findings.iter().find(|f| f.group == LogDiagnosticGroup::AuthOrRealms).unwrap();
        assert!(f_off.explanation_vi.contains("Offline"));

        let r4_ms = sample("InvalidSessionException: status code: 401", Some(1), AccountKind::Microsoft);
        let f_ms = r4_ms.findings.iter().find(|f| f.group == LogDiagnosticGroup::AuthOrRealms).unwrap();
        assert!(f_ms.suggestion_vi.contains("Microsoft"));

        let r5 = sample("GLFW error 65542: WGL: The driver does not appear to support OpenGL (nvoglv64.dll)", Some(1), AccountKind::Offline);
        assert!(r5.findings.iter().any(|f| f.group == LogDiagnosticGroup::DriverNativeOrDll));

        let r6 = sample("java.util.zip.ZipException: invalid CEN header (bad signature)", Some(1), AccountKind::Offline);
        assert!(r6.findings.iter().any(|f| f.group == LogDiagnosticGroup::DownloadOrArchive));
    }

    #[test]
    fn test_redact_sensitive_tokens_and_build_support_report() {
        let raw = vec![
            "Launching with --accessToken eyJhbGciOiJIUzI1NiJ9.payload12345.sig987 --username Vanh".to_string(),
            "Authorization: Bearer super_secret_token_999".to_string(),
            "Redirect https://login.live.com/oauth20_desktop.srf?code=M.C508_SECRET_AUTH_CODE&lc=1033".to_string(),
            "{\"access_token\":\"secret_at\",\"refresh_token\":\"secret_rt\"}".to_string(),
            "Normal tiếng Việt + 日本語 log line preserved verbatim".to_string(),
        ];
        let inst = InstanceConfig::new("Test", "26.3", crate::config::ModLoader::Fabric);
        let report = build_support_report(&inst, "0.18.4", "Java 25", Some(1), &AccountKind::Microsoft, &[], &raw);
        assert!(!report.contains("eyJhbGciOi"));
        assert!(!report.contains("super_secret_token_999"));
        assert!(!report.contains("M.C508_SECRET_AUTH_CODE"));
        assert!(!report.contains("secret_at"));
        assert!(!report.contains("secret_rt"));
        assert!(report.contains("Normal tiếng Việt + 日本語 log line preserved verbatim"));
        assert!(report.contains("BÁO CÁO HỖ TRỢ VN LAUNCHER v2.6.0"));
    }

    #[test]
    fn test_refmap_update_warn_ignored_and_fast_exit_flag_diagnosed() {
        let benign = vec![
            "[12:00:01] [main/WARN]: Reference map 'example.refmap.json' for example.mixins.json could not be read".to_string(),
            "[12:00:02] [Thread-1/WARN]: Failed to check for updates cleanly".to_string(),
        ];
        let ok = analyze_logs(&benign, Some(0), &AccountKind::Offline);
        assert!(!ok.crashed);
        assert!(ok.findings.is_empty(), "Benign refmap/update warnings should not emit Mixin or crash errors");

        let minimal_crash = vec!["Process started then exited abruptly".to_string()];
        let insuff = analyze_logs(&minimal_crash, Some(1), &AccountKind::Offline);
        assert!(insuff.insufficient_evidence);
        assert!(insuff.headline_vi.contains("Xuất báo cáo hỗ trợ"));

        let fast_exit = vec![
            "Unrecognized VM option 'BogusGcFlag'".to_string(),
            "Error: Could not create the Java Virtual Machine.".to_string(),
        ];
        let jvm_diag = analyze_logs(&fast_exit, Some(1), &AccountKind::Offline);
        assert!(jvm_diag.crashed);
        assert!(!jvm_diag.insufficient_evidence);
        assert!(jvm_diag.findings.iter().any(|f| f.group == LogDiagnosticGroup::JavaVmOrMemory));
    }

    #[test]
    fn test_long_log_3500_lines_realms_401_and_distinct_exit1_causes() {
        let mut long_lines: Vec<String> = (0..3580)
            .map(|i| format!("[12:00:{:02}] [Server thread/INFO]: Chunk tick progress {}", i % 60, i))
            .collect();
        long_lines.push("[12:05:00] [Render thread/WARN]: Reference map 'late.refmap.json' missing".to_string());
        long_lines.push("[12:05:01] [Realms/ERROR]: Realms 401 session check returned 401".to_string());
        long_lines.push("java.lang.OutOfMemoryError: Java heap space --accessToken eyJhbGciOiJIUzI1NiJ9.abcdef1234567890.sig999".to_string());

        let inst = InstanceConfig::new("LongLog", "26.3", crate::config::ModLoader::Fabric);
        let summary = analyze_logs(&long_lines, Some(1), &AccountKind::Offline);
        assert!(summary.crashed);
        assert!(summary.findings.iter().any(|f| f.group == LogDiagnosticGroup::JavaVmOrMemory));
        assert!(!summary.findings.iter().any(|f| f.group == LogDiagnosticGroup::MixinOrModuleConflict));

        let rep = build_support_report_with_integrity(
            &inst,
            "0.20.1",
            "Java 25",
            Some(1),
            &AccountKind::Offline,
            &[],
            &long_lines,
            Some("Nguyên bản"),
        );
        assert!(!rep.contains("eyJhbGciOiJIUzI1NiJ9"), "Late-line JWT must be redacted");
        assert!(rep.contains("OutOfMemoryError"));

        // Non-fatal 401/Realms on normal exit 0 must NOT conclude crash
        let benign_401 = vec!["Realms authentication error returned 401".to_string()];
        let no_crash = analyze_logs(&benign_401, Some(0), &AccountKind::Offline);
        assert!(!no_crash.crashed);
    }

    #[test]
    fn test_log01_sodium_adapter_info_not_native_crash_while_real_hserr_caught() {
        // Real line captured in evidence/desktop-qa-20261130/26.1-NeoForge-support-live.txt:74
        let benign_lines = vec![
            r"[09:21:35] [main/INFO] [Sodium-GraphicsAdapterProbe/]: Searching for graphics cards...".to_string(),
            r"[09:21:35] [main/INFO] [Sodium-GraphicsAdapterProbe/]: Found graphics adapter: AdapterInfo{vendor=NVIDIA, description='NVIDIA GeForce RTX 3050 Laptop GPU', adapterType=0x0000231B, openglIcdFilePath='C:\Windows\System32\DriverStore\FileRepository\nvlti.inf_amd64_bfa81f62470581d3\nvoglv64.dll', openglIcdVersion=32.0.16.1742}".to_string(),
            r"[09:21:35] [main/INFO] [Sodium-GraphicsAdapterProbe/]: Found graphics adapter: AdapterInfo{vendor=AMD, openglIcdFilePath='C:\Windows\System32\atio6axx.dll'}".to_string(),
            r"[09:21:35] [main/INFO] [Sodium-GraphicsAdapterProbe/]: Found graphics adapter: AdapterInfo{vendor=INTEL, openglIcdFilePath='C:\Windows\System32\igxelpicd64.dll'}".to_string(),
            r"[LAUNCH] 25 (WorkDir: C:\Users\Vanh\.vn_launcher) | DLL check WebView2Loader.dll present".to_string(),
        ];
        let diag_running = analyze_logs(&benign_lines, None, &AccountKind::Offline);
        assert!(!diag_running.crashed, "Benign adapter INFO lines must not mark game as crashed");
        assert!(
            !diag_running.findings.iter().any(|f| f.group == LogDiagnosticGroup::DriverNativeOrDll),
            "INFO adapter lines mentioning nvoglv64.dll/atio6axx.dll/igxelpicd64.dll must NOT emit DriverNativeOrDll / NativeCrash: {:?}",
            diag_running.findings
        );
        assert!(
            !diag_running.findings.iter().any(|f| f.severity == LogSeverity::FatalCrash),
            "No FatalCrash finding allowed for healthy INFO logs: {:?}",
            diag_running.findings
        );

        let inst = InstanceConfig::new("QA 26.1 NeoForge", "26.1", crate::config::ModLoader::NeoForge);
        let healthy_report = build_support_report_with_integrity(
            &inst,
            "26.1.0.19-beta",
            "Java 25",
            None,
            &AccountKind::Offline,
            &[],
            &benign_lines,
            Some("Nguyên bản"),
        );
        assert!(!healthy_report.contains("NativeCrash"));
        assert!(!healthy_report.contains("Lỗi kết thúc game"));

        // Real JVM fatal hs_err / EXCEPTION_ACCESS_VIOLATION crash MUST still be detected as FatalCrash
        let real_hserr = vec![
            "# A fatal error has been detected by the Java Runtime Environment:".to_string(),
            "#  EXCEPTION_ACCESS_VIOLATION (0xc0000005) at pc=0x00007ffb12345678, pid=9999, tid=1234".to_string(),
            "# Problematic frame:".to_string(),
            "# C  [nvoglv64.dll+0x12ab34]".to_string(),
            "# An error report file with more information is saved as: hs_err_pid9999.log".to_string(),
        ];
        let diag_crash = analyze_logs(&real_hserr, Some(1), &AccountKind::Offline);
        assert!(diag_crash.crashed);
        let native_finding = diag_crash
            .findings
            .iter()
            .find(|f| f.group == LogDiagnosticGroup::DriverNativeOrDll)
            .expect("Real EXCEPTION_ACCESS_VIOLATION / hs_err_pid / Problematic frame must trigger DriverNativeOrDll");
        assert_eq!(native_finding.severity, LogSeverity::FatalCrash);
        assert_eq!(native_finding.error_code.as_deref(), Some("NativeCrash"));

        // DLL load failure (e.g. missing WebView2Loader.dll) must still be diagnosed
        let missing_dll = vec!["Error loading WebView2Loader.dll: The specified module could not be found.".to_string()];
        let diag_dll = analyze_logs(&missing_dll, Some(1), &AccountKind::Offline);
        assert!(diag_dll.crashed);
        assert!(diag_dll.findings.iter().any(|f| f.group == LogDiagnosticGroup::DriverNativeOrDll));
    }

    #[test]
    fn test_mod_resolution_sodium_iris_depends_and_breaks_diagnosed_in_vietnamese() {
        // Real lines from evidence/desktop-qa-20261130/26.3-Fabric-pinned-FAIL-iris-sodium.log
        let lines = vec![
            "[09:29:16] [main/INFO]: Loading Minecraft 26.3 with Fabric Loader 0.20.1".to_string(),
            "[09:29:16] [main/WARN]: Mod resolution failed".to_string(),
            "[09:29:16] [main/INFO]: Immediate reason: [HARD_DEP iris 1.11.7+mc26.3 {depends sodium @ [0.9.x]}, NEG_HARD_DEP sodium 0.9.3+mc26.3 {breaks iris @ [<=1.12.0]}, ROOT_FORCELOAD_SINGLE iris 1.11.7+mc26.3]".to_string(),
            "[09:29:16] [main/INFO]: Reason: [NEG_HARD_DEP sodium 0.9.3+mc26.3 {breaks iris @ [<=1.12.0]}]".to_string(),
            "[09:29:16] [main/ERROR]: Incompatible mods found!".to_string(),
            "net.fabricmc.loader.impl.FormattedException: Some of your mods are incompatible with the game or each other!".to_string(),
            "\t - Mod 'Sodium' (sodium) 0.9.3+mc26.3 is incompatible with version 1.12.0 or earlier of mod 'Iris' (iris), yet a conflicting version is present: 1.11.7+mc26.3!".to_string(),
        ];
        let diag = analyze_logs(&lines, Some(1), &AccountKind::Offline);
        assert!(diag.crashed);
        let mod_res = diag
            .findings
            .iter()
            .find(|f| f.group == LogDiagnosticGroup::DependencyOrLoader)
            .expect("Expected DependencyOrLoader finding for Sodium/Iris conflict");
        assert_eq!(mod_res.severity, LogSeverity::FatalCrash);
        assert!(mod_res.title_vi.contains("Sodium") && mod_res.title_vi.contains("Iris"));
        assert!(
            mod_res.explanation_vi.contains("depends") && mod_res.explanation_vi.contains("breaks"),
            "Explanation must report BOTH depends and breaks clauses: {}",
            mod_res.explanation_vi
        );
        assert!(
            mod_res.explanation_vi.contains("0.9.3+mc26.3") && mod_res.explanation_vi.contains("1.11.7+mc26.3"),
            "Explanation must preserve exact conflicting versions: {}",
            mod_res.explanation_vi
        );
        assert!(
            !mod_res.suggestion_vi.contains("cài thêm dependency còn thiếu"),
            "Must not emit misleading generic add-dependency suggestion: {}",
            mod_res.suggestion_vi
        );

        // Exit code 1 alone without log lines must NOT invent Sodium/Iris or ModResolution cause
        let bare_exit1 = analyze_logs(&[], Some(1), &AccountKind::Offline);
        assert!(bare_exit1.crashed && bare_exit1.insufficient_evidence);
        assert!(!bare_exit1.headline_vi.contains("Sodium"));
    }

    #[test]
    fn test_mod02_neoforge_level_extractor_mixin_target_mismatch_diagnosed() {
        // Real lines from evidence/desktop-qa-20261130/26.3-NeoForge-fixed-pack-FAIL.log (NeoForge 26.3.0.118 + Sodium 0.9.2)
        let lines = vec![
            "[09:57:20] [main/INFO] [mixin/]: SpongePowered MIXIN Subsystem Version=0.8.7".to_string(),
            "[09:57:20] [main/WARN] [mixin/]: @Inject(@At(\"HEAD\")) Shift.BY=1 on sodium-neoforge.mixins.json:platform.neoforge.LevelExtractorMixin from mod sodium::extractVisibleBlockEntities$neoForge could not find target extractVisibleBlockEntities(Lnet/minecraft/client/Camera;FLnet/minecraft/client/renderer/state/level/LevelRenderState;Lnet/minecraft/client/renderer/culling/Frustum;)V in net/minecraft/client/renderer/extract/LevelExtractor".to_string(),
            "org.spongepowered.asm.mixin.transformer.throwables.MixinTransformerError: An unexpected critical error was encountered".to_string(),
            "Caused by: org.spongepowered.asm.mixin.injection.throwables.InvalidInjectionException: Critical injection failure: @Inject annotation on extractVisibleBlockEntities$neoForge could not find any targets matching 'extractVisibleBlockEntities(Lnet/minecraft/client/Camera;FLnet/minecraft/client/renderer/state/level/LevelRenderState;Lnet/minecraft/client/renderer/culling/Frustum;)V' in net/minecraft/client/renderer/extract/LevelExtractor [INJECT_APPLY Phase -> sodium-neoforge.mixins.json:platform.neoforge.LevelExtractorMixin from mod sodium]".to_string(),
        ];
        let diag = analyze_logs(&lines, Some(1), &AccountKind::Offline);
        assert!(diag.crashed);
        let finding = diag
            .findings
            .iter()
            .find(|f| f.group == LogDiagnosticGroup::MixinOrModuleConflict)
            .expect("Expected MixinOrModuleConflict finding for MOD-02 LevelExtractorMixin crash");
        assert_eq!(finding.severity, LogSeverity::FatalCrash);
        assert_eq!(finding.error_code.as_deref(), Some("MixinInvalidInjection"));
        assert!(finding.title_vi.contains("ABI"));
        assert!(finding.explanation_vi.contains("không phải lỗi Java"));
    }

    #[test]
    fn test_log02_native_exit_0xc0000005_prioritized_over_offline_401_and_exit0_stays_nonfatal() {
        // Real lines from evidence/desktop-qa-20261130/26.3-NeoForge-CLEAN-native-FAIL.log
        let lines = vec![
            "[30Nov2026 10:27:17.439] [Render thread/INFO] [com.mojang.blaze3d.platform.Window/]: Created window using SDL video driver: windows".to_string(),
            "[30Nov2026 10:27:18.225] [Download-2/ERROR] [net.minecraft.client.Minecraft/]: Failed to fetch user properties".to_string(),
            "com.mojang.authlib.exceptions.InvalidCredentialsException: Status: 401".to_string(),
            "[30Nov2026 10:27:18.693] [Download-2/INFO] [com.mojang.realmsclient.client.RealmsClient/]: Could not authorize you against Realms server: java.lang.RuntimeException: Failed to parse into SignedJWT: 0".to_string(),
            "[30Nov2026 10:27:18.694] [Download-2/ERROR] [com.mojang.realmsclient.client.RealmsClient/]: Failed to fetch Realms feature flags".to_string(),
            "[30Nov2026 10:27:18.733] [Worker-Main-6/INFO] [net.minecraft.client.gui.font.providers.UnihexProvider/]: Found unifont_jp_patch-17.0.01.hex, loading".to_string(),
        ];

        // 1. Native crash exit -1073741819 (0xC0000005) without hs_err MUST prioritize DriverNativeOrDll first
        let diag = analyze_logs(&lines, Some(-1073741819), &AccountKind::Offline);
        assert!(diag.crashed);
        assert!(!diag.findings.is_empty());
        assert_eq!(diag.findings[0].group, LogDiagnosticGroup::DriverNativeOrDll);
        assert_eq!(diag.findings[0].severity, LogSeverity::FatalCrash);
        assert_eq!(diag.findings[0].error_code.as_deref(), Some("0xC0000005"));
        assert!(diag.findings[0].title_vi.contains("nguyên nhân chưa xác định"));
        assert!(diag.findings[0].explanation_vi.contains("CHƯA XÁC ĐỊNH") && diag.findings[0].explanation_vi.contains("hs_err"));
        assert!(diag.headline_vi.contains("0xC0000005"), "Top headline must cite 0xC0000005, got: {}", diag.headline_vi);
        assert!(!diag.headline_vi.contains("401") && !diag.headline_vi.contains("Realms"), "Top headline must NOT cite Offline 401/Realms on native crash: {}", diag.headline_vi);

        // Offline 401/Realms must remain non-fatal in findings
        let auth_finding = diag.findings.iter().find(|f| f.group == LogDiagnosticGroup::AuthOrRealms).unwrap();
        assert_ne!(auth_finding.severity, LogSeverity::FatalCrash);

        // Exported support report summary must put 0xC0000005 before 401
        let inst = InstanceConfig::new("QA 26.3 NeoForge", "26.3", crate::config::ModLoader::NeoForge);
        let report = build_support_report(&inst, "26.3.0.118", "Java 25", Some(-1073741819), &AccountKind::Offline, &[], &lines);
        let pos_native = report.find("0xC0000005").expect("Report must include 0xC0000005");
        let pos_401 = report.find("Thông báo xác thực 401").expect("Report must include non-fatal 401 note");
        assert!(pos_native < pos_401, "Native 0xC0000005 must appear above non-fatal 401 in report");

        // Also recognize unsigned / hex native crash lines (e.g., 3221225477 or 0xC0000409)
        let diag_409 = analyze_logs(&lines, Some(-1073740791i32), &AccountKind::Offline);
        assert_eq!(diag_409.findings[0].error_code.as_deref(), Some("0xC0000409"));
        let mut lines_unsigned = lines.clone();
        lines_unsigned.push("Process exited with code 3221225477 (0xc0000005)".to_string());
        let diag_unsigned = analyze_logs(&lines_unsigned, None, &AccountKind::Offline);
        assert!(diag_unsigned.crashed);
        assert_eq!(diag_unsigned.findings[0].error_code.as_deref(), Some("0xC0000005"));

        // 2. Exit 0 + Offline 401 must stay non-fatal (not crashed)
        let diag_ok = analyze_logs(&lines, Some(0), &AccountKind::Offline);
        assert!(!diag_ok.crashed, "Offline 401 with exit 0 must NOT mark crashed");
        assert!(!diag_ok.findings.iter().any(|f| f.severity == LogSeverity::FatalCrash));
        assert!(diag_ok.findings.iter().any(|f| f.group == LogDiagnosticGroup::AuthOrRealms));
    }

    #[test]
    fn test_neoforge_401_mixin_metadata_line_does_not_trigger_false_mixin_or_unrecognized() {
        let lines = vec![
            "[11:23:32] [fml-loadingscreen/WARN] [ne.ne.fm.ea.re.el.MojangLogoElement/]: Failed to find Mojang logo at any of the expected classpath locations.".to_string(),
            "[11:23:39] [Download-2/ERROR] [minecraft/Minecraft]: Failed to fetch user properties".to_string(),
            "com.mojang.authlib.exceptions.InvalidCredentialsException: Status: 401".to_string(),
            "\tat TRANSFORMER/minecraft@26.3/net.minecraft.client.Minecraft.lambda$new$1(Minecraft.java:420) [minecraft-client-patched-26.3.0.118.jar:?] {neoforge:access_transformer,neoforge:mixin[APP:sodium-extra.mixins.json:fog.AccessorMinecraft from mod sodium_extra,APP:immediatelyfast-common.mixins.json:resource_pack_conflict_handling.MixinMinecraft from mod immediatelyfast]}".to_string(),
            "Caused by: com.mojang.authlib.exceptions.MinecraftClientHttpException: Status: 401".to_string(),
            "\t... 5 more".to_string(),
            "[11:23:40] [Download-1/INFO] [mojang/RealmsClient]: Could not authorize you against Realms server: java.lang.RuntimeException: Failed to parse into SignedJWT: 0".to_string(),
            "[11:23:40] [Download-1/ERROR] [mojang/RealmsClient]: Failed to fetch Realms feature flags".to_string(),
            "com.mojang.realmsclient.exception.RealmsServiceException: Realms authentication error with message 'java.lang.RuntimeException: Failed to parse into SignedJWT: 0'".to_string(),
        ];

        let diag = analyze_logs(&lines, Some(-1073741819), &AccountKind::Offline);
        assert!(diag.crashed);
        assert_eq!(diag.findings[0].group, LogDiagnosticGroup::DriverNativeOrDll);
        assert!(
            !diag.findings.iter().any(|f| f.group == LogDiagnosticGroup::MixinOrModuleConflict),
            "NeoForge stacktrace mixin metadata must NOT trigger false MixinError: {:?}",
            diag.findings
        );
        assert!(
            !diag.findings.iter().any(|f| f.group == LogDiagnosticGroup::Unrecognized),
            "Offline 401/Realms stacktrace lines & MojangLogo warning must NOT spawn Unrecognized cards: {:?}",
            diag.findings
        );
        assert_eq!(
            diag.findings.iter().filter(|f| f.group == LogDiagnosticGroup::AuthOrRealms).count(),
            1
        );

        // Real Mixin failure line MUST still be flagged properly
        let real_mixin = vec!["MixinApplyError: Mixin config bad.mixins.json conflict failed during apply".to_string()];
        let diag_real = analyze_logs(&real_mixin, Some(1), &AccountKind::Offline);
        assert!(diag_real.findings.iter().any(|f| f.group == LogDiagnosticGroup::MixinOrModuleConflict));
    }
}
