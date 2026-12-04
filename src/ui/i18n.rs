use super::is_english;

macro_rules! define_i18n_keys {
    ($( $variant:ident => ($vi:expr, $en:expr) ),* $(,)?) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum I18nKey {
            $( $variant, )*
        }

        pub const ALL_I18N_KEYS: &[I18nKey] = &[
            $( I18nKey::$variant, )*
        ];

        pub fn key_pair(key: I18nKey) -> (&'static str, &'static str) {
            match key {
                $( I18nKey::$variant => ($vi, $en), )*
            }
        }
    };
}

define_i18n_keys! {
    // Common buttons & actions
    BtnClose => ("Đóng", "Close"),
    BtnCancel => ("Huỷ", "Cancel"),
    BtnSave => ("Lưu", "Save"),
    BtnRefresh => ("🔄 Làm mới", "🔄 Refresh"),
    BtnRetry => ("🔄 Thử lại", "🔄 Retry"),
    BtnDelete => ("Xoá", "Delete"),
    BtnContinue => ("Tiếp tục", "Continue"),
    BtnStop => ("Dừng", "Stop"),
    BtnDefault => ("↺ Mặc định", "↺ Default"),
    BtnRevertPrev => ("↩ Quay lại trước", "↩ Revert previous"),
    BtnChoose => ("Chọn...", "Browse..."),

    // Optimizer & Hardware Performance Card
    OptPerfTitle => ("Hiệu năng & Tối ưu phần cứng", "Performance & Hardware Optimization"),
    OptProfileBadge => ("Hồ sơ: {profile}", "Profile: {profile}"),
    OptGpuDedicated => ("Card rời", "Dedicated GPU"),
    OptGpuOnboard => ("Card onboard", "Integrated GPU"),
    OptCpuThreads => ("{threads} luồng", "{threads} threads"),
    OptHwSummary => (
        "Phần cứng: {cpu} · RAM {total_gb} GB · GPU: {gpu} · Khuyên dùng: {rec_gb} GB RAM",
        "Hardware: {cpu} · RAM {total_gb} GB · GPU: {gpu} · Recommended: {rec_gb} GB RAM"
    ),
    OptHwScanning => (
        "Đang quét CPU/GPU... Máy có {total_gb} GB RAM. Mức khuyên dùng: {rec_gb} GB.",
        "Scanning CPU/GPU... System has {total_gb} GB RAM. Recommended: {rec_gb} GB."
    ),
    OptModeLabel => ("Chế độ tối ưu:", "Optimization profile:"),
    OptRamForGame => (
        "RAM cho game: {cur_gb} GB (tối đa {max_gb} GB)",
        "Game RAM: {cur_gb} GB (max {max_gb} GB)"
    ),
    OptUseRecommended => ("Dùng mức khuyên dùng", "Use recommended"),
    OptTooMuchRamWarn => (
        "Cấp quá nhiều RAM khiến Windows thiếu bộ nhớ và game dễ giật (GC spike). Hãy dùng mức khuyên dùng.",
        "Allocating too much RAM leaves Windows starved and can cause GC stutter spikes. Use the recommended amount."
    ),
    OptBobbyDhConflict => (
        "⚠ Phát hiện cả Bobby và Distant Horizons cùng lúc! Nên chỉ giữ 1 mod mở rộng tầm nhìn để tránh xung đột render và ngốn tài nguyên kép.",
        "⚠ Both Bobby and Distant Horizons detected! Keep only one distant-render mod to avoid rendering conflicts and double resource usage."
    ),
    OptLowProfileLodWarn => (
        "⚠ Máy yếu đang chạy hồ sơ Tiết kiệm: bật gói 1024 đoạn (Bobby / Distant Horizons) có thể gây tụt FPS hoặc tràn RAM.",
        "⚠ Low-end profile active: enabling 1024-chunk mods (Bobby / Distant Horizons) may reduce FPS or exhaust RAM."
    ),
    OptGameWindow => ("Cửa sổ game", "Game window"),
    OptFullscreen => ("Toàn màn hình", "Fullscreen"),
    OptAutoGfxBtn => ("⚡ Tự động tối ưu đồ hoạ", "⚡ Auto-optimize graphics"),
    OptAutoGfxHint => (
        "Áp dụng cấu hình theo hồ sơ phần cứng (chỉ thay đổi render/simulation distance & hiệu ứng khi bạn bấm nút; không ghi đè giảm tầm nhìn nếu đang bật Bobby / Distant Horizons). Lưu ý: lag mạng/TPS máy chủ khác với khựng FPS (1% low) phía client.",
        "Applies hardware-matched graphics settings (only changes render/simulation distance & effects when clicked; never lowers view distance if Bobby / Distant Horizons is active). Note: server TPS/network lag is separate from client 1% low FPS stutters."
    ),
    OptInstallPackPreview => ("⚡ Tự động cài mod tối ưu (Xem trước)", "⚡ Auto-install optimization mods (Preview)"),
    OptInstallPackEligibleHint => (
        "Đã có manifest xác minh cho phiên bản & loader này; sẽ cho xem trước Thêm/Thay thế/Gỡ trước khi ghi vào mods/.",
        "Verified manifest available for this MC & loader; previews Add/Replace/Remove before writing to mods/."
    ),
    OptInstallPackVanilla => ("Cài gói tăng FPS (Chọn Loader)", "Install FPS pack (Select Loader)"),
    OptInstallPackOutOfScope => ("Tự động cài mod tối ưu (Không hỗ trợ bản này)", "Auto-install optimization mods (Unsupported version)"),
    OptInstallPackModpack => ("Tự động cài mod tối ưu (Khóa cho Modpack)", "Auto-install optimization mods (Locked for Modpack)"),
    OptInstallPackUnsupported => ("Tự động cài mod tối ưu (Chưa hỗ trợ)", "Auto-install optimization mods (Unsupported)"),
    OptInstallPackUnverified => ("Tự động cài mod tối ưu (Chưa xác minh)", "Auto-install optimization mods (Unverified)"),
    OptUndoPackShort => ("↩ Hoàn tác bộ mod vừa cài", "↩ Undo last installed pack"),
    OptUndoPackFull => ("↩ Hoàn tác bộ mod tối ưu vừa cài", "↩ Undo last optimization pack"),
}

pub fn t(key: I18nKey) -> &'static str {
    let (vi, en) = key_pair(key);
    if is_english() {
        en
    } else {
        vi
    }
}

pub fn tr_fmt(vi_tpl: &str, en_tpl: &str, args: &[(&str, &str)]) -> String {
    let mut out = if is_english() { en_tpl } else { vi_tpl }.to_string();
    for (k, v) in args {
        let placeholder = format!("{{{}}}", k);
        out = out.replace(&placeholder, v);
    }
    out
}

pub fn tf(key: I18nKey, args: &[(&str, &str)]) -> String {
    let (vi, en) = key_pair(key);
    tr_fmt(vi, en, args)
}

const I18N_MSG_PREFIX: &str = "\x1eVNI18N\x1f";

#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
struct EncodedI18nPayload {
    vi: String,
    en: String,
    params: Vec<(String, String)>,
}

/// Structured localized text storing message templates/key + parameters, resolved at render time.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LocalizedText {
    pub vi: &'static str,
    pub en: &'static str,
    pub params: Vec<(String, String)>,
}

impl LocalizedText {
    pub fn new(vi: &'static str, en: &'static str, params: &[(&str, &str)]) -> Self {
        Self {
            vi,
            en,
            params: params
                .iter()
                .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
                .collect(),
        }
    }

    pub fn from_key(key: I18nKey, params: &[(&str, &str)]) -> Self {
        let (vi, en) = key_pair(key);
        Self::new(vi, en, params)
    }

    pub fn resolve(&self) -> String {
        let refs: Vec<(&str, &str)> = self
            .params
            .iter()
            .map(|(k, v)| (k.as_str(), v.as_str()))
            .collect();
        tr_fmt(self.vi, self.en, &refs)
    }
}

/// Encodes a message template pair + parameters into a `String` for `Arc<Mutex<String>>` status channels.
/// Resolved dynamically at render time via `resolve_msg()`.
pub fn encode_msg(vi: &str, en: &str, params: &[(&str, &str)]) -> String {
    let payload = EncodedI18nPayload {
        vi: vi.to_string(),
        en: en.to_string(),
        params: params
            .iter()
            .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
            .collect(),
    };
    match serde_json::to_string(&payload) {
        Ok(json) => format!("{}{}", I18N_MSG_PREFIX, json),
        Err(_) => tr_fmt(vi, en, params),
    }
}

pub fn encode_key(key: I18nKey, params: &[(&str, &str)]) -> String {
    let (vi, en) = key_pair(key);
    encode_msg(vi, en, params)
}

/// Resolves an encoded i18n status string according to the current UI language.
/// Unencoded strings (raw logs, external error messages, mod/file names, paths) are returned verbatim.
pub fn resolve_msg(stored: &str) -> String {
    if let Some(json) = stored.strip_prefix(I18N_MSG_PREFIX) {
        if let Ok(payload) = serde_json::from_str::<EncodedI18nPayload>(json) {
            let refs: Vec<(&str, &str)> = payload
                .params
                .iter()
                .map(|(k, v)| (k.as_str(), v.as_str()))
                .collect();
            return tr_fmt(&payload.vi, &payload.en, &refs);
        }
    }
    stored.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::BTreeSet;

    fn extract_placeholders(s: &str) -> BTreeSet<String> {
        let mut set = BTreeSet::new();
        let mut chars = s.char_indices().peekable();
        while let Some((_, ch)) = chars.next() {
            if ch == '{' {
                let mut name = String::new();
                for (_, c2) in chars.by_ref() {
                    if c2 == '}' {
                        if !name.is_empty() {
                            set.insert(name);
                        }
                        break;
                    }
                    name.push(c2);
                }
            }
        }
        set
    }

    #[test]
    fn test_all_i18n_keys_have_non_empty_vi_en_and_matching_placeholders() {
        for &k in ALL_I18N_KEYS {
            let (vi, en) = key_pair(k);
            assert!(!vi.trim().is_empty(), "Empty VI for {:?}", k);
            assert!(!en.trim().is_empty(), "Empty EN for {:?}", k);
            let p_vi = extract_placeholders(vi);
            let p_en = extract_placeholders(en);
            assert_eq!(
                p_vi, p_en,
                "Placeholder mismatch for {:?}: VI={:?} EN={:?}",
                k, p_vi, p_en
            );
        }
    }
}
