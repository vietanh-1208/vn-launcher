use super::*;
use crate::config::{max_ram_mb, total_ram_mb, InstanceConfig, ModLoader, OptimizationProfile};
use crate::optimize_pack::OptimizeEligibility;
use crate::optimizer::{
    recommended_ram_for_profile, resolve_profile, EffectiveProfile, HardwareInfo,
};
use eframe::egui::{self, RichText};

pub struct PerformanceActions {
    pub save: bool,
    pub optimize_gfx: bool,
    pub install_fps: bool,
    pub undo_optimize: bool,
}

pub fn render_performance_card(
    ui: &mut egui::Ui,
    inst: &mut InstanceConfig,
    hw: &HardwareInfo,
    busy: bool,
    has_sodium: bool,
    has_bobby: bool,
    has_dh: bool,
    eligibility: &OptimizeEligibility,
    can_undo: bool,
) -> PerformanceActions {
    let mut actions = PerformanceActions {
        save: false,
        optimize_gfx: false,
        install_fps: false,
        undo_optimize: false,
    };

    let total_ram = if hw.ram_mb > 0 { hw.ram_mb as u32 } else { total_ram_mb() as u32 };
    let max_ram = max_ram_mb();
    let eff = resolve_profile(inst.optimization_profile, hw);
    let rec_ram = recommended_ram_for_profile(eff, hw).min(max_ram);

    card(ui, |ui| {
        ui.horizontal_wrapped(|ui| {
            title(ui, "Hiệu năng & Tối ưu phần cứng");
            pill(ui, &format!("Hồ sơ: {}", eff.label()));
        });

        if hw.ram_mb > 0 {
            let gpu_tag = if hw.has_dedicated_gpu { "Card rời" } else { "Card onboard" };
            let cpu_disp = if hw.cpu_name.trim().is_empty() {
                format!("{} luồng", hw.cpu_threads)
            } else {
                format!("{} ({} luồng)", hw.cpu_name.trim(), hw.cpu_threads)
            };
            let gpu_disp = if hw.gpu_name.trim().is_empty() {
                gpu_tag.to_string()
            } else {
                format!("{} ({})", hw.gpu_name.trim(), gpu_tag)
            };
            hint(
                ui,
                &format!(
                    "Phần cứng: {} · RAM {:.1} GB · GPU: {} · Khuyên dùng: {:.1} GB RAM",
                    cpu_disp,
                    total_ram as f32 / 1024.0,
                    gpu_disp,
                    rec_ram as f32 / 1024.0
                ),
            );
        } else {
            hint(
                ui,
                &format!(
                    "Đang quét CPU/GPU... Máy có {:.1} GB RAM. Mức khuyên dùng: {:.1} GB.",
                    total_ram as f32 / 1024.0,
                    rec_ram as f32 / 1024.0
                ),
            );
        }

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new("Chế độ tối ưu:").color(pal().text));
            for mode in [
                OptimizationProfile::Auto,
                OptimizationProfile::Low,
                OptimizationProfile::Balanced,
                OptimizationProfile::High,
            ] {
                if ui
                    .selectable_value(&mut inst.optimization_profile, mode, mode.label())
                    .changed()
                {
                    actions.save = true;
                }
            }
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(
                RichText::new(format!(
                    "RAM cho game: {:.1} GB (tối đa {:.1} GB)",
                    inst.ram_mb as f32 / 1024.0,
                    max_ram as f32 / 1024.0
                ))
                .color(pal().text),
            );
            if ui
                .add(
                    egui::Slider::new(&mut inst.ram_mb, 1024..=max_ram)
                        .step_by(512.0)
                        .show_value(false),
                )
                .changed()
            {
                actions.save = true;
            }
            if inst.ram_mb != rec_ram && ui.add(btn_soft("Dùng mức khuyên dùng")).clicked() {
                inst.ram_mb = rec_ram;
                actions.save = true;
            }
        });

        if inst.ram_mb > rec_ram {
            notice(
                ui,
                "Cấp quá nhiều RAM khiến Windows thiếu bộ nhớ và game dễ giật (GC spike). Hãy dùng mức khuyên dùng.",
            );
        }

        if has_bobby && has_dh {
            ui.add_space(4.0);
            notice(
                ui,
                "⚠ Phát hiện cả Bobby và Distant Horizons cùng lúc! Nên chỉ giữ 1 mod mở rộng tầm nhìn để tránh xung đột render và ngốn tài nguyên kép.",
            );
        }

        if eff == EffectiveProfile::Low && (has_bobby || has_dh) {
            ui.add_space(4.0);
            notice(
                ui,
                "⚠ Máy yếu đang chạy hồ sơ Tiết kiệm: bật gói 1024 đoạn (Bobby / Distant Horizons) có thể gây tụt FPS hoặc tràn RAM.",
            );
        }

        ui.add_space(6.0);
        ui.horizontal(|ui| {
            ui.label(RichText::new("Cửa sổ game").color(pal().text));
            if ui.checkbox(&mut inst.fullscreen, "Toàn màn hình").changed() {
                actions.save = true;
            }
            if !inst.fullscreen {
                if ui
                    .add(
                        egui::DragValue::new(&mut inst.window_width)
                            .range(640..=7680)
                            .suffix(" px"),
                    )
                    .changed()
                {
                    actions.save = true;
                }
                ui.label("×");
                if ui
                    .add(
                        egui::DragValue::new(&mut inst.window_height)
                            .range(480..=4320)
                            .suffix(" px"),
                    )
                    .changed()
                {
                    actions.save = true;
                }
            }
        });

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            if ui
                .add_enabled(!busy, btn_primary("⚡ Tự động tối ưu đồ hoạ"))
                .clicked()
            {
                actions.optimize_gfx = true;
            }
            hint(
                ui,
                "Áp dụng cấu hình theo hồ sơ phần cứng (không ghi đè giảm tầm nhìn nếu đang bật Bobby / Distant Horizons).",
            );
        });

        if !has_sodium || can_undo {
            ui.add_space(6.0);
            let (opt_enabled, opt_btn_text, opt_reason) = match eligibility {
                OptimizeEligibility::Eligible(_) => (
                    !busy,
                    "⚡ Tự động cài mod tối ưu (Xem trước)",
                    "Đã có manifest xác minh cho phiên bản & loader này; sẽ cho xem trước Thêm/Thay thế/Gỡ trước khi ghi vào mods/.".to_string(),
                ),
                OptimizeEligibility::DisabledVanilla { reason } => (
                    !busy,
                    "Cài gói tăng FPS (Chọn Loader)",
                    reason.clone(),
                ),
                OptimizeEligibility::DisabledOutOfScope { reason } => (
                    false,
                    "Tự động cài mod tối ưu (Không hỗ trợ bản này)",
                    reason.clone(),
                ),
                OptimizeEligibility::DisabledModpack { reason, .. } => (
                    false,
                    "Tự động cài mod tối ưu (Khóa cho Modpack)",
                    reason.clone(),
                ),
                OptimizeEligibility::DisabledUnsupported { reason } => (
                    false,
                    "Tự động cài mod tối ưu (Chưa hỗ trợ)",
                    reason.clone(),
                ),
                OptimizeEligibility::DisabledUnverified { reason } => (
                    false,
                    "Tự động cài mod tối ưu (Chưa xác minh)",
                    reason.clone(),
                ),
            };
            if !has_sodium {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(opt_enabled, btn_soft(opt_btn_text)).clicked() {
                        actions.install_fps = true;
                    }
                    if can_undo && ui.add_enabled(!busy, btn_soft("↩ Hoàn tác bộ mod vừa cài")).clicked() {
                        actions.undo_optimize = true;
                    }
                });
                ui.add_space(3.0);
                hint(ui, &opt_reason);
            } else if can_undo {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!busy, btn_soft("↩ Hoàn tác bộ mod tối ưu vừa cài")).clicked() {
                        actions.undo_optimize = true;
                    }
                });
            }
            let _ = ModLoader::Vanilla;
        }
    });

    actions
}
