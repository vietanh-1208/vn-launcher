use super::store::ContentSubTab;
use super::*;
use crate::config::{InstanceConfig, ModLoader};
use crate::modrinth::{self, ContentKind, InstalledItem, FPS_PACK, IRIS_SLUG};
use eframe::egui::{self, Align, Layout, RichText, Rounding, Stroke, Vec2};
use std::path::Path;
use std::sync::atomic::Ordering;

impl crate::App {
    pub(crate) fn content_tab(&mut self, ui: &mut egui::Ui) {
        let Some(inst) = self.selected() else {
            hint(ui, tr("Hãy tạo một phiên bản game trước.", "Please create a game instance first."));
            return;
        };
        let gd = self.game_dir(&inst.id);
        let busy = self.busy.load(Ordering::SeqCst);

        // Top section switcher: 3 distinct pillars in Mod & Gói
        egui::Frame::none()
            .fill(pal().surface)
            .rounding(Rounding::same(12.0))
            .inner_margin(egui::Margin::symmetric(16.0, 10.0))
            .stroke(Stroke::new(1.0_f32, pal().border))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let p = pal();
                let mut next_sub: Option<ContentSubTab> = None;
                let row_max_w = ui.available_width();
                ui.horizontal_wrapped(|ui| {
                    for sub in [
                        ContentSubTab::Store,
                        ContentSubTab::Installed,
                        ContentSubTab::OptimizeVn,
                    ] {
                        let sel = self.content_sub_tab == sub;
                        let wrap_mode = if row_max_w >= 170.0 {
                            egui::TextWrapMode::Extend
                        } else {
                            egui::TextWrapMode::Wrap
                        };
                        let b = egui::Button::new(
                            RichText::new(sub.label())
                                .strong()
                                .size(13.2)
                                .color(if sel { p.on_accent } else { p.green_dark }),
                        )
                        .fill(if sel { p.green } else { p.green_soft })
                        .stroke(Stroke::new(
                            1.0_f32,
                            if sel { p.green } else { p.border },
                        ))
                        .rounding(Rounding::same(9.0))
                        .wrap_mode(wrap_mode)
                        .min_size(Vec2::new(136.0_f32.min(row_max_w), 30.0));
                        if ui.add(b).clicked() && !sel {
                            next_sub = Some(sub);
                        }
                    }
                });
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(tr_fmt(
                            "Phiên bản đang chọn: {name} ({loader} · MC {mc})",
                            "Selected instance: {name} ({loader} · MC {mc})",
                            &[
                                ("name", &inst.name),
                                ("loader", inst.loader.label()),
                                ("mc", &inst.mc_version),
                            ],
                        ))
                        .size(12.0)
                        .color(p.muted),
                    )
                    .wrap(),
                );

                if let Some(sub) = next_sub {
                    self.content_sub_tab = sub;
                    match sub {
                        ContentSubTab::Store => {}
                        ContentSubTab::Installed => {
                            self.refresh_installed_now();
                        }
                        ContentSubTab::OptimizeVn => {
                            if self.content_kind != ContentKind::Mod {
                                self.content_kind = ContentKind::Mod;
                                self.refresh_installed_now();
                            }
                        }
                    }
                }
            });
        ui.add_space(8.0);

        match self.content_sub_tab {
            ContentSubTab::Store => {
                super::store::render_store_subtab(self, ui, &inst);
            }
            ContentSubTab::Installed => {
                self.render_installed_subtab(ui, &inst, &gd, busy);
            }
            ContentSubTab::OptimizeVn => {
                self.render_optimize_vn_subtab(ui, &inst, &gd, busy);
            }
        }
    }

    fn render_installed_subtab(
        &mut self,
        ui: &mut egui::Ui,
        inst: &InstanceConfig,
        gd: &Path,
        busy: bool,
    ) {
        card(ui, |ui| {
            let p = pal();
            let card_inner_w = ui.available_width();
            ui.horizontal_wrapped(|ui| {
                for kind in [
                    ContentKind::Mod,
                    ContentKind::ResourcePack,
                    ContentKind::Shader,
                    ContentKind::Modpack,
                ] {
                    let sel = self.content_kind == kind;
                    let wrap_mode = if card_inner_w >= 140.0 {
                        egui::TextWrapMode::Extend
                    } else {
                        egui::TextWrapMode::Wrap
                    };
                    let b = egui::Button::new(
                        RichText::new(kind.label())
                            .strong()
                            .color(if sel { p.on_accent } else { p.green_dark }),
                    )
                    .fill(if sel { p.green } else { p.green_soft })
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .wrap_mode(wrap_mode)
                    .min_size(Vec2::new(108.0_f32.min(card_inner_w), 32.0));
                    if ui.add(b).clicked() && !sel {
                        self.content_kind = kind;
                        self.last_import_report = None;
                        self.refresh_installed_now();
                    }
                }
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                let btn_wrap = if card_inner_w >= 180.0 {
                    egui::TextWrapMode::Extend
                } else {
                    egui::TextWrapMode::Wrap
                };
                if ui.add(btn_primary(tr("+ Thêm file từ máy", "+ Add local files")).wrap_mode(btn_wrap)).clicked() {
                    if self.content_kind == ContentKind::Modpack {
                        if let Some(file) = rfd::FileDialog::new()
                            .set_title(tr("Chọn file Modpack (.mrpack)", "Select Modpack file (.mrpack)"))
                            .add_filter("Modrinth Modpack (*.mrpack)", &["mrpack"])
                            .add_filter(tr("Tất cả file (*.*)", "All files (*.*)"), &["*"])
                            .pick_file()
                        {
                            self.install_local_mrpack(file);
                        } else {
                            self.set_status_for_instance(
                                &inst.id,
                                encode_msg("Đã huỷ chọn file Modpack — không thay đổi dữ liệu.", "Cancelled Modpack selection — no data changed.", &[]),
                            );
                        }
                    } else {
                        let (title, primary_label, exts): (&str, &str, &[&str]) =
                            match self.content_kind {
                                ContentKind::Mod => (
                                    tr("Chọn file Mod (.jar)", "Select Mod file (.jar)"),
                                    tr("Mod Minecraft (*.jar)", "Minecraft Mod (*.jar)"),
                                    &["jar"],
                                ),
                                ContentKind::ResourcePack => (
                                    tr("Chọn Gói tài nguyên (.zip)", "Select Resource Pack (.zip)"),
                                    tr("Gói tài nguyên (*.zip)", "Resource Pack (*.zip)"),
                                    &["zip"],
                                ),
                                ContentKind::Shader => (
                                    tr("Chọn Shader (.zip)", "Select Shader (.zip)"),
                                    tr("Shader Pack (*.zip)", "Shader Pack (*.zip)"),
                                    &["zip"],
                                ),
                                ContentKind::Modpack => (
                                    tr("Chọn Modpack", "Select Modpack"),
                                    "Modpack",
                                    &["mrpack"],
                                ),
                            };
                        let picked = rfd::FileDialog::new()
                            .set_title(title)
                            .add_filter(primary_label, exts)
                            .add_filter(tr("Tất cả file (*.*)", "All files (*.*)"), &["*"])
                            .pick_files()
                            .unwrap_or_default();
                        self.import_local_files_for_selected(self.content_kind, picked);
                    }
                }
                if ui.add(btn_soft(tr("Mở thư mục", "Open folder"))).clicked() {
                    self.open_folder(gd.join(self.content_kind.folder()));
                }
                if ui.add(btn_soft(tr("🔄 Làm mới", "🔄 Refresh"))).clicked() {
                    self.refresh_installed_now();
                }
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                super::store::small_chip(
                    ui,
                    &tr_fmt(
                        "Đã cài trong máy ({count})",
                        "Installed locally ({count})",
                        &[("count", &self.installed.len().to_string())],
                    ),
                    p.green_soft,
                    p.green_dark,
                    None,
                );
                ui.add(
                    egui::Label::new(
                        RichText::new(tr_fmt(
                            "Thư mục {folder}/ · Phiên bản đang chọn: {name} ({loader} · MC {mc})",
                            "Folder {folder}/ · Selected instance: {name} ({loader} · MC {mc})",
                            &[
                                ("folder", self.content_kind.folder()),
                                ("name", &inst.name),
                                ("loader", inst.loader.label()),
                                ("mc", &inst.mc_version),
                            ],
                        ))
                        .size(12.5)
                        .color(p.muted),
                    )
                    .wrap(),
                );
            });
            if self.content_kind == ContentKind::Mod {
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(tr(
                            "Lưu ý: '+ Thêm file từ máy' hoặc kéo-thả chỉ chép file mod (.jar) vào thư mục mods/ của phiên bản đang chọn — không tự cài hay thay đổi bộ nạp mod (Fabric / NeoForge / Forge).",
                            "Note: '+ Add local files' or drag-and-drop only copies mod (.jar) files into the selected instance's mods/ folder — it does not install or change the mod loader (Fabric / NeoForge / Forge).",
                        ))
                        .size(12.2)
                        .color(p.muted),
                    )
                    .wrap(),
                );
            }
        });
        ui.add_space(10.0);

        if self.content_kind == ContentKind::Mod {
            self.render_optimize_feedback_ui(ui, inst, busy);
        }

        if self.content_kind == ContentKind::Modpack {
            card(ui, |ui| {
                let p = pal();
                ui.horizontal_wrapped(|ui| {
                    title(ui, tr("📦 Nhập Modpack chuẩn .mrpack", "📦 Import .mrpack Modpack"));
                    if let Some(pack_name) = crate::optimize_pack::is_modpack_instance(gd) {
                        super::store::small_chip(
                            ui,
                            &tr_fmt("✓ Đang dùng Modpack: {name}", "✓ Using Modpack: {name}", &[("name", &pack_name)]),
                            p.green_soft,
                            p.green_dark,
                            None,
                        );
                    }
                });
                ui.add_space(4.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(tr(
                            "Đọc modrinth.index.json trong file .mrpack từ máy, cài đúng phiên bản Minecraft, loader (Fabric / NeoForge / Forge), kiểm tra hash SHA-1/SHA-512 & overrides. Thư mục mods/ chép thủ công không được coi là modpack.",
                            "Reads modrinth.index.json from a local .mrpack file, installs the exact Minecraft version and loader (Fabric / NeoForge / Forge), and verifies SHA-1/SHA-512 hashes & overrides. Manually copied mods/ folders are not treated as modpacks.",
                        ))
                        .size(12.3)
                        .color(pal().muted),
                    )
                    .wrap(),
                );
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if ui
                        .add_enabled(!busy, btn_primary(tr("📂 Nhập file .mrpack từ máy", "📂 Import local .mrpack file")))
                        .clicked()
                    {
                        if let Some(file) = rfd::FileDialog::new()
                            .set_title(tr("Chọn file Modpack (.mrpack / .zip)", "Select Modpack file (.mrpack / .zip)"))
                            .add_filter("Modpack (.mrpack / .zip)", &["mrpack", "zip"])
                            .pick_file()
                        {
                            self.install_local_mrpack(file);
                        } else {
                            self.set_status_for_instance(
                                &inst.id,
                                encode_msg("Đã huỷ chọn file Modpack — không thay đổi dữ liệu.", "Cancelled Modpack selection — no data changed.", &[]),
                            );
                        }
                    }
                });
            });
            ui.add_space(10.0);
        }

        if self.content_kind == ContentKind::Shader && !modrinth::has_shader_support_mod(gd) {
            card(ui, |ui| {
                ui.horizontal_wrapped(|ui| {
                    let supports_iris = crate::optimize_pack::profile_supports_iris(
                        &self.config.shared_dir(),
                        &inst.mc_version,
                        inst.loader,
                    );
                    if inst.loader == ModLoader::Vanilla {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr_fmt(
                                    "Phiên bản '{name}' đang chạy Vanilla (chưa có mod loader). File shader .zip được giữ trong shaderpacks/, nhưng game chỉ bật được shader khi chạy trên instance có mod loader kèm mod Iris (Fabric/NeoForge) hoặc Oculus (Forge). Launcher không tự đổi loader.",
                                    "Instance '{name}' is running Vanilla (no mod loader). Shader .zip files are kept in shaderpacks/, but shaders only work on a modded instance with Iris (Fabric/NeoForge) or Oculus (Forge). The launcher does not switch loaders automatically.",
                                    &[("name", &inst.name)],
                                ))
                                .size(12.3)
                                .color(pal().muted),
                            )
                            .wrap(),
                        );
                    } else if inst.loader == ModLoader::Forge {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr_fmt(
                                    "Instance Forge '{name}' (MC {mc}) hiện chưa có mod hỗ trợ Shader (như Oculus hoặc OptiFine) trong mods/. Bạn vẫn thêm được file shader .zip vào shaderpacks/, nhưng cần tự thêm mod hỗ trợ Shader tương ứng (launcher không tự thay bộ mod đang dùng).",
                                    "Forge instance '{name}' (MC {mc}) currently has no Shader support mod (such as Oculus or OptiFine) in mods/. You can still add shader .zip files to shaderpacks/, but you need to add a compatible Shader mod yourself (the launcher does not alter your mod setup).",
                                    &[("name", &inst.name), ("mc", &inst.mc_version)],
                                ))
                                .size(12.3)
                                .color(pal().muted),
                            )
                            .wrap(),
                        );
                    } else if supports_iris {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr(
                                    "Instance hiện chưa có mod Iris Shaders (kèm Sodium) trong mods/. Bạn có thể bấm 'Cài Iris' bên cạnh hoặc tự thêm file .jar phù hợp — launcher không tự thay đổi bộ mod khi bạn chỉ chép file .zip shader.",
                                    "This instance does not have Iris Shaders (with Sodium) in mods/ yet. You can click 'Install Iris' next to this or add a compatible .jar manually — the launcher does not modify your mods when you only copy a shader .zip.",
                                ))
                                .size(12.3)
                                .color(pal().muted),
                            )
                            .wrap(),
                        );
                        if ui.add_enabled(!busy, btn_primary(tr("Cài Iris", "Install Iris"))).clicked() {
                            self.install_content(
                                ContentKind::Mod,
                                IRIS_SLUG.into(),
                                "Iris Shaders".into(),
                            );
                        }
                    } else {
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr_fmt(
                                    "Tổ hợp MC {mc} · {loader} dùng gói tối ưu KHÔNG có Shader (đã loại Iris để giữ ổn định với Sodium trên bản loader này — không tự gợi ý cài Iris và không tự sửa bộ mod đang dùng).",
                                    "MC {mc} · {loader} uses the NO-Shader optimization pack (Iris is excluded for Sodium stability on this loader — Iris is not suggested and your mods are not modified).",
                                    &[("mc", &inst.mc_version), ("loader", inst.loader.label())],
                                ))
                                .size(12.3)
                                .color(pal().muted),
                            )
                            .wrap(),
                        );
                        if ui
                            .add_enabled(false, btn_soft(tr("Cài Iris (Không hỗ trợ bộ này)", "Install Iris (Unsupported for this pack)")))
                            .clicked()
                        {}
                    }
                });
            });
            ui.add_space(10.0);
        }

        let effective_java_major = if self.content_kind == ContentKind::Mod {
            crate::java::resolve_instance_java_info(
                &self.config.runtimes_dir(),
                &self.config.shared_dir(),
                &inst.mc_version,
                &inst.java_path,
                &self.config.custom_java_path,
            )
            .0
        } else {
            21
        };
        let mut java_reqs: std::collections::HashMap<std::path::PathBuf, (u32, Option<String>)> =
            std::collections::HashMap::new();
        let mut java_blockers: Vec<(String, u32, Option<String>)> = Vec::new();
        if self.content_kind == ContentKind::Mod {
            for item in &self.installed {
                if !item.is_dir {
                    if let Some(req) = crate::diagnostics::inspect_mod_java_requirement(
                        &item.path,
                        effective_java_major,
                        inst.loader,
                        &inst.mc_version,
                    ) {
                        if item.enabled {
                            java_blockers.push((item.name.clone(), req.0, req.1.clone()));
                        }
                        java_reqs.insert(item.path.clone(), req);
                    }
                }
            }
        }
        if !java_blockers.is_empty() {
            let p = pal();
            egui::Frame::none()
                .fill(p.error_soft)
                .stroke(Stroke::new(1.2_f32, p.error_border))
                .rounding(Rounding::same(10.0))
                .inner_margin(egui::Margin::same(12.0))
                .show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.add(
                        egui::Label::new(
                            RichText::new(tr_fmt(
                                "⚠ Phiên bản {mc} đang dùng Java {java} — hiện CHƯA SẴN SÀNG chạy ({count} mod đang bật yêu cầu Java cao hơn):",
                                "⚠ Minecraft {mc} is using Java {java} — NOT READY to launch ({count} enabled mod(s) require a newer Java):",
                                &[
                                    ("mc", &inst.mc_version),
                                    ("java", &effective_java_major.to_string()),
                                    ("count", &java_blockers.len().to_string()),
                                ],
                            ))
                            .size(13.2)
                            .strong()
                            .color(p.error_text),
                        )
                        .wrap(),
                    );
                    for (mname, req_j, ev) in &java_blockers {
                        let ev_txt = ev
                            .as_deref()
                            .map(|e| format!(" — {}", e))
                            .unwrap_or_default();
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr_fmt(
                                    "• {mod_name} yêu cầu Java {req}+{ev}",
                                    "• {mod_name} requires Java {req}+{ev}",
                                    &[
                                        ("mod_name", mname),
                                        ("req", &req_j.to_string()),
                                        ("ev", &ev_txt),
                                    ],
                                ))
                                .size(12.0)
                                .color(p.text),
                            )
                            .wrap(),
                        );
                    }
                    ui.add_space(4.0);
                    hint(
                        ui,
                        &tr_fmt(
                            "Lựa chọn: Giữ Java {java} bằng cách tắt/gỡ mod trên bên dưới, hoặc đổi Java riêng cho phiên bản này trong Cài đặt phiên bản -> Nâng cao (các phiên bản khác giữ nguyên; cần kiểm tra tương thích các mod còn lại).",
                            "Options: Keep Java {java} by disabling/removing the mod(s) below, or switch Java specifically for this instance in Instance Settings -> Advanced (other instances stay unchanged; verify compatibility of remaining mods).",
                            &[("java", &effective_java_major.to_string())],
                        ),
                    );
                });
            ui.add_space(10.0);
        }

        if self.installed.is_empty() {
            card(ui, |ui| {
                title(ui, tr("Chưa có gì ở đây", "Nothing here yet"));
                ui.add(
                    egui::Label::new(
                        RichText::new(tr(
                            "Bấm '+ Thêm file từ máy' ở trên, kéo-thả file hợp lệ vào cửa sổ launcher, hoặc chuyển sang tab '🔍 Kho Mod & Gói' để tìm và cài trực tiếp.",
                            "Click '+ Add local files' above, drag-and-drop valid files into the launcher window, or switch to '🔍 Mod & Pack Store' to search and install directly.",
                        ))
                        .size(12.5)
                        .color(pal().muted),
                    )
                    .wrap(),
                );
            });
            return;
        }

        let items = self.installed.clone();
        for item in items {
            let friendly = if self.content_kind == ContentKind::Mod {
                item.display_name
                    .as_deref()
                    .map(|dn| match &item.version {
                        Some(v) if !v.is_empty() && !v.starts_with("${") => {
                            format!("{} ({})", dn, v)
                        }
                        _ => dn.to_string(),
                    })
                    .or_else(|| modrinth::describe_mod_file(&item.name).map(String::from))
            } else {
                None
            };
            card(ui, |ui| {
                let row_w = ui.available_width();
                let p = pal();
                let head_text = friendly.as_deref().unwrap_or(item.name.as_str());
                let info = if item.is_dir {
                    tr("Thư mục", "Folder").to_string()
                } else {
                    format!("{} KB", item.size_kb)
                };
                let state = if item.enabled { tr("Đang bật", "Enabled") } else { tr("Đã tắt", "Disabled") };
                let loader_tag = item
                    .loader_hint
                    .as_deref()
                    .map(|l| format!(" · {}", l))
                    .unwrap_or_default();

                let render_info = |ui: &mut egui::Ui| {
                    ui.add(
                        egui::Label::new(
                            RichText::new(head_text)
                                .size(14.0)
                                .strong()
                                .color(if item.enabled { p.text } else { p.muted }),
                        )
                        .wrap(),
                    );
                    ui.add(
                        egui::Label::new(
                            RichText::new(format!(
                                "{}{} · {} · {}: {}",
                                state,
                                format!(" · {}", info),
                                loader_tag.trim_start_matches(" · "),
                                tr("File", "File"),
                                item.name
                            ).replace(" ·  · ", " · "))
                            .size(12.0)
                            .color(if item.enabled { p.green_dark } else { p.muted }),
                        )
                        .wrap(),
                    );
                    if let Some((req_j, ev)) = java_reqs.get(&item.path) {
                        let ev_txt = ev.as_deref().map(|e| format!(" ({})", e)).unwrap_or_default();
                        ui.add(
                            egui::Label::new(
                                RichText::new(tr_fmt(
                                    "⚠ Yêu cầu Java {req}+ (đang dùng Java {java}){ev}",
                                    "⚠ Requires Java {req}+ (using Java {java}){ev}",
                                    &[
                                        ("req", &req_j.to_string()),
                                        ("java", &effective_java_major.to_string()),
                                        ("ev", &ev_txt),
                                    ],
                                ))
                                .size(11.8)
                                .color(p.error_text),
                            )
                            .wrap(),
                        );
                    }
                    if let Some(ref mod_desc) = item.description {
                        if !mod_desc.is_empty() {
                            ui.add(
                                egui::Label::new(
                                    RichText::new(mod_desc).size(12.0).color(p.muted),
                                )
                                .wrap(),
                            );
                        }
                    }
                };

                if row_w >= 340.0 {
                    ui.horizontal(|ui| {
                        let text_w = (row_w - 150.0).max(120.0);
                        ui.allocate_ui_with_layout(
                            Vec2::new(text_w, 0.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.set_width(text_w);
                                ui.set_max_width(text_w);
                                render_info(ui);
                            },
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_danger(tr("Xoá", "Delete"))).clicked() {
                                if let Err(e) = modrinth::delete_item(&item) {
                                    self.set_status_for_instance(&inst.id, e);
                                } else {
                                    self.set_status_for_instance(
                                        &inst.id,
                                        encode_msg(
                                            "Đã xoá '{name}' khỏi {folder}/.",
                                            "Deleted '{name}' from {folder}/.",
                                            &[("name", &item.name), ("folder", self.content_kind.folder())],
                                        ),
                                    );
                                    self.refresh_installed_now();
                                }
                            }
                            if self.content_kind == ContentKind::Mod
                                && ui
                                    .add(btn_soft(if item.enabled { tr("Tắt", "Disable") } else { tr("Bật", "Enable") }))
                                    .clicked()
                            {
                                if let Err(e) = modrinth::toggle_mod(&item) {
                                    self.set_status_for_instance(&inst.id, e);
                                } else {
                                    self.refresh_installed_now();
                                }
                            }
                        });
                    });
                } else {
                    render_info(ui);
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if self.content_kind == ContentKind::Mod
                            && ui
                                .add(btn_soft(if item.enabled { tr("Tắt", "Disable") } else { tr("Bật", "Enable") }))
                                .clicked()
                        {
                            if let Err(e) = modrinth::toggle_mod(&item) {
                                self.set_status_for_instance(&inst.id, e);
                            } else {
                                self.refresh_installed_now();
                            }
                        }
                        if ui.add(btn_danger(tr("Xoá", "Delete"))).clicked() {
                            if let Err(e) = modrinth::delete_item(&item) {
                                self.set_status_for_instance(&inst.id, e);
                            } else {
                                self.set_status_for_instance(
                                    &inst.id,
                                    tr_fmt(
                                        "Đã xoá '{name}' khỏi {folder}/.",
                                        "Deleted '{name}' from {folder}/.",
                                        &[("name", &item.name), ("folder", self.content_kind.folder())],
                                    ),
                                );
                                self.refresh_installed_now();
                            }
                        }
                    });
                }
            });
            ui.add_space(6.0);
        }
    }

    fn render_optimize_vn_subtab(
        &mut self,
        ui: &mut egui::Ui,
        inst: &InstanceConfig,
        gd: &Path,
        busy: bool,
    ) {
        self.render_optimize_feedback_ui(ui, inst, busy);

        let opt_elig = self.optimize_eligibility(inst);
        let can_undo_opt = crate::optimize_pack::can_undo_optimize(gd);

        if inst.loader == ModLoader::Vanilla {
            card(ui, |ui| {
                match &opt_elig {
                    crate::optimize_pack::OptimizeEligibility::DisabledVanilla { reason } => {
                        ui.add(
                            egui::Label::new(
                                RichText::new(reason).size(12.5).color(pal().muted),
                            )
                            .wrap(),
                        );
                        ui.add_space(6.0);
                        if ui
                            .add_enabled(!busy, btn_primary(tr("⚡ Chọn Loader & Cài Mod Tối Ưu", "⚡ Select Loader & Install Optimizer Mods")))
                            .clicked()
                        {
                            self.install_pack(FPS_PACK, tr("Bộ Mod Tối Ưu", "Optimizer Mod Pack"));
                        }
                    }
                    crate::optimize_pack::OptimizeEligibility::DisabledOutOfScope { reason }
                    | crate::optimize_pack::OptimizeEligibility::DisabledModpack { reason, .. }
                    | crate::optimize_pack::OptimizeEligibility::DisabledUnsupported { reason }
                    | crate::optimize_pack::OptimizeEligibility::DisabledUnverified { reason } => {
                        let lbl = if matches!(
                            opt_elig,
                            crate::optimize_pack::OptimizeEligibility::DisabledUnsupported { .. }
                        ) {
                            tr("⚡ Tự động cài Mod Tối Ưu (Chưa hỗ trợ)", "⚡ Auto-install Optimizer Mods (Unsupported)")
                        } else {
                            tr("⚡ Tự động cài Mod Tối Ưu (Đã khoá)", "⚡ Auto-install Optimizer Mods (Locked)")
                        };
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(false, btn_soft(lbl)).clicked() {}
                            ui.add(
                                egui::Label::new(
                                    RichText::new(reason).size(12.3).color(pal().muted),
                                )
                                .wrap(),
                            );
                        });
                    }
                    _ => {}
                }
            });
            return;
        }

        let installed_snapshot = if self.content_kind == ContentKind::Mod {
            self.installed.clone()
        } else {
            modrinth::list_installed(ContentKind::Mod, gd)
        };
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
                    tr_fmt(
                        "⚡ Xem trước & Cập nhật Mod Tối Ưu ({loader})",
                        "⚡ Preview & Update Optimizer Mods ({loader})",
                        &[("loader", inst.loader.label())],
                    )
                } else {
                    tr_fmt(
                        "⚡ Xem trước & Tự động cài Mod Tối Ưu ({loader})",
                        "⚡ Preview & Auto-install Optimizer Mods ({loader})",
                        &[("loader", inst.loader.label())],
                    )
                },
                tr_fmt(
                    "Tổ hợp MC {mc} · {loader} đã sẵn sàng: tải vào vùng tạm, kiểm tra metadata JAR/dependency và cho xem trước Thêm/Thay thế/Gỡ trước khi ghi vào mods/.",
                    "MC {mc} · {loader} is ready: stages downloads, checks JAR/dependency metadata, and previews Add/Replace/Remove before writing to mods/.",
                    &[("mc", &inst.mc_version), ("loader", inst.loader.label())],
                ),
            ),
            crate::optimize_pack::OptimizeEligibility::DisabledOutOfScope { reason } => (
                false,
                tr("⚡ Tự động cài Mod Tối Ưu (Ngoài 1.21.11–26.3)", "⚡ Auto-install Optimizer Mods (Outside 1.21.11–26.3)").to_string(),
                reason.clone(),
            ),
            crate::optimize_pack::OptimizeEligibility::DisabledModpack { reason, .. } => (
                false,
                tr("⚡ Tự động cài Mod Tối Ưu (Khoá cho Modpack)", "⚡ Auto-install Optimizer Mods (Locked for Modpack)").to_string(),
                reason.clone(),
            ),
            crate::optimize_pack::OptimizeEligibility::DisabledUnsupported { reason } => (
                false,
                tr_fmt(
                    "⚡ Tự động cài Mod Tối Ưu ({loader} · Chưa hỗ trợ)",
                    "⚡ Auto-install Optimizer Mods ({loader} · Unsupported)",
                    &[("loader", inst.loader.label())],
                ),
                reason.clone(),
            ),
            crate::optimize_pack::OptimizeEligibility::DisabledUnverified { reason }
            | crate::optimize_pack::OptimizeEligibility::DisabledVanilla { reason } => (
                false,
                tr_fmt(
                    "⚡ Tự động cài Mod Tối Ưu ({loader} · Chưa xác minh)",
                    "⚡ Auto-install Optimizer Mods ({loader} · Unverified)",
                    &[("loader", inst.loader.label())],
                ),
                reason.clone(),
            ),
        };

        card(ui, |ui| {
            let opt_card_w = ui.available_width();
            ui.horizontal_wrapped(|ui| {
                let p = pal();
                ui.add(
                    egui::Label::new(
                        RichText::new(tr_fmt(
                            "⚡ Tự Động Cài Mod Tối Ưu ({loader} · MC {mc})",
                            "⚡ Auto-Install Optimizer Mods ({loader} · MC {mc})",
                            &[("loader", inst.loader.label()), ("mc", &inst.mc_version)],
                        ))
                        .size(16.0)
                        .strong()
                        .color(p.text),
                    )
                    .wrap(),
                );
                if !pack_view.required_mods.is_empty() {
                    super::store::small_chip(
                        ui,
                        &tr_fmt(
                            "Đã có {have}/{total} mod",
                            "{have}/{total} mods installed",
                            &[
                                ("have", &have_count.to_string()),
                                ("total", &pack_view.required_mods.len().to_string()),
                            ],
                        ),
                        p.green_soft,
                        p.green_dark,
                        None,
                    );
                    if pack_view.no_shader_reason.is_some() {
                        super::store::small_chip(
                            ui,
                            tr("Không có Shader (bỏ Iris)", "No Shader (Iris excluded)"),
                            p.green_soft,
                            p.green_dark,
                            None,
                        );
                    }
                } else if pack_view.unsupported {
                    super::store::small_chip(ui, tr("Chưa hỗ trợ", "Unsupported"), p.green_soft, p.green_dark, None);
                } else if pack_view.out_of_scope {
                    super::store::small_chip(
                        ui,
                        tr("Ngoài phạm vi 1.21.11–26.3", "Outside 1.21.11–26.3"),
                        p.green_soft,
                        p.green_dark,
                        None,
                    );
                }
            });
            ui.add_space(6.0);
            ui.horizontal_wrapped(|ui| {
                let wrap_mode = if opt_card_w >= 260.0 {
                    egui::TextWrapMode::Extend
                } else {
                    egui::TextWrapMode::Wrap
                };
                if ui
                    .add_enabled(can_auto_opt, btn_primary(&auto_opt_label).wrap_mode(wrap_mode))
                    .clicked()
                {
                    pack_install = true;
                }
                if can_undo_opt
                    && ui
                        .add_enabled(!busy, btn_soft(tr("↩ Hoàn tác bộ mod vừa cài", "↩ Undo last optimizer install")).wrap_mode(wrap_mode))
                        .clicked()
                {
                    undo_pack = true;
                }
            });
            ui.add_space(4.0);
            ui.add(
                egui::Label::new(RichText::new(&auto_opt_note).size(12.5).color(pal().muted)).wrap(),
            );
            if let Some(ref ns_note) = pack_view.no_shader_reason {
                ui.add_space(4.0);
                notice(ui, ns_note);
            }

            if !pack_view.required_mods.is_empty() {
                ui.add_space(6.0);
                let p = pal();
                egui::CollapsingHeader::new(
                    RichText::new(tr_fmt(
                        "Danh sách {count} mod theo profile {loader} · MC {mc} (bật/tắt hoặc cài lẻ)",
                        "{count} mods for {loader} · MC {mc} profile (toggle or install individually)",
                        &[
                            ("count", &pack_view.required_mods.len().to_string()),
                            ("loader", inst.loader.label()),
                            ("mc", &inst.mc_version),
                        ],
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
                                let row_w = ui.available_width();
                                let render_mod_info = |ui: &mut egui::Ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        ui.label(
                                            RichText::new(&entry.display_name)
                                                .size(13.5)
                                                .strong()
                                                .color(p.text),
                                        );
                                        if let Some(ref item) = found {
                                            let st = if item.enabled { tr("✓ Đang bật", "✓ Enabled") } else { tr("Đã tắt", "Disabled") };
                                            let col = if item.enabled { p.green_dark } else { p.muted };
                                            ui.label(
                                                RichText::new(format!("({} · {})", st, item.name))
                                                    .size(11.5)
                                                    .color(col),
                                            );
                                        }
                                    });
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&entry.desc).size(12.0).color(p.muted),
                                        )
                                        .wrap(),
                                    );
                                };
                                if row_w >= 340.0 {
                                    ui.horizontal(|ui| {
                                        let info_w = (row_w - 140.0).max(120.0);
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(info_w, 0.0),
                                            Layout::top_down(Align::LEFT),
                                            |ui| {
                                                ui.set_width(info_w);
                                                ui.set_max_width(info_w);
                                                render_mod_info(ui);
                                            },
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if let Some(ref item) = found {
                                                if ui
                                                    .add(btn_soft(if item.enabled { tr("Tắt", "Disable") } else { tr("Bật", "Enable") }))
                                                    .clicked()
                                                {
                                                    toggle_item = Some(item.clone());
                                                }
                                            } else if ui.add_enabled(!busy, btn_primary(tr("+ Cài", "+ Install"))).clicked() {
                                                single_install =
                                                    Some((entry.slug.clone(), entry.display_name.clone()));
                                            }
                                        });
                                    });
                                } else {
                                    render_mod_info(ui);
                                    ui.add_space(4.0);
                                    if let Some(ref item) = found {
                                        if ui
                                            .add(btn_soft(if item.enabled { tr("Tắt", "Disable") } else { tr("Bật", "Enable") }))
                                            .clicked()
                                        {
                                            toggle_item = Some(item.clone());
                                        }
                                    } else if ui.add_enabled(!busy, btn_primary(tr("+ Cài", "+ Install"))).clicked() {
                                        single_install =
                                            Some((entry.slug.clone(), entry.display_name.clone()));
                                    }
                                }
                            });
                        ui.add_space(4.0);
                    }
                });
            } else if pack_view.unsupported {
                ui.add_space(6.0);
                ui.add(
                    egui::Label::new(
                        RichText::new(tr(
                            "Không hiển thị danh sách hay nút cài đặt bộ mod tối ưu cho tổ hợp chưa hỗ trợ này. Bạn vẫn có thể duyệt toàn bộ Kho Modrinth / CurseForge ở tab '🔍 Kho Mod & Gói' hoặc thêm file .jar thủ công ở tab '📦 Đã cài'.",
                            "Optimizer mod list and install actions are hidden for this unsupported combination. You can still browse Modrinth / CurseForge in '🔍 Mod & Pack Store' or add .jar files manually in '📦 Installed'.",
                        ))
                        .size(12.3)
                        .color(pal().muted),
                    )
                    .wrap(),
                );
            }

            if !pack_view.optional_mods.is_empty() {
                ui.add_space(6.0);
                let p = pal();
                egui::CollapsingHeader::new(
                    RichText::new(tr_fmt(
                        "Mod tuỳ chọn mở rộng tầm nhìn ({count} lựa chọn — tách khỏi bộ tối ưu bắt buộc)",
                        "Optional view-distance mods ({count} choices — separate from required optimizer pack)",
                        &[("count", &pack_view.optional_mods.len().to_string())],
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
                                let row_w = ui.available_width();
                                let render_opt_info = |ui: &mut egui::Ui| {
                                    ui.label(
                                        RichText::new(&opt.display_name)
                                            .size(13.5)
                                            .strong()
                                            .color(p.text),
                                    );
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(&opt.desc).size(12.0).color(p.muted),
                                        )
                                        .wrap(),
                                    );
                                };
                                if row_w >= 340.0 {
                                    ui.horizontal(|ui| {
                                        let info_w = (row_w - 150.0).max(120.0);
                                        ui.allocate_ui_with_layout(
                                            Vec2::new(info_w, 0.0),
                                            Layout::top_down(Align::LEFT),
                                            |ui| {
                                                ui.set_width(info_w);
                                                ui.set_max_width(info_w);
                                                render_opt_info(ui);
                                            },
                                        );
                                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                            if let Some(item) = found {
                                                if ui
                                                    .add(btn_soft(if item.enabled { tr("Tắt", "Disable") } else { tr("Bật", "Enable") }))
                                                    .clicked()
                                                {
                                                    toggle_item = Some(item);
                                                }
                                            } else if ui
                                                .add_enabled(!busy, btn_soft(tr("+ Cài tuỳ chọn", "+ Install optional")))
                                                .clicked()
                                            {
                                                single_install =
                                                    Some((opt.slug.clone(), opt.display_name.clone()));
                                            }
                                        });
                                    });
                                } else {
                                    render_opt_info(ui);
                                    ui.add_space(4.0);
                                    if let Some(item) = found {
                                        if ui
                                            .add(btn_soft(if item.enabled { tr("Tắt", "Disable") } else { tr("Bật", "Enable") }))
                                            .clicked()
                                        {
                                            toggle_item = Some(item);
                                        }
                                    } else if ui
                                        .add_enabled(!busy, btn_soft(tr("+ Cài tuỳ chọn", "+ Install optional")))
                                        .clicked()
                                    {
                                        single_install =
                                            Some((opt.slug.clone(), opt.display_name.clone()));
                                    }
                                }
                            });
                        ui.add_space(4.0);
                    }
                });
            }
        });
        ui.add_space(10.0);

        if pack_install {
            self.install_pack(FPS_PACK, tr("Bộ Mod Tối Ưu", "Optimizer Mod Pack"));
        }
        if undo_pack {
            self.undo_optimize_for(&inst.id);
        }
        if let Some((slug, title)) = single_install {
            self.install_content(ContentKind::Mod, slug, title);
        }
        if let Some(item) = toggle_item {
            if let Err(e) = modrinth::toggle_mod(&item) {
                self.set_status_for_instance(&inst.id, e);
            } else {
                self.refresh_installed_now();
            }
        }
    }
}
