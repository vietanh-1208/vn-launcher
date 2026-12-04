pub mod accounts;
pub mod content;
pub mod dialogs;
pub mod i18n;
pub mod icons;

pub use i18n::{encode_key, encode_msg, resolve_msg, t, tf, tr_fmt, I18nKey, LocalizedText};
pub mod motion;
pub mod optimizer_ui;
pub mod settings_logs;
pub mod store;
pub mod worlds_servers;

use crate::auth::Account;
use crate::config::{ThemeMode, UiLanguage};
use eframe::egui::{
    self, Align2, Color32, FontData, FontDefinitions, FontFamily, FontId, IconData, Pos2,
    RichText, Rounding, Stroke, Vec2,
};
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

static IS_EN_LANG: AtomicBool = AtomicBool::new(false);

#[cfg(test)]
thread_local! {
    static TEST_EN_LANG: Cell<Option<bool>> = const { Cell::new(None) };
}

pub fn set_ui_language(lang: UiLanguage) {
    let is_en = lang == UiLanguage::En;
    #[cfg(test)]
    TEST_EN_LANG.with(|c| c.set(Some(is_en)));
    #[cfg(not(test))]
    IS_EN_LANG.store(is_en, Ordering::Relaxed);
}

pub fn is_english() -> bool {
    #[cfg(test)]
    if let Some(v) = TEST_EN_LANG.with(|c| c.get()) {
        return v;
    }
    IS_EN_LANG.load(Ordering::Relaxed)
}

pub fn tr<'a>(vi: &'a str, en: &'a str) -> &'a str {
    if is_english() {
        en
    } else {
        vi
    }
}

#[derive(Clone, Copy)]
pub struct Palette {
    pub is_dark: bool,
    pub green: Color32,
    pub green_disabled: Color32,
    pub green_dark: Color32,
    pub green_deep: Color32,
    pub green_bright: Color32,
    pub green_soft: Color32,
    pub green_mist: Color32,
    pub logo_bg: Color32,
    pub bg: Color32,
    pub surface: Color32,
    pub hero_bg: Color32,
    pub tile_bg: Color32,
    pub tile_hover: Color32,
    pub on_accent: Color32,
    pub border: Color32,
    pub text: Color32,
    pub muted: Color32,
    pub red: Color32,
    pub red_fill: Color32,
    pub red_soft: Color32,
    pub amber_soft: Color32,
    pub amber_border: Color32,
    pub amber_text: Color32,
    pub error_soft: Color32,
    pub error_border: Color32,
    pub error_text: Color32,
    pub shadow_alpha: u8,
}

pub const LIGHT_PALETTE: Palette = Palette {
    is_dark: false,
    green: Color32::from_rgb(22, 163, 74),
    green_disabled: Color32::from_rgb(134, 179, 151),
    green_dark: Color32::from_rgb(21, 128, 61),
    green_deep: Color32::from_rgb(20, 83, 45),
    green_bright: Color32::from_rgb(34, 197, 94),
    green_soft: Color32::from_rgb(220, 252, 231),
    green_mist: Color32::from_rgb(240, 253, 244),
    logo_bg: Color32::from_rgb(20, 83, 45),
    bg: Color32::from_rgb(243, 248, 245),
    surface: Color32::WHITE,
    hero_bg: Color32::from_rgb(235, 247, 239),
    tile_bg: Color32::from_rgb(248, 252, 249),
    tile_hover: Color32::from_rgb(226, 246, 234),
    on_accent: Color32::WHITE,
    border: Color32::from_rgb(206, 228, 214),
    text: Color32::from_rgb(15, 36, 26),
    muted: Color32::from_rgb(86, 108, 96),
    red: Color32::from_rgb(220, 38, 38),
    red_fill: Color32::from_rgb(220, 38, 38),
    red_soft: Color32::from_rgb(254, 226, 226),
    amber_soft: Color32::from_rgb(254, 243, 199),
    amber_border: Color32::from_rgb(230, 165, 30),
    amber_text: Color32::from_rgb(146, 64, 14),
    error_soft: Color32::from_rgb(255, 243, 240),
    error_border: Color32::from_rgb(217, 83, 79),
    error_text: Color32::from_rgb(170, 45, 45),
    shadow_alpha: 10,
};

pub const DARK_PALETTE: Palette = Palette {
    is_dark: true,
    green: Color32::from_rgb(24, 165, 75),
    green_disabled: Color32::from_rgb(46, 74, 58),
    green_dark: Color32::from_rgb(74, 222, 128),
    green_deep: Color32::from_rgb(167, 243, 208),
    green_bright: Color32::from_rgb(50, 234, 92),
    green_soft: Color32::from_rgb(20, 51, 34),
    green_mist: Color32::from_rgb(21, 34, 29),
    logo_bg: Color32::from_rgb(20, 83, 45),
    bg: Color32::from_rgb(14, 17, 23),
    surface: Color32::from_rgb(20, 25, 34),
    hero_bg: Color32::from_rgb(16, 20, 27),
    tile_bg: Color32::from_rgb(23, 29, 40),
    tile_hover: Color32::from_rgb(30, 39, 54),
    on_accent: Color32::WHITE,
    border: Color32::from_rgb(38, 49, 66),
    text: Color32::from_rgb(241, 245, 249),
    muted: Color32::from_rgb(148, 163, 184),
    red: Color32::from_rgb(248, 113, 113),
    red_fill: Color32::from_rgb(185, 28, 28),
    red_soft: Color32::from_rgb(69, 24, 24),
    amber_soft: Color32::from_rgb(62, 40, 14),
    amber_border: Color32::from_rgb(217, 155, 38),
    amber_text: Color32::from_rgb(252, 211, 77),
    error_soft: Color32::from_rgb(56, 22, 22),
    error_border: Color32::from_rgb(220, 80, 80),
    error_text: Color32::from_rgb(254, 180, 180),
    shadow_alpha: 90,
};

thread_local! {
    static ACTIVE_DARK: Cell<bool> = const { Cell::new(false) };
}

pub fn pal() -> &'static Palette {
    let dark = ACTIVE_DARK.with(|c| c.get());
    if dark {
        &DARK_PALETTE
    } else {
        &LIGHT_PALETTE
    }
}

fn probe_os_dark_theme() -> bool {
    #[cfg(target_os = "windows")]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        if let Ok(out) = std::process::Command::new("reg")
            .args([
                "query",
                r"HKCU\Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
                "/v",
                "AppsUseLightTheme",
            ])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let text = String::from_utf8_lossy(&out.stdout).to_lowercase();
            if text.contains("appsuselighttheme") {
                return text.contains("0x0");
            }
        }
    }
    false
}

pub fn resolve_is_dark(ctx: &egui::Context, mode: ThemeMode) -> bool {
    static OS_DARK_FALLBACK: OnceLock<bool> = OnceLock::new();
    match mode {
        ThemeMode::Light => false,
        ThemeMode::Dark => true,
        ThemeMode::System => ctx
            .input(|i| i.raw.system_theme.map(|t| matches!(t, egui::Theme::Dark)))
            .unwrap_or_else(|| *OS_DARK_FALLBACK.get_or_init(probe_os_dark_theme)),
    }
}

pub fn card<R>(ui: &mut egui::Ui, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let p = pal();
    egui::Frame::none()
        .fill(p.surface)
        .rounding(Rounding::same(14.0))
        .inner_margin(egui::Margin::same(18.0))
        .stroke(Stroke::new(1.0_f32, p.border))
        .shadow(egui::epaint::Shadow {
            offset: Vec2::new(0.0, 2.0),
            blur: 8.0,
            spread: 0.0,
            color: Color32::from_black_alpha(p.shadow_alpha),
        })
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            add(ui)
        })
        .inner
}

pub fn title(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(17.0).strong().color(pal().text));
}

pub fn hint(ui: &mut egui::Ui, text: &str) {
    ui.label(RichText::new(text).size(12.5).color(pal().muted));
}

pub fn btn_primary(text: &str) -> egui::Button<'static> {
    let p = pal();
    egui::Button::new(RichText::new(text.to_string()).strong().color(p.on_accent))
        .fill(p.green)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(8.0))
        .min_size(Vec2::new(0.0, 32.0))
}

pub fn btn_soft(text: &str) -> egui::Button<'static> {
    let p = pal();
    egui::Button::new(RichText::new(text.to_string()).color(p.green_dark))
        .fill(p.green_soft)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(8.0))
        .min_size(Vec2::new(0.0, 30.0))
}

pub fn btn_danger(text: &str) -> egui::Button<'static> {
    let p = pal();
    egui::Button::new(RichText::new(text.to_string()).color(p.red))
        .fill(p.red_soft)
        .stroke(Stroke::NONE)
        .rounding(Rounding::same(8.0))
        .min_size(Vec2::new(0.0, 30.0))
}

pub fn notice(ui: &mut egui::Ui, text: &str) {
    let p = pal();
    egui::Frame::none()
        .fill(p.amber_soft)
        .rounding(Rounding::same(8.0))
        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
        .show(ui, |ui| {
            ui.set_width(ui.available_width());
            ui.label(RichText::new(text).size(12.5).color(p.amber_text));
        });
}

pub fn pill(ui: &mut egui::Ui, text: &str) {
    let p = pal();
    egui::Frame::none()
        .fill(p.green_soft)
        .rounding(Rounding::same(20.0))
        .inner_margin(egui::Margin::symmetric(10.0, 3.0))
        .show(ui, |ui| {
            ui.label(RichText::new(text).size(12.0).color(p.green_dark));
        });
}

/// Adaptive rounded badge that stays compact for short text and wraps cleanly within `max_width`
/// for long instance names without clipping.
pub fn pill_adaptive(ui: &mut egui::Ui, text: &str, max_width: f32) -> egui::Response {
    let p = pal();
    egui::Frame::none()
        .fill(p.green_soft)
        .rounding(Rounding::same(14.0))
        .inner_margin(egui::Margin::symmetric(10.0, 4.0))
        .show(ui, |ui| {
            ui.set_max_width(max_width.max(120.0));
            ui.add(egui::Label::new(RichText::new(text).size(12.0).color(p.green_dark)).wrap());
        })
        .response
}

pub fn draw_logo(ui: &mut egui::Ui, size: f32) {
    let p_col = pal();
    let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
    let p = ui.painter();
    p.rect_filled(rect, Rounding::same(size * 0.26), p_col.logo_bg);
    p.rect_stroke(
        rect.shrink(2.5),
        Rounding::same(size * 0.22),
        Stroke::new(1.0_f32, Color32::from_white_alpha(70)),
    );
    let r = size * 0.05;
    p.circle_filled(
        Pos2::new(rect.right() - size * 0.17, rect.top() + size * 0.17),
        r,
        p_col.green_bright,
    );
    p.circle_filled(
        Pos2::new(rect.left() + size * 0.17, rect.bottom() - size * 0.17),
        r,
        p_col.on_accent,
    );
    let c = rect.center();
    let f = FontId::proportional(size * 0.46);
    p.text(Pos2::new(c.x - size * 0.14, c.y), Align2::CENTER_CENTER, "V", f.clone(), p_col.on_accent);
    p.text(Pos2::new(c.x + size * 0.15, c.y), Align2::CENTER_CENTER, "N", f, p_col.green_bright);
}

pub fn open_path_in_file_manager(path: &std::path::Path) {
    let _ = fs::create_dir_all(path);
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("explorer").arg(path).spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(path).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(path).spawn();
}

pub fn open_url_in_browser(url: &str) {
    #[cfg(target_os = "windows")]
    let _ = std::process::Command::new("rundll32")
        .args(["url.dll,FileProtocolHandler", url])
        .spawn();
    #[cfg(target_os = "macos")]
    let _ = std::process::Command::new("open").arg(url).spawn();
    #[cfg(target_os = "linux")]
    let _ = std::process::Command::new("xdg-open").arg(url).spawn();
}

pub fn setup_fonts(ctx: &egui::Context) {
    let mut fonts = FontDefinitions::default();
    let font_candidates: &[&str] = if cfg!(target_os = "windows") {
        &[
            "C:\\Windows\\Fonts\\segoeui.ttf",
            "C:\\Windows\\Fonts\\tahoma.ttf",
            "C:\\Windows\\Fonts\\arial.ttf",
        ]
    } else if cfg!(target_os = "macos") {
        &[
            "/System/Library/Fonts/SFNS.ttf",
            "/System/Library/Fonts/Supplemental/Arial.ttf",
            "/Library/Fonts/Arial.ttf",
        ]
    } else {
        &[
            "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        ]
    };
    for path in font_candidates {
        if let Ok(bytes) = fs::read(path) {
            fonts.font_data.insert("vn".into(), FontData::from_owned(bytes));
            if let Some(f) = fonts.families.get_mut(&FontFamily::Proportional) {
                f.insert(0, "vn".into());
            }
            if let Some(f) = fonts.families.get_mut(&FontFamily::Monospace) {
                f.push("vn".into());
            }
            break;
        }
    }
    #[cfg(windows)]
    {
        for (key, path) in [
            ("vn_emoji", "C:\\Windows\\Fonts\\seguiemj.ttf"),
            ("vn_sym", "C:\\Windows\\Fonts\\seguisym.ttf"),
        ] {
            if let Ok(bytes) = fs::read(path) {
                fonts.font_data.insert(key.into(), FontData::from_owned(bytes));
                for fam in [FontFamily::Proportional, FontFamily::Monospace] {
                    if let Some(f) = fonts.families.get_mut(&fam) {
                        let pos = f.iter().position(|n| n == "vn").map(|i| i + 1).unwrap_or(0);
                        f.insert(pos, key.into());
                    }
                }
            }
        }
        if let Ok(bytes) = fs::read("C:\\Windows\\Fonts\\segoeuib.ttf") {
            fonts.font_data.insert("vn_bold".into(), FontData::from_owned(bytes));
        }
    }
    ctx.set_fonts(fonts);
}

pub fn apply_theme(ctx: &egui::Context, mode: ThemeMode) {
    let dark = resolve_is_dark(ctx, mode);
    ACTIVE_DARK.with(|c| c.set(dark));
    let p = pal();
    let need_style = ctx.style().visuals.dark_mode != dark || ctx.style().visuals.panel_fill != p.bg;
    if !need_style {
        return;
    }

    let mut style = (*ctx.style()).clone();
    style.spacing.item_spacing = Vec2::new(10.0, 8.0);
    style.spacing.button_padding = Vec2::new(14.0, 6.0);
    style.spacing.interact_size.y = 28.0;
    style.spacing.slider_width = 260.0;

    let mut v = if dark { egui::Visuals::dark() } else { egui::Visuals::light() };
    v.panel_fill = p.bg;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0_f32, p.border);
    v.extreme_bg_color = if dark { Color32::from_rgb(12, 15, 21) } else { p.surface };
    v.faint_bg_color = p.green_mist;
    v.override_text_color = None;
    v.hyperlink_color = p.green_dark;

    v.widgets.noninteractive.bg_fill = p.surface;
    v.widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, p.border);
    v.widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, p.text);

    v.widgets.inactive.bg_fill = p.green_mist;
    v.widgets.inactive.weak_bg_fill = p.green_mist;
    v.widgets.inactive.bg_stroke = Stroke::new(1.0_f32, p.border);
    v.widgets.inactive.fg_stroke = Stroke::new(1.0_f32, p.text);
    v.widgets.inactive.rounding = Rounding::same(8.0);

    v.widgets.hovered.bg_fill = p.green_soft;
    v.widgets.hovered.weak_bg_fill = p.green_soft;
    v.widgets.hovered.bg_stroke = Stroke::new(1.0_f32, p.green);
    v.widgets.hovered.fg_stroke = Stroke::new(1.5_f32, p.green_deep);
    v.widgets.hovered.rounding = Rounding::same(8.0);

    v.widgets.active.bg_fill = p.green_soft;
    v.widgets.active.weak_bg_fill = p.green_soft;
    v.widgets.active.bg_stroke = Stroke::new(1.5_f32, p.green_dark);
    v.widgets.active.fg_stroke = Stroke::new(1.5_f32, p.green_deep);
    v.widgets.active.rounding = Rounding::same(8.0);

    v.widgets.open.bg_fill = p.green_soft;
    v.widgets.open.weak_bg_fill = p.green_soft;
    v.widgets.open.fg_stroke = Stroke::new(1.0_f32, p.text);

    v.selection.bg_fill = p.green;
    v.selection.stroke = Stroke::new(1.0_f32, p.on_accent);
    v.popup_shadow.color = Color32::from_black_alpha(if p.is_dark { 110 } else { 25 });
    v.window_shadow.color = Color32::from_black_alpha(if p.is_dark { 140 } else { 35 });
    style.visuals = v;
    ctx.set_style(style);
}

#[allow(dead_code)]
pub fn setup_theme(ctx: &egui::Context) {
    apply_theme(ctx, ThemeMode::Light);
}

/// High-contrast 64x64 "VN" Emerald-Block icon for the window & taskbar
pub fn make_icon() -> IconData {
    let (w, h) = (64u32, 64u32);
    let mut rgba = vec![0u8; (w * h * 4) as usize];
    let mut blend = |x: i32, y: i32, c: [u8; 4], alpha: f32| {
        if x >= 0 && y >= 0 && (x as u32) < w && (y as u32) < h && alpha > 0.0 {
            let a = (alpha.clamp(0.0, 1.0) * (c[3] as f32 / 255.0)).clamp(0.0, 1.0);
            let i = ((y as u32 * w + x as u32) * 4) as usize;
            let dst_a = rgba[i + 3] as f32 / 255.0;
            let out_a = a + dst_a * (1.0 - a);
            if out_a > 0.0 {
                for ch in 0..3 {
                    let src_c = c[ch] as f32 / 255.0;
                    let dst_c = rgba[i + ch] as f32 / 255.0;
                    let out_c = (src_c * a + dst_c * dst_a * (1.0 - a)) / out_a;
                    rgba[i + ch] = (out_c * 255.0).round() as u8;
                }
                rgba[i + 3] = (out_a * 255.0).round() as u8;
            }
        }
    };
    let r = 15.0_f32;
    for y in 0..h as i32 {
        for x in 0..w as i32 {
            let fx = x as f32 + 0.5;
            let fy = y as f32 + 0.5;
            let cx = fx.clamp(r, w as f32 - r);
            let cy = fy.clamp(r, h as f32 - r);
            let d = ((fx - cx).powi(2) + (fy - cy).powi(2)).sqrt();
            if d <= r + 0.8 {
                let cov = (r + 0.5 - d).clamp(0.0, 1.0);
                let t = fy / h as f32;
                let bg = [
                    (18.0 + 10.0 * (1.0 - t)) as u8,
                    (95.0 + 68.0 * (1.0 - t)) as u8,
                    (48.0 + 34.0 * (1.0 - t)) as u8,
                    255,
                ];
                blend(x, y, bg, cov);
                let grass_h = 12.0 + ((x / 4) % 3) as f32 * 2.5;
                if fy < grass_h && d <= r - 2.0 {
                    blend(x, y, [74, 222, 128, 95], cov);
                }
                let edge = (r - d).min(fx).min(fy).min(w as f32 - fx).min(h as f32 - fy);
                if edge < 3.2 {
                    let rim = if fy < 24.0 { [134, 239, 172, 255] } else { [34, 197, 94, 255] };
                    blend(x, y, rim, cov * (1.0 - (edge / 3.2).clamp(0.0, 1.0) * 0.4));
                }
            }
        }
    }
    let mut stroke = |x0: f32, y0: f32, x1: f32, y1: f32, t: f32, c: [u8; 4]| {
        let min_x = (x0.min(x1) - t).floor() as i32;
        let max_x = (x0.max(x1) + t).ceil() as i32;
        let min_y = (y0.min(y1) - t).floor() as i32;
        let max_y = (y0.max(y1) + t).ceil() as i32;
        let dx = x1 - x0;
        let dy = y1 - y0;
        let len2 = (dx * dx + dy * dy).max(0.001);
        let rad = t * 0.5;
        for py in min_y..=max_y {
            for px in min_x..=max_x {
                let fx = px as f32 + 0.5;
                let fy = py as f32 + 0.5;
                let proj = (((fx - x0) * dx + (fy - y0) * dy) / len2).clamp(0.0, 1.0);
                let nx = x0 + proj * dx;
                let ny = y0 + proj * dy;
                let dist = ((fx - nx).powi(2) + (fy - ny).powi(2)).sqrt();
                if dist <= rad + 0.8 {
                    blend(px, py, c, (rad + 0.5 - dist).clamp(0.0, 1.0));
                }
            }
        }
    };
    let shadow = [10, 42, 22, 190];
    let white = [255, 255, 255, 255];
    let mint = [110, 245, 158, 255];
    for (ax, ay, bx, by) in [
        (11.0, 19.0, 19.5, 47.0),
        (19.5, 47.0, 28.0, 19.0),
        (35.0, 47.0, 35.0, 19.0),
        (35.0, 19.0, 51.0, 47.0),
        (51.0, 47.0, 51.0, 19.0),
    ] {
        stroke(ax + 1.5, ay + 2.0, bx + 1.5, by + 2.0, 6.2, shadow);
    }
    stroke(11.0, 19.0, 19.5, 47.0, 6.0, white);
    stroke(19.5, 47.0, 28.0, 19.0, 6.0, white);
    stroke(35.0, 47.0, 35.0, 19.0, 6.0, mint);
    stroke(35.0, 19.0, 51.0, 47.0, 5.8, white);
    stroke(51.0, 47.0, 51.0, 19.0, 6.0, mint);
    IconData { rgba, width: w, height: h }
}

fn default_avatar_pixels() -> [u8; 8 * 8 * 4] {
    let mut pixels = [0u8; 8 * 8 * 4];
    for y in 0..8usize {
        for x in 0..8usize {
            let idx = (y * 8 + x) * 4;
            let col = if y < 2 {
                [21, 128, 61, 255]
            } else if (y == 4) && (x == 1 || x == 2 || x == 5 || x == 6) {
                if x == 2 || x == 5 {
                    [22, 163, 74, 255]
                } else {
                    [255, 255, 255, 255]
                }
            } else if y == 6 && (2..=5).contains(&x) {
                [160, 102, 74, 255]
            } else {
                [235, 190, 155, 255]
            };
            pixels[idx..idx + 4].copy_from_slice(&col);
        }
    }
    pixels
}

fn decode_skin_avatar_pixels(skin_path: &str) -> Option<[u8; 8 * 8 * 4]> {
    let rgba = image::open(skin_path).ok()?.to_rgba8();
    let (w, h) = rgba.dimensions();
    if w == 0 || h == 0 || w > 2048 || h > 2048 {
        return None;
    }
    let mut pixels = [0u8; 8 * 8 * 4];
    for y in 0..8u32 {
        for x in 0..8u32 {
            let base = if 8 + x < w && 8 + y < h {
                rgba.get_pixel(8 + x, 8 + y).0
            } else {
                [180, 140, 110, 255]
            };
            let hat = if 40 + x < w && 8 + y < h {
                rgba.get_pixel(40 + x, 8 + y).0
            } else {
                [0, 0, 0, 0]
            };
            let a = hat[3] as f32 / 255.0;
            let idx = ((y * 8 + x) * 4) as usize;
            for c in 0..3 {
                pixels[idx + c] =
                    ((hat[c] as f32 * a) + (base[c] as f32 * (1.0 - a))).round() as u8;
            }
            pixels[idx + 3] = 255;
        }
    }
    Some(pixels)
}

#[derive(Default)]
struct AvatarDecodeHub {
    in_flight: HashSet<String>,
    completed: HashMap<String, Option<[u8; 8 * 8 * 4]>>,
}

static AVATAR_DECODE_HUB: OnceLock<Mutex<AvatarDecodeHub>> = OnceLock::new();

pub fn ensure_avatar_texture(
    cache: &mut std::collections::HashMap<String, egui::TextureHandle>,
    ctx: &egui::Context,
    acc: &Account,
) -> egui::TextureId {
    let hub = AVATAR_DECODE_HUB.get_or_init(|| Mutex::new(AvatarDecodeHub::default()));

    // Drain any completed background decodes into GPU texture cache on UI thread
    if let Ok(mut g) = hub.lock() {
        if let Some(decoded_opt) = g.completed.remove(&acc.id) {
            let pixels = decoded_opt.unwrap_or_else(default_avatar_pixels);
            let img = egui::ColorImage::from_rgba_unmultiplied([8, 8], &pixels);
            let handle =
                ctx.load_texture(format!("avatar_{}", acc.id), img, egui::TextureOptions::NEAREST);
            let id = handle.id();
            cache.insert(acc.id.clone(), handle);
            return id;
        }
    }

    if let Some(tex) = cache.get(&acc.id) {
        return tex.id();
    }

    let skin_path = acc.offline_skin.trim().to_string();
    if !skin_path.is_empty() {
        let should_spawn = if let Ok(mut g) = hub.lock() {
            g.in_flight.insert(acc.id.clone())
        } else {
            false
        };
        if should_spawn {
            let acc_id = acc.id.clone();
            let ctx_c = ctx.clone();
            std::thread::spawn(move || {
                let decoded = decode_skin_avatar_pixels(&skin_path);
                let hub = AVATAR_DECODE_HUB.get_or_init(|| Mutex::new(AvatarDecodeHub::default()));
                if let Ok(mut g) = hub.lock() {
                    g.in_flight.remove(&acc_id);
                    g.completed.insert(acc_id, decoded);
                }
                ctx_c.request_repaint();
            });
        }
        let fallback_key = format!("__fallback_{}", acc.id);
        if let Some(tex) = cache.get(&fallback_key) {
            return tex.id();
        }
        let pixels = default_avatar_pixels();
        let img = egui::ColorImage::from_rgba_unmultiplied([8, 8], &pixels);
        let handle = ctx.load_texture(
            format!("avatar_fb_{}", acc.id),
            img,
            egui::TextureOptions::NEAREST,
        );
        let id = handle.id();
        cache.insert(fallback_key, handle);
        return id;
    }

    let pixels = default_avatar_pixels();
    let img = egui::ColorImage::from_rgba_unmultiplied([8, 8], &pixels);
    let handle = ctx.load_texture(format!("avatar_{}", acc.id), img, egui::TextureOptions::NEAREST);
    let id = handle.id();
    cache.insert(acc.id.clone(), handle);
    id
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_all_ui_symbols_have_real_glyphs() {
        let ctx = egui::Context::default();
        setup_fonts(&ctx);
        // Run one tiny frame so egui populates the font atlas & font impls
        let _ = ctx.run(egui::RawInput::default(), |c| {
            let fid = FontId::proportional(14.0);
            c.fonts(|f| {
                let unknown_uv = f
                    .layout_no_wrap("\u{FFFD}".into(), fid.clone(), Color32::WHITE)
                    .rows
                    .first()
                    .and_then(|r| r.glyphs.first())
                    .map(|g| g.uv_rect);
                let tofu_uv = f
                    .layout_no_wrap("\u{25A1}".into(), fid.clone(), Color32::WHITE)
                    .rows
                    .first()
                    .and_then(|r| r.glyphs.first())
                    .map(|g| g.uv_rect);
                let notdef_uv = f
                    .layout_no_wrap("\u{10FFFE}".into(), fid.clone(), Color32::WHITE)
                    .rows
                    .first()
                    .and_then(|r| r.glyphs.first())
                    .map(|g| g.uv_rect);
                let symbols = [
                    "✓", "✕", "⚠", "⚡", "⚙", "★", "↩", "⬇", "🔄", "📂", "📁", "📦",
                    "🎨", "📌", "🗑", "📋", "💾", "🔍", "🎉", "👁", "↻", "🧵", "☕", "🌐",
                    "🎮", "💬", "🌄", "⭐", "✨", "⚒", "≥", "📜", "🔒", "🔑", "🚀",
                    "←", "→", "↺", "📖", "📥", "⛔", "🖼", "●", "○",
                ];
                let mut missing = Vec::new();
                for sym in symbols {
                    let g = f.layout_no_wrap(sym.into(), fid.clone(), Color32::WHITE);
                    let glyph = g.rows.first().and_then(|r| r.glyphs.first());
                    let bad = match glyph {
                        None => true,
                        Some(gl) => {
                            let uv = Some(gl.uv_rect);
                            gl.uv_rect.size.x <= 0.0
                                || gl.uv_rect.size.y <= 0.0
                                || uv == unknown_uv
                                || uv == tofu_uv
                                || uv == notdef_uv
                        }
                    };
                    if bad {
                        missing.push(sym);
                    }
                }
                assert!(
                    missing.is_empty(),
                    "UI symbols still rendering as missing/tofu boxes: {:?}",
                    missing
                );
            });
        });
    }
}
