use super::*;
use crate::auth::AccountKind;
use crate::config::ThemeMode;
use crate::java::{find_installed_java, resolve_instance_java_info};
use crate::log_analyzer::{analyze_logs, build_support_report_with_integrity, LogSeverity, LogViewMode};
use crate::modrinth::{list_installed, ContentKind};
use crate::updater::{spawn_update_check, start_self_update, UpdateState, APP_VERSION};
use crate::windows_app::{install_windows_app, installed_app_exe_path};
use eframe::egui::{self, Align, Layout, RichText, Rounding, Stroke};
use std::fs;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread;

#[derive(Debug, Clone, Copy)]
pub(crate) struct LogsHeaderActions {
    pub(crate) open_logs: bool,
    pub(crate) build_report: bool,
    pub(crate) copy_raw: bool,
    pub(crate) clear_live: bool,
    pub(crate) badge_rect: Option<egui::Rect>,
    pub(crate) actions_rect: egui::Rect,
}

/// Renders the Logs tab header card interior with responsive wrapping so the selected-instance
/// badge never clips against the action buttons at 960px–1120px widths or long instance names.
pub(crate) fn render_logs_header_bar(
    ui: &mut egui::Ui,
    selected_inst_name: Option<&str>,
    matches_live: bool,
) -> LogsHeaderActions {
    let mut out = LogsHeaderActions {
        open_logs: false,
        build_report: false,
        copy_raw: false,
        clear_live: false,
        badge_rect: None,
        actions_rect: egui::Rect::NOTHING,
    };
    let card_left = ui.cursor().left();
    let card_w = (ui.available_width() - 8.0).max(160.0);
    let card_right = card_left + card_w;
    ui.horizontal_wrapped(|ui| {
        title(ui, tr("Nhật ký & Chẩn đoán game", "Logs & Game Diagnostics"));
        if let Some(name) = selected_inst_name {
            let actual_rem = card_right - ui.cursor().left() - 8.0;
            let badge_max = if actual_rem >= 200.0 {
                actual_rem.min(card_w)
            } else {
                ui.end_row();
                card_w
            };
            let resp = pill_adaptive(ui, name, badge_max);
            out.badge_rect = Some(resp.rect);
        }
    });
    ui.add_space(6.0);
    let act_resp = ui.horizontal_wrapped(|ui| {
        if selected_inst_name.is_some() && ui.add(btn_soft(tr("Mở thư mục logs", "Open logs folder"))).clicked() {
            out.open_logs = true;
        }
        if ui.add(btn_primary(tr("📋 Xuất báo cáo hỗ trợ", "📋 Export support report"))).clicked() {
            out.build_report = true;
        }
        if ui.add(btn_soft(tr("Sao chép nguyên bản", "Copy raw logs"))).clicked() {
            out.copy_raw = true;
        }
        if matches_live && ui.add(btn_soft(tr("Xoá", "Clear"))).clicked() {
            out.clear_live = true;
        }
    });
    out.actions_rect = act_resp.response.rect;
    out
}

impl crate::App {
    pub(crate) fn logs_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let sessions_snapshot = self
            .active_sessions
            .lock()
            .map(|v| v.clone())
            .unwrap_or_default();
        let active_session = self
            .selected_log_session_id
            .and_then(|sid| sessions_snapshot.iter().find(|s| s.session_id == sid).cloned())
            .or_else(|| {
                let sel_id = self.config.selected_instance_id.as_str();
                sessions_snapshot.iter().rev().find(|s| s.instance_id == sel_id).cloned()
            });

        let selected_inst = active_session
            .as_ref()
            .and_then(|s| self.config.instances.iter().find(|i| i.id == s.instance_id).cloned())
            .or_else(|| self.selected());

        let logs_inst_id = self.game_logs_inst_id.lock().ok().and_then(|g| g.clone());
        let matches_live = active_session.is_some()
            || selected_inst
                .as_ref()
                .zip(logs_inst_id.as_ref())
                .map(|(inst, lid)| inst.id == *lid)
                .unwrap_or(selected_inst.is_none());

        let (lines, exit_code): (Vec<String>, Option<i32>) = if let Some(ref sess) = active_session {
            (
                sess.logs.lock().map(|l| l.iter().cloned().collect()).unwrap_or_default(),
                sess.exit_code.lock().ok().and_then(|c| *c),
            )
        } else if matches_live {
            (
                self.game_logs.lock().map(|l| l.iter().cloned().collect()).unwrap_or_default(),
                self.last_exit_code.lock().ok().and_then(|c| *c),
            )
        } else if let Some(ref inst) = selected_inst {
            let latest = self.game_dir(&inst.id).join("logs").join("latest.log");
            let file_lines = fs::read_to_string(&latest)
                .map(|raw| raw.lines().take(1500).map(|s| s.to_string()).collect())
                .unwrap_or_default();
            (file_lines, None)
        } else {
            (Vec::new(), None)
        };

        let acc_kind = active_session
            .as_ref()
            .map(|s| s.account_kind.clone())
            .or_else(|| {
                selected_inst
                    .as_ref()
                    .and_then(|i| self.resolve_account_for_instance(i))
                    .map(|a| a.kind)
            })
            .unwrap_or(AccountKind::Offline);

        let logs_total_chunks = if self.log_view_mode == LogViewMode::VietnameseExplained {
            3
        } else {
            2
        };
        let mut build_report_req = false;
        let selected_inst_for_header = selected_inst.clone();
        let lines_for_header = lines.clone();
        self.paint_motion_chunk(ui, 0, logs_total_chunks, |app, ui| {
            card(ui, |ui| {
                let header = render_logs_header_bar(
                    ui,
                    selected_inst_for_header.as_ref().map(|i| i.name.as_str()),
                    matches_live,
                );
                if !sessions_snapshot.is_empty() {
                    ui.add_space(4.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.label(RichText::new(tr("Tab phiên chạy:", "Session tabs:")).size(12.0).color(pal().muted));
                        for sess in &sessions_snapshot {
                            let is_cur = active_session.as_ref().map(|a| a.session_id) == Some(sess.session_id);
                            let state = if sess.running.load(Ordering::SeqCst) {
                                tr("Đang chạy", "Running")
                            } else {
                                tr("Đã dừng", "Stopped")
                            };
                            let lbl = format!("Tab #{}: {} ({})", sess.session_id, sess.account_name, state);
                            if ui.selectable_label(is_cur, lbl).clicked() {
                                app.selected_log_session_id = Some(sess.session_id);
                                app.support_report_preview = None;
                            }
                        }
                    });
                }
                if header.clear_live {
                    if let Some(ref sess) = active_session {
                        sess.logs.lock().map(|mut l| l.clear()).ok();
                        sess.exit_code.lock().map(|mut c| *c = None).ok();
                    } else {
                        app.game_logs.lock().map(|mut l| l.clear()).ok();
                        app.last_exit_code.lock().map(|mut c| *c = None).ok();
                    }
                }
                if header.copy_raw {
                    ctx.output_mut(|o| o.copied_text = lines_for_header.join("\n"));
                }
                if header.build_report {
                    build_report_req = true;
                }
                if header.open_logs {
                    if let Some(ref inst) = selected_inst_for_header {
                        app.open_folder(app.game_dir(&inst.id).join("logs"));
                    }
                }
                if let Ok(mut pending) = app.pending_support_report.lock() {
                    if let Some(res) = pending.take() {
                        app.support_report_preview = Some(res);
                    }
                }
                let building_rep = app.building_support_report.load(Ordering::SeqCst);
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Chế độ xem:").color(pal().muted));
                    for mode in [LogViewMode::VietnameseExplained, LogViewMode::OriginalRaw] {
                        if ui
                            .selectable_value(&mut app.log_view_mode, mode, mode.label())
                            .changed()
                        {}
                    }
                    if building_rep {
                        ui.spinner();
                        hint(ui, "Đang gom nhật ký & danh sách mod...");
                    }
                });
                hint(
                    ui,
                    "Nhật ký gốc luôn được giữ nguyên văn để đối chiếu. Báo cáo hỗ trợ tự động che token/xác thực và chỉ lưu cục bộ.",
                );
            });
        });

        if build_report_req && !self.building_support_report.load(Ordering::SeqCst) {
            if let Some(inst) = selected_inst.clone() {
                let gd = self.game_dir(&inst.id);
                let runtimes = self.config.runtimes_dir();
                let shared = self.config.shared_dir();
                let custom_java = self.config.custom_java_path.clone();
                let flag = Arc::clone(&self.building_support_report);
                let out_slot = Arc::clone(&self.pending_support_report);
                let ctx_clone = ctx.clone();
                let lines_clone = lines.clone();
                let acc_clone = acc_kind.clone();
                flag.store(true, Ordering::SeqCst);
                thread::spawn(move || {
                    let mods = list_installed(ContentKind::Mod, &gd);
                    let (_, java_desc) = resolve_instance_java_info(
                        &runtimes,
                        &shared,
                        &inst.mc_version,
                        &inst.java_path,
                        &custom_java,
                    );
                    let loader_ver = inst.loader_version.as_deref().unwrap_or("");
                    let integrity_note = match crate::optimize_pack::check_manifest_integrity(&gd) {
                        crate::optimize_pack::ManifestIntegrityStatus::NoManifest => None,
                        crate::optimize_pack::ManifestIntegrityStatus::Intact { mod_count } => {
                            Some(format!("Nguyên bản bộ tối ưu ({} mod, khớp SHA-1)", mod_count))
                        }
                        crate::optimize_pack::ManifestIntegrityStatus::Modified { summary } => Some(summary),
                    };
                    let report = build_support_report_with_integrity(
                        &inst,
                        loader_ver,
                        &java_desc,
                        exit_code,
                        &acc_clone,
                        &mods,
                        &lines_clone,
                        integrity_note.as_deref(),
                    );
                    if let Ok(mut g) = out_slot.lock() {
                        *g = Some((inst.id, report));
                    }
                    flag.store(false, Ordering::SeqCst);
                    ctx_clone.request_repaint();
                });
            }
        }

        ui.add_space(10.0);
        let view_mode = self.log_view_mode;
        match view_mode {
            LogViewMode::VietnameseExplained => {
                let summary = analyze_logs(&lines, exit_code, &acc_kind);
                let p = pal();
                let (hdr_bg, hdr_stroke, hdr_color) = if summary.crashed {
                    (p.error_soft, p.error_border, p.error_text)
                } else if summary.findings.iter().all(|f| f.severity == LogSeverity::Info) {
                    (p.green_mist, p.green, p.green_deep)
                } else {
                    (p.amber_soft, p.amber_border, p.amber_text)
                };
                self.paint_motion_chunk(ui, 1, logs_total_chunks, |_app, ui| {
                    egui::Frame::none()
                        .fill(hdr_bg)
                        .stroke(Stroke::new(1.2_f32, hdr_stroke))
                        .rounding(Rounding::same(10.0))
                        .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                        .show(ui, |ui| {
                            ui.set_width(ui.available_width());
                            ui.label(RichText::new(&summary.headline_vi).size(13.5).strong().color(hdr_color));
                            if summary.insufficient_evidence {
                                hint(
                                    ui,
                                    tr(
                                        "Chưa đủ thông tin: Không tự suy đoán nguyên nhân khi chưa có dấu hiệu rõ ràng trong log.",
                                        "Insufficient evidence: No root cause guessed without clear indicators in the logs.",
                                    ),
                                );
                            }
                        });
                    ui.add_space(8.0);
                    for (i, f) in summary.findings.iter().enumerate() {
                        let sev_col = match f.severity {
                            LogSeverity::Info => p.green_dark,
                            LogSeverity::Warning => p.amber_text,
                            LogSeverity::NonFatalError => p.amber_text,
                            LogSeverity::FatalCrash => p.red,
                        };
                        card(ui, |ui| {
                            ui.horizontal_wrapped(|ui| {
                                pill(ui, f.severity.label());
                                if let Some(ref ts) = f.timestamp {
                                    ui.label(RichText::new(format!("[{}]", ts)).monospace().size(11.5).color(p.muted));
                                }
                                ui.label(RichText::new(&f.title_vi).size(13.5).strong().color(sev_col));
                                if let Some(ref code) = f.error_code {
                                    pill(ui, &tr_fmt("Mã: {code}", "Code: {code}", &[("code", code)]));
                                }
                                if let Some(ref comp) = f.related_component {
                                    ui.label(
                                        RichText::new(tr_fmt("Thành phần: {comp}", "Component: {comp}", &[("comp", comp)]))
                                            .size(12.0)
                                            .color(p.muted),
                                    );
                                }
                            });
                            ui.add_space(4.0);
                            ui.label(RichText::new(&f.explanation_vi).size(12.5).color(p.text));
                            ui.label(
                                RichText::new(tr_fmt(
                                    "Hướng xử lý: {sug}",
                                    "Suggested fix: {sug}",
                                    &[("sug", &f.suggestion_vi)],
                                ))
                                .size(12.0)
                                .color(p.green_dark),
                            );
                            ui.add_space(4.0);
                            ui.label(
                                RichText::new(tr_fmt("Dòng gốc: {line}", "Raw line: {line}", &[("line", &f.raw_excerpt)]))
                                    .monospace()
                                    .size(11.0)
                                    .color(p.muted),
                            );
                            if !f.stack_trace.is_empty() {
                                let n_str = f.stack_trace.len().to_string();
                                egui::CollapsingHeader::new(
                                    RichText::new(tr_fmt(
                                        "Xem stack trace gốc ({n} dòng)",
                                        "View raw stack trace ({n} lines)",
                                        &[("n", &n_str)],
                                    ))
                                    .size(11.5)
                                    .color(p.muted),
                                )
                                    .id_salt(format!("log_st_{}", i))
                                    .default_open(false)
                                    .show(ui, |ui| {
                                        for st in &f.stack_trace {
                                            ui.label(RichText::new(st).monospace().size(10.8).color(p.muted));
                                        }
                                    });
                            }
                        });
                        ui.add_space(6.0);
                    }
                });

                self.paint_motion_chunk(ui, 2, logs_total_chunks, |_app, ui| {
                    card(ui, |ui| {
                        egui::CollapsingHeader::new(RichText::new(format!("Đối chiếu nhật ký gốc nguyên bản ({} dòng)", lines.len())).strong().color(pal().text))
                            .id_salt("raw_log_compare")
                            .default_open(summary.findings.is_empty())
                            .show(ui, |ui| {
                                Self::render_raw_log_box(ui, &lines, "raw_log_scroll_cmp");
                            });
                    });
                });
            }
            LogViewMode::OriginalRaw => {
                self.paint_motion_chunk(ui, 1, logs_total_chunks, |_app, ui| {
                    card(ui, |ui| {
                        Self::render_raw_log_box(ui, &lines, "log_scroll");
                    });
                });
            }
        }
    }

    fn render_raw_log_box(ui: &mut egui::Ui, lines: &[String], scroll_id: &str) {
        let p = pal();
        egui::Frame::none()
            .fill(p.green_mist)
            .rounding(Rounding::same(8.0))
            .inner_margin(egui::Margin::same(10.0))
            .show(ui, |ui| {
                let row_h = 17.0;
                egui::ScrollArea::vertical()
                    .id_salt(scroll_id)
                    .max_height(400.0)
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show_rows(ui, row_h, lines.len().max(1), |ui, row_range| {
                        if lines.is_empty() {
                            hint(ui, "Chưa có nhật ký. Bấm CHƠI NGAY để bắt đầu.");
                            return;
                        }
                        for line in &lines[row_range] {
                            let color = if line.contains("ERROR") || line.contains("Exception") || line.contains("FATAL") {
                                p.red
                            } else if line.contains("WARN") {
                                p.amber_text
                            } else {
                                p.text
                            };
                            ui.add_sized(
                                [ui.available_width(), row_h],
                                egui::Label::new(RichText::new(line).monospace().size(11.5).color(color))
                                    .truncate(),
                            );
                        }
                    });
            });
    }

    // ---------------- SETTINGS ----------------
    pub(crate) fn settings_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.busy.load(Ordering::SeqCst);
        let runtimes = self.config.runtimes_dir();
        let total_chunks = if cfg!(windows) { 5 } else { 4 };

        self.paint_motion_chunk(ui, 0, total_chunks, |app, ui| {
            let config_err = app.config.last_save_error.clone();
            let startup_warn = app.startup_warning.clone();
            if config_err.is_some() || startup_warn.is_some() {
                let p = pal();
                egui::Frame::none()
                    .fill(p.amber_soft)
                    .stroke(Stroke::new(1.2_f32, p.amber_border))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        if let Some(ref w) = startup_warn {
                            ui.label(RichText::new(format!("⚠ Cảnh báo cấu hình khởi động: {}", w)).size(12.5).strong().color(p.amber_text));
                        }
                        if let Some(ref e) = config_err {
                            ui.label(RichText::new(format!("⚠ Không thể lưu cấu hình ra đĩa: {}", e)).size(12.5).color(p.red));
                        }
                    });
                ui.add_space(12.0);
            }

            card(ui, |ui| {
                title(ui, tr("Giao diện & Chủ đề", "Appearance & Language"));
                hint(
                    ui,
                    tr(
                        "Chọn ngôn ngữ, chế độ Sáng/Tối, chuyển động và âm thanh điều hướng. Lựa chọn được lưu tự động.",
                        "Choose language, Light/Dark theme, motion, and navigation sound. Settings are saved automatically.",
                    ),
                );
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(tr("Ngôn ngữ / Language:", "Language:")).color(pal().muted));
                    for lang in [crate::config::UiLanguage::Vi, crate::config::UiLanguage::En] {
                        if ui
                            .selectable_value(&mut app.config.ui_language, lang, lang.label())
                            .changed()
                        {
                            crate::ui::set_ui_language(app.config.ui_language);
                            app.save();
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(tr("Chủ đề hiển thị:", "Theme:")).color(pal().muted));
                    for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System] {
                        if ui
                            .selectable_value(&mut app.config.theme_mode, mode, mode.label())
                            .changed()
                        {
                            apply_theme(ctx, app.config.theme_mode);
                            app.save();
                        }
                    }
                    let effective = if resolve_is_dark(ctx, app.config.theme_mode) {
                        tr("Đang dùng: Nền Tối", "Active: Dark")
                    } else {
                        tr("Đang dùng: Nền Sáng", "Active: Light")
                    };
                    pill(ui, effective);
                });
                ui.add_space(8.0);
                ui.separator();
                ui.add_space(6.0);
                if ui
                    .checkbox(
                        &mut app.config.motion_reduced,
                        tr(
                            "Giảm chuyển động (tắt hiệu ứng chuyển tab theo khối và đóng cửa sổ tức thì)",
                            "Reduce motion (disable chunk tab animations and instant window close)",
                        ),
                    )
                    .changed()
                {
                    app.motion.set_reduced_motion(app.config.motion_reduced);
                    app.save();
                }
                if ui
                    .checkbox(
                        &mut app.config.ui_sound_enabled,
                        tr(
                            "Âm thanh điều hướng nhẹ (Pop nhẹ) khi chuyển tab (mặc định tắt)",
                            "Tab navigation sound (Soft Pop) when switching tabs (off by default)",
                        ),
                    )
                    .changed()
                {
                    if app.config.ui_sound_enabled {
                        crate::ui::motion::play_chunk_nav_sound_with_volume(
                            true,
                            app.config.ui_sound_volume,
                        );
                    }
                    app.save();
                }
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(tr("Âm lượng điều hướng:", "Navigation sound volume:")).color(pal().muted));
                    let vol_resp = ui.add_enabled(
                        app.config.ui_sound_enabled,
                        egui::Slider::new(&mut app.config.ui_sound_volume, 0.05..=1.0)
                            .custom_formatter(|v, _| format!("{}%", (v * 100.0).round() as u32)),
                    );
                    if vol_resp.changed() {
                        app.save();
                    }
                    if ui
                        .add_enabled(app.config.ui_sound_enabled, btn_soft(tr("Nghe thử", "Preview")))
                        .clicked()
                    {
                        crate::ui::motion::play_chunk_nav_sound_with_volume(
                            true,
                            app.config.ui_sound_volume,
                        );
                    }
                });
            });
        });
        ui.add_space(12.0);

        self.paint_motion_chunk(ui, 1, total_chunks, |app, ui| {
            card(ui, |ui| {
                title(ui, "Java");
                hint(
                    ui,
                    tr(
                        "Launcher tự tải đúng bản Java khi bấm CHƠI NGAY. Bạn cũng có thể tải trước tại đây.",
                        "The launcher downloads the required Java automatically when you click PLAY, or you can pre-install it here.",
                    ),
                );
                ui.add_space(8.0);
                for (major, desc) in [
                    (25u32, tr("Minecraft 26.x trở lên", "Minecraft 26.x and newer")),
                    (21, tr("Minecraft 1.20.5 – 1.21.11", "Minecraft 1.20.5 – 1.21.11")),
                    (17, tr("Minecraft 1.17 – 1.20.4", "Minecraft 1.17 – 1.20.4")),
                    (8, tr("Minecraft 1.16.5 trở xuống", "Minecraft 1.16.5 and older")),
                ] {
                    let installed = find_installed_java(&runtimes, major).is_some();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("Java {}", major)).strong().color(pal().text));
                        hint(ui, desc);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if installed {
                                pill(ui, tr("Đã có", "Installed"));
                            } else if ui
                                .add_enabled(
                                    !busy,
                                    btn_soft(&tr_fmt("Tải Java {m}", "Download Java {m}", &[("m", &major.to_string())])),
                                )
                                .clicked()
                            {
                                app.download_java(major);
                            }
                        });
                    });
                    ui.add_space(4.0);
                }
            });
        });
        ui.add_space(12.0);

        self.paint_motion_chunk(ui, 2, total_chunks, |app, ui| {
            card(ui, |ui| {
                title(ui, tr("Thư mục lưu dữ liệu & chạy game", "Game Data & Storage Directory"));
                ui.add_space(6.0);
                let dir_s = app.config.base_data_dir().display().to_string();
                hint(
                    ui,
                    &tr_fmt(
                        "Nơi lưu dữ liệu game hiện tại: {dir}",
                        "Current game data folder: {dir}",
                        &[("dir", &dir_s)],
                    ),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(btn_primary(tr("📁 Chọn chỗ lưu dữ liệu game...", "📁 Choose game data folder..."))).clicked() {
                        if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                            app.config.custom_data_dir =
                                crate::config::LauncherConfig::normalize_data_dir(&dir)
                                    .to_string_lossy()
                                    .to_string();
                            app.config.portable_mode = false;
                            app.save();
                            app.needs_refresh = true;
                        }
                    }
                    if ui.add(btn_soft(tr("Mở thư mục dữ liệu", "Open data folder"))).clicked() {
                        app.open_folder(app.config.base_data_dir());
                    }
                    if !app.config.custom_data_dir.trim().is_empty() && ui.add(btn_soft(tr("Đặt lại mặc định", "Reset to default"))).clicked() {
                        app.config.custom_data_dir.clear();
                        app.save();
                        app.needs_refresh = true;
                    }
                });
                ui.add_space(8.0);
                if ui.checkbox(&mut app.config.minimize_on_play, tr("Thu nhỏ launcher khi vào game", "Minimize launcher when game starts")).changed() {
                    app.save();
                }
                if ui
                    .checkbox(
                        &mut app.config.portable_mode,
                        tr(
                            "Chế độ Portable – lưu game cạnh file vn-launcher.exe (khi không chọn thư mục riêng)",
                            "Portable mode – store game data next to vn-launcher.exe (when no custom folder is set)",
                        ),
                    )
                    .changed()
                {
                    if app.config.portable_mode {
                        app.config.custom_data_dir.clear();
                    }
                    app.save();
                    app.needs_refresh = true;
                }
                hint(
                    ui,
                    tr(
                        "Tài khoản và cấu hình được lưu trong %APPDATA%\\VNLauncher nên thư mục chứa file vn-launcher.exe luôn gọn sạch.",
                        "Accounts and config are stored in %APPDATA%\\VNLauncher so the folder containing vn-launcher.exe stays clean.",
                    ),
                );
                if let Some(startup_log) = crate::startup_diag::log_path() {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        let sl = startup_log.display().to_string();
                        hint(ui, &tr_fmt("Nhật ký khởi động: {p}", "Startup log: {p}", &[("p", &sl)]));
                        if ui.add(btn_soft(tr("📄 Mở thư mục startup.log", "📄 Open startup.log folder"))).clicked() {
                            if let Some(parent) = startup_log.parent() {
                                app.open_folder(parent.to_path_buf());
                            }
                        }
                    });
                }
            });
        });
        if cfg!(windows) {
            ui.add_space(12.0);
            self.paint_motion_chunk(ui, 3, total_chunks, |app, ui| {
                card(ui, |ui| {
                    title(ui, tr("Ứng dụng Windows (Start Menu & Desktop)", "Windows App Integration (Start Menu & Desktop)"));
                    let app_exe = installed_app_exe_path();
                    let ae = app_exe.display().to_string();
                    hint(ui, &tr_fmt("Vị trí cài đặt App: {p}", "App install path: {p}", &[("p", &ae)]));
                    hint(
                        ui,
                        tr(
                            "Đã tích hợp vào Windows Start Menu, Windows Search (gõ \"VN Launcher\"), Desktop và danh sách Ứng dụng đã cài đặt.",
                            "Integrated into Windows Start Menu, Windows Search (type \"VN Launcher\"), Desktop, and Installed Apps.",
                        ),
                    );
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.add(btn_primary(tr("📌 Tạo lại lối tắt Start Menu & Desktop", "📌 Recreate Start Menu & Desktop shortcuts"))).clicked() {
                            install_windows_app(APP_VERSION, true);
                            app.set_status(tr(
                                "Đã cài đặt App & tạo lối tắt VN Launcher trên Start Menu và Desktop.",
                                "Installed App & recreated VN Launcher shortcuts on Start Menu and Desktop.",
                            ));
                        }
                        if ui.add(btn_soft(tr("Mở thư mục cài App", "Open App folder"))).clicked() {
                            if let Some(p) = app_exe.parent() {
                                app.open_folder(p.to_path_buf());
                            }
                        }
                    });
                });
            });
        }
        ui.add_space(12.0);
        let about_idx = if cfg!(windows) { 4 } else { 3 };
        self.paint_motion_chunk(ui, about_idx, total_chunks, |app, ui| {
            card(ui, |ui| {
                title(ui, tr("Giới thiệu, Tác giả & Cập nhật", "About, Author & Updates"));
                let p = pal();
                let seal_ok = crate::branding::integrity_seal_valid();
                ui.horizontal_wrapped(|ui| {
                    ui.label(
                        RichText::new(tr_fmt(
                            "{app} v{ver} · Tác giả & Dev: {author}",
                            "{app} v{ver} · Author & Dev: {author}",
                            &[
                                ("app", &crate::branding::app_name()),
                                ("ver", APP_VERSION),
                                ("author", &crate::branding::author_name()),
                            ],
                        ))
                        .size(13.5)
                        .strong()
                        .color(p.text),
                    );
                    if seal_ok {
                        pill(ui, tr("Dấu ấn chính chủ đã khoá", "Official seal verified"));
                    } else {
                        pill(ui, tr("Cảnh báo: Sai lệch dấu ấn", "Warning: Seal mismatch"));
                    }
                });
                hint(
                    ui,
                    &tr_fmt(
                        "{copy} · {lic} · Viết bằng Rust · Quản lý Mod, Gói tài nguyên, Shader từ máy & Bộ Tối Ưu.",
                        "{copy} · {lic} · Built with Rust · Manage Mods, Resource Packs, Shaders & Optimization.",
                        &[
                            ("copy", &crate::branding::copyright_notice()),
                            ("lic", &crate::branding::license_name()),
                        ],
                    ),
                );
                ui.add_space(6.0);
                let upd = app.update_state.lock().map(|u| u.clone()).unwrap_or(UpdateState::Idle);
                ui.horizontal_wrapped(|ui| {
                    match upd {
                        UpdateState::Checking => {
                            ui.spinner();
                            ui.label(RichText::new(tr("Đang kiểm tra bản mới trên GitHub...", "Checking for updates on GitHub...")).color(p.muted));
                        }
                        UpdateState::Downloading => {
                            ui.spinner();
                            ui.label(RichText::new(tr("Đang tải bản cập nhật và tự cài lại...", "Downloading update and reinstalling...")).color(p.green_dark));
                        }
                        UpdateState::Available { version, download_url } => {
                            if ui.add(btn_primary(&tr_fmt("⬇ Cập nhật ngay lên v{ver}", "⬇ Update now to v{ver}", &[("ver", &version)]))).clicked() {
                                start_self_update(download_url, Arc::clone(&app.update_state), Arc::clone(&app.status));
                            }
                            if ui.add(btn_soft(tr("🔄 Kiểm tra lại", "🔄 Check again"))).clicked() {
                                spawn_update_check(Arc::clone(&app.update_state), true);
                            }
                        }
                        UpdateState::UpToDate => {
                            if ui.add(btn_soft(tr("🔄 Kiểm tra cập nhật", "🔄 Check for updates"))).clicked() {
                                spawn_update_check(Arc::clone(&app.update_state), true);
                            }
                            pill(ui, &tr_fmt("✓ Đang dùng bản mới nhất (v{ver})", "✓ Up to date (v{ver})", &[("ver", APP_VERSION)]));
                        }
                        UpdateState::Error(e) => {
                            if ui.add(btn_soft(tr("🔄 Thử kiểm tra lại", "🔄 Retry check"))).clicked() {
                                spawn_update_check(Arc::clone(&app.update_state), true);
                            }
                            hint(ui, &e);
                        }
                        UpdateState::Idle => {
                            if ui.add(btn_soft(tr("🔄 Kiểm tra & Cập nhật bản mới", "🔄 Check for updates"))).clicked() {
                                spawn_update_check(Arc::clone(&app.update_state), true);
                            }
                        }
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    ui.hyperlink_to(
                        RichText::new(tr("GitHub chính chủ: github.com/vietanh-1208/vn-launcher", "Official GitHub: github.com/vietanh-1208/vn-launcher"))
                            .size(13.0)
                            .strong(),
                        crate::branding::github_repo_url(),
                    );
                    ui.add_space(12.0);
                    ui.hyperlink_to(
                        RichText::new(tr("Discord cộng đồng chính chủ", "Official Community Discord"))
                            .size(13.0)
                            .strong(),
                        crate::branding::discord_url(),
                    );
                });
            });
        });
    }

    // ---------------- DIALOGS ----------------
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_logs_header_layout(panel_width: f32, inst_name: &str) -> (egui::Rect, LogsHeaderActions) {
        let ctx = egui::Context::default();
        let mut card_rect = egui::Rect::NOTHING;
        let mut actions_out = None;
        for _ in 0..2 {
            let raw = egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    egui::Vec2::new(panel_width, 600.0),
                )),
                ..Default::default()
            };
            let _ = ctx.run(raw, |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    card(ui, |ui| {
                        actions_out = Some(render_logs_header_bar(ui, Some(inst_name), true));
                        card_rect = ui.min_rect();
                    });
                });
            });
        }
        (card_rect, actions_out.expect("logs header must render"))
    }

    #[test]
    fn test_logs_header_no_badge_clip_at_960_1120_and_long_name() {
        // Simulates content panel widths inside 1120px (~840px) and 960px (~680px) windows
        for &panel_w in &[840.0_f32, 680.0_f32] {
            let (card_rect, header) = run_logs_header_layout(panel_w, "Minecraft 1.21.11 Fabric");
            let badge = header.badge_rect.expect("badge rect must be present");
            assert!(
                !badge.intersects(header.actions_rect),
                "Badge {:?} must not intersect actions {:?} at panel width {}",
                badge,
                header.actions_rect,
                panel_w
            );
            assert!(
                badge.right() <= card_rect.right() + 1.0,
                "Badge {:?} overflows card {:?} at panel width {}",
                badge,
                card_rect,
                panel_w
            );
            assert!(
                badge.width() >= 130.0,
                "Full instance badge must not clip to 'Minecra' (width={})",
                badge.width()
            );
        }

        let long_name = "Minecraft 1.21.11 Fabric Ultra Long Custom Profile Name For Regression QA Verification";
        let (card_rect, long_header) = run_logs_header_layout(680.0, long_name);
        let long_badge = long_header.badge_rect.expect("long badge rect must be present");
        assert!(!long_badge.intersects(long_header.actions_rect));
        assert!(
            long_badge.right() <= 680.0 + 1.0 && long_badge.right() <= card_rect.right() + 1.0,
            "Long badge {:?} must stay within 680px panel & card {:?}",
            long_badge,
            card_rect
        );
        assert!(long_badge.height() >= 30.0, "Long instance name badge should wrap instead of clipping vertically/horizontally: {:?}", long_badge);
    }
}
