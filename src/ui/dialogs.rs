use super::*;
use crate::config::{InstanceConfig, ModLoader};
use crate::modrinth::FPS_PACK;
use crate::{optimize_pack, optimizer, remove_dir_retry, Tab};
use eframe::egui::{self, Align2, Color32, RichText, Rounding, Stroke, Vec2};
use std::fs;
use std::sync::atomic::Ordering;

pub(crate) fn modal_scrim_color(is_dark: bool) -> Color32 {
    if is_dark {
        Color32::from_rgba_unmultiplied(6, 10, 16, 145)
    } else {
        Color32::from_rgba_unmultiplied(15, 23, 42, 105)
    }
}

fn modal_backdrop(ctx: &egui::Context) {
    let p = pal();
    let screen = ctx.screen_rect();
    // Sits between Background panels and Order::Middle windows so background widgets
    // cannot be clicked, hovered, or scrolled while a modal is open, without hiding ComboBoxes.
    egui::Area::new(egui::Id::new("vn_modal_backdrop"))
        .order(egui::Order::PanelResizeLine)
        .fixed_pos(screen.min)
        .interactable(true)
        .fade_in(false)
        .show(ctx, |ui| {
            let (rect, _) = ui.allocate_exact_size(screen.size(), egui::Sense::click_and_drag());
            ui.painter()
                .rect_filled(rect, Rounding::ZERO, modal_scrim_color(p.is_dark));
        });
}

fn modal_frame(ctx: &egui::Context, bg: Color32, border: Color32) -> egui::Frame {
    let p = pal();
    egui::Frame::window(&ctx.style())
        .fill(bg)
        .stroke(Stroke::new(1.3_f32, border))
        .rounding(Rounding::same(14.0))
        .inner_margin(egui::Margin::same(18.0))
        .shadow(egui::epaint::Shadow {
            offset: Vec2::new(0.0, 8.0),
            blur: 24.0,
            spread: 2.0,
            color: Color32::from_black_alpha(if p.is_dark { 170 } else { 75 }),
        })
}

fn modal_window<'a>(
    id: &'static str,
    title: RichText,
    title_bar: bool,
    resizable: bool,
    max_w: f32,
    ctx: &egui::Context,
    bg: Color32,
    border: Color32,
) -> egui::Window<'a> {
    let screen = ctx.screen_rect();
    let capped_w = max_w.min((screen.width() - 48.0).max(320.0));
    egui::Window::new(title)
        .id(egui::Id::new(id))
        .title_bar(title_bar)
        .collapsible(false)
        .resizable(resizable)
        .movable(false)
        .fade_in(false)
        .order(egui::Order::Middle)
        .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
        .constrain_to(screen.shrink(16.0))
        .max_width(capped_w)
        .frame(modal_frame(ctx, bg, border))
}

fn modal_escape_pressed(ctx: &egui::Context) -> bool {
    !ctx.memory(|m| m.any_popup_open()) && ctx.input(|i| i.key_pressed(egui::Key::Escape))
}

pub(crate) fn modal_escape_pressed_pub(ctx: &egui::Context) -> bool {
    modal_escape_pressed(ctx)
}

fn modal_body_max_height(ctx: &egui::Context) -> f32 {
    (ctx.screen_rect().height() - 210.0).max(160.0)
}

impl crate::App {
    fn import_report_visible(&self) -> bool {
        if self.tab != Tab::Content {
            return false;
        }
        let Some(inst) = self.selected() else {
            return false;
        };
        self.last_import_report
            .as_ref()
            .is_some_and(|rep| rep.instance_id == inst.id)
    }

    fn optimize_preview_visible(&self) -> bool {
        let Some(inst) = self.selected() else {
            return false;
        };
        self.optimize_preview
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|p| p.instance_id == inst.id))
            .unwrap_or(false)
    }

    fn optimize_loader_prompt_visible(&self) -> bool {
        let Some(inst) = self.selected() else {
            return false;
        };
        inst.loader == ModLoader::Vanilla
            && self.optimize_loader_prompt_inst.as_deref() == Some(inst.id.as_str())
    }

    fn optimize_report_visible(&self) -> bool {
        let Some(inst) = self.selected() else {
            return false;
        };
        self.optimize_report
            .lock()
            .ok()
            .and_then(|g| g.as_ref().map(|r| r.instance_id == inst.id))
            .unwrap_or(false)
    }

    fn support_report_preview_visible(&self) -> bool {
        if self.tab != Tab::Logs {
            return false;
        }
        let Some(inst) = self.selected() else {
            return false;
        };
        self.support_report_preview
            .as_ref()
            .is_some_and(|(pid, _)| pid == &inst.id)
    }

    pub(crate) fn has_active_modal(&self) -> bool {
        self.show_create
            || self.confirm_delete.is_some()
            || self.show_afk_modal
            || self.show_active_tabs_modal
            || self.import_report_visible()
            || self.optimize_preview_visible()
            || self.optimize_loader_prompt_visible()
            || self.optimize_report_visible()
            || self.support_report_preview_visible()
            || self.store.install_plan_modal.is_some()
            || self.store.project_detail_modal.is_some()
    }

    pub(crate) fn render_modals(&mut self, ctx: &egui::Context) {
        if !self.has_active_modal() {
            return;
        }
        modal_backdrop(ctx);
        if self.confirm_delete.is_some() {
            self.delete_dialog(ctx);
        } else if self.show_create {
            self.create_dialog(ctx);
        } else if self.show_afk_modal {
            self.afk_modal_dialog(ctx);
        } else if self.show_active_tabs_modal {
            self.active_tabs_dialog(ctx);
        } else if self.import_report_visible() {
            self.import_report_dialog(ctx);
        } else if self.optimize_preview_visible() {
            self.optimize_preview_dialog(ctx);
        } else if self.optimize_loader_prompt_visible() {
            self.optimize_loader_prompt_dialog(ctx);
        } else if self.optimize_report_visible() {
            self.optimize_report_dialog(ctx);
        } else if self.support_report_preview_visible() {
            self.support_report_preview_dialog(ctx);
        } else if self.store.install_plan_modal.is_some() {
            let max_h = modal_body_max_height(ctx);
            super::store::render_install_plan_modal(self, ctx, max_h);
        } else if self.store.project_detail_modal.is_some() {
            let max_h = modal_body_max_height(ctx);
            super::store::render_project_detail_modal(self, ctx, max_h);
        }
    }

    pub(crate) fn create_dialog(&mut self, ctx: &egui::Context) {
        if !self.show_create {
            return;
        }
        let versions = self.version_list();
        let mut open = true;
        let mut create = false;
        let mut create_with_mods = false;
        let mut create_opt_eligible = false;
        let p = pal();
        modal_window(
            "vn_modal_create",
            RichText::new(tr("Tạo phiên bản mới", "Create new instance")).strong().color(p.text),
            true,
            false,
            600.0,
            ctx,
            p.surface,
            p.border,
        )
        .open(&mut open)
        .show(ctx, |ui| {
                let field_w = 360.0_f32.min((ctx.screen_rect().width() - 210.0).max(160.0));
                egui::Grid::new("create_grid").num_columns(2).spacing([16.0, 18.0]).show(ui, |ui| {
                    ui.label(RichText::new(tr("Tên", "Name")).color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut self.new_name).desired_width(field_w).hint_text(format!("Minecraft {}", self.new_version)));
                    ui.end_row();
                    ui.label(RichText::new(tr("Phiên bản", "Version")).color(p.muted));
                    ui.horizontal(|ui| {
                        egui::ComboBox::from_id_salt("new_ver").selected_text(&self.new_version).width(130.0).height(320.0).show_ui(ui, |ui| {
                            for v in &versions {
                                ui.selectable_value(&mut self.new_version, v.clone(), v);
                            }
                        });
                        if ui.checkbox(&mut self.config.show_snapshots, "Snapshot").changed() {
                            let _ = self.config.save();
                        }
                    });
                    ui.end_row();
                    ui.label(RichText::new(tr("Bộ nạp mod", "Mod loader")).color(p.muted));
                    let fabric_ok = crate::fabric::supports_fabric_mc_version(&self.new_version);
                    if !fabric_ok && self.new_loader == ModLoader::Fabric {
                        self.new_loader = ModLoader::Forge;
                        self.new_install_fps = false;
                    }
                    ui.allocate_ui(Vec2::new(field_w, 0.0), |ui| {
                        ui.horizontal_wrapped(|ui| {
                            ui.spacing_mut().item_spacing = Vec2::new(8.0, 8.0);
                            ui.add_enabled_ui(fabric_ok, |ui| {
                                ui.selectable_value(&mut self.new_loader, ModLoader::Fabric, "Fabric")
                                    .on_disabled_hover_text(tr("Fabric chính thức chỉ hỗ trợ từ Minecraft 1.14 trở lên", "Official Fabric only supports Minecraft 1.14 and newer"));
                            });
                            if ui.selectable_value(&mut self.new_loader, ModLoader::NeoForge, "NeoForge").clicked() {
                                self.new_install_fps = false;
                            }
                            if ui.selectable_value(&mut self.new_loader, ModLoader::Forge, "Forge").clicked() {
                                self.new_install_fps = false;
                            }
                            if ui.selectable_value(&mut self.new_loader, ModLoader::Vanilla, "Vanilla").clicked() {
                                self.new_install_fps = false;
                            }
                        });
                    });
                    ui.end_row();
                    if !fabric_ok {
                        ui.label("");
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr(
                                    "Phiên bản dưới 1.14 không có Fabric chính thức — hãy dùng Forge hoặc Vanilla.",
                                    "Versions below 1.14 do not have official Fabric — use Forge or Vanilla.",
                                ))
                                    .size(11.5)
                                    .color(p.muted),
                            )
                            .wrap(),
                        );
                        ui.end_row();
                    }
                    let live_guard = self.versions.lock().ok();
                    let live_slice = live_guard.as_deref().map(|v| v.as_slice());
                    let scope = crate::mojang::resolve_optimize_version_scope(
                        &self.config.shared_dir(),
                        live_slice,
                        &self.new_version,
                    );
                    let probe_inst = InstanceConfig::new("probe", &self.new_version, self.new_loader);
                    let can_opt = matches!(
                        crate::optimize_pack::evaluate_optimize_eligibility(
                            &self.config,
                            live_slice,
                            &probe_inst
                        ),
                        crate::optimize_pack::OptimizeEligibility::Eligible(_)
                    );
                    if !can_opt && self.new_install_fps {
                        self.new_install_fps = false;
                    }
                    ui.label(RichText::new(tr("Mod tối ưu", "Optimizer mods")).color(p.muted));
                    let opt_btn = if can_opt {
                        if self.new_install_fps {
                            btn_primary(&tr_fmt(
                                "✓ Đã bật: Tự cài Mod Tối Ưu cho bản {ver}",
                                "✓ Enabled: Auto-install Optimizer Mods for {ver}",
                                &[("ver", &self.new_version)],
                            ))
                        } else {
                            btn_soft(&tr_fmt(
                                "⚡ Nhấn để Tự cài Mod Tối Ưu cho bản {ver}",
                                "⚡ Click to Auto-install Optimizer Mods for {ver}",
                                &[("ver", &self.new_version)],
                            ))
                        }
                    } else if scope != crate::mojang::OptimizeVersionScope::InSupportedReleaseRange {
                        btn_soft(tr("Chỉ tự động cài mod tối ưu cho bản 1.21.11 – 26.3", "Auto-install optimizer mods is only for 1.21.11 – 26.3"))
                    } else {
                        btn_soft(tr("Tổ hợp này đang ở trạng thái Chưa xác minh", "This combination is currently Unverified"))
                    };
                    ui.vertical(|ui| {
                        ui.add_space(4.0);
                        if ui.add_enabled(can_opt, opt_btn.wrap()).clicked() {
                            self.new_install_fps = !self.new_install_fps;
                        }
                    });
                    ui.end_row();
                });
                ui.add_space(6.0);
                let probe_after = InstanceConfig::new("probe", &self.new_version, self.new_loader);
                let opt_after = {
                    let live_guard = self.versions.lock().ok();
                    let live_slice = live_guard.as_deref().map(|v| v.as_slice());
                    matches!(
                        crate::optimize_pack::evaluate_optimize_eligibility(
                            &self.config,
                            live_slice,
                            &probe_after
                        ),
                        crate::optimize_pack::OptimizeEligibility::Eligible(_)
                    )
                };
                if self.new_install_fps && opt_after {
                    create_opt_eligible = true;
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr_fmt(
                                "Đã bật: Sẽ cho xem trước & cài Bộ Mod Tối Ưu xác minh đúng cho {ver} ({loader}) ngay khi bấm Tạo.",
                                "Enabled: Will preview & install the verified Optimizer Mod Pack for {ver} ({loader}) upon creation.",
                                &[("ver", &self.new_version), ("loader", self.new_loader.label())],
                            ))
                            .size(12.2)
                            .color(p.muted),
                        )
                        .wrap(),
                    );
                } else {
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr(
                                "Bấm \"+ Tạo phiên bản\" để tạo instance mới; ngoài phạm vi 1.21.11–26.3 hoặc chưa xác minh vẫn chạy & thêm mod từ máy bình thường.",
                                "Click \"+ Create instance\" to create a new instance; versions outside 1.21.11–26.3 or unverified still launch and support local mods normally.",
                            ))
                                .size(12.2)
                                .color(p.muted),
                        )
                        .wrap(),
                    );
                }
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(btn_primary(tr("+ Tạo phiên bản", "+ Create instance"))).clicked() {
                        create = true;
                    }
                    if opt_after
                        && ui
                            .add(btn_soft(&tr_fmt(
                                "⚡ Tạo & Xem trước Bộ Tối Ưu ({ver})",
                                "⚡ Create & Preview Optimizer ({ver})",
                                &[("ver", &self.new_version)],
                            )))
                            .clicked()
                    {
                        self.new_install_fps = true;
                        create = true;
                        create_with_mods = true;
                    }
                });
            });
        if create {
            let name = if self.new_name.trim().is_empty() { format!("Minecraft {}", self.new_version) } else { self.new_name.trim().to_string() };
            let mut inst = InstanceConfig::new(&name, &self.new_version, self.new_loader);
            inst.id = self.config.unique_folder_id(&name, &self.new_version, self.new_loader, None);
            inst.lod_render_distance = 1024;
            let new_inst_id = inst.id.clone();
            let should_install_pack = create_with_mods || (create_opt_eligible && self.new_install_fps);
            self.config.selected_instance_id = new_inst_id.clone();
            let gd = self.config.instance_dir(&inst.id).join(".minecraft");
            let _ = optimizer::prepare_game_dir(&gd);
            self.config.instances.push(inst);
            self.save();
            self.needs_refresh = true;
            if let Some(mut pmodal) = self.store.install_plan_modal.take() {
                pmodal.target_instance_id = new_inst_id;
                self.store
                    .trigger_build_install_plan(&mut pmodal, &self.config, ctx);
                self.store.install_plan_modal = Some(pmodal);
            } else {
                self.tab = Tab::Home;
            }
            open = false;
            if should_install_pack {
                self.install_pack(FPS_PACK, tr("Bộ Mod Tối Ưu", "Optimizer Mod Pack"));
            }
        }
        if !create && modal_escape_pressed(ctx) {
            open = false;
        }
        self.show_create = open;
    }

    pub(crate) fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_delete.clone() else { return };
        let name = self.config.instances.iter().find(|i| i.id == id).map(|i| i.name.clone()).unwrap_or_default();
        let mut close = false;
        let mut confirm = false;
        let p = pal();
        modal_window(
            "vn_modal_delete",
            RichText::new(tr("Xoá phiên bản?", "Delete instance?")).strong().color(p.red),
            true,
            false,
            520.0,
            ctx,
            p.surface,
            p.red,
        )
        .show(ctx, |ui| {
                ui.add(egui::Label::new(RichText::new(tr_fmt("Bạn chắc chắn muốn xoá \"{name}\"?", "Are you sure you want to delete \"{name}\"?", &[("name", &name)])).color(p.text)).wrap());
                ui.add_space(6.0);
                ui.label(RichText::new(tr("Sẽ bị XOÁ vĩnh viễn (chỉ của phiên bản này):", "Will be PERMANENTLY DELETED (this instance only):")).strong().color(p.red));
                ui.add(egui::Label::new(RichText::new(tr_fmt("• Thư mục {path}", "• Folder {path}", &[("path", &self.config.instance_dir(&id).display().to_string())])).size(12.2).color(p.muted)).wrap());
                ui.add(egui::Label::new(RichText::new(tr("• Thế giới (saves), mod, resource pack, shader, ảnh chụp, cài đặt game của phiên bản này", "• Worlds (saves), mods, resource packs, shaders, screenshots, and game settings of this instance")).size(12.2).color(p.muted)).wrap());
                ui.add_space(6.0);
                ui.label(RichText::new(tr("Được GIỮ LẠI:", "KEPT SAFE:")).strong().color(p.green));
                ui.add(egui::Label::new(RichText::new(tr("• Dữ liệu Minecraft dùng chung (shared: thư viện, assets, bản game gốc)", "• Shared Minecraft data (shared: libraries, assets, base game)")).size(12.2).color(p.muted)).wrap());
                ui.add(egui::Label::new(RichText::new(tr("• Java đã tải (runtimes), tài khoản đăng nhập, các phiên bản khác", "• Downloaded Java (runtimes), accounts, and other instances")).size(12.2).color(p.muted)).wrap());
                ui.add(egui::Label::new(RichText::new(tr("Mẹo: muốn giữ thế giới, hãy sao chép thư mục saves ra ngoài trước khi xoá.", "Tip: back up your saves folder before deleting if you want to keep your worlds.")).size(12.2).color(p.muted)).wrap());
                ui.add_space(12.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(btn_soft(tr("Huỷ", "Cancel"))).clicked() {
                        close = true;
                    }
                    let del = egui::Button::new(RichText::new(tr("Xoá vĩnh viễn", "Delete permanently")).strong().color(p.on_accent)).fill(p.red_fill).rounding(Rounding::same(8.0)).min_size(Vec2::new(0.0, 30.0));
                    if ui.add(del).clicked() {
                        confirm = true;
                    }
                });
            });
        if confirm {
            if self.has_running_game() || self.busy.load(Ordering::SeqCst) {
                self.set_status(encode_msg("Hãy đóng hết game đang chạy (hoặc chờ tải xong) trước khi xoá phiên bản.", "Close all running games (or wait for downloads to finish) before deleting an instance.", &[]));
            } else if id.trim().is_empty() || id.contains("..") || id.contains('/') || id.contains('\\') {
                self.set_status(encode_msg("Mã phiên bản không hợp lệ, không xoá.", "Invalid instance ID; deletion aborted.", &[]));
            } else if let Err(e) = remove_dir_retry(&self.config.instance_dir(&id)) {
                self.set_status(encode_msg("Không xoá được thư mục (có thể đang bị mở): {err}", "Could not delete folder (it may be in use): {err}", &[("err", &e.to_string())]));
            } else {
                self.config.instances.retain(|i| i.id != id);
                if let Ok(mut map) = self.instance_statuses.lock() {
                    map.remove(&id);
                }
                if self.config.selected_instance_id == id {
                    let next_id = self.config.instances.first().map(|i| i.id.clone()).unwrap_or_default();
                    self.config.selected_instance_id = next_id;
                }
                self.save();
                self.needs_refresh = true;
                self.set_status(encode_msg("Đã xoá phiên bản \"{name}\".", "Deleted instance \"{name}\".", &[("name", &name)]));
            }
            close = true;
        }
        if !confirm && modal_escape_pressed(ctx) {
            close = true;
        }
        if close {
            self.confirm_delete = None;
        }
    }

    pub(crate) fn open_afk_modal(&mut self) {
        if let Some(sel) = self.selected() {
            if self.afk_base_instance_id.is_empty()
                || self.config.instances.iter().all(|i| i.id != self.afk_base_instance_id)
            {
                self.afk_base_instance_id = sel.id.clone();
            }
            self.afk_ram_mb = crate::config::recommended_afk_ram_mb(&sel.mc_version, sel.loader);
        }
        if self.afk_account_id.is_empty()
            || self.accounts.accounts.iter().all(|a| a.id != self.afk_account_id)
        {
            // Prefer an account not already running if available
            let running = self.running_sessions();
            let pick = self
                .accounts
                .accounts
                .iter()
                .find(|a| !running.iter().any(|s| s.account_id == a.id))
                .or_else(|| self.accounts.active())
                .map(|a| a.id.clone())
                .unwrap_or_default();
            self.afk_account_id = pick;
        }
        self.afk_low_resource = true;
        self.show_afk_modal = true;
    }

    pub(crate) fn afk_modal_dialog(&mut self, ctx: &egui::Context) {
        if !self.show_afk_modal {
            return;
        }
        let mut open = true;
        let mut close_clicked = false;
        let mut launch_now = false;
        let p = pal();
        let running_list = self.running_sessions();
        let total_running_ram: u32 = running_list.iter().map(|s| s.ram_mb).sum();
        let hw = self.hardware.lock().map(|h| h.clone()).unwrap_or_default();

        modal_window(
            "vn_modal_afk",
            RichText::new(tr("Mở tab treo máy (AFK Đa tài khoản)", "Open AFK tab (Multi-account)")).strong().color(p.text),
            true,
            false,
            600.0,
            ctx,
            p.surface,
            p.border,
        )
        .open(&mut open)
        .show(ctx, |ui| {
                let field_w = 260.0_f32.min((ctx.screen_rect().width() - 220.0).max(150.0));
                egui::Grid::new("afk_modal_grid").num_columns(2).spacing([14.0, 10.0]).show(ui, |ui| {
                    ui.label(RichText::new(tr("Phiên bản gốc", "Base instance")).color(p.muted));
                    let base_label = self
                        .config
                        .instances
                        .iter()
                        .find(|i| i.id == self.afk_base_instance_id)
                        .map(|i| format!("{} ({} · {})", i.name, i.mc_version, i.loader.label()))
                        .unwrap_or_else(|| tr("Chọn phiên bản", "Select instance").into());
                    egui::ComboBox::from_id_salt("afk_base_inst")
                        .selected_text(base_label)
                        .width(field_w)
                        .show_ui(ui, |ui| {
                            for inst in &self.config.instances {
                                if inst.afk_mode && inst.id.starts_with("afk_") {
                                    continue;
                                }
                                let sel = self.afk_base_instance_id == inst.id;
                                if ui
                                    .selectable_label(sel, format!("{} ({} · {})", inst.name, inst.mc_version, inst.loader.label()))
                                    .clicked()
                                {
                                    self.afk_base_instance_id = inst.id.clone();
                                    self.afk_ram_mb = crate::config::recommended_afk_ram_mb(&inst.mc_version, inst.loader);
                                }
                            }
                        });
                    ui.end_row();

                    ui.label(RichText::new(tr("Tài khoản đã lưu", "Saved account")).color(p.muted));
                    let acc_label = self
                        .accounts
                        .accounts
                        .iter()
                        .find(|a| a.id == self.afk_account_id)
                        .map(|a| format!("{} ({})", a.username, a.kind_label()))
                        .unwrap_or_else(|| tr("Chọn tài khoản...", "Select account...").into());
                    egui::ComboBox::from_id_salt("afk_acc_pick")
                        .selected_text(acc_label)
                        .width(field_w)
                        .show_ui(ui, |ui| {
                            for acc in &self.accounts.accounts {
                                let in_use = running_list.iter().any(|s| s.account_id == acc.id);
                                let lbl = if in_use {
                                    tr_fmt(
                                        "{user} ({kind}) · Đang chạy",
                                        "{user} ({kind}) · Running",
                                        &[("user", &acc.username), ("kind", acc.kind_label())],
                                    )
                                } else {
                                    format!("{} ({})", acc.username, acc.kind_label())
                                };
                                if ui.selectable_label(self.afk_account_id == acc.id, lbl).clicked() {
                                    self.afk_account_id = acc.id.clone();
                                    self.afk_offline_name.clear();
                                }
                            }
                        });
                    ui.end_row();

                    ui.label(RichText::new(tr("Hoặc tạo nhanh Offline", "Or quick-create Offline")).color(p.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.afk_offline_name)
                            .desired_width(field_w)
                            .hint_text(tr("Gõ tên nick AFK mới (tuỳ chọn, vd: Clone_01)", "Enter new AFK username (optional, e.g. Clone_01)")),
                    );
                    ui.end_row();

                    ui.label(RichText::new(tr("Mức RAM tab này", "RAM for this tab")).color(p.muted));
                    ui.horizontal(|ui| {
                        ui.add(egui::Slider::new(&mut self.afk_ram_mb, 1024..=4096).step_by(128.0).suffix(" MB"));
                    });
                    ui.end_row();

                    ui.label(RichText::new(tr("Vào thẳng Server", "Direct Server IP")).color(p.muted));
                    ui.add(
                        egui::TextEdit::singleline(&mut self.afk_server_ip)
                            .desired_width(field_w)
                            .hint_text(tr("IP:port (tuỳ chọn)", "IP:port (optional)")),
                    );
                    ui.end_row();
                });

                ui.add_space(6.0);
                ui.checkbox(
                    &mut self.afk_low_resource,
                    tr(
                        "Bật chế độ treo siêu nhẹ (UseSerialGC, 15 FPS, tắt tiếng, 2 chunk, không pause khi ẩn)",
                        "Enable ultra-light AFK mode (UseSerialGC, 15 FPS, muted, 2 chunks, no pause on lost focus)",
                    ),
                );
                ui.add_space(4.0);
                let gb_str = format!("{:.1}", total_running_ram as f32 / 1024.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(tr_fmt(
                            "Mỗi tab dùng thư mục instances/afk_* riêng, chia sẻ chung assets/libraries nên không tốn thêm GB ổ đĩa. Đang mở {count} tab (~{gb} GB / {ram} MB RAM máy).",
                            "Each tab uses its own instances/afk_* folder while sharing assets/libraries to save disk space. Currently open: {count} tab(s) (~{gb} GB / {ram} MB system RAM).",
                            &[
                                ("count", &running_list.len().to_string()),
                                ("gb", &gb_str),
                                ("ram", &hw.ram_mb.to_string()),
                            ],
                        ))
                        .size(12.2)
                        .color(p.muted),
                    )
                    .wrap(),
                );
                ui.add_space(10.0);
                let busy = self.busy.load(Ordering::SeqCst);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!busy, btn_primary(tr("▶ Khởi chạy tab treo", "▶ Launch AFK tab"))).clicked() {
                        launch_now = true;
                    }
                    if ui.add(btn_soft(tr("Huỷ", "Cancel"))).clicked() {
                        close_clicked = true;
                    }
                });
            });

        if close_clicked || modal_escape_pressed(ctx) {
            open = false;
        }
        if launch_now {
            open = false;
            self.launch_quick_afk_tab(ctx);
        }
        self.show_afk_modal = open;
    }

    pub(crate) fn active_tabs_dialog(&mut self, ctx: &egui::Context) {
        if !self.show_active_tabs_modal {
            return;
        }
        let mut open = true;
        let mut close_clicked = false;
        let mut stop_sid: Option<u64> = None;
        let mut stop_all = false;
        let mut min_pid: Option<u32> = None;
        let mut restore_pid: Option<u32> = None;
        let mut view_log: Option<(u64, String)> = None;
        let mut open_new_afk = false;
        let p = pal();
        let running_list = self.running_sessions();
        let total_ram: u32 = running_list.iter().map(|s| s.ram_mb).sum();
        let hw = self.hardware.lock().map(|h| h.clone()).unwrap_or_default();

        modal_window(
            "vn_modal_active_tabs",
            RichText::new(tr("Quản lý các tab game đang chạy", "Manage running game tabs")).strong().color(p.text),
            true,
            false,
            660.0,
            ctx,
            p.surface,
            p.border,
        )
        .default_width(600.0)
        .open(&mut open)
        .show(ctx, |ui| {
                let ram_gb = format!("{:.1}", total_ram as f32 / 1024.0);
                let host_gb = format!("{:.1}", hw.ram_mb as f32 / 1024.0);
                ui.label(
                    RichText::new(tr_fmt(
                        "Đang chạy: {count} tab · Tổng RAM cấp: ~{ram_gb} GB / {host_gb} GB RAM máy",
                        "Running: {count} tab(s) · Total allocated RAM: ~{ram_gb} GB / {host_gb} GB system RAM",
                        &[
                            ("count", &running_list.len().to_string()),
                            ("ram_gb", &ram_gb),
                            ("host_gb", &host_gb),
                        ],
                    ))
                    .size(13.0)
                    .strong()
                    .color(p.text),
                );
                ui.add_space(8.0);
                if running_list.is_empty() {
                    hint(ui, tr("Hiện không có tiến trình game nào đang chạy.", "No game processes are currently running."));
                } else {
                    egui::ScrollArea::vertical()
                        .max_height(modal_body_max_height(ctx).min(320.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                        for (idx, sess) in running_list.iter().enumerate() {
                            let pid_opt = sess.pid.lock().ok().and_then(|g| *g);
                            let pid_str = pid_opt.map(|p| format!("PID {}", p)).unwrap_or_else(|| tr("Đang mở", "Starting").into());
                            let tag = if sess.is_afk { tr("AFK siêu nhẹ", "Ultra-light AFK") } else { tr("Chơi chính", "Main play") };
                            egui::Frame::none()
                                .fill(p.tile_bg)
                                .rounding(Rounding::same(8.0))
                                .stroke(Stroke::new(1.0_f32, p.border))
                                .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!(
                                                "● Tab {}: {}  ({} · {})",
                                                idx + 1,
                                                sess.account_name,
                                                sess.mc_version,
                                                tag
                                            ))
                                            .strong()
                                            .color(p.text),
                                        )
                                        .wrap(),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(format!(
                                                "Instance: {} · RAM: {} MB · {}",
                                                sess.instance_name, sess.ram_mb, pid_str
                                            ))
                                            .size(12.2)
                                            .color(p.muted),
                                        )
                                        .wrap(),
                                    );
                                    ui.add_space(6.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if let Some(pid) = pid_opt {
                                            if ui.add(btn_soft(tr("Thu nhỏ", "Minimize"))).clicked() {
                                                min_pid = Some(pid);
                                            }
                                            if ui.add(btn_soft(tr("Hiện", "Show"))).clicked() {
                                                restore_pid = Some(pid);
                                            }
                                        }
                                        if ui.add(btn_soft(tr("Xem log", "View log"))).clicked() {
                                            view_log = Some((sess.session_id, sess.instance_id.clone()));
                                        }
                                        if ui.add(btn_danger(tr("Đóng tab", "Close tab"))).clicked() {
                                            stop_sid = Some(sess.session_id);
                                        }
                                    });
                                });
                            ui.add_space(6.0);
                        }
                    });
                }
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    let btn_wrap = if ctx.screen_rect().width() >= 240.0 {
                        egui::TextWrapMode::Extend
                    } else {
                        egui::TextWrapMode::Wrap
                    };
                    if ui.add(btn_primary(tr("+ Mở thêm tab treo", "+ Open another AFK tab")).wrap_mode(btn_wrap)).clicked() {
                        open_new_afk = true;
                        close_clicked = true;
                    }
                    if !running_list.is_empty() && ui.add(btn_soft(tr("Thu nhỏ tất cả", "Minimize all")).wrap_mode(btn_wrap)).clicked() {
                        for sess in &running_list {
                            if let Some(pid) = sess.pid.lock().ok().and_then(|g| *g) {
                                crate::set_pid_windows_visibility(pid, true);
                            }
                        }
                    }
                    if !running_list.is_empty() && ui.add(btn_danger(tr("Đóng tất cả tab", "Close all tabs")).wrap_mode(btn_wrap)).clicked() {
                        stop_all = true;
                    }
                    if ui.add(btn_soft(tr("Đóng hộp thoại", "Close dialog")).wrap_mode(btn_wrap)).clicked() {
                        close_clicked = true;
                    }
                });
            });

        if close_clicked || modal_escape_pressed(ctx) {
            open = false;
        }
        if let Some(sid) = stop_sid {
            self.stop_session(sid);
        }
        if stop_all {
            self.stop_all_games();
        }
        if let Some(pid) = min_pid {
            crate::set_pid_windows_visibility(pid, true);
        }
        if let Some(pid) = restore_pid {
            crate::set_pid_windows_visibility(pid, false);
        }
        if let Some((sid, inst_id)) = view_log {
            self.selected_log_session_id = Some(sid);
            self.select_instance(inst_id);
            self.tab = Tab::Logs;
            open = false;
        }
        self.show_active_tabs_modal = open;
        if open_new_afk {
            self.open_afk_modal();
        }
    }

    pub(crate) fn import_report_dialog(&mut self, ctx: &egui::Context) {
        if self.tab != Tab::Content {
            return;
        }
        let Some(inst) = self.selected() else { return };
        let Some(rep) = self.last_import_report.clone() else { return };
        if rep.instance_id != inst.id {
            return;
        }

        let p = pal();
        let accent_border = if !rep.errors.is_empty() {
            p.error_border
        } else if !rep.warnings.is_empty() || !rep.skipped.is_empty() {
            p.amber_border
        } else {
            p.green
        };
        let mut dismiss = false;
        let min_w = 460.0_f32.min((ctx.screen_rect().width() - 84.0).max(280.0));
        modal_window(
            "vn_modal_import_report",
            RichText::new(tr("Kết quả thêm file", "File import result")).color(p.text),
            false,
            false,
            600.0,
            ctx,
            p.surface,
            accent_border,
        )
        .default_width(540.0)
        .show(ctx, |ui| {
            ui.set_min_width(min_w);
            ui.add(
                egui::Label::new(
                    RichText::new(tr_fmt(
                        "Kết quả thêm {kind} vào {folder}/ ({inst})",
                        "Import result for {kind} into {folder}/ ({inst})",
                        &[
                            ("kind", &rep.kind_label.to_lowercase()),
                            ("folder", &rep.dest_folder),
                            ("inst", &rep.instance_name),
                        ],
                    ))
                    .size(14.0)
                    .strong()
                    .color(p.text),
                )
                .wrap(),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add(btn_soft(tr("Đóng", "Close"))).clicked() {
                    dismiss = true;
                }
            });
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .id_salt("vn_import_report_scroll")
                .max_height(modal_body_max_height(ctx))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if rep.cancelled {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr("Đã huỷ hộp thoại chọn file — không có thay đổi nào.", "Cancelled file picker — no changes made."))
                                    .size(12.5)
                                    .color(p.muted),
                            )
                            .wrap(),
                        );
                    }
                    if !rep.added.is_empty() {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr_fmt(
                                    "✓ Đã thêm nguyên bản {count} file: {files}",
                                    "✓ Added {count} file(s) intact: {files}",
                                    &[
                                        ("count", &rep.added.len().to_string()),
                                        ("files", &rep.added.join(", ")),
                                    ],
                                ))
                                .size(12.5)
                                .color(p.green_dark),
                            )
                            .wrap(),
                        );
                    }
                    for msg in &rep.skipped {
                        ui.add(
                            egui::Label::new(RichText::new(format!("• {}", msg)).size(12.2).color(p.amber_text))
                                .wrap(),
                        );
                    }
                    for msg in &rep.warnings {
                        ui.add(
                            egui::Label::new(RichText::new(format!("⚠ {}", msg)).size(12.2).color(p.amber_text))
                                .wrap(),
                        );
                    }
                    for msg in &rep.errors {
                        ui.add(
                            egui::Label::new(RichText::new(format!("✗ {}", msg)).size(12.2).color(p.error_text))
                                .wrap(),
                        );
                    }
                });
        });

        if dismiss || modal_escape_pressed(ctx) {
            self.last_import_report = None;
        }
    }

    pub(crate) fn optimize_loader_prompt_dialog(&mut self, ctx: &egui::Context) {
        let Some(inst) = self.selected() else { return };
        if self.optimize_loader_prompt_inst.as_deref() != Some(&inst.id) || inst.loader != ModLoader::Vanilla {
            return;
        }
        let busy = self.busy.load(Ordering::SeqCst);
        let mut switch_loader: Option<ModLoader> = None;
        let mut dismiss = false;
        let p = pal();
        modal_window(
            "vn_modal_opt_loader",
            RichText::new(tr("Chọn bộ nạp mod", "Select mod loader")).color(p.amber_text),
            false,
            false,
            620.0,
            ctx,
            p.surface,
            p.amber_border,
        )
        .default_width(560.0)
        .show(ctx, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(tr_fmt(
                        "⚠ '{name}' (MC {mc}) đang là Vanilla — chưa có bộ nạp mod!",
                        "⚠ '{name}' (MC {mc}) is Vanilla — no mod loader installed!",
                        &[("name", &inst.name), ("mc", &inst.mc_version)],
                    ))
                    .size(14.5)
                    .strong()
                    .color(p.amber_text),
                )
                .wrap(),
            );
            ui.add_space(4.0);
            hint(
                ui,
                tr(
                    "Launcher không chép mod Fabric vào Vanilla. Hãy chọn bộ nạp mod bạn muốn chuyển sang trước khi cài gói tối ưu:",
                    "The launcher does not copy Fabric mods into Vanilla. Pick the mod loader to switch to before installing the optimizer pack:",
                ),
            );
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add_enabled(!busy, btn_primary(tr("🧵 Chuyển sang Fabric & Tối ưu", "🧵 Switch to Fabric & Optimize"))).clicked() {
                    switch_loader = Some(ModLoader::Fabric);
                }
                if ui.add_enabled(!busy, btn_soft(tr("⚙ Chuyển sang NeoForge & Tối ưu", "⚙ Switch to NeoForge & Optimize"))).clicked() {
                    switch_loader = Some(ModLoader::NeoForge);
                }
                if ui.add_enabled(!busy, btn_soft(tr("⚒ Chuyển sang Forge & Tối ưu", "⚒ Switch to Forge & Optimize"))).clicked() {
                    switch_loader = Some(ModLoader::Forge);
                }
                if ui.add(btn_soft(tr("Đóng", "Close"))).clicked() {
                    dismiss = true;
                }
            });
        });

        if dismiss || (!busy && modal_escape_pressed(ctx)) {
            self.optimize_loader_prompt_inst = None;
        }
        if let Some(chosen) = switch_loader {
            if let Some(target_inst) = self.config.instances.iter_mut().find(|i| i.id == inst.id) {
                target_inst.loader = chosen;
                target_inst.loader_version = None;
            }
            self.optimize_loader_prompt_inst = None;
            self.save();
            self.install_pack(FPS_PACK, tr("Bộ Mod Tối Ưu", "Optimizer Mod Pack"));
        }
    }

    pub(crate) fn optimize_preview_dialog(&mut self, ctx: &egui::Context) {
        let Some(inst) = self.selected() else { return };
        let prev_opt = self
            .optimize_preview
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|p| p.instance_id == inst.id);
        let Some(prev) = prev_opt else { return };

        let busy = self.busy.load(Ordering::SeqCst);
        let mut confirm_apply = false;
        let mut cancel_apply = false;
        let p = pal();
        let has_conflicts = !prev.conflicts.is_empty();
        let border = if has_conflicts { p.error_border } else { p.green };
        modal_window(
            "vn_modal_opt_preview",
            RichText::new(tr("Xem trước tối ưu", "Optimization preview")).color(p.text),
            false,
            false,
            640.0,
            ctx,
            p.surface,
            border,
        )
        .default_width(580.0)
        .show(ctx, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.add(
                    egui::Label::new(
                        RichText::new(tr_fmt(
                            "👁 Xem trước thay đổi bộ tối ưu — MC {mc} · {loader} ({java})",
                            "👁 Optimizer changes preview — MC {mc} · {loader} ({java})",
                            &[
                                ("mc", &prev.context.mc_version),
                                ("loader", prev.context.loader.label()),
                                ("java", &prev.context.java_source),
                            ],
                        ))
                        .size(14.5)
                        .strong()
                        .color(p.text),
                    )
                    .wrap(),
                );
                super::store::small_chip(
                    ui,
                    &tr_fmt(
                        "+{add} thêm · {rep} thay thế · -{rem} gỡ",
                        "+{add} add · {rep} replace · -{rem} remove",
                        &[
                            ("add", &prev.to_add.len().to_string()),
                            ("rep", &prev.to_replace.len().to_string()),
                            ("rem", &prev.to_remove.len().to_string()),
                        ],
                    ),
                    p.green_soft,
                    p.green_dark,
                    None,
                );
            });
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .id_salt("vn_opt_preview_scroll")
                .max_height(modal_body_max_height(ctx))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if has_conflicts {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr_fmt(
                                    "⚠ Phát hiện {count} mod cài ngoài xung đột (chưa chỉnh sửa thư mục mods/):",
                                    "⚠ Detected {count} conflicting user mod(s) (mods/ was not modified):",
                                    &[("count", &prev.conflicts.len().to_string())],
                                ))
                                .size(12.5)
                                .strong()
                                .color(p.error_text),
                            )
                            .wrap(),
                        );
                        for c in &prev.conflicts {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("• {} — {}", c.filename, c.reason))
                                        .size(12.0)
                                        .color(p.text),
                                )
                                .wrap(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tr_fmt("  Cách xử lý: {sug}", "  Suggestion: {sug}", &[("sug", &c.suggestion)]))
                                        .size(11.5)
                                        .color(p.muted),
                                )
                                .wrap(),
                            );
                        }
                    } else {
                        if !prev.to_add.is_empty() {
                            ui.label(
                                RichText::new(tr_fmt("Thêm mới ({count}):", "Add ({count}):", &[("count", &prev.to_add.len().to_string())]))
                                    .strong()
                                    .size(12.5)
                                    .color(p.green_dark),
                            );
                            for item in &prev.to_add {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "  + {} ({}) -> {}",
                                            item.display_name, item.version_number, item.filename
                                        ))
                                        .size(12.0)
                                        .color(p.text),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                        if !prev.to_replace.is_empty() {
                            ui.label(
                                RichText::new(tr_fmt("Thay thế ({count}):", "Replace ({count}):", &[("count", &prev.to_replace.len().to_string())]))
                                    .strong()
                                    .size(12.5)
                                    .color(p.amber_text),
                            );
                            for rep in &prev.to_replace {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!(
                                            "  ↻ {}: {} -> {}",
                                            rep.display_name, rep.old_filename, rep.new_filename
                                        ))
                                        .size(12.0)
                                        .color(p.text),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                        if !prev.to_remove.is_empty() {
                            ui.label(
                                RichText::new(tr_fmt("Gỡ bản cũ của launcher ({count}):", "Remove old launcher version(s) ({count}):", &[("count", &prev.to_remove.len().to_string())]))
                                    .strong()
                                    .size(12.5)
                                    .color(p.muted),
                            );
                            for old in &prev.to_remove {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("  - {}", old)).size(12.0).color(p.muted),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                        if !prev.preserved_external.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tr_fmt(
                                        "Giữ nguyên {count} mod người dùng tự cài: {files}",
                                        "Keep {count} user-installed mod(s) untouched: {files}",
                                        &[
                                            ("count", &prev.preserved_external.len().to_string()),
                                            ("files", &prev.preserved_external.join(", ")),
                                        ],
                                    ))
                                    .size(12.2)
                                    .color(p.muted),
                                )
                                .wrap(),
                            );
                        }
                    }
                });
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                if !has_conflicts && ui.add_enabled(!busy, btn_primary(tr("✓ Xác nhận áp dụng", "✓ Confirm & Apply"))).clicked() {
                    confirm_apply = true;
                }
                if ui.add_enabled(!busy, btn_soft(tr("✕ Huỷ (không sửa mods/)", "✕ Cancel (leave mods/ unchanged)"))).clicked() {
                    cancel_apply = true;
                }
            });
        });

        if confirm_apply {
            if let Ok(mut g) = self.optimize_preview.lock() {
                if let Some(p) = g.take() {
                    match optimize_pack::commit_optimize_preview(&self.config, &p) {
                        Ok(rep) => {
                            let msg = rep.summary_message.clone();
                            if let Ok(mut rg) = self.optimize_report.lock() {
                                *rg = Some(rep);
                            }
                            self.set_status(msg);
                            self.needs_refresh = true;
                            self.cached_mods_flags = None;
                        }
                        Err(e) => {
                            optimize_pack::abort_optimize_preview(&p);
                            self.set_status(encode_msg("Lỗi áp dụng gói tối ưu: {err}", "Failed to apply optimizer pack: {err}", &[("err", &e.to_string())]));
                        }
                    }
                }
            }
        } else if cancel_apply || (!busy && modal_escape_pressed(ctx)) {
            if let Ok(mut g) = self.optimize_preview.lock() {
                if let Some(p) = g.take() {
                    optimize_pack::abort_optimize_preview(&p);
                }
            }
            self.set_status(encode_msg("Đã huỷ cài gói tối ưu — thư mục mods/ giữ nguyên.", "Cancelled optimizer pack install — mods/ folder unchanged.", &[]));
        }
    }

    pub(crate) fn optimize_report_dialog(&mut self, ctx: &egui::Context) {
        let Some(inst) = self.selected() else { return };
        let rep_opt = self
            .optimize_report
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|r| r.instance_id == inst.id);
        let Some(rep) = rep_opt else { return };

        let mut clear_rep = false;
        let mut open_mods = false;
        let p = pal();
        let has_conflicts = !rep.conflicts.is_empty();
        let border_c = if has_conflicts { p.error_border } else { p.green };
        modal_window(
            "vn_modal_opt_report",
            RichText::new(tr("Báo cáo tối ưu", "Optimization report")).color(p.text),
            false,
            false,
            660.0,
            ctx,
            p.surface,
            border_c,
        )
        .default_width(600.0)
        .show(ctx, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(tr_fmt(
                        "Tối ưu cho MC {mc} · {loader} ({lver}) · {java}",
                        "Optimized for MC {mc} · {loader} ({lver}) · {java}",
                        &[
                            ("mc", &rep.context.mc_version),
                            ("loader", rep.context.loader.label()),
                            ("lver", &rep.context.loader_version),
                            ("java", &rep.context.java_source),
                        ],
                    ))
                    .size(14.0)
                    .strong()
                    .color(p.text),
                )
                .wrap(),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                if rep.verified {
                    super::store::small_chip(
                        ui,
                        tr("✓ Đã xác minh toàn bộ gói", "✓ Full pack verified"),
                        p.green_soft,
                        p.green_dark,
                        None,
                    );
                } else if has_conflicts {
                    super::store::small_chip(
                        ui,
                        tr("⚠ Xung đột mod ngoài", "⚠ External mod conflict"),
                        p.amber_soft,
                        p.amber_text,
                        Some(p.amber_border),
                    );
                }
                if ui.add(btn_soft(tr("✕ Đóng", "✕ Close"))).clicked() {
                    clear_rep = true;
                }
            });
            ui.add_space(6.0);
            egui::ScrollArea::vertical()
                .id_salt("vn_opt_report_scroll")
                .max_height(modal_body_max_height(ctx))
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    ui.add(egui::Label::new(RichText::new(&rep.summary_message).size(12.5).color(p.text)).wrap());

                    if has_conflicts {
                        ui.add_space(6.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr(
                                    "Mod người dùng tự cài bị xung đột (không tự xóa — chưa thay đổi mods/):",
                                    "Conflicting user-installed mods (not auto-deleted — mods/ unchanged):",
                                ))
                                    .size(12.5)
                                    .strong()
                                    .color(p.error_text),
                            )
                            .wrap(),
                        );
                        for c in &rep.conflicts {
                            let id_txt = c.mod_id.as_deref().unwrap_or("unknown");
                            ui.add(
                                egui::Label::new(
                                    RichText::new(format!("• {} ({}) — {}", c.filename, id_txt, c.reason))
                                        .size(12.0)
                                        .color(p.text),
                                )
                                .wrap(),
                            );
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tr_fmt("  Cách xử lý: {sug}", "  Suggestion: {sug}", &[("sug", &c.suggestion)]))
                                        .size(11.5)
                                        .color(p.muted),
                                )
                                .wrap(),
                            );
                        }
                        ui.add_space(4.0);
                        if ui.add(btn_soft(tr("📂 Mở thư mục mods", "📂 Open mods folder"))).clicked() {
                            open_mods = true;
                        }
                    }

                    if !rep.installed.is_empty() {
                        ui.add_space(6.0);
                        egui::CollapsingHeader::new(
                            RichText::new(tr_fmt("Mod đã cài & xác minh ({count})", "Installed & verified mods ({count})", &[("count", &rep.installed.len().to_string())]))
                                .size(12.5)
                                .strong()
                                .color(p.green_dark),
                        )
                        .id_salt(format!("opt_ok_{}", rep.instance_id))
                        .default_open(false)
                        .show(ui, |ui| {
                            for m in &rep.installed {
                                let ch_tag = if m.channel != "release" {
                                    format!(" [{}]", m.channel)
                                } else {
                                    String::new()
                                };
                                let line = match &m.note {
                                    Some(n) => format!("• {} ({}{}) — {}", m.display_name, m.version, ch_tag, n),
                                    None => format!("• {} ({}{})", m.display_name, m.version, ch_tag),
                                };
                                ui.add(egui::Label::new(RichText::new(line).size(11.8).color(p.text)).wrap())
                                    .on_hover_text(format!("slug: {} | id: {} | file: {}", m.slug, m.mod_id, m.filename));
                            }
                        });
                    }

                    if !rep.skipped.is_empty() {
                        ui.add_space(4.0);
                        egui::CollapsingHeader::new(
                            RichText::new(tr_fmt("Mod bị bỏ qua ({count})", "Skipped mods ({count})", &[("count", &rep.skipped.len().to_string())]))
                                .size(12.5)
                                .strong()
                                .color(p.amber_text),
                        )
                        .id_salt(format!("opt_skip_{}", rep.instance_id))
                        .default_open(true)
                        .show(ui, |ui| {
                            for s in &rep.skipped {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("• {} [{}] — {}", s.display_name, s.slug, s.reason))
                                            .size(11.8)
                                            .color(p.muted),
                                    )
                                    .wrap(),
                                );
                            }
                        });
                    }
                });
        });

        if open_mods {
            self.open_folder(self.game_dir(&inst.id).join("mods"));
        }
        if clear_rep || modal_escape_pressed(ctx) {
            if let Ok(mut g) = self.optimize_report.lock() {
                *g = None;
            }
        }
    }

    pub(crate) fn support_report_preview_dialog(&mut self, ctx: &egui::Context) {
        if self.tab != Tab::Logs {
            return;
        }
        let Some(inst) = self.selected() else { return };
        let preview_txt = self
            .support_report_preview
            .as_ref()
            .filter(|(pid, _)| pid == &inst.id)
            .map(|(_, txt)| txt.clone());
        let Some(report_txt) = preview_txt else { return };

        let mut close_preview = false;
        let p = pal();
        modal_window(
            "vn_modal_support_report",
            RichText::new(tr("Báo cáo hỗ trợ", "Support report")).color(p.green_deep),
            false,
            false,
            720.0,
            ctx,
            p.surface,
            p.green,
        )
        .default_width(660.0)
        .show(ctx, |ui| {
            ui.add(
                egui::Label::new(
                    RichText::new(tr("📋 Xem trước Báo cáo hỗ trợ (đã che toàn bộ token)", "📋 Support Report Preview (all tokens redacted)"))
                        .size(14.5)
                        .strong()
                        .color(p.green_deep),
                )
                .wrap(),
            );
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let btn_wrap = if ctx.screen_rect().width() >= 240.0 {
                    egui::TextWrapMode::Extend
                } else {
                    egui::TextWrapMode::Wrap
                };
                if ui.add(btn_primary(tr("💾 Lưu file cục bộ (.txt)", "💾 Save local file (.txt)")).wrap_mode(btn_wrap)).clicked() {
                    let default_name = format!("vn-launcher-report-{}.txt", inst.mc_version);
                    if let Some(path) = rfd::FileDialog::new()
                        .set_file_name(&default_name)
                        .add_filter("Text File", &["txt"])
                        .save_file()
                    {
                        match fs::write(&path, &report_txt) {
                            Ok(_) => self.set_status(encode_msg("✓ Đã lưu báo cáo hỗ trợ tại {path}", "✓ Saved support report to {path}", &[("path", &path.display().to_string())])),
                            Err(e) => self.set_status(encode_msg("Lỗi lưu báo cáo: {err}", "Failed to save report: {err}", &[("err", &e.to_string())])),
                        }
                    }
                }
                if ui.add(btn_soft(tr("📋 Sao chép", "📋 Copy")).wrap_mode(btn_wrap)).clicked() {
                    ctx.output_mut(|o| o.copied_text = report_txt.clone());
                    self.set_status(encode_msg("Đã sao chép báo cáo hỗ trợ (đã che token).", "Copied support report (tokens redacted).", &[]));
                }
                if ui.add(btn_soft(tr("✕ Đóng", "✕ Close")).wrap_mode(btn_wrap)).clicked() {
                    close_preview = true;
                }
            });
            ui.add_space(6.0);
            egui::Frame::none()
                .fill(p.green_mist)
                .rounding(Rounding::same(8.0))
                .inner_margin(egui::Margin::same(10.0))
                .show(ui, |ui| {
                    egui::ScrollArea::vertical()
                        .id_salt("vn_support_report_scroll")
                        .max_height((modal_body_max_height(ctx) - 20.0).clamp(140.0, 360.0))
                        .auto_shrink([false, true])
                        .show(ui, |ui| {
                            ui.add(egui::Label::new(RichText::new(&report_txt).monospace().size(11.0).color(p.text)).wrap());
                        });
                });
        });

        if close_preview || modal_escape_pressed(ctx) {
            self.support_report_preview = None;
        }
    }
}
