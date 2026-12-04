use super::*;
use crate::auth::{self};
use crate::config::ServerEntry;
use crate::optimizer;
use eframe::egui::{self, Align, Layout, RichText};
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::Ordering;
use std::sync::Arc;
use std::thread;
use std::time::Duration;

impl crate::App {
    pub(crate) fn worlds_tab(&mut self, ui: &mut egui::Ui) {
        let Some(inst) = self.selected() else {
            hint(ui, tr("Hãy tạo một phiên bản game trước.", "Please create a game instance first."));
            return;
        };
        let gd = self.game_dir(&inst.id);
        let saves_dir = gd.join("saves");
        let backups_dir = gd.join("backups");
        let busy = self.busy.load(Ordering::SeqCst);

        card(ui, |ui| {
            title(ui, &tr_fmt("Thế giới & Sao lưu — {name}", "Worlds & Backups — {name}", &[("name", &inst.name)]));
            hint(ui, tr(
                "Sao lưu nhanh thế giới thành file .zip để tránh mất map khi cài hoặc thử mod mới.",
                "Quickly back up your world to a .zip file to avoid losing maps when installing or testing new mods.",
            ));
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                if ui.add(btn_soft(tr("🔄 Làm mới", "🔄 Refresh"))).clicked() {
                    self.worlds_needs_refresh = true;
                }
                if ui.add(btn_soft(tr("📂 Mở thư mục saves", "📂 Open saves folder"))).clicked() {
                    self.open_folder(saves_dir.clone());
                }
                if ui.add(btn_soft(tr("📁 Mở thư mục Backups", "📁 Open Backups folder"))).clicked() {
                    self.open_folder(backups_dir.clone());
                }
            });
        });
        ui.add_space(12.0);

        if self.worlds_needs_refresh || self.cached_worlds_inst.as_deref() != Some(&inst.id) {
            let mut worlds: Vec<(String, PathBuf, u64)> = Vec::new();
            if let Ok(entries) = fs::read_dir(&saves_dir) {
                for e in entries.flatten() {
                    let p = e.path();
                    if p.is_dir() && p.join("level.dat").exists() {
                        let name = e.file_name().to_string_lossy().to_string();
                        let bytes = optimizer::dir_size_bytes(&p);
                        worlds.push((name, p, bytes));
                    }
                }
            }
            worlds.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));
            self.cached_worlds = worlds;
            self.cached_worlds_inst = Some(inst.id.clone());
            self.worlds_needs_refresh = false;
        }
        let worlds = self.cached_worlds.clone();

        if worlds.is_empty() {
            card(ui, |ui| {
                hint(ui, tr(
                    "Chưa có thế giới nào trong phiên bản này. Vào game tạo một thế giới chơi đơn rồi quay lại đây để sao lưu 1 chạm!",
                    "No worlds found in this instance yet. Launch the game to create a singleplayer world, then return here for 1-click backup!",
                ));
            });
            return;
        }

        let mut backup_req: Option<(String, PathBuf)> = None;
        let mut open_req: Option<PathBuf> = None;
        for (name, path, bytes) in worlds {
            let mb = bytes as f64 / (1024.0 * 1024.0);
            let mb_str = format!("{:.1}", mb);
            let size_label = tr_fmt("Dung lượng: {mb} MB", "Size: {mb} MB", &[("mb", &mb_str)]);
            card(ui, |ui| {
                let avail = ui.available_width();
                if avail < 520.0 {
                    let p = pal();
                    ui.label(RichText::new(&name).size(15.5).strong().color(p.text));
                    ui.label(RichText::new(&size_label).size(12.0).color(p.muted));
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(!busy, btn_primary(tr("💾 Sao lưu (.zip)", "💾 Backup (.zip)"))).clicked() {
                            backup_req = Some((name.clone(), path.clone()));
                        }
                        if ui.add(btn_soft(tr("📂 Mở thư mục", "📂 Open folder"))).clicked() {
                            open_req = Some(path.clone());
                        }
                    });
                } else {
                    ui.horizontal(|ui| {
                        let text_w = (avail - 280.0).max(160.0);
                        ui.allocate_ui_with_layout(
                            egui::Vec2::new(text_w, 0.0),
                            Layout::top_down(Align::LEFT),
                            |ui| {
                                ui.set_max_width(text_w);
                                let p = pal();
                                ui.add(egui::Label::new(RichText::new(&name).size(15.5).strong().color(p.text)).truncate());
                                ui.label(RichText::new(&size_label).size(12.0).color(p.muted));
                            },
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_soft(tr("📂 Mở thư mục", "📂 Open folder"))).clicked() {
                                open_req = Some(path.clone());
                            }
                            if ui.add_enabled(!busy, btn_primary(tr("💾 Sao lưu (.zip)", "💾 Backup (.zip)"))).clicked() {
                                backup_req = Some((name.clone(), path.clone()));
                            }
                        });
                    });
                }
            });
            ui.add_space(8.0);
        }

        if let Some(p) = open_req {
            self.open_folder(p);
        }
        if let Some((name, world_path)) = backup_req {
            let ts = auth::now_secs();
            let safe_name: String = name.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).collect();
            let dest_zip = backups_dir.join(format!("{}_{}.zip", safe_name, ts));
            let busy_flag = Arc::clone(&self.busy);
            let status = Arc::clone(&self.status);
            busy_flag.store(true, Ordering::SeqCst);
            if let Ok(mut s) = status.lock() {
                *s = encode_msg("Đang nén sao lưu thế giới {name}...", "Compressing backup for world {name}...", &[("name", &name)]);
            }
            thread::spawn(move || {
                let zip_name = dest_zip.file_name().unwrap_or_default().to_string_lossy().to_string();
                let msg = match optimizer::backup_world_zip(&world_path, &dest_zip) {
                    Ok(_) => encode_msg(
                        "✓ Đã sao lưu thế giới \"{name}\" vào backups/{zip}",
                        "✓ Backed up world \"{name}\" to backups/{zip}",
                        &[("name", &name), ("zip", &zip_name)],
                    ),
                    Err(e) => encode_msg(
                        "Lỗi sao lưu {name}: {err}",
                        "Backup error for {name}: {err}",
                        &[("name", &name), ("err", &e.to_string())],
                    ),
                };
                if let Ok(mut s) = status.lock() {
                    *s = msg;
                }
                busy_flag.store(false, Ordering::SeqCst);
            });
        }
    }

    // ---------------- SERVERS ----------------
    pub(crate) fn servers_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        card(ui, |ui| {
            ui.horizontal(|ui| {
                title(ui, tr("Thêm máy chủ", "Add server"));
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(btn_soft(tr("🔄 Kiểm tra Online / Ping", "🔄 Check Online / Ping"))).clicked() {
                        let list = self.config.saved_servers.clone();
                        let pings = Arc::clone(&self.server_pings);
                        thread::spawn(move || {
                            use std::net::{TcpStream, ToSocketAddrs};
                            use std::time::Instant;
                            for srv in list {
                                let addr_str = if srv.address.contains(':') {
                                    srv.address.clone()
                                } else {
                                    format!("{}:25565", srv.address)
                                };
                                let ms = addr_str
                                    .to_socket_addrs()
                                    .ok()
                                    .and_then(|mut it| it.next())
                                    .and_then(|sa| {
                                        let t0 = Instant::now();
                                        TcpStream::connect_timeout(&sa, Duration::from_secs(2))
                                            .ok()
                                            .map(|_| t0.elapsed().as_millis())
                                    });
                                if let Ok(mut map) = pings.lock() {
                                    map.insert(srv.address, ms);
                                }
                            }
                        });
                    }
                });
            });
            ui.add_space(8.0);
            ui.horizontal_wrapped(|ui| {
                ui.add(egui::TextEdit::singleline(&mut self.new_server_name).desired_width(180.0).hint_text(tr("Tên gợi nhớ", "Display name")));
                ui.add(egui::TextEdit::singleline(&mut self.new_server_addr).desired_width(240.0).hint_text(tr("Địa chỉ IP, vd: play.server.vn", "IP address, e.g. play.server.vn")));
                if ui.add(btn_primary(tr("Lưu", "Save"))).clicked() && !self.new_server_addr.trim().is_empty() {
                    let addr = self.new_server_addr.trim().to_string();
                    if crate::branding::is_pinned_server_address(&addr) {
                        self.set_status(encode_msg(
                            "Máy chủ {name} ({addr}) đã được ghim cố định ở đầu danh sách.",
                            "Server {name} ({addr}) is already pinned at the top of the list.",
                            &[
                                ("name", &crate::branding::pinned_server_name()),
                                ("addr", &crate::branding::pinned_server_address()),
                            ],
                        ));
                    } else {
                        let name = if self.new_server_name.trim().is_empty() { addr.clone() } else { self.new_server_name.trim().to_string() };
                        self.config.saved_servers.push(ServerEntry { name, address: addr });
                        self.config.ensure_pinned_server_first();
                        self.new_server_name.clear();
                        self.new_server_addr.clear();
                        self.save();
                    }
                }
            });
            ui.add_space(4.0);
            hint(ui, tr(
                "Tài khoản Offline chỉ vào được server cho phép chơi không bản quyền (online-mode=false). Tài khoản Microsoft vào được mọi server.",
                "Offline accounts can only join cracked/offline servers (online-mode=false). Microsoft accounts can join any server.",
            ));
        });
        ui.add_space(12.0);

        self.config.ensure_pinned_server_first();
        let running = self.game_running.load(Ordering::SeqCst) || self.busy.load(Ordering::SeqCst);
        let ping_map = self.server_pings.lock().map(|m| m.clone()).unwrap_or_default();
        let mut join: Option<String> = None;
        let mut remove: Option<usize> = None;
        for (i, s) in self.config.saved_servers.iter().enumerate() {
            let is_pinned = i == 0 || crate::branding::is_pinned_server_address(&s.address);
            card(ui, |ui| {
                ui.horizontal(|ui| {
                    ui.vertical(|ui| {
                        let p = pal();
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(&s.name).size(15.0).strong().color(p.text));
                            if is_pinned {
                                pill(ui, tr("Ghim cố định", "Pinned"));
                            }
                            if let Some(ping_opt) = ping_map.get(&s.address) {
                                match ping_opt {
                                    Some(ms) => pill(ui, &tr_fmt("Online · {ms} ms", "Online · {ms} ms", &[("ms", &ms.to_string())])),
                                    None => {
                                        ui.label(RichText::new(tr("Offline / Không phản hồi", "Offline / No response")).size(12.0).color(p.red));
                                    }
                                }
                            }
                        });
                        ui.label(RichText::new(&s.address).size(12.5).color(p.green_dark));
                    });
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if !is_pinned {
                            if ui.add(btn_danger(tr("Xoá", "Delete"))).clicked() {
                                remove = Some(i);
                            }
                        } else {
                            hint(ui, tr("Máy chủ mặc định", "Default server"));
                        }
                        if ui.add_enabled(!running, btn_primary(tr("Vào server", "Join server"))).clicked() {
                            join = Some(s.address.clone());
                        }
                    });
                });
            });
            ui.add_space(8.0);
        }
        if let Some(i) = remove {
            if self.config.remove_user_server(i) {
                self.save();
            }
        }
        if let Some(addr) = join {
            self.launch(ctx, Some(addr));
        }
    }

    // ---------------- ACCOUNTS ----------------
}
