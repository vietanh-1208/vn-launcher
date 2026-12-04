use super::*;
use crate::auth::{self, Account, AccountKind};
use crate::LoginState;
use eframe::egui::{self, Align, Layout, RichText, Rounding, Stroke, Vec2};
use std::fs;
use std::path::Path;

impl crate::App {
    pub(crate) fn accounts_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
            title(ui, tr("Tài khoản của bạn", "Your accounts"));
            ui.add_space(8.0);
            let mut make_active: Option<String> = None;
            let mut remove: Option<String> = None;
            let mut pick_skin_for: Option<(String, String)> = None;
            let mut clear_skin_for: Option<String> = None;
            let mut refresh_ely_skin: Option<Account> = None;
            if self.accounts.accounts.is_empty() {
                hint(ui, tr("Chưa có tài khoản nào.", "No accounts yet."));
            }
            for a in &self.accounts.accounts {
                let active = self.accounts.active_id.as_deref() == Some(a.id.as_str());
                let has_skin = matches!(a.kind, AccountKind::Offline | AccountKind::ElyBy)
                    && !a.offline_skin.trim().is_empty()
                    && Path::new(&a.offline_skin).exists();
                let tex_id = ensure_avatar_texture(&mut self.avatar_cache, ctx, a);
                let p = pal();
                egui::Frame::none()
                    .fill(if active { p.green_mist } else { p.surface })
                    .rounding(Rounding::same(10.0))
                    .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                    .stroke(Stroke::new(1.0_f32, if active { p.green } else { p.border }))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal(|ui| {
                            ui.image((tex_id, Vec2::splat(32.0)));
                            ui.add_space(6.0);
                            ui.vertical(|ui| {
                                ui.horizontal(|ui| {
                                    ui.label(RichText::new(&a.username).size(15.0).strong().color(p.text));
                                    if has_skin {
                                        pill(
                                            ui,
                                            if a.kind == AccountKind::ElyBy {
                                                tr("✓ Đã tải Skin Ely.by", "✓ Ely.by Skin loaded")
                                            } else {
                                                tr("✓ Có Skin riêng", "✓ Custom Skin")
                                            },
                                        );
                                    }
                                });
                                ui.label(RichText::new(a.kind_label()).size(12.0).color(if a.kind == AccountKind::Microsoft { p.green_dark } else { p.muted }));
                            });
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(btn_danger(tr("Xoá", "Delete"))).clicked() {
                                    remove = Some(a.id.clone());
                                }
                                if matches!(a.kind, AccountKind::Offline | AccountKind::ElyBy) {
                                    if has_skin && ui.add(btn_soft(tr("Gỡ Skin", "Remove Skin"))).clicked() {
                                        clear_skin_for = Some(a.id.clone());
                                    }
                                    if ui.add(btn_soft(tr("🎨 Đổi Skin (.png)", "🎨 Change Skin (.png)"))).clicked() {
                                        pick_skin_for = Some((a.id.clone(), a.username.clone()));
                                    }
                                }
                                if a.kind == AccountKind::ElyBy && ui.add(btn_soft(tr("🔄 Tải lại Skin Ely.by", "🔄 Reload Ely.by Skin"))).clicked() {
                                    refresh_ely_skin = Some(a.clone());
                                }
                                if active {
                                    pill(ui, tr("Đang dùng", "Active"));
                                } else if ui.add(btn_soft(tr("Dùng tài khoản này", "Use this account"))).clicked() {
                                    make_active = Some(a.id.clone());
                                }
                            });
                        });
                    });
                ui.add_space(6.0);
            }
            if let Some(ely_acc) = refresh_ely_skin {
                let pa = std::sync::Arc::clone(&self.pending_accounts);
                let st = std::sync::Arc::clone(&self.status);
                let ctx_c = ctx.clone();
                std::thread::spawn(move || {
                    if let Ok(client) = crate::mojang::build_http_client(12) {
                        if let Some(p) = auth::fetch_elyby_skin_png(&client, &ely_acc.username) {
                            let mut updated = ely_acc;
                            updated.offline_skin = p.to_string_lossy().to_string();
                            if let Ok(mut q) = pa.lock() {
                                q.push(updated);
                            }
                            if let Ok(mut s) = st.lock() {
                                *s = encode_msg("✓ Đã cập nhật Skin Ely.by mới nhất!", "✓ Updated latest Ely.by Skin!", &[]);
                            }
                        } else if let Ok(mut s) = st.lock() {
                            *s = encode_msg(
                                "Tài khoản Ely.by này chưa cài skin trên ely.by hoặc không tải được ảnh PNG.",
                                "This Ely.by account has no skin on ely.by or the PNG image could not be downloaded.",
                                &[],
                            );
                        }
                        ctx_c.request_repaint();
                    }
                });
            }
            if let Some((acc_id, uname)) = pick_skin_for {
                if let Some(src) = rfd::FileDialog::new().add_filter(tr("Ảnh Skin Minecraft", "Minecraft Skin Image"), &["png"]).pick_file() {
                    let dest = auth::skins_dir().join(format!("{}.png", uname));
                    if fs::copy(&src, &dest).is_ok() {
                        if let Some(acc) = self.accounts.accounts.iter_mut().find(|x| x.id == acc_id) {
                            acc.offline_skin = dest.to_string_lossy().to_string();
                            self.avatar_cache.remove(&acc.id);
                        }
                        let _ = self.accounts.save();
                        self.set_status(encode_msg(
                            "Đã gắn Skin riêng cho {name} (tự động nạp khi vào game)!",
                            "Attached custom Skin for {name} (auto-loaded in-game)!",
                            &[("name", &uname)],
                        ));
                    }
                }
            }
            if let Some(acc_id) = clear_skin_for {
                if let Some(acc) = self.accounts.accounts.iter_mut().find(|x| x.id == acc_id) {
                    acc.offline_skin.clear();
                    self.avatar_cache.remove(&acc.id);
                }
                let _ = self.accounts.save();
                self.set_status(encode_msg("Đã gỡ Skin riêng.", "Custom Skin removed.", &[]));
            }
            if let Some(id) = make_active {
                self.accounts.active_id = Some(id);
                let _ = self.accounts.save();
            }
            if let Some(id) = remove {
                self.accounts.remove(&id);
                let _ = self.accounts.save();
            }
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            title(ui, tr("Thêm tài khoản Offline (không cần mua game)", "Add Offline account (no game purchase required)"));
            ui.add_space(6.0);
            ui.horizontal(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.new_offline_name).desired_width(220.0).hint_text(tr("Tên nhân vật (3–16 ký tự)", "Player name (3–16 chars)")));
                let name = self.new_offline_name.trim().to_string();
                let valid = (3..=16).contains(&name.chars().count()) && name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
                if ui.add_enabled(valid, btn_primary(tr("Thêm", "Add"))).clicked() {
                    self.accounts.upsert(Account::offline(&name), true);
                    let _ = self.accounts.save();
                    self.new_offline_name.clear();
                }
            });
            hint(ui, tr("Tên chỉ gồm chữ không dấu, số và dấu _ (giống quy định của Minecraft).", "Name may only contain ASCII letters, numbers, and underscores _ (Minecraft standard)."));
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            title(ui, tr("Đăng nhập Microsoft (tài khoản Premium)", "Sign in with Microsoft (Premium account)"));
            hint(ui, tr("Dùng trang đăng nhập Microsoft chính chủ. Vào được Hypixel và mọi server bản quyền.", "Uses the official Microsoft sign-in page. Join Hypixel and all premium servers."));
            ui.add_space(10.0);

            let state = self.login_state.lock().map(|s| s.clone()).unwrap_or(LoginState::Idle);
            let can_login = matches!(state, LoginState::Idle | LoginState::WaitingLivePaste | LoginState::Error(_) | LoginState::Done(_));
            if ui.add_enabled(can_login, btn_primary(tr("Đăng nhập bằng Microsoft", "Sign in with Microsoft"))).clicked() {
                self.start_microsoft_login();
            }
            ui.add_space(8.0);
            match state {
                LoginState::Idle => {}
                LoginState::Requesting => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        hint(ui, tr("Đang kết nối Microsoft & Xbox Live...", "Connecting to Microsoft & Xbox Live..."));
                    });
                }
                LoginState::WaitingLivePaste => {
                    let p = pal();
                    egui::Frame::none().fill(p.green_mist).rounding(Rounding::same(10.0)).inner_margin(egui::Margin::same(14.0)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(tr("1. Đăng nhập tài khoản & mật khẩu Microsoft trên trình duyệt vừa mở.", "1. Sign in with your Microsoft account in the opened browser.")).color(p.text));
                        ui.label(RichText::new(tr("2. Sau khi xong (màn hình trắng hoặc dừng ở login.live.com/oauth20_desktop.srf?code=...), hãy copy toàn bộ đường link trên thanh địa chỉ dán vào ô dưới:", "2. Once done (blank page or stopped at login.live.com/oauth20_desktop.srf?code=...), copy the full URL from the address bar and paste it below:")).color(p.text));
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            let resp = ui.add(
                                egui::TextEdit::singleline(&mut self.ms_live_input)
                                    .desired_width(360.0)
                                    .hint_text("https://login.live.com/oauth20_desktop.srf?code=..."),
                            );
                            let enter = resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                            if (ui.add_enabled(!self.ms_live_input.trim().is_empty(), btn_primary(tr("Xác nhận", "Confirm")))).clicked() || enter {
                                self.complete_live_login();
                            }
                            if ui.add(btn_soft(tr("Mở lại trang", "Reopen page"))).clicked() {
                                open_url_in_browser(&auth::live_authorize_url());
                            }
                            if ui.add(btn_soft(tr("Hủy", "Cancel"))).clicked() {
                                if let Ok(mut s) = self.login_state.lock() {
                                    *s = LoginState::Idle;
                                }
                                self.ms_live_input.clear();
                            }
                        });
                    });
                }
                LoginState::ShowCode { user_code, uri } => {
                    let p = pal();
                    egui::Frame::none().fill(p.green_mist).rounding(Rounding::same(10.0)).inner_margin(egui::Margin::same(14.0)).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new(tr("Trình duyệt đã mở trang đăng nhập Microsoft. Nếu được hỏi mã, hãy nhập:", "Browser opened the Microsoft sign-in page. If prompted for a code, enter:")).color(p.text));
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&user_code).size(26.0).strong().monospace().color(p.green_deep));
                            if ui.add(btn_soft(tr("Sao chép mã", "Copy code"))).clicked() {
                                ctx.output_mut(|o| o.copied_text = user_code.clone());
                            }
                            if ui.add(btn_soft(tr("Mở lại trang", "Reopen page"))).clicked() {
                                open_url_in_browser(&uri);
                            }
                        });
                        ui.horizontal(|ui| {
                            ui.spinner();
                            hint(ui, tr("Đang chờ bạn đăng nhập trên trình duyệt...", "Waiting for you to sign in on your browser..."));
                        });
                    });
                }
                LoginState::Error(e) => {
                    ui.label(RichText::new(e).color(pal().red));
                }
                LoginState::Done(name) => {
                    ui.label(
                        RichText::new(tr_fmt(
                            "Đăng nhập thành công: {name}",
                            "Signed in successfully: {name}",
                            &[("name", &name)],
                        ))
                        .strong()
                        .color(pal().green_dark),
                    );
                }
            }

            ui.add_space(10.0);
            ui.collapsing(tr("Tùy chọn nâng cao (Azure Client ID riêng)", "Advanced options (Custom Azure Client ID)"), |ui| {
                hint(ui, tr(
                    "Để trống để dùng đăng nhập Microsoft mặc định. Chỉ điền nếu bạn có Azure Client ID đã được Mojang duyệt.",
                    "Leave blank to use default Microsoft sign-in. Only fill in if you have a Mojang-approved Azure Client ID.",
                ));
                ui.add_space(4.0);
                ui.horizontal_wrapped(|ui| {
                    ui.label(RichText::new("Azure Client ID").color(pal().muted));
                    ui.add(egui::TextEdit::singleline(&mut self.client_id_input).desired_width(320.0).hint_text("xxxxxxxx-xxxx-xxxx-xxxx-xxxxxxxxxxxx"));
                    if ui.add(btn_soft(tr("Lưu", "Save"))).clicked() {
                        self.config.ms_client_id = self.client_id_input.trim().to_string();
                        self.save();
                    }
                });
            });
        });
        ui.add_space(12.0);

        card(ui, |ui| {
            title(ui, tr("Đăng nhập Ely.by (Skin & Cape miễn phí)", "Sign in with Ely.by (Free Skin & Cape)"));
            hint(ui, tr(
                "Hỗ trợ hiện skin/cape Ely.by tự động qua authlib-injector khi vào game.",
                "Automatically displays Ely.by skin/cape via authlib-injector in-game.",
            ));
            ui.add_space(8.0);
            let ely_state = self.ely_state.lock().map(|s| s.clone()).unwrap_or(LoginState::Idle);
            let can_ely = !self.ely_login_input.trim().is_empty()
                && !self.ely_pass_input.is_empty()
                && !matches!(ely_state, LoginState::Requesting);
            ui.horizontal_wrapped(|ui| {
                let p = pal();
                ui.label(RichText::new(tr("Email / Tên", "Email / Name")).color(p.muted));
                ui.add(egui::TextEdit::singleline(&mut self.ely_login_input).desired_width(190.0).hint_text(tr("email hoặc tên Ely.by", "Ely.by email or username")));
                ui.label(RichText::new(tr("Mật khẩu", "Password")).color(p.muted));
                let pass_resp = ui.add(
                    egui::TextEdit::singleline(&mut self.ely_pass_input)
                        .password(true)
                        .desired_width(170.0)
                        .hint_text("••••••••"),
                );
                let enter = pass_resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter));
                if ui.add_enabled(can_ely, btn_primary(tr("Đăng nhập Ely.by", "Sign in with Ely.by"))).clicked() || (enter && can_ely) {
                    self.start_elyby_login();
                }
            });
            ui.add_space(6.0);
            match ely_state {
                LoginState::Requesting => {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        hint(ui, tr("Đang đăng nhập Ely.by...", "Signing in to Ely.by..."));
                    });
                }
                LoginState::Error(e) => {
                    ui.label(RichText::new(e).color(pal().red));
                }
                LoginState::Done(name) => {
                    ui.label(
                        RichText::new(tr_fmt(
                            "Đăng nhập Ely.by thành công: {name}",
                            "Ely.by sign-in successful: {name}",
                            &[("name", &name)],
                        ))
                        .strong()
                        .color(pal().green_dark),
                    );
                }
                _ => {}
            }
        });
    }

    // ---------------- LOGS ----------------
}
