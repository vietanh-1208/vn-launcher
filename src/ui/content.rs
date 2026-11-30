use super::*;
use crate::config::ModLoader;
use crate::modrinth::{self, ContentKind, InstalledItem, FPS_PACK, IRIS_SLUG};
use crate::{fmt_count, ContentView};
use eframe::egui::{self, Align, Layout, RichText, Rounding, Stroke, Vec2};
use std::fs;
use std::sync::atomic::Ordering;

impl crate::App {
    pub(crate) fn content_tab(&mut self, ui: &mut egui::Ui) {
        let Some(inst) = self.selected() else {
            hint(ui, "Hãy tạo một phiên bản game trước.");
            return;
        };
        let gd = self.game_dir(&inst.id);
        let busy = self.busy.load(Ordering::SeqCst);

        card(ui, |ui| {
            ui.horizontal(|ui| {
                let p = pal();
                for kind in [ContentKind::Mod, ContentKind::ResourcePack, ContentKind::Shader, ContentKind::Modpack] {
                    let sel = self.content_kind == kind;
                    let b = egui::Button::new(RichText::new(kind.label()).strong().color(if sel { p.on_accent } else { p.green_dark }))
                        .fill(if sel { p.green } else { p.green_soft })
                        .stroke(Stroke::NONE)
                        .rounding(Rounding::same(8.0))
                        .min_size(Vec2::new(110.0, 34.0));
                    if ui.add(b).clicked() && !sel {
                        self.content_kind = kind;
                        if kind == ContentKind::Modpack {
                            self.content_view = ContentView::Browse;
                        }
                        self.needs_refresh = true;
                        self.search_results.lock().map(|mut r| r.clear()).ok();
                        self.search();
                    }
                }
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(btn_soft("Mở thư mục")).clicked() {
                        self.open_folder(gd.join(self.content_kind.folder()));
                    }
                    if ui.add(btn_soft("+ Thêm file từ máy")).clicked() {
                        let ext = self.content_kind.file_ext();
                        if self.content_kind == ContentKind::Modpack {
                            if let Some(file) = rfd::FileDialog::new().add_filter("Modrinth Modpack", &["mrpack"]).pick_file() {
                                self.install_local_mrpack(file);
                            }
                        } else if let Some(files) = rfd::FileDialog::new().add_filter(ext, &[ext]).pick_files() {
                            let dir = gd.join(self.content_kind.folder());
                            let _ = fs::create_dir_all(&dir);
                            for f in files {
                                if let Some(n) = f.file_name() {
                                    let _ = fs::copy(&f, dir.join(n));
                                }
                            }
                            self.needs_refresh = true;
                            self.content_view = ContentView::Installed;
                        }
                    }
                });
            });
            ui.add_space(10.0);
            ui.horizontal(|ui| {
                for (view, label) in [
                    (ContentView::Installed, format!("Đã cài trong máy ({})", self.installed.len())),
                    (ContentView::Browse, "Tìm thêm trên Modrinth".to_string()),
                ] {
                    if ui.selectable_label(self.content_view == view, RichText::new(label).size(14.0).strong()).clicked() {
                        self.content_view = view;
                        self.needs_refresh = true;
                        if view == ContentView::Browse && self.search_results.lock().map(|r| r.is_empty()).unwrap_or(true) {
                            self.search();
                        }
                    }
                }
            });
        });
        ui.add_space(12.0);

        if self.content_kind == ContentKind::Mod {
            self.render_optimize_feedback_ui(ui, &inst, busy);
        }

        let opt_elig = self.optimize_eligibility(&inst);
        let can_undo_opt = crate::optimize_pack::can_undo_optimize(&gd);

        if self.content_kind == ContentKind::Mod && inst.loader == ModLoader::Vanilla {
            card(ui, |ui| {
                match &opt_elig {
                    crate::optimize_pack::OptimizeEligibility::DisabledVanilla { reason } => {
                        ui.horizontal_wrapped(|ui| {
                            hint(ui, reason);
                            if ui.add_enabled(!busy, btn_primary("⚡ Chọn Loader & Cài Mod Tối Ưu")).clicked() {
                                self.install_pack(FPS_PACK, "Bộ Mod Tối Ưu");
                            }
                        });
                    }
                    crate::optimize_pack::OptimizeEligibility::DisabledOutOfScope { reason }
                    | crate::optimize_pack::OptimizeEligibility::DisabledModpack { reason, .. }
                    | crate::optimize_pack::OptimizeEligibility::DisabledUnsupported { reason }
                    | crate::optimize_pack::OptimizeEligibility::DisabledUnverified { reason } => {
                        let lbl = if matches!(opt_elig, crate::optimize_pack::OptimizeEligibility::DisabledUnsupported { .. }) {
                            "⚡ Tự động cài Mod Tối Ưu (Chưa hỗ trợ)"
                        } else {
                            "⚡ Tự động cài Mod Tối Ưu (Đã khoá)"
                        };
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(false, btn_soft(lbl)).clicked() {}
                            hint(ui, reason);
                        });
                    }
                    _ => {}
                }
            });
            ui.add_space(10.0);
        }
        if self.content_kind == ContentKind::Modpack {
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    title(ui, "📦 Nhập Modpack chuẩn .mrpack (Modrinth)");
                    pill(ui, "Nguồn: Modrinth");
                    if let Some(pack_name) = crate::optimize_pack::is_modpack_instance(&gd) {
                        pill(ui, &format!("✓ Đang dùng Modpack: {}", pack_name));
                    }
                });
                ui.add_space(4.0);
                hint(
                    ui,
                    "Đọc modrinth.index.json, cài đúng phiên bản Minecraft, loader (Fabric / NeoForge / Forge), kiểm tra hash SHA-1/SHA-512 & overrides. Thư mục mods/ chép thủ công không được coi là modpack; bản v2.6.0 chỉ hỗ trợ Modrinth (chưa hỗ trợ CurseForge).",
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(!busy, btn_primary("📂 Nhập file .mrpack từ máy")).clicked() {
                        if let Some(file) = rfd::FileDialog::new()
                            .add_filter("Modpack (.mrpack / .zip)", &["mrpack", "zip"])
                            .pick_file()
                        {
                            self.install_local_mrpack(file);
                        }
                    }
                    if ui.add_enabled(!busy, btn_soft("🔍 Tải Modpack trên Modrinth")).clicked() {
                        self.content_view = ContentView::Browse;
                        self.search();
                    }
                });
            });
            ui.add_space(10.0);
        }
        if self.content_kind == ContentKind::Shader && !modrinth::has_mod(&gd, "iris") {
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let supports_iris = crate::optimize_pack::profile_supports_iris(
                        &self.config.shared_dir(),
                        &inst.mc_version,
                        inst.loader,
                    );
                    if supports_iris {
                        hint(ui, "Shader cần mod Iris (kèm Sodium) để chạy.");
                        if ui.add_enabled(!busy, btn_primary("Cài Iris")).clicked() {
                            self.install_content(ContentKind::Mod, IRIS_SLUG.into(), "Iris Shaders".into());
                        }
                    } else {
                        hint(
                            ui,
                            &format!(
                                "Tổ hợp MC {} · {} dùng gói tối ưu KHÔNG có Shader (đã loại Iris để giữ ổn định với Sodium trên bản loader này — không tự gợi ý cài Iris).",
                                inst.mc_version,
                                inst.loader.label()
                            ),
                        );
                        if ui.add_enabled(false, btn_soft("Cài Iris (Không hỗ trợ bộ này)")).clicked() {}
                    }
                });
            });
            ui.add_space(10.0);
        }
        if self.content_kind == ContentKind::ResourcePack || self.content_kind == ContentKind::Shader {
            let installed_snapshot = self.installed.clone();
            let list = if self.content_kind == ContentKind::ResourcePack {
                self.famous_packs.lock().map(|g| g.clone()).unwrap_or_default()
            } else {
                self.famous_shaders.lock().map(|g| g.clone()).unwrap_or_default()
            };
            let (card_title, card_hint, id_salt) = if self.content_kind == ContentKind::ResourcePack {
                (
                    "🎨 Gói Tài Nguyên (Resource Pack) Nổi Tiếng",
                    "Tổng hợp các Resource Pack nổi tiếng nhất (Fresh Animations, Faithful 32x/64x, Bare Bones, Dark Mode...) — bấm + Cài là dùng ngay.",
                    "famous_packs_list",
                )
            } else {
                (
                    "✨ Shader Đẹp & Nhẹ Nổi Tiếng",
                    "Từ MakeUp Ultra Fast (siêu nhẹ cho máy yếu) tới Complementary Reimagined / Unbound / BSL / Photon — tự động tương thích Iris.",
                    "famous_shaders_list",
                )
            };
            let have_count = list
                .iter()
                .filter(|item| installed_snapshot.iter().any(|i| modrinth::matches_mod_slug(&i.name, &item.slug)))
                .count();
            let mut pick_install: Option<(String, String)> = None;
            card(ui, |ui| {
                let p = pal();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new(card_title).size(16.0).strong().color(p.text));
                    pill(ui, &format!("Đã cài {}/{}", have_count, list.len()));
                });
                ui.add_space(4.0);
                hint(ui, card_hint);
                ui.add_space(6.0);
                egui::CollapsingHeader::new(
                    RichText::new(format!("Danh sách {} lựa chọn nổi tiếng (bấm + Cài)", list.len()))
                        .size(13.5)
                        .strong()
                        .color(p.green_dark),
                )
                .id_salt(id_salt)
                .default_open(true)
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    for entry in &list {
                        let already = installed_snapshot
                            .iter()
                            .any(|i| modrinth::matches_mod_slug(&i.name, &entry.slug));
                        egui::Frame::none()
                            .fill(p.green_mist)
                            .stroke(Stroke::new(1.0_f32, p.border))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new(&entry.name).size(13.5).strong().color(p.text));
                                        ui.label(RichText::new(&entry.desc).size(12.0).color(p.muted));
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if already {
                                            pill(ui, "✓ Đã cài");
                                        } else if ui.add_enabled(!busy, btn_primary("+ Cài")).clicked() {
                                            pick_install = Some((entry.slug.clone(), entry.name.clone()));
                                        }
                                    });
                                });
                            });
                        ui.add_space(4.0);
                    }
                });
            });
            ui.add_space(10.0);
            if let Some((slug, title)) = pick_install {
                self.install_content(self.content_kind, slug, title);
            }
        }
        if self.content_kind == ContentKind::Mod && inst.loader != ModLoader::Vanilla {
            let installed_snapshot = self.installed.clone();
            let pack_view = crate::optimize_pack::build_content_pack_view(
                &self.config.shared_dir(),
                &inst.mc_version,
                inst.loader,
            );
            let have_count = pack_view
                .required_mods
                .iter()
                .filter(|item| {
                    installed_snapshot
                        .iter()
                        .any(|i| crate::optimize_pack::installed_matches_pinned_slug(i, &item.slug))
                })
                .count();
            let mut single_install: Option<(String, String)> = None;
            let mut toggle_item: Option<InstalledItem> = None;
            let mut pack_install = false;
            let mut undo_pack = false;

            let (can_auto_opt, auto_opt_label, auto_opt_note) = match &opt_elig {
                crate::optimize_pack::OptimizeEligibility::Eligible(_) => (
                    !busy,
                    if have_count > 0 {
                        format!("⚡ Xem trước & Cập nhật Mod Tối Ưu ({})", inst.loader.label())
                    } else {
                        format!("⚡ Xem trước & Tự động cài Mod Tối Ưu ({})", inst.loader.label())
                    },
                    format!(
                        "Tổ hợp MC {} · {} đã sẵn sàng: tải vào vùng tạm, kiểm tra metadata JAR/dependency và cho xem trước Thêm/Thay thế/Gỡ trước khi ghi vào mods/.",
                        inst.mc_version, inst.loader.label()
                    ),
                ),
                crate::optimize_pack::OptimizeEligibility::DisabledOutOfScope { reason } => (
                    false,
                    "⚡ Tự động cài Mod Tối Ưu (Ngoài 1.21.11–26.3)".to_string(),
                    reason.clone(),
                ),
                crate::optimize_pack::OptimizeEligibility::DisabledModpack { reason, .. } => (
                    false,
                    "⚡ Tự động cài Mod Tối Ưu (Khoá cho Modpack)".to_string(),
                    reason.clone(),
                ),
                crate::optimize_pack::OptimizeEligibility::DisabledUnsupported { reason } => (
                    false,
                    format!("⚡ Tự động cài Mod Tối Ưu ({} · Chưa hỗ trợ)", inst.loader.label()),
                    reason.clone(),
                ),
                crate::optimize_pack::OptimizeEligibility::DisabledUnverified { reason }
                | crate::optimize_pack::OptimizeEligibility::DisabledVanilla { reason } => (
                    false,
                    format!("⚡ Tự động cài Mod Tối Ưu ({} · Chưa xác minh)", inst.loader.label()),
                    reason.clone(),
                ),
            };

            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let p = pal();
                    ui.label(
                        RichText::new(format!("⚡ Tự Động Cài Mod Tối Ưu ({} · MC {})", inst.loader.label(), inst.mc_version))
                            .size(16.0)
                            .strong()
                            .color(p.text),
                    );
                    if !pack_view.required_mods.is_empty() {
                        pill(ui, &format!("Đã có {}/{} mod", have_count, pack_view.required_mods.len()));
                        if pack_view.no_shader_reason.is_some() {
                            pill(ui, "Không có Shader (bỏ Iris)");
                        }
                    } else if pack_view.unsupported {
                        pill(ui, "Chưa hỗ trợ");
                    } else if pack_view.out_of_scope {
                        pill(ui, "Ngoài phạm vi 1.21.11–26.3");
                    }
                });
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add_enabled(can_auto_opt, btn_primary(&auto_opt_label)).clicked() {
                        pack_install = true;
                    }
                    if can_undo_opt && ui.add_enabled(!busy, btn_soft("↩ Hoàn tác bộ mod vừa cài")).clicked() {
                        undo_pack = true;
                    }
                });
                ui.add_space(4.0);
                hint(ui, &auto_opt_note);
                if let Some(ref ns_note) = pack_view.no_shader_reason {
                    ui.add_space(4.0);
                    notice(ui, ns_note);
                }

                if !pack_view.required_mods.is_empty() {
                    ui.add_space(6.0);
                    let p = pal();
                    egui::CollapsingHeader::new(
                        RichText::new(format!(
                            "Danh sách {} mod theo profile {} · MC {} (bật/tắt hoặc cài lẻ)",
                            pack_view.required_mods.len(),
                            inst.loader.label(),
                            inst.mc_version
                        ))
                        .size(13.5)
                        .strong()
                        .color(p.green_dark),
                    )
                    .id_salt("java_opt_pack_list")
                    .default_open(true)
                    .show(ui, |ui| {
                        ui.add_space(4.0);
                        for entry in &pack_view.required_mods {
                            let found = installed_snapshot
                                .iter()
                                .find(|i| crate::optimize_pack::installed_matches_pinned_slug(i, &entry.slug))
                                .cloned();
                            egui::Frame::none()
                                .fill(p.green_mist)
                                .stroke(Stroke::new(1.0_f32, p.border))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(egui::Margin::symmetric(12.0, 7.0))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.set_max_width(ui.available_width() - 160.0);
                                            ui.horizontal(|ui| {
                                                ui.label(RichText::new(&entry.display_name).size(13.5).strong().color(p.text));
                                                if let Some(ref item) = found {
                                                    let st = if item.enabled { "✓ Đang bật" } else { "Đã tắt" };
                                                    let col = if item.enabled { p.green_dark } else { p.muted };
                                                    ui.label(RichText::new(format!("({} · {})", st, item.name)).size(11.5).color(col));
                                                }
                                            });
                                            ui.label(RichText::new(&entry.desc).size(12.0).color(p.muted));
                                        });
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if let Some(item) = found {
                                                if ui.add(btn_soft(if item.enabled { "Tắt" } else { "Bật" })).clicked() {
                                                    toggle_item = Some(item);
                                                }
                                            } else if ui.add_enabled(!busy, btn_primary("+ Cài")).clicked() {
                                                single_install = Some((entry.slug.clone(), entry.display_name.clone()));
                                            }
                                        });
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    });
                } else if pack_view.unsupported {
                    ui.add_space(6.0);
                    hint(
                        ui,
                        "Không hiển thị danh sách hay nút cài đặt bộ mod tối ưu cho tổ hợp chưa hỗ trợ này. Bạn vẫn có thể cài mod thủ công hợp lệ ở mục Mod Nổi Tiếng hoặc Tìm thêm trên Modrinth bên dưới.",
                    );
                }

                if !pack_view.optional_mods.is_empty() {
                    ui.add_space(6.0);
                    let p = pal();
                    egui::CollapsingHeader::new(
                        RichText::new(format!(
                            "Mod tuỳ chọn mở rộng tầm nhìn ({} lựa chọn — tách khỏi bộ tối ưu bắt buộc)",
                            pack_view.optional_mods.len()
                        ))
                        .size(13.0)
                        .strong()
                        .color(p.muted),
                    )
                    .id_salt("java_opt_optional_list")
                    .default_open(false)
                    .show(ui, |ui| {
                        ui.add_space(4.0);
                        for opt in &pack_view.optional_mods {
                            let found = installed_snapshot
                                .iter()
                                .find(|i| crate::optimize_pack::installed_matches_pinned_slug(i, &opt.slug))
                                .cloned();
                            egui::Frame::none()
                                .fill(p.green_mist)
                                .stroke(Stroke::new(1.0_f32, p.border))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(egui::Margin::symmetric(12.0, 7.0))
                                .show(ui, |ui| {
                                    ui.horizontal(|ui| {
                                        ui.vertical(|ui| {
                                            ui.set_max_width(ui.available_width() - 160.0);
                                            ui.label(RichText::new(&opt.display_name).size(13.5).strong().color(p.text));
                                            ui.label(RichText::new(&opt.desc).size(12.0).color(p.muted));
                                        });
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if let Some(item) = found {
                                                if ui.add(btn_soft(if item.enabled { "Tắt" } else { "Bật" })).clicked() {
                                                    toggle_item = Some(item);
                                                }
                                            } else if ui.add_enabled(!busy, btn_soft("+ Cài tuỳ chọn")).clicked() {
                                                single_install = Some((opt.slug.clone(), opt.display_name.clone()));
                                            }
                                        });
                                    });
                                });
                            ui.add_space(4.0);
                        }
                    });
                }
            });
            ui.add_space(10.0);

            let famous_list = self.famous_mods.lock().map(|g| g.clone()).unwrap_or_default();
            let famous_have = famous_list
                .iter()
                .filter(|fm| installed_snapshot.iter().any(|i| modrinth::matches_mod_slug(&i.name, &fm.slug)))
                .count();
            card(ui, |ui| {
                let p = pal();
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("⭐ Mod Nổi Tiếng Được Yêu Thích").size(16.0).strong().color(p.text));
                    pill(ui, &format!("Đã cài {}/{} mod", famous_have, famous_list.len()));
                });
                ui.add_space(4.0);
                hint(
                    ui,
                    &format!(
                        "Tổng hợp các mod nổi tiếng nhất (JEI, Xaero's Minimap, World Map, Jade, Zoomify, Continuity, 3D Skin, Sound Physics...) — tự đồng bộ danh sách mới từ GitHub & chạy chuẩn trên Minecraft {}.",
                        inst.mc_version
                    ),
                );
                ui.add_space(6.0);
                egui::CollapsingHeader::new(
                    RichText::new(format!(
                        "Danh sách {} Mod Nổi Tiếng (bấm + Cài hoặc bật/tắt)",
                        famous_list.len()
                    ))
                    .size(13.5)
                    .strong()
                    .color(p.green_dark),
                )
                .id_salt("famous_mods_list")
                .default_open(false)
                .show(ui, |ui| {
                    ui.add_space(4.0);
                    for fm in &famous_list {
                        let found = installed_snapshot
                            .iter()
                            .find(|i| modrinth::matches_mod_slug(&i.name, &fm.slug))
                            .cloned();
                        egui::Frame::none()
                            .fill(p.green_mist)
                            .stroke(Stroke::new(1.0_f32, p.border))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                            .show(ui, |ui| {
                                ui.horizontal(|ui| {
                                    ui.vertical(|ui| {
                                        ui.label(RichText::new(&fm.name).size(13.5).strong().color(p.text));
                                        ui.label(RichText::new(&fm.desc).size(12.0).color(p.muted));
                                    });
                                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                        if let Some(item) = found {
                                            if item.enabled {
                                                pill(ui, "Đang bật");
                                            } else {
                                                pill(ui, "Đang tắt");
                                            }
                                            if ui.add(btn_soft(if item.enabled { "Tắt" } else { "Bật" })).clicked() {
                                                toggle_item = Some(item);
                                            }
                                        } else if ui.add_enabled(!busy, btn_primary("+ Cài")).clicked() {
                                            single_install = Some((fm.slug.clone(), fm.name.clone()));
                                        }
                                    });
                                });
                            });
                        ui.add_space(4.0);
                    }
                });
            });
            ui.add_space(10.0);

            if pack_install {
                self.install_pack(FPS_PACK, "Bộ Mod Tối Ưu");
            }
            if undo_pack {
                self.undo_optimize_for(&inst.id);
            }
            if let Some((slug, title)) = single_install {
                self.install_content(ContentKind::Mod, slug, title);
            }
            if let Some(item) = toggle_item {
                let _ = modrinth::toggle_mod(&item);
                self.needs_refresh = true;
            }
        }

        match self.content_view {
            ContentView::Browse => {
                card(ui, |ui| {
                    ui.horizontal(|ui| {
                        let edit = ui.add(
                            egui::TextEdit::singleline(&mut self.search_query)
                                .desired_width(ui.available_width() - 120.0)
                                .hint_text(format!("Tìm {} cho Minecraft {}...", self.content_kind.label().to_lowercase(), inst.mc_version)),
                        );
                        let enter = edit.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                        if ui.add(btn_primary("Tìm kiếm")).clicked() || enter {
                            self.search();
                        }
                    });
                });
                ui.add_space(10.0);
                if self.searching.load(Ordering::SeqCst) {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        hint(ui, "Đang tìm trên Modrinth...");
                    });
                }
                let hits = self.search_results.lock().map(|r| r.clone()).unwrap_or_default();
                let loader_slug = inst.loader.modrinth_slug();
                let mut install: Option<(String, String)> = None;
                for hit in hits {
                    let already = self.installed.iter().any(|i| i.name.to_lowercase().replace('-', "").contains(&hit.slug.to_lowercase().replace('-', "")));
                    let compatible = hit.supports_instance(self.content_kind, &inst.mc_version, loader_slug);
                    let compat_text = hit.compatibility_label(self.content_kind, &inst.mc_version, loader_slug);
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            if let Some(tex) = self.icon_cache.get(&hit.project_id) {
                                ui.add(egui::Image::new((tex.id(), Vec2::splat(42.0))).rounding(Rounding::same(8.0)));
                            } else {
                                let initial = hit
                                    .title
                                    .chars()
                                    .find(|c| c.is_alphanumeric())
                                    .unwrap_or('M')
                                    .to_uppercase()
                                    .to_string();
                                let p = pal();
                                egui::Frame::none()
                                    .fill(p.green_soft)
                                    .rounding(Rounding::same(8.0))
                                    .show(ui, |ui| {
                                        ui.allocate_ui_with_layout(
                                            Vec2::splat(42.0),
                                            Layout::centered_and_justified(egui::Direction::TopDown),
                                            |ui| {
                                                ui.label(RichText::new(initial).size(18.0).strong().color(p.green_dark));
                                            },
                                        );
                                    });
                            }
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                let p = pal();
                                ui.set_max_width((ui.available_width() - 180.0).max(200.0));
                                ui.horizontal_wrapped(|ui| {
                                    ui.label(RichText::new(&hit.title).size(15.0).strong().color(p.text));
                                    pill(ui, "Nguồn: Modrinth");
                                    if let Some(ref lv) = hit.latest_version {
                                        if !lv.trim().is_empty() {
                                            ui.label(RichText::new(format!("v{}", lv)).size(11.5).color(p.green_dark));
                                        }
                                    }
                                    ui.label(RichText::new(format!("bởi {} · {} lượt tải", hit.author, fmt_count(hit.downloads))).size(12.0).color(p.muted));
                                });
                                ui.label(RichText::new(&hit.description).size(12.5).color(p.muted));
                                ui.label(
                                    RichText::new(&compat_text)
                                        .size(11.5)
                                        .color(if compatible { p.green_dark } else { p.red }),
                                );
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if already {
                                    pill(ui, "Đã cài");
                                } else if !compatible {
                                    let _ = ui.add_enabled(false, btn_soft("Không hỗ trợ"));
                                } else if ui.add_enabled(!busy, btn_primary("Cài đặt")).clicked() {
                                    install = Some((hit.slug.clone(), hit.title.clone()));
                                }
                            });
                        });
                    });
                    ui.add_space(8.0);
                }
                if let Some((slug, t)) = install {
                    self.install_content(self.content_kind, slug, t);
                }
            }
            ContentView::Installed => {
                if self.installed.is_empty() {
                    card(ui, |ui| {
                        title(ui, "Chưa có gì ở đây");
                        hint(ui, "Tìm & tải ở mục bên cạnh, hoặc kéo-thả file vào cửa sổ launcher.");
                    });
                }
                let items = self.installed.clone();
                for item in items {
                    let friendly = if self.content_kind == ContentKind::Mod {
                        item.display_name
                            .as_deref()
                            .map(|dn| match &item.version {
                                Some(v) if !v.is_empty() && !v.starts_with("${") => format!("{} ({})", dn, v),
                                _ => dn.to_string(),
                            })
                            .or_else(|| modrinth::describe_mod_file(&item.name).map(String::from))
                    } else {
                        None
                    };
                    card(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.vertical(|ui| {
                                let p = pal();
                                ui.set_max_width(ui.available_width() - 140.0);
                                if let Some(ref desc) = friendly {
                                    ui.label(RichText::new(desc).size(14.0).strong().color(if item.enabled { p.text } else { p.muted }));
                                } else {
                                    ui.label(RichText::new(&item.name).size(14.0).strong().color(if item.enabled { p.text } else { p.muted }));
                                }
                                let info = if item.is_dir { "Thư mục".to_string() } else { format!("{} KB", item.size_kb) };
                                let state = if item.enabled { "Đang bật" } else { "Đã tắt" };
                                let loader_tag = item.loader_hint.as_deref().map(|l| format!(" · {}", l)).unwrap_or_default();
                                ui.label(
                                    RichText::new(format!("{} · {}{} · File: {}", state, info, loader_tag, item.name))
                                        .size(12.0)
                                        .color(if item.enabled { p.green_dark } else { p.muted }),
                                );
                                if let Some(ref mod_desc) = item.description {
                                    if !mod_desc.is_empty() {
                                        hint(ui, mod_desc);
                                    }
                                }
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(btn_danger("Xoá")).clicked() {
                                    let _ = modrinth::delete_item(&item);
                                    self.needs_refresh = true;
                                }
                                if self.content_kind == ContentKind::Mod && ui.add(btn_soft(if item.enabled { "Tắt" } else { "Bật" })).clicked() {
                                    let _ = modrinth::toggle_mod(&item);
                                    self.needs_refresh = true;
                                }
                            });
                        });
                    });
                    ui.add_space(6.0);
                }
            }
        }
    }

    // ---------------- WORLDS & BACKUP ----------------
}
