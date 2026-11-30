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
        title(ui, "Nhật ký & Chẩn đoán game");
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
        if selected_inst_name.is_some() && ui.add(btn_soft("Mở thư mục logs")).clicked() {
            out.open_logs = true;
        }
        if ui.add(btn_primary("📋 Xuất báo cáo hỗ trợ")).clicked() {
            out.build_report = true;
        }
        if ui.add(btn_soft("Sao chép nguyên bản")).clicked() {
            out.copy_raw = true;
        }
        if matches_live && ui.add(btn_soft("Xoá")).clicked() {
            out.clear_live = true;
        }
    });
    out.actions_rect = act_resp.response.rect;
    out
}

impl crate::App {
    pub(crate) fn logs_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let selected_inst = self.selected();
        let logs_inst_id = self.game_logs_inst_id.lock().ok().and_then(|g| g.clone());
        let matches_live = selected_inst
            .as_ref()
            .zip(logs_inst_id.as_ref())
            .map(|(inst, lid)| inst.id == *lid)
            .unwrap_or(selected_inst.is_none());

        let (lines, exit_code): (Vec<String>, Option<i32>) = if matches_live {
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

        let acc_kind = self
            .accounts
            .active()
            .map(|a| a.kind.clone())
            .unwrap_or(AccountKind::Offline);

        let mut build_report_req = false;
        card(ui, |ui| {
            let header = render_logs_header_bar(
                ui,
                selected_inst.as_ref().map(|i| i.name.as_str()),
                matches_live,
            );
            if header.clear_live {
                self.game_logs.lock().map(|mut l| l.clear()).ok();
                self.last_exit_code.lock().map(|mut c| *c = None).ok();
            }
            if header.copy_raw {
                ctx.output_mut(|o| o.copied_text = lines.join("\n"));
            }
            if header.build_report {
                build_report_req = true;
            }
            if header.open_logs {
                if let Some(ref inst) = selected_inst {
                    self.open_folder(self.game_dir(&inst.id).join("logs"));
                }
            }
            if let Ok(mut pending) = self.pending_support_report.lock() {
                if let Some(res) = pending.take() {
                    self.support_report_preview = Some(res);
                }
            }
            let building_rep = self.building_support_report.load(Ordering::SeqCst);
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Chế độ xem:").color(pal().muted));
                for mode in [LogViewMode::VietnameseExplained, LogViewMode::OriginalRaw] {
                    if ui
                        .selectable_value(&mut self.log_view_mode, mode, mode.label())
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

        // Support report local preview & save box (strictly isolated to selected instance)
        let preview_for_inst = self
            .support_report_preview
            .as_ref()
            .filter(|(pid, _)| selected_inst.as_ref().map(|i| &i.id) == Some(pid))
            .map(|(_, txt)| txt.clone());
        if let Some(report_txt) = preview_for_inst {
            ui.add_space(10.0);
            let mut close_preview = false;
            card(ui, |ui| {
                let p = pal();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("📋 Xem trước Báo cáo hỗ trợ (đã che toàn bộ token)").size(14.5).strong().color(p.green_deep));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add(btn_soft("✕ Đóng")).clicked() {
                            close_preview = true;
                        }
                        if ui.add(btn_soft("📋 Sao chép")).clicked() {
                            ctx.output_mut(|o| o.copied_text = report_txt.clone());
                            self.set_status("Đã sao chép báo cáo hỗ trợ (đã che token).");
                        }
                        if ui.add(btn_primary("💾 Lưu file cục bộ (.txt)")).clicked() {
                            let default_name = selected_inst
                                .as_ref()
                                .map(|i| format!("vn-launcher-report-{}.txt", i.mc_version))
                                .unwrap_or_else(|| "vn-launcher-report.txt".to_string());
                            if let Some(path) = rfd::FileDialog::new()
                                .set_file_name(&default_name)
                                .add_filter("Text File", &["txt"])
                                .save_file()
                            {
                                match fs::write(&path, &report_txt) {
                                    Ok(_) => self.set_status(format!("✓ Đã lưu báo cáo hỗ trợ tại {}", path.display())),
                                    Err(e) => self.set_status(format!("Lỗi lưu báo cáo: {}", e)),
                                }
                            }
                        }
                    });
                });
                ui.add_space(6.0);
                egui::Frame::none()
                    .fill(p.green_mist)
                    .rounding(Rounding::same(8.0))
                    .inner_margin(egui::Margin::same(10.0))
                    .show(ui, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt("support_report_scroll")
                            .max_height(220.0)
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add(egui::Label::new(RichText::new(&report_txt).monospace().size(11.0).color(p.text)).wrap());
                            });
                    });
            });
            if close_preview {
                self.support_report_preview = None;
            }
        }

        ui.add_space(10.0);
        match self.log_view_mode {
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
                egui::Frame::none()
                    .fill(hdr_bg)
                    .stroke(Stroke::new(1.2_f32, hdr_stroke))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(egui::Margin::symmetric(14.0, 10.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(&summary.headline_vi).size(13.5).strong().color(hdr_color));
                        if summary.insufficient_evidence {
                            hint(ui, "Chưa đủ thông tin: Không tự suy đoán nguyên nhân khi chưa có dấu hiệu rõ ràng trong log.");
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
                                pill(ui, &format!("Mã: {}", code));
                            }
                            if let Some(ref comp) = f.related_component {
                                ui.label(RichText::new(format!("Thành phần: {}", comp)).size(12.0).color(p.muted));
                            }
                        });
                        ui.add_space(4.0);
                        ui.label(RichText::new(&f.explanation_vi).size(12.5).color(p.text));
                        ui.label(RichText::new(format!("Hướng xử lý: {}", f.suggestion_vi)).size(12.0).color(p.green_dark));
                        ui.add_space(4.0);
                        ui.label(RichText::new(format!("Dòng gốc: {}", f.raw_excerpt)).monospace().size(11.0).color(p.muted));
                        if !f.stack_trace.is_empty() {
                            egui::CollapsingHeader::new(RichText::new(format!("Xem stack trace gốc ({} dòng)", f.stack_trace.len())).size(11.5).color(p.muted))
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

                card(ui, |ui| {
                    egui::CollapsingHeader::new(RichText::new(format!("Đối chiếu nhật ký gốc nguyên bản ({} dòng)", lines.len())).strong().color(pal().text))
                        .id_salt("raw_log_compare")
                        .default_open(summary.findings.is_empty())
                        .show(ui, |ui| {
                            Self::render_raw_log_box(ui, &lines, "raw_log_scroll_cmp");
                        });
                });
            }
            LogViewMode::OriginalRaw => {
                card(ui, |ui| {
                    Self::render_raw_log_box(ui, &lines, "log_scroll");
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
                egui::ScrollArea::vertical()
                    .id_salt(scroll_id)
                    .max_height(400.0)
                    .stick_to_bottom(true)
                    .auto_shrink([false, false])
                    .show(ui, |ui| {
                        if lines.is_empty() {
                            hint(ui, "Chưa có nhật ký. Bấm CHƠI NGAY để bắt đầu.");
                        }
                        for line in lines.iter().rev().take(800).rev() {
                            let color = if line.contains("ERROR") || line.contains("Exception") || line.contains("FATAL") {
                                p.red
                            } else if line.contains("WARN") {
                                p.amber_text
                            } else {
                                p.text
                            };
                            ui.label(RichText::new(line).monospace().size(11.5).color(color));
                        }
                    });
            });
    }

    // ---------------- SETTINGS ----------------
    pub(crate) fn settings_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.busy.load(Ordering::SeqCst);
        let runtimes = self.config.runtimes_dir();
        card(ui, |ui| {
            title(ui, "Giao diện & Chủ đề");
            hint(ui, "Chọn chế độ Sáng, Tối hoặc tự động theo Windows / hệ thống. Lựa chọn được lưu tự động.");
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new("Chủ đề hiển thị:").color(pal().muted));
                for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System] {
                    if ui
                        .selectable_value(&mut self.config.theme_mode, mode, mode.label())
                        .changed()
                    {
                        apply_theme(ctx, self.config.theme_mode);
                        self.save();
                    }
                }
                let effective = if resolve_is_dark(ctx, self.config.theme_mode) {
                    "Đang dùng: Nền Tối"
                } else {
                    "Đang dùng: Nền Sáng"
                };
                pill(ui, effective);
            });
        });
        ui.add_space(12.0);
        card(ui, |ui| {
            title(ui, "Java");
            hint(ui, "Launcher tự tải đúng bản Java khi bấm CHƠI NGAY. Bạn cũng có thể tải trước tại đây.");
            ui.add_space(8.0);
            for (major, desc) in [
                (25u32, "Minecraft 26.x trở lên"),
                (21, "Minecraft 1.20.5 – 1.21.11"),
                (17, "Minecraft 1.17 – 1.20.4"),
                (8, "Minecraft 1.16.5 trở xuống"),
            ] {
                let installed = find_installed_java(&runtimes, major).is_some();
                ui.horizontal(|ui| {
                    ui.label(RichText::new(format!("Java {}", major)).strong().color(pal().text));
                    hint(ui, desc);
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if installed {
                            pill(ui, "Đã có");
                        } else if ui.add_enabled(!busy, btn_soft(&format!("Tải Java {}", major))).clicked() {
                            self.download_java(major);
                        }
                    });
                });
                ui.add_space(4.0);
            }
        });
        ui.add_space(12.0);
        card(ui, |ui| {
            title(ui, "Thư mục lưu dữ liệu & chạy game");
            ui.add_space(6.0);
            hint(ui, &format!("Nơi lưu dữ liệu game hiện tại: {}", self.config.base_data_dir().display()));
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add(btn_primary("📁 Chọn chỗ lưu dữ liệu game...")).clicked() {
                    if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                        self.config.custom_data_dir = dir.to_string_lossy().to_string();
                        self.config.portable_mode = false;
                        self.save();
                        self.needs_refresh = true;
                    }
                }
                if ui.add(btn_soft("Mở thư mục dữ liệu")).clicked() {
                    self.open_folder(self.config.base_data_dir());
                }
                if !self.config.custom_data_dir.trim().is_empty() && ui.add(btn_soft("Đặt lại mặc định")).clicked() {
                    self.config.custom_data_dir.clear();
                    self.save();
                    self.needs_refresh = true;
                }
            });
            ui.add_space(8.0);
            if ui.checkbox(&mut self.config.minimize_on_play, "Thu nhỏ launcher khi vào game").changed() {
                self.save();
            }
            if ui
                .checkbox(&mut self.config.portable_mode, "Chế độ Portable – lưu game cạnh file vn-launcher.exe (khi không chọn thư mục riêng)")
                .changed()
            {
                if self.config.portable_mode {
                    self.config.custom_data_dir.clear();
                }
                self.save();
                self.needs_refresh = true;
            }
            hint(ui, "Tài khoản và cấu hình được lưu trong %APPDATA%\\VNLauncher nên thư mục chứa file vn-launcher.exe luôn gọn sạch.");
        });
        if cfg!(windows) {
            ui.add_space(12.0);
            card(ui, |ui| {
                title(ui, "Ứng dụng Windows (Start Menu & Desktop)");
                let app_exe = installed_app_exe_path();
                hint(ui, &format!("Vị trí cài đặt App: {}", app_exe.display()));
                hint(ui, "Đã tích hợp vào Windows Start Menu, Windows Search (gõ \"VN Launcher\"), Desktop và danh sách Ứng dụng đã cài đặt.");
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(btn_primary("📌 Tạo lại lối tắt Start Menu & Desktop")).clicked() {
                        install_windows_app(APP_VERSION, true);
                        self.set_status("Đã cài đặt App & tạo lối tắt VN Launcher trên Start Menu và Desktop.");
                    }
                    if ui.add(btn_soft("Mở thư mục cài App")).clicked() {
                        if let Some(p) = app_exe.parent() {
                            self.open_folder(p.to_path_buf());
                        }
                    }
                });
            });
        }
        ui.add_space(12.0);
        card(ui, |ui| {
            title(ui, "Giới thiệu, Tác giả & Cập nhật");
            let p = pal();
            let seal_ok = crate::branding::integrity_seal_valid();
            ui.horizontal_wrapped(|ui| {
                ui.label(
                    RichText::new(format!(
                        "{} v{} · Tác giả & Dev: {}",
                        crate::branding::app_name(),
                        APP_VERSION,
                        crate::branding::author_name()
                    ))
                    .size(13.5)
                    .strong()
                    .color(p.text),
                );
                if seal_ok {
                    pill(ui, "Dấu ấn chính chủ đã khoá");
                } else {
                    pill(ui, "Cảnh báo: Sai lệch dấu ấn");
                }
            });
            hint(
                ui,
                &format!(
                    "{} · {} · Viết bằng Rust · Kho Mod, Resource Pack & Shader từ Modrinth.",
                    crate::branding::copyright_notice(),
                    crate::branding::license_name()
                ),
            );
            ui.add_space(6.0);
            let upd = self.update_state.lock().map(|u| u.clone()).unwrap_or(UpdateState::Idle);
            ui.horizontal_wrapped(|ui| {
                match upd {
                    UpdateState::Checking => {
                        ui.spinner();
                        ui.label(RichText::new("Đang kiểm tra bản mới trên GitHub...").color(p.muted));
                    }
                    UpdateState::Downloading => {
                        ui.spinner();
                        ui.label(RichText::new("Đang tải bản cập nhật và tự cài lại...").color(p.green_dark));
                    }
                    UpdateState::Available { version, download_url } => {
                        if ui.add(btn_primary(&format!("⬇ Cập nhật ngay lên v{}", version))).clicked() {
                            start_self_update(download_url, Arc::clone(&self.update_state), Arc::clone(&self.status));
                        }
                        if ui.add(btn_soft("🔄 Kiểm tra lại")).clicked() {
                            spawn_update_check(Arc::clone(&self.update_state), true);
                        }
                    }
                    UpdateState::UpToDate => {
                        if ui.add(btn_soft("🔄 Kiểm tra cập nhật")).clicked() {
                            spawn_update_check(Arc::clone(&self.update_state), true);
                        }
                        pill(ui, &format!("✓ Đang dùng bản mới nhất (v{})", APP_VERSION));
                    }
                    UpdateState::Error(e) => {
                        if ui.add(btn_soft("🔄 Thử kiểm tra lại")).clicked() {
                            spawn_update_check(Arc::clone(&self.update_state), true);
                        }
                        hint(ui, &e);
                    }
                    UpdateState::Idle => {
                        if ui.add(btn_soft("🔄 Kiểm tra & Cập nhật bản mới")).clicked() {
                            spawn_update_check(Arc::clone(&self.update_state), true);
                        }
                    }
                }
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                ui.hyperlink_to(
                    RichText::new("GitHub chính chủ: github.com/vietanh-1208/vn-launcher")
                        .size(13.0)
                        .strong(),
                    crate::branding::github_repo_url(),
                );
                ui.add_space(12.0);
                ui.hyperlink_to(
                    RichText::new("Discord cộng đồng chính chủ")
                        .size(13.0)
                        .strong(),
                    crate::branding::discord_url(),
                );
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
