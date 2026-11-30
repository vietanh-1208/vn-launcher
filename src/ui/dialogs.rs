use super::*;
use crate::config::{InstanceConfig, ModLoader};
use crate::modrinth::FPS_PACK;
use crate::optimizer;
use crate::{remove_dir_retry, Tab};
use eframe::egui::{self, Align2, RichText, Rounding, Vec2};
use std::sync::atomic::Ordering;

impl crate::App {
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
        egui::Window::new(RichText::new("Tạo phiên bản mới").strong().color(p.text))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .open(&mut open)
            .frame(egui::Frame::window(&ctx.style()).fill(p.surface).rounding(Rounding::same(14.0)).inner_margin(egui::Margin::same(20.0)))
            .show(ctx, |ui| {
                egui::Grid::new("create_grid").num_columns(2).spacing([16.0, 12.0]).show(ui, |ui| {
                    ui.label(RichText::new("Tên").color(p.muted));
                    ui.add(egui::TextEdit::singleline(&mut self.new_name).desired_width(240.0).hint_text(format!("Minecraft {}", self.new_version)));
                    ui.end_row();
                    ui.label(RichText::new("Phiên bản").color(p.muted));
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
                    ui.label(RichText::new("Bộ nạp mod").color(p.muted));
                    ui.horizontal(|ui| {
                        ui.selectable_value(&mut self.new_loader, ModLoader::Fabric, "Fabric");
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
                    ui.end_row();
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
                    ui.label(RichText::new("Mod tối ưu").color(p.muted));
                    let opt_btn = if can_opt {
                        if self.new_install_fps {
                            btn_primary(&format!("✓ Đã bật: Tự cài Mod Tối Ưu cho bản {}", self.new_version))
                        } else {
                            btn_soft(&format!("⚡ Nhấn để Tự cài Mod Tối Ưu cho bản {}", self.new_version))
                        }
                    } else if scope != crate::mojang::OptimizeVersionScope::InSupportedReleaseRange {
                        btn_soft("Chỉ tự động cài mod tối ưu cho bản chính thức 1.21.11 – 26.3")
                    } else {
                        btn_soft("Tổ hợp này đang ở trạng thái Chưa xác minh")
                    };
                    if ui.add_enabled(can_opt, opt_btn).clicked() {
                        self.new_install_fps = !self.new_install_fps;
                    }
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
                    hint(
                        ui,
                        &format!(
                            "Đã bật: Sẽ cho xem trước & cài Bộ Mod Tối Ưu xác minh đúng cho {} ({}) ngay khi bấm Tạo.",
                            self.new_version,
                            self.new_loader.label()
                        ),
                    );
                } else {
                    hint(
                        ui,
                        "Bấm \"+ Tạo phiên bản\" để tạo instance mới; ngoài phạm vi 1.21.11–26.3 hoặc chưa xác minh vẫn chạy & cài mod Modrinth thủ công bình thường.",
                    );
                }
                ui.add_space(10.0);
                ui.horizontal(|ui| {
                    if ui.add(btn_primary("+ Tạo phiên bản")).clicked() {
                        create = true;
                    }
                    if opt_after
                        && ui
                            .add(btn_soft(&format!("⚡ Tạo & Xem trước Bộ Tối Ưu ({})", self.new_version)))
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
            let should_install_pack = create_with_mods || (create_opt_eligible && self.new_install_fps);
            self.config.selected_instance_id = inst.id.clone();
            let gd = self.config.instance_dir(&inst.id).join(".minecraft");
            let _ = optimizer::prepare_game_dir(&gd);
            self.config.instances.push(inst);
            self.save();
            self.needs_refresh = true;
            self.tab = Tab::Home;
            open = false;
            if should_install_pack {
                self.install_pack(FPS_PACK, "Bộ Mod Tối Ưu");
            }
        }
        self.show_create = open;
    }

    pub(crate) fn delete_dialog(&mut self, ctx: &egui::Context) {
        let Some(id) = self.confirm_delete.clone() else { return };
        let name = self.config.instances.iter().find(|i| i.id == id).map(|i| i.name.clone()).unwrap_or_default();
        let mut close = false;
        let mut confirm = false;
        let p = pal();
        egui::Window::new(RichText::new("Xoá phiên bản?").strong().color(p.red))
            .collapsible(false)
            .resizable(false)
            .anchor(Align2::CENTER_CENTER, [0.0, 0.0])
            .frame(egui::Frame::window(&ctx.style()).fill(p.surface).rounding(Rounding::same(14.0)).inner_margin(egui::Margin::same(20.0)))
            .show(ctx, |ui| {
                ui.label(RichText::new(format!("Bạn chắc chắn muốn xoá \"{}\"?", name)).color(p.text));
                ui.add_space(6.0);
                ui.label(RichText::new("Sẽ bị XOÁ vĩnh viễn (chỉ của phiên bản này):").strong().color(p.red));
                hint(ui, &format!("• Thư mục {}", self.config.instance_dir(&id).display()));
                hint(ui, "• Thế giới (saves), mod, resource pack, shader, ảnh chụp, cài đặt game của phiên bản này");
                ui.add_space(6.0);
                ui.label(RichText::new("Được GIỮ LẠI:").strong().color(p.green));
                hint(ui, "• Dữ liệu Minecraft dùng chung (shared: thư viện, assets, bản game gốc)");
                hint(ui, "• Java đã tải (runtimes), tài khoản đăng nhập, các phiên bản khác");
                hint(ui, "Mẹo: muốn giữ thế giới, hãy sao chép thư mục saves ra ngoài trước khi xoá.");
                ui.add_space(12.0);
                ui.horizontal(|ui| {
                    if ui.add(btn_soft("Huỷ")).clicked() {
                        close = true;
                    }
                    let del = egui::Button::new(RichText::new("Xoá vĩnh viễn").strong().color(p.on_accent)).fill(p.red_fill).rounding(Rounding::same(8.0)).min_size(Vec2::new(0.0, 30.0));
                    if ui.add(del).clicked() {
                        confirm = true;
                    }
                });
            });
        if confirm {
            if self.game_running.load(Ordering::SeqCst) || self.busy.load(Ordering::SeqCst) {
                self.set_status("Hãy đóng game (hoặc chờ tải xong) trước khi xoá phiên bản.");
            } else if id.trim().is_empty() || id.contains("..") || id.contains('/') || id.contains('\\') {
                self.set_status("Mã phiên bản không hợp lệ, không xoá.");
            } else if let Err(e) = remove_dir_retry(&self.config.instance_dir(&id)) {
                self.set_status(format!("Không xoá được thư mục (có thể đang bị mở): {}", e));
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
                self.set_status(format!("Đã xoá phiên bản \"{}\".", name));
            }
            close = true;
        }
        if close {
            self.confirm_delete = None;
        }
    }
}
