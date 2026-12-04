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
            title(ui, t(I18nKey::OptPerfTitle));
            pill(ui, &tf(I18nKey::OptProfileBadge, &[("profile", eff.label())]));
        });

        let total_gb = format!("{:.1}", total_ram as f32 / 1024.0);
        let rec_gb = format!("{:.1}", rec_ram as f32 / 1024.0);
        if hw.ram_mb > 0 {
            let gpu_tag = if hw.has_dedicated_gpu {
                t(I18nKey::OptGpuDedicated)
            } else {
                t(I18nKey::OptGpuOnboard)
            };
            let threads_str = hw.cpu_threads.to_string();
            let cpu_disp = if hw.cpu_name.trim().is_empty() {
                tf(I18nKey::OptCpuThreads, &[("threads", &threads_str)])
            } else {
                format!(
                    "{} ({})",
                    hw.cpu_name.trim(),
                    tf(I18nKey::OptCpuThreads, &[("threads", &threads_str)])
                )
            };
            let gpu_disp = if hw.gpu_name.trim().is_empty() {
                gpu_tag.to_string()
            } else {
                format!("{} ({})", hw.gpu_name.trim(), gpu_tag)
            };
            hint(
                ui,
                &tf(
                    I18nKey::OptHwSummary,
                    &[
                        ("cpu", &cpu_disp),
                        ("total_gb", &total_gb),
                        ("gpu", &gpu_disp),
                        ("rec_gb", &rec_gb),
                    ],
                ),
            );
        } else {
            hint(
                ui,
                &tf(
                    I18nKey::OptHwScanning,
                    &[("total_gb", &total_gb), ("rec_gb", &rec_gb)],
                ),
            );
        }

        let gpu_lower = hw.gpu_name.to_lowercase();
        let show_gpu_warn = crate::RENDERER_FALLBACK_ACTIVE
            .load(std::sync::atomic::Ordering::Relaxed)
            || gpu_lower.contains("basic render")
            || gpu_lower.contains("basic display")
            || gpu_lower.contains("gdi generic");
        if show_gpu_warn {
            let adapter_tag = crate::active_renderer_adapter_label();
            let msg = if adapter_tag.is_empty() {
                tr(
                    "⚠ Cảnh báo đồ họa: Hệ thống đang chạy chế độ dự phòng hoặc chỉ có OpenGL cơ bản. Bạn vẫn dùng được Launcher; lưu ý một số phiên bản Minecraft yêu cầu OpenGL cao hơn có thể không chạy được nếu phần cứng không hỗ trợ.",
                    "⚠ Graphics notice: Running in fallback mode or basic OpenGL. You can still use the Launcher; note that some Minecraft versions require newer OpenGL and may not run on unsupported hardware.",
                )
                .to_string()
            } else {
                tr_fmt(
                    "⚠ Cảnh báo đồ họa: Giao diện đang chạy dự phòng ({adapter}). Bạn vẫn dùng được Launcher; lưu ý Minecraft có yêu cầu OpenGL riêng và có thể không chạy được trên phần cứng quá cũ.",
                    "⚠ Graphics notice: UI is running in fallback mode ({adapter}). You can still use the Launcher; note that Minecraft has separate OpenGL requirements and may not run on older hardware.",
                    &[("adapter", &adapter_tag)],
                )
            };
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(
                    RichText::new(msg)
                        .size(11.5)
                        .color(pal().amber_text),
                )
                .wrap(),
            );
        }

        ui.add_space(8.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(t(I18nKey::OptModeLabel)).color(pal().text));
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
            let cur_gb = format!("{:.1}", inst.ram_mb as f32 / 1024.0);
            let max_gb = format!("{:.1}", max_ram as f32 / 1024.0);
            ui.label(
                RichText::new(tf(
                    I18nKey::OptRamForGame,
                    &[("cur_gb", &cur_gb), ("max_gb", &max_gb)],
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
            if inst.ram_mb != rec_ram && ui.add(btn_soft(t(I18nKey::OptUseRecommended))).clicked() {
                inst.ram_mb = rec_ram;
                actions.save = true;
            }
        });

        if inst.ram_mb > rec_ram {
            notice(ui, t(I18nKey::OptTooMuchRamWarn));
        }

        if has_bobby && has_dh {
            ui.add_space(4.0);
            notice(ui, t(I18nKey::OptBobbyDhConflict));
        }

        if eff == EffectiveProfile::Low && (has_bobby || has_dh) {
            ui.add_space(4.0);
            notice(ui, t(I18nKey::OptLowProfileLodWarn));
        }

        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.label(RichText::new(t(I18nKey::OptGameWindow)).color(pal().text));
            if ui.checkbox(&mut inst.fullscreen, t(I18nKey::OptFullscreen)).changed() {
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
                .add_enabled(!busy, btn_primary(t(I18nKey::OptAutoGfxBtn)))
                .clicked()
            {
                actions.optimize_gfx = true;
            }
            hint(ui, t(I18nKey::OptAutoGfxHint));
        });

        if !has_sodium || can_undo {
            ui.add_space(6.0);
            let (opt_enabled, opt_btn_text, opt_reason) = match eligibility {
                OptimizeEligibility::Eligible(_) => (
                    !busy,
                    t(I18nKey::OptInstallPackPreview),
                    t(I18nKey::OptInstallPackEligibleHint).to_string(),
                ),
                OptimizeEligibility::DisabledVanilla { reason } => (
                    !busy,
                    t(I18nKey::OptInstallPackVanilla),
                    reason.clone(),
                ),
                OptimizeEligibility::DisabledOutOfScope { reason } => (
                    false,
                    t(I18nKey::OptInstallPackOutOfScope),
                    reason.clone(),
                ),
                OptimizeEligibility::DisabledModpack { reason, .. } => (
                    false,
                    t(I18nKey::OptInstallPackModpack),
                    reason.clone(),
                ),
                OptimizeEligibility::DisabledUnsupported { reason } => (
                    false,
                    t(I18nKey::OptInstallPackUnsupported),
                    reason.clone(),
                ),
                OptimizeEligibility::DisabledUnverified { reason } => (
                    false,
                    t(I18nKey::OptInstallPackUnverified),
                    reason.clone(),
                ),
            };
            if !has_sodium {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(opt_enabled, btn_soft(opt_btn_text)).clicked() {
                        actions.install_fps = true;
                    }
                    if can_undo && ui.add_enabled(!busy, btn_soft(t(I18nKey::OptUndoPackShort))).clicked() {
                        actions.undo_optimize = true;
                    }
                });
                ui.add_space(3.0);
                hint(ui, &opt_reason);
            } else if can_undo {
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!busy, btn_soft(t(I18nKey::OptUndoPackFull))).clicked() {
                        actions.undo_optimize = true;
                    }
                });
            }
            let _ = ModLoader::Vanilla;
        }
    });

    actions
}
