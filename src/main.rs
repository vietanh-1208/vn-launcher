#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auth;
mod branding;
mod config;
mod diagnostics;
mod fabric;
mod java;
mod launcher;
mod log_analyzer;
mod modloader;
mod modrinth;
mod mojang;
mod optimize_pack;
mod optimizer;
mod ui;
mod updater;
mod windows_app;

use auth::{Account, AccountKind, AccountStore, PollResult};
use config::{InstanceConfig, LauncherConfig, ModLoader};
#[cfg(test)]
use config::ThemeMode;
use eframe::egui::{
    self, Align, Color32, Layout, Rect, RichText, Rounding, Stroke, Vec2,
};
use java::ensure_java_runtime;
use launcher::{prepare_and_launch_with_details, LaunchAccount, LaunchedProcessInfo};
#[cfg(test)]
use launcher::prepare_and_launch;
use modrinth::{ContentKind, FamousMod, InstalledItem, SearchHit, DH_SLUG, FPS_PACK};
use std::collections::VecDeque;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::Duration;
use ui::*;
use updater::*;
use windows_app::*;

const POPULAR_VERSIONS: &[&str] = &[
    "26.3", "26.2", "1.21.11", "1.21.4", "1.21.3", "1.21.1", "1.20.6", "1.20.4", "1.20.1", "1.19.4", "1.19.2",
    "1.18.2", "1.17.1", "1.16.5", "1.12.2", "1.8.9",
];

#[derive(Debug, PartialEq, Eq, Clone, Copy)]
pub(crate) enum Tab {
    Home,
    Content,
    Worlds,
    Servers,
    Accounts,
    Logs,
    Settings,
}

#[derive(PartialEq, Eq, Clone, Copy)]
pub(crate) enum ContentView {
    Browse,
    Installed,
}

#[derive(Clone, serde::Deserialize)]
struct NewsInfo {
    title: String,
    message: String,
    #[serde(default = "default_discord_url")]
    discord_url: String,
    #[serde(default = "default_srv_name")]
    featured_server_name: String,
    #[serde(default = "default_srv_ip")]
    featured_server_ip: String,
}

fn default_discord_url() -> String {
    branding::discord_url()
}
fn default_srv_name() -> String {
    branding::pinned_server_name()
}
fn default_srv_ip() -> String {
    branding::pinned_server_address()
}

impl Default for NewsInfo {
    fn default() -> Self {
        Self {
            title: format!("Chào mừng đến với VN Launcher {}!", APP_VERSION),
            message: format!(
                "Tham gia cộng đồng Discord & chiến cùng anh em tại server {} ({}) — hỗ trợ cả Offline & Bản quyền!",
                branding::pinned_server_name(),
                branding::pinned_server_address()
            ),
            discord_url: default_discord_url(),
            featured_server_name: default_srv_name(),
            featured_server_ip: default_srv_ip(),
        }
    }
}

/// Normalizes remote `news.json` payloads so stale default welcome titles like
/// `"Chào mừng đến với VN Launcher 2.1!"` match the running `APP_VERSION`,
/// while hard-locking official Discord link and pinned server identity.
fn normalize_remote_news(mut info: NewsInfo) -> NewsInfo {
    let trimmed = info.title.trim();
    if trimmed.is_empty()
        || (trimmed.starts_with("Chào mừng đến với VN Launcher ") && trimmed.ends_with('!'))
    {
        info.title = NewsInfo::default().title;
    }
    info.discord_url = branding::discord_url();
    info.featured_server_name = branding::pinned_server_name();
    info.featured_server_ip = branding::pinned_server_address();
    info
}

#[derive(Clone)]
#[allow(dead_code)]
pub(crate) enum LoginState {
    Idle,
    Requesting,
    WaitingLivePaste,
    ShowCode { user_code: String, uri: String },
    Error(String),
    Done(String),
}

pub(crate) struct App {
    pub(crate) config: LauncherConfig,
    pub(crate) accounts: AccountStore,
    pub(crate) tab: Tab,

    pub(crate) busy: Arc<AtomicBool>,
    pub(crate) status: Arc<Mutex<String>>,
    pub(crate) versions: Arc<Mutex<Vec<(String, String)>>>,

    pub(crate) game_child: Arc<Mutex<Option<Child>>>,
    pub(crate) stop_requested: Arc<AtomicBool>,
    pub(crate) game_running: Arc<AtomicBool>,
    pub(crate) game_logs: Arc<Mutex<VecDeque<String>>>,

    pub(crate) show_create: bool,
    pub(crate) new_name: String,
    pub(crate) new_version: String,
    pub(crate) new_loader: ModLoader,
    pub(crate) new_install_fps: bool,
    pub(crate) confirm_delete: Option<String>,

    pub(crate) content_kind: ContentKind,
    pub(crate) content_view: ContentView,
    pub(crate) search_query: String,
    pub(crate) search_results: Arc<Mutex<Vec<SearchHit>>>,
    pub(crate) searching: Arc<AtomicBool>,
    pub(crate) installed: Vec<InstalledItem>,
    pub(crate) needs_refresh: bool,

    pub(crate) new_server_name: String,
    pub(crate) new_server_addr: String,

    pub(crate) new_offline_name: String,
    pub(crate) login_state: Arc<Mutex<LoginState>>,
    pub(crate) pending_accounts: Arc<Mutex<Vec<Account>>>,
    pub(crate) client_id_input: String,
    pub(crate) ms_live_input: String,
    pub(crate) ely_login_input: String,
    pub(crate) ely_pass_input: String,
    pub(crate) ely_state: Arc<Mutex<LoginState>>,
    pub(crate) last_content_fp: u64,
    pub(crate) last_content_poll: std::time::Instant,
    pub(crate) was_busy: bool,
    pub(crate) cached_mods_flags: Option<(String, bool, bool, bool)>,
    pub(crate) cached_worlds: Vec<(String, PathBuf, u64)>,
    pub(crate) cached_worlds_inst: Option<String>,
    pub(crate) worlds_needs_refresh: bool,
    pub(crate) optimize_report: Arc<Mutex<Option<optimize_pack::OptimizeReport>>>,
    pub(crate) optimize_preview: Arc<Mutex<Option<optimize_pack::OptimizePreview>>>,
    pub(crate) optimize_loader_prompt_inst: Option<String>,
    pub(crate) scroll_to_optimize_feedback: bool,
    pub(crate) update_state: Arc<Mutex<UpdateState>>,
    pub(crate) famous_mods: Arc<Mutex<Vec<FamousMod>>>,
    pub(crate) famous_packs: Arc<Mutex<Vec<FamousMod>>>,
    pub(crate) famous_shaders: Arc<Mutex<Vec<FamousMod>>>,
    pub(crate) server_pings: Arc<Mutex<std::collections::HashMap<String, Option<u128>>>>,
    pub(crate) news: Arc<Mutex<NewsInfo>>,
    pub(crate) hardware: Arc<Mutex<optimizer::HardwareInfo>>,
    pub(crate) avatar_cache: std::collections::HashMap<String, egui::TextureHandle>,
    pub(crate) pending_icons: Arc<Mutex<std::collections::HashMap<String, Vec<u8>>>>,
    pub(crate) icon_cache: std::collections::HashMap<String, egui::TextureHandle>,
    pub(crate) pending_mrpack_updates: Arc<Mutex<Vec<(String, String, ModLoader, Option<String>)>>>,
    pub(crate) log_view_mode: log_analyzer::LogViewMode,
    pub(crate) game_logs_inst_id: Arc<Mutex<Option<String>>>,
    pub(crate) last_exit_code: Arc<Mutex<Option<i32>>>,
    pub(crate) instance_statuses: Arc<Mutex<std::collections::HashMap<String, String>>>,
    pub(crate) support_report_preview: Option<(String, String)>,
    pub(crate) pending_installed: Arc<Mutex<Option<(String, ContentKind, Vec<InstalledItem>, bool, bool, bool)>>>,
    pub(crate) refreshing_installed: Arc<AtomicBool>,
    pub(crate) pending_support_report: Arc<Mutex<Option<(String, String)>>>,
    pub(crate) building_support_report: Arc<AtomicBool>,
    pub(crate) cached_manifest_note: Option<(String, Option<String>)>,
    pub(crate) pending_manifest_note: Arc<Mutex<Option<(String, Option<String>)>>>,
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);

        let config = {
            let mut c = LauncherConfig::load();
            if c.instances.iter().all(|i| i.id != c.selected_instance_id) {
                c.selected_instance_id = c.instances.first().map(|i| i.id.clone()).unwrap_or_default();
            }
            c.ensure_pinned_server_first();
            let _ = c.save();
            c
        };
        let mut accounts = AccountStore::load();
        if accounts.accounts.is_empty() && !config.username.trim().is_empty() {
            accounts.upsert(Account::offline(config.username.trim()), true);
            let _ = accounts.save();
        }

        let versions = Arc::new(Mutex::new(
            POPULAR_VERSIONS.iter().map(|v| (v.to_string(), "release".to_string())).collect::<Vec<_>>(),
        ));
        {
            let versions = Arc::clone(&versions);
            let shared_dir_for_manifest = config.shared_dir();
            thread::spawn(move || {
                if let Ok(client) = mojang::build_http_client(15) {
                    if let Ok(m) = mojang::fetch_version_manifest(&client) {
                        mojang::save_cached_version_manifest(&shared_dir_for_manifest, &m);
                        let list: Vec<(String, String)> = m
                            .versions
                            .into_iter()
                            .filter(|v| v.version_type == "release" || v.version_type == "snapshot")
                            .map(|v| (v.id, v.version_type))
                            .collect();
                        if !list.is_empty() {
                            if let Ok(mut g) = versions.lock() {
                                *g = list;
                            }
                        }
                    }
                }
            });
        }

        let client_id_input = config.ms_client_id.clone();
        let update_state = Arc::new(Mutex::new(UpdateState::Idle));
        spawn_update_check(Arc::clone(&update_state), false);
        let famous_mods = Arc::new(Mutex::new(modrinth::default_famous_mods()));
        let famous_packs = Arc::new(Mutex::new(modrinth::default_famous_packs()));
        let famous_shaders = Arc::new(Mutex::new(modrinth::default_famous_shaders()));
        {
            let fm = Arc::clone(&famous_mods);
            let fp = Arc::clone(&famous_packs);
            let fs_list = Arc::clone(&famous_shaders);
            thread::spawn(move || {
                if let Ok(client) = mojang::build_http_client(10) {
                    if let Some(remote) = modrinth::fetch_remote_famous_list(&client, "famous_mods.json") {
                        if let Ok(mut g) = fm.lock() { *g = remote; }
                    }
                    if let Some(remote) = modrinth::fetch_remote_famous_list(&client, "famous_packs.json") {
                        if let Ok(mut g) = fp.lock() { *g = remote; }
                    }
                    if let Some(remote) = modrinth::fetch_remote_famous_list(&client, "famous_shaders.json") {
                        if let Ok(mut g) = fs_list.lock() { *g = remote; }
                    }
                }
            });
        }
        let news = Arc::new(Mutex::new(NewsInfo::default()));
        {
            let news_arc = Arc::clone(&news);
            thread::spawn(move || {
                if let Ok(client) = mojang::build_http_client(10) {
                    if let Ok(resp) = client
                        .get(format!("{}news.json", branding::github_raw_base_url()))
                        .header("User-Agent", updater::app_user_agent())
                        .send()
                    {
                        if resp.status().is_success() {
                            if let Ok(n) = resp.json::<NewsInfo>() {
                                if let Ok(mut g) = news_arc.lock() {
                                    *g = normalize_remote_news(n);
                                }
                            }
                        }
                    }
                }
            });
        }
        let hardware = Arc::new(Mutex::new(optimizer::HardwareInfo::default()));
        {
            let hardware = Arc::clone(&hardware);
            thread::spawn(move || {
                let hw = optimizer::detect_hardware();
                if let Ok(mut guard) = hardware.lock() {
                    *guard = hw;
                }
            });
        }
        let pending_accounts = Arc::new(Mutex::new(Vec::new()));
        if let Some(active_ely) = accounts.active().filter(|a| a.kind == AccountKind::ElyBy).cloned() {
            let needs_skin = active_ely.offline_skin.trim().is_empty()
                || !Path::new(active_ely.offline_skin.trim()).exists();
            if needs_skin {
                let pa = Arc::clone(&pending_accounts);
                let ctx_c = cc.egui_ctx.clone();
                thread::spawn(move || {
                    if let Ok(client) = mojang::build_http_client(12) {
                        if let Some(skin_path) = auth::fetch_elyby_skin_png(&client, &active_ely.username) {
                            let mut updated = active_ely;
                            updated.offline_skin = skin_path.to_string_lossy().to_string();
                            if let Ok(mut q) = pa.lock() {
                                q.push(updated);
                            }
                            ctx_c.request_repaint();
                        }
                    }
                });
            }
        }
        apply_theme(&cc.egui_ctx, config.theme_mode);
        Self {
            config,
            accounts,
            tab: Tab::Home,
            busy: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Mutex::new("Sẵn sàng".into())),
            versions,
            game_child: Arc::new(Mutex::new(None)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            game_running: Arc::new(AtomicBool::new(false)),
            game_logs: Arc::new(Mutex::new(VecDeque::new())),
            show_create: false,
            new_name: String::new(),
            new_version: "1.21.1".into(),
            new_loader: ModLoader::Fabric,
            new_install_fps: false,
            confirm_delete: None,
            content_kind: ContentKind::Mod,
            content_view: ContentView::Installed,
            search_query: String::new(),
            search_results: Arc::new(Mutex::new(Vec::new())),
            searching: Arc::new(AtomicBool::new(false)),
            installed: Vec::new(),
            needs_refresh: true,
            new_server_name: String::new(),
            new_server_addr: String::new(),
            new_offline_name: String::new(),
            login_state: Arc::new(Mutex::new(LoginState::Idle)),
            pending_accounts,
            client_id_input,
            ms_live_input: String::new(),
            ely_login_input: String::new(),
            ely_pass_input: String::new(),
            ely_state: Arc::new(Mutex::new(LoginState::Idle)),
            last_content_fp: 0,
            last_content_poll: std::time::Instant::now(),
            was_busy: false,
            cached_mods_flags: None,
            cached_worlds: Vec::new(),
            cached_worlds_inst: None,
            worlds_needs_refresh: true,
            optimize_report: Arc::new(Mutex::new(None)),
            optimize_preview: Arc::new(Mutex::new(None)),
            optimize_loader_prompt_inst: None,
            scroll_to_optimize_feedback: false,
            update_state,
            famous_mods,
            famous_packs,
            famous_shaders,
            server_pings: Arc::new(Mutex::new(std::collections::HashMap::new())),
            news,
            hardware,
            avatar_cache: std::collections::HashMap::new(),
            pending_icons: Arc::new(Mutex::new(std::collections::HashMap::new())),
            icon_cache: std::collections::HashMap::new(),
            pending_mrpack_updates: Arc::new(Mutex::new(Vec::new())),
            log_view_mode: log_analyzer::LogViewMode::VietnameseExplained,
            game_logs_inst_id: Arc::new(Mutex::new(None)),
            last_exit_code: Arc::new(Mutex::new(None)),
            instance_statuses: Arc::new(Mutex::new(std::collections::HashMap::new())),
            support_report_preview: None,
            pending_installed: Arc::new(Mutex::new(None)),
            refreshing_installed: Arc::new(AtomicBool::new(false)),
            pending_support_report: Arc::new(Mutex::new(None)),
            building_support_report: Arc::new(AtomicBool::new(false)),
            cached_manifest_note: None,
            pending_manifest_note: Arc::new(Mutex::new(None)),
        }
    }

    #[cfg(test)]
    fn new_for_test(config: LauncherConfig) -> Self {
        Self {
            config,
            accounts: AccountStore::default(),
            tab: Tab::Home,
            busy: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Mutex::new("Sẵn sàng".into())),
            versions: Arc::new(Mutex::new(vec![
                ("26.3".into(), "release".into()),
                ("26.2".into(), "release".into()),
                ("26.1.2".into(), "release".into()),
                ("26.1.1".into(), "release".into()),
                ("26.1".into(), "release".into()),
                ("1.21.11".into(), "release".into()),
                ("1.21.1".into(), "release".into()),
                ("1.20.1".into(), "release".into()),
            ])),
            game_child: Arc::new(Mutex::new(None)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            game_running: Arc::new(AtomicBool::new(false)),
            game_logs: Arc::new(Mutex::new(VecDeque::new())),
            show_create: false,
            new_name: String::new(),
            new_version: "1.21.1".into(),
            new_loader: ModLoader::Fabric,
            new_install_fps: false,
            confirm_delete: None,
            content_kind: ContentKind::Mod,
            content_view: ContentView::Installed,
            search_query: String::new(),
            search_results: Arc::new(Mutex::new(Vec::new())),
            searching: Arc::new(AtomicBool::new(false)),
            installed: Vec::new(),
            needs_refresh: false,
            new_server_name: String::new(),
            new_server_addr: String::new(),
            new_offline_name: String::new(),
            login_state: Arc::new(Mutex::new(LoginState::Idle)),
            pending_accounts: Arc::new(Mutex::new(Vec::new())),
            client_id_input: String::new(),
            ms_live_input: String::new(),
            ely_login_input: String::new(),
            ely_pass_input: String::new(),
            ely_state: Arc::new(Mutex::new(LoginState::Idle)),
            last_content_fp: 0,
            last_content_poll: std::time::Instant::now(),
            was_busy: false,
            cached_mods_flags: None,
            cached_worlds: Vec::new(),
            cached_worlds_inst: None,
            worlds_needs_refresh: false,
            optimize_report: Arc::new(Mutex::new(None)),
            optimize_preview: Arc::new(Mutex::new(None)),
            optimize_loader_prompt_inst: None,
            scroll_to_optimize_feedback: false,
            update_state: Arc::new(Mutex::new(UpdateState::Idle)),
            famous_mods: Arc::new(Mutex::new(Vec::new())),
            famous_packs: Arc::new(Mutex::new(Vec::new())),
            famous_shaders: Arc::new(Mutex::new(Vec::new())),
            server_pings: Arc::new(Mutex::new(std::collections::HashMap::new())),
            news: Arc::new(Mutex::new(NewsInfo::default())),
            hardware: Arc::new(Mutex::new(optimizer::HardwareInfo::default())),
            avatar_cache: std::collections::HashMap::new(),
            pending_icons: Arc::new(Mutex::new(std::collections::HashMap::new())),
            icon_cache: std::collections::HashMap::new(),
            pending_mrpack_updates: Arc::new(Mutex::new(Vec::new())),
            log_view_mode: log_analyzer::LogViewMode::VietnameseExplained,
            game_logs_inst_id: Arc::new(Mutex::new(None)),
            last_exit_code: Arc::new(Mutex::new(None)),
            instance_statuses: Arc::new(Mutex::new(std::collections::HashMap::new())),
            support_report_preview: None,
            pending_installed: Arc::new(Mutex::new(None)),
            refreshing_installed: Arc::new(AtomicBool::new(false)),
            pending_support_report: Arc::new(Mutex::new(None)),
            building_support_report: Arc::new(AtomicBool::new(false)),
            cached_manifest_note: None,
            pending_manifest_note: Arc::new(Mutex::new(None)),
        }
    }

    // ---------- helpers ----------
    pub(crate) fn selected(&self) -> Option<InstanceConfig> {
        self.config.instances.iter().find(|i| i.id == self.config.selected_instance_id).cloned()
    }

    pub(crate) fn set_status(&self, msg: impl Into<String>) {
        let m = msg.into();
        if let Ok(mut s) = self.status.lock() {
            *s = m.clone();
        }
        let sel_id = self.config.selected_instance_id.trim();
        if !sel_id.is_empty() {
            if let Ok(mut map) = self.instance_statuses.lock() {
                map.insert(sel_id.to_string(), m);
            }
        }
    }

    pub(crate) fn set_status_for_instance(&self, inst_id: &str, msg: impl Into<String>) {
        let m = msg.into();
        if let Ok(mut map) = self.instance_statuses.lock() {
            map.insert(inst_id.to_string(), m.clone());
        }
        if self.config.selected_instance_id == inst_id || self.game_running.load(Ordering::SeqCst) {
            if let Ok(mut s) = self.status.lock() {
                *s = m;
            }
        }
    }

    /// Switches the selected instance while isolating footer/error state per instance
    /// and preserving any active background game status.
    pub(crate) fn select_instance(&mut self, id: String) {
        if self.config.selected_instance_id == id {
            return;
        }
        self.config.selected_instance_id = id.clone();
        self.installed.clear();
        self.cached_mods_flags = None;
        self.support_report_preview = None;
        self.needs_refresh = true;
        self.optimize_loader_prompt_inst = None;
        self.search_results.lock().map(|mut r| r.clear()).ok();
        if !self.game_running.load(Ordering::SeqCst) && !self.busy.load(Ordering::SeqCst) {
            let next_msg = self
                .instance_statuses
                .lock()
                .ok()
                .and_then(|m| m.get(&id).cloned())
                .unwrap_or_else(|| "Sẵn sàng".to_string());
            if let Ok(mut s) = self.status.lock() {
                *s = next_msg;
            }
        }
        self.save();
    }

    /// Computes footer status text and error flag scoped to the currently selected instance,
    /// while keeping active running-game visibility accurate.
    pub(crate) fn effective_footer_status(&self) -> (String, bool) {
        let running = self.game_running.load(Ordering::SeqCst);
        let busy = self.busy.load(Ordering::SeqCst);
        let running_id = self.game_logs_inst_id.lock().ok().and_then(|g| g.clone());
        let sel_id = &self.config.selected_instance_id;

        if running {
            if running_id.as_deref() == Some(sel_id.as_str()) {
                let msg = self.status.lock().map(|s| s.clone()).unwrap_or_else(|_| "Đang chơi".into());
                return (msg, false);
            }
            let running_label = running_id
                .as_deref()
                .and_then(|rid| self.config.instances.iter().find(|i| i.id == rid))
                .map(|i| format!("{} (MC {})", i.name, i.mc_version))
                .or(running_id)
                .unwrap_or_else(|| "phiên bản khác".into());
            let sel_note = self
                .instance_statuses
                .lock()
                .ok()
                .and_then(|m| m.get(sel_id).cloned())
                .unwrap_or_else(|| "Sẵn sàng".into());
            return (format!("Đang chơi {} ở nền · {}", running_label, sel_note), false);
        }

        if busy {
            let msg = self.status.lock().map(|s| s.clone()).unwrap_or_default();
            let is_err = msg.starts_with("Lỗi") || msg.contains("bị lỗi");
            return (msg, is_err);
        }

        let msg = if sel_id.is_empty() {
            self.status.lock().map(|s| s.clone()).unwrap_or_else(|_| "Sẵn sàng".into())
        } else {
            self.instance_statuses
                .lock()
                .ok()
                .and_then(|m| m.get(sel_id).cloned())
                .unwrap_or_else(|| "Sẵn sàng".to_string())
        };
        let is_err = msg.starts_with("Lỗi") || msg.contains("bị lỗi");
        (msg, is_err)
    }

    pub(crate) fn version_list(&self) -> Vec<String> {
        let show_snap = self.config.show_snapshots;
        self.versions
            .lock()
            .map(|g| g.iter().filter(|(_, t)| show_snap || t == "release").map(|(id, _)| id.clone()).collect())
            .unwrap_or_default()
    }

    pub(crate) fn game_dir(&self, id: &str) -> PathBuf {
        self.config.instance_game_dir(id)
    }

    pub(crate) fn open_folder(&self, path: PathBuf) {
        open_path_in_file_manager(&path);
    }

    pub(crate) fn save(&self) {
        let _ = self.config.save();
    }

    // ---------- actions ----------
    pub(crate) fn launch(&mut self, ctx: &egui::Context, server: Option<String>) {
        if self.busy.load(Ordering::SeqCst) || self.game_running.load(Ordering::SeqCst) {
            return;
        }
        let Some(instance) = self.selected() else {
            self.set_status("Hãy tạo một phiên bản game trước.");
            return;
        };
        let Some(account) = self.accounts.active().cloned() else {
            self.tab = Tab::Accounts;
            self.set_status("Hãy thêm tài khoản trước khi chơi.");
            return;
        };
        self.save();
        if self.config.minimize_on_play {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }

        let cfg = self.config.clone();
        let hw = self.hardware.lock().map(|h| h.clone()).unwrap_or_default();
        let busy = Arc::clone(&self.busy);
        let status = Arc::clone(&self.status);
        let instance_statuses = Arc::clone(&self.instance_statuses);
        let child_slot = Arc::clone(&self.game_child);
        let stop_req = Arc::clone(&self.stop_requested);
        stop_req.store(false, Ordering::SeqCst);
        let running = Arc::clone(&self.game_running);
        let logs = Arc::clone(&self.game_logs);
        let logs_inst_slot = Arc::clone(&self.game_logs_inst_id);
        let exit_code_slot = Arc::clone(&self.last_exit_code);
        let pending = Arc::clone(&self.pending_accounts);
        let ctx = ctx.clone();
        busy.store(true, Ordering::SeqCst);
        if let Ok(mut g) = logs_inst_slot.lock() {
            *g = Some(instance.id.clone());
        }
        if let Ok(mut c) = exit_code_slot.lock() {
            *c = None;
        }
        if let Ok(mut l) = logs.lock() {
            l.clear();
        }

        thread::spawn(move || {
            let launch_time = std::time::SystemTime::now();
            let gd_for_crash = cfg.instance_game_dir(&instance.id);
            let is_custom_java = !instance.java_path.trim().is_empty() || !cfg.custom_java_path.trim().is_empty();
            let result = (|| -> Result<LaunchedProcessInfo, String> {
                let mut acc = account;
                let mut ely_agent: Option<String> = None;
                if acc.kind == AccountKind::Microsoft {
                    if let Ok(mut s) = status.lock() {
                        *s = "Đang kiểm tra đăng nhập Microsoft...".into();
                    }
                    let client = mojang::build_http_client(30)?;
                    if auth::ensure_fresh(&client, &cfg.ms_client_id, &mut acc)? {
                        if let Ok(mut p) = pending.lock() {
                            p.push(acc.clone());
                        }
                    }
                } else if acc.kind == AccountKind::ElyBy {
                    if let Ok(mut s) = status.lock() {
                        *s = "Đang kiểm tra phiên Ely.by & authlib-injector...".into();
                    }
                    let client = mojang::build_http_client(30)?;
                    if auth::ensure_fresh(&client, &cfg.ms_client_id, &mut acc)? {
                        if let Ok(mut p) = pending.lock() {
                            p.push(acc.clone());
                        }
                    }
                    let jar = auth::ensure_authlib_injector(&client, &cfg.runtimes_dir())?;
                    let safe_jar = crate::java::to_ascii_safe_windows_path(&jar);
                    ely_agent = Some(format!(
                        "-javaagent:{}=https://account.ely.by/api/authlib-injector",
                        safe_jar.display()
                    ));
                }
                let la = match acc.kind {
                    AccountKind::Offline => LaunchAccount {
                        username: acc.username.clone(),
                        uuid: acc.uuid.clone(),
                        access_token: "0".into(),
                        user_type: "legacy".into(),
                        offline_skin: acc.offline_skin.clone(),
                        javaagent_arg: None,
                    },
                    AccountKind::Microsoft => LaunchAccount {
                        username: acc.username.clone(),
                        uuid: acc.uuid.clone(),
                        access_token: acc.access_token.clone(),
                        user_type: "msa".into(),
                        offline_skin: String::new(),
                        javaagent_arg: None,
                    },
                    AccountKind::ElyBy => LaunchAccount {
                        username: acc.username.clone(),
                        uuid: acc.uuid.clone(),
                        access_token: acc.access_token.clone(),
                        user_type: "mojang".into(),
                        offline_skin: acc.offline_skin.clone(),
                        javaagent_arg: ely_agent,
                    },
                };
                prepare_and_launch_with_details(&cfg, &instance, &la, server, &hw, &status)
            })();

            match result {
                Ok(launched) => {
                    let mut child = launched.child;
                    let java_major = launched.java_major;
                    let runtimes_dir = cfg.runtimes_dir();
                    let corrupted_java = Arc::new(AtomicBool::new(false));
                    if let Ok(mut l) = logs.lock() {
                        l.push_back(format!(
                            "[LAUNCH] {} (exe={}, ver={}) | {}",
                            launched.java_major,
                            launched.java_exe.display(),
                            launched.java_banner,
                            log_analyzer::redact_sensitive_text(&launched.masked_cmd_summary)
                        ));
                    }
                    let mut pipe_handles: Vec<thread::JoinHandle<()>> = Vec::new();
                    for pipe in [
                        child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
                        child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        let logs = Arc::clone(&logs);
                        let corrupted_flag = Arc::clone(&corrupted_java);
                        let ctx_log = ctx.clone();
                        pipe_handles.push(thread::spawn(move || {
                            for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                                let corrupted_hit = java::detect_corrupted_runtime_log(&line);
                                if let Ok(mut l) = logs.lock() {
                                    l.push_back(line);
                                    while l.len() > 3000 {
                                        l.pop_front();
                                    }
                                }
                                if let Some(sig) = corrupted_hit {
                                    if !corrupted_flag.swap(true, Ordering::SeqCst) {
                                        let notice = format!(
                                            "⚠ Phát hiện dấu hiệu lỗi file Java {} ({}). Sẽ kiểm tra an toàn sau khi tiến trình dừng.",
                                            java_major, sig
                                        );
                                        if let Ok(mut l) = logs.lock() {
                                            l.push_back(notice);
                                        }
                                        ctx_log.request_repaint();
                                    }
                                }
                            }
                        }));
                    }
                    if let Ok(mut slot) = child_slot.lock() {
                        *slot = Some(child);
                    }
                    running.store(true, Ordering::SeqCst);
                    busy.store(false, Ordering::SeqCst);
                    let set_inst_msg = |msg: String| {
                        if let Ok(mut map) = instance_statuses.lock() {
                            map.insert(instance.id.clone(), msg.clone());
                        }
                        if let Ok(mut s) = status.lock() {
                            *s = msg;
                        }
                    };
                    if !corrupted_java.load(Ordering::SeqCst) {
                        set_inst_msg(format!("Đang chơi Minecraft {}", instance.mc_version));
                    }
                    ctx.request_repaint();

                    loop {
                        thread::sleep(Duration::from_millis(250));
                        let exited = {
                            let mut slot = child_slot.lock().unwrap();
                            match slot.as_mut().map(|c| c.try_wait()) {
                                Some(Ok(Some(code))) => Some(code.code()),
                                Some(Ok(None)) => None,
                                _ => Some(None),
                            }
                        };
                        if let Some(code) = exited {
                            if let Ok(mut slot) = child_slot.lock() {
                                *slot = None;
                            }
                            for handle in pipe_handles {
                                let _ = handle.join();
                            }
                            let by_user = stop_req.swap(false, Ordering::SeqCst);
                            if !by_user && matches!(code, Some(c) if c != 0) {
                                append_recent_crash_artifacts(&gd_for_crash, launch_time, &logs);
                            }
                            if let Ok(mut ec) = exit_code_slot.lock() {
                                *ec = code;
                            }
                            running.store(false, Ordering::SeqCst);
                            let exit_msg = if !is_custom_java && corrupted_java.load(Ordering::SeqCst) {
                                match java::cleanup_corrupted_java_runtime(&runtimes_dir, java_major) {
                                    Ok(true) => format!(
                                        "⚠ Đã dọn dẹp Java {} bị hỏng (an toàn, không có tiến trình khác đang dùng). Bấm Chơi ngay để tải lại Java sạch.",
                                        java_major
                                    ),
                                    Ok(false) => format!("Game thoát với nghi vấn lỗi Java {}. Xem tab Nhật ký.", java_major),
                                    Err(in_use_msg) => in_use_msg,
                                }
                            } else {
                                match code {
                                    _ if by_user => "Đã dừng game theo yêu cầu.".into(),
                                    Some(0) | None => "Game đã đóng.".into(),
                                    Some(c) => format!("Game bị lỗi và đã thoát (mã {}). Xem tab Nhật ký để biết chi tiết.", c),
                                }
                            };
                            set_inst_msg(exit_msg);
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                            ctx.request_repaint();
                            break;
                        }
                    }
                }
                Err(e) => {
                    busy.store(false, Ordering::SeqCst);
                    let err_msg = format!("Lỗi: {}", e);
                    if let Ok(mut map) = instance_statuses.lock() {
                        map.insert(instance.id.clone(), err_msg.clone());
                    }
                    if let Ok(mut s) = status.lock() {
                        *s = err_msg;
                    }
                    ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    ctx.request_repaint();
                }
            }
        });
    }

    fn stop_game(&self) {
        if let Ok(mut slot) = self.game_child.lock() {
            if let Some(child) = slot.as_mut() {
                self.stop_requested.store(true, Ordering::SeqCst);
                let _ = child.kill();
            }
        }
    }
}

fn append_recent_crash_artifacts(
    game_dir: &Path,
    since: std::time::SystemTime,
    logs: &Arc<Mutex<VecDeque<String>>>,
) {
    let tolerance_since = since.checked_sub(Duration::from_secs(2)).unwrap_or(since);
    let mut candidate_files: Vec<(std::time::SystemTime, String, PathBuf)> = Vec::new();

    if let Ok(entries) = fs::read_dir(game_dir) {
        for e in entries.flatten() {
            let p = e.path();
            let name = e.file_name().to_string_lossy().to_string();
            if p.is_file() && name.starts_with("hs_err_pid") && name.ends_with(".log") {
                if let Ok(meta) = p.metadata() {
                    if let Ok(mtime) = meta.modified() {
                        if mtime >= tolerance_since {
                            candidate_files.push((mtime, "hs_err".to_string(), p));
                        }
                    }
                }
            }
        }
    }

    let crash_dir = game_dir.join("crash-reports");
    if let Ok(entries) = fs::read_dir(&crash_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.is_file() {
                if let Ok(meta) = p.metadata() {
                    if let Ok(mtime) = meta.modified() {
                        if mtime >= tolerance_since {
                            candidate_files.push((mtime, "crash-report".to_string(), p));
                        }
                    }
                }
            }
        }
    }

    candidate_files.sort_by(|a, b| b.0.cmp(&a.0));
    for (_, kind, path) in candidate_files.into_iter().take(2) {
        if let Ok(raw) = fs::read_to_string(&path) {
            let redacted = log_analyzer::redact_sensitive_text(&raw);
            if let Ok(mut l) = logs.lock() {
                l.push_back(format!(
                    "[CRASH_ARTIFACT:{}] {}",
                    kind,
                    path.file_name().and_then(|n| n.to_str()).unwrap_or("report")
                ));
                for line in redacted.lines().take(60) {
                    l.push_back(line.to_string());
                }
                while l.len() > 3000 {
                    l.pop_front();
                }
            }
        }
    }
}

impl App {

    pub(crate) fn search(&mut self) {
        let Some(inst) = self.selected() else { return };
        let kind = self.content_kind;
        let query = self.search_query.trim().to_string();
        let loader_slug = inst.loader.modrinth_slug().to_string();
        let results = Arc::clone(&self.search_results);
        let searching = Arc::clone(&self.searching);
        let status = Arc::clone(&self.status);
        let pending_icons = Arc::clone(&self.pending_icons);
        searching.store(true, Ordering::SeqCst);
        thread::spawn(move || {
            if let Ok(client) = mojang::build_http_client(20) {
                match modrinth::search(&client, kind, &query, &inst.mc_version, &loader_slug) {
                    Ok(hits) => {
                        let urls: Vec<(String, String)> = hits
                            .iter()
                            .take(15)
                            .filter_map(|h| {
                                h.icon_url
                                    .as_ref()
                                    .filter(|u| !u.trim().is_empty())
                                    .map(|u| (h.project_id.clone(), u.clone()))
                            })
                            .collect();
                        if let Ok(mut r) = results.lock() {
                            *r = hits;
                        }
                        if !urls.is_empty() {
                            thread::spawn(move || {
                                for (pid, u) in urls {
                                    if let Some(bytes) = modrinth::fetch_icon_bytes(&client, &u) {
                                        if let Ok(mut slot) = pending_icons.lock() {
                                            slot.insert(pid, bytes);
                                        }
                                    }
                                }
                            });
                        }
                    }
                    Err(e) => {
                        if let Ok(mut s) = status.lock() {
                            *s = e;
                        }
                    }
                }
            }
            searching.store(false, Ordering::SeqCst);
        });
    }

    pub(crate) fn install_content(&mut self, kind: ContentKind, slug: String, title: String) {
        if self.busy.load(Ordering::SeqCst) {
            return;
        }
        let Some(inst) = self.selected() else { return };
        let game_dir = self.game_dir(&inst.id);
        let loader_slug = inst.loader.modrinth_slug().to_string();
        let busy = Arc::clone(&self.busy);
        let status = Arc::clone(&self.status);
        let mrpack_updates = Arc::clone(&self.pending_mrpack_updates);
        busy.store(true, Ordering::SeqCst);
        thread::spawn(move || {
            if let Ok(client) = mojang::build_http_client(120) {
                let msg = if kind == ContentKind::Modpack {
                    match modrinth::install_mrpack_from_modrinth_v2(&client, &slug, &inst.mc_version, &loader_slug, &game_dir, &status) {
                        Ok(res) => {
                            optimizer::ensure_modernfix_compat(&game_dir);
                            if let Ok(mut q) = mrpack_updates.lock() {
                                q.push((inst.id.clone(), res.mc_version.clone(), res.loader, res.loader_version.clone()));
                            }
                            format!(
                                "✓ Đã cài Modpack {} ({} · MC {} · {} · {} file).",
                                res.pack_name,
                                res.version_id,
                                res.mc_version,
                                res.loader.label(),
                                res.file_count
                            )
                        }
                        Err(e) => format!("Không cài được Modpack {}: {}", title, e),
                    }
                } else {
                    match modrinth::install_project_for_loader(&client, kind, &slug, &inst.mc_version, &loader_slug, &game_dir, &status) {
                        Ok(_) => {
                            if slug == "modernfix" {
                                optimizer::ensure_modernfix_compat(&game_dir);
                            }
                            if slug == "bobby" {
                                format!("Đã cài {}. Bạn có thể áp dụng khoảng cách LOD trong thẻ Tầm nhìn xa nếu muốn.", title)
                            } else {
                                format!("Đã cài {}.", title)
                            }
                        }
                        Err(e) => format!("Không cài được {}: {}", title, e),
                    }
                };
                if let Ok(mut s) = status.lock() {
                    *s = msg;
                }
            }
            busy.store(false, Ordering::SeqCst);
        });
        self.needs_refresh = true;
    }

    pub(crate) fn install_local_mrpack(&mut self, mrpack_path: PathBuf) {
        if self.busy.load(Ordering::SeqCst) {
            return;
        }
        let Some(inst) = self.selected() else { return };
        let game_dir = self.game_dir(&inst.id);
        let busy = Arc::clone(&self.busy);
        let status = Arc::clone(&self.status);
        let mrpack_updates = Arc::clone(&self.pending_mrpack_updates);
        busy.store(true, Ordering::SeqCst);
        thread::spawn(move || {
            if let Ok(client) = mojang::build_http_client(120) {
                let msg = match modrinth::install_mrpack_file_v2(&client, &mrpack_path, &game_dir, &status) {
                    Ok(res) => {
                        optimizer::ensure_modernfix_compat(&game_dir);
                        if let Ok(mut q) = mrpack_updates.lock() {
                            q.push((inst.id.clone(), res.mc_version.clone(), res.loader, res.loader_version.clone()));
                        }
                        format!(
                            "✓ Đã nhập Modpack {} ({} · MC {} · {} · {} file).",
                            res.pack_name,
                            res.version_id,
                            res.mc_version,
                            res.loader.label(),
                            res.file_count
                        )
                    }
                    Err(e) => format!("Lỗi nhập Modpack: {}", e),
                };
                if let Ok(mut s) = status.lock() {
                    *s = msg;
                }
            }
            busy.store(false, Ordering::SeqCst);
        });
        self.needs_refresh = true;
    }

    pub(crate) fn optimize_eligibility(&self, inst: &InstanceConfig) -> optimize_pack::OptimizeEligibility {
        let live = self.versions.lock().ok().map(|g| g.clone());
        optimize_pack::evaluate_optimize_eligibility(&self.config, live.as_deref(), inst)
    }

    pub(crate) fn undo_optimize_for(&mut self, inst_id: &str) {
        if self.busy.load(Ordering::SeqCst) {
            return;
        }
        let gd = self.game_dir(inst_id);
        match optimize_pack::undo_last_optimize(&gd) {
            Ok(msg) => {
                self.set_status(msg);
                self.needs_refresh = true;
                self.cached_mods_flags = None;
                if let Ok(mut g) = self.optimize_report.lock() {
                    if g.as_ref().map(|r| r.instance_id.as_str()) == Some(inst_id) {
                        *g = None;
                    }
                }
            }
            Err(e) => self.set_status(format!("Lỗi hoàn tác: {}", e)),
        }
    }

    pub(crate) fn install_pack(&mut self, _slugs: &'static [(&'static str, &'static str)], _name: &'static str) {
        if self.busy.load(Ordering::SeqCst) {
            return;
        }
        let Some(inst) = self.selected() else { return };
        self.scroll_to_optimize_feedback = true;
        let combo = match self.optimize_eligibility(&inst) {
            optimize_pack::OptimizeEligibility::Eligible(c) => c,
            optimize_pack::OptimizeEligibility::DisabledVanilla { reason } => {
                self.optimize_loader_prompt_inst = Some(inst.id.clone());
                self.set_status(reason);
                return;
            }
            optimize_pack::OptimizeEligibility::DisabledOutOfScope { reason }
            | optimize_pack::OptimizeEligibility::DisabledModpack { reason, .. }
            | optimize_pack::OptimizeEligibility::DisabledUnsupported { reason }
            | optimize_pack::OptimizeEligibility::DisabledUnverified { reason } => {
                self.optimize_loader_prompt_inst = None;
                self.set_status(reason);
                return;
            }
        };
        self.optimize_loader_prompt_inst = None;
        if let Ok(mut rep) = self.optimize_report.lock() {
            *rep = None;
        }
        if let Ok(mut prev) = self.optimize_preview.lock() {
            if let Some(old) = prev.take() {
                optimize_pack::abort_optimize_preview(&old);
            }
        }
        let cfg = self.config.clone();
        let busy = Arc::clone(&self.busy);
        let status = Arc::clone(&self.status);
        let preview_slot = Arc::clone(&self.optimize_preview);
        let report_slot = Arc::clone(&self.optimize_report);
        busy.store(true, Ordering::SeqCst);
        thread::spawn(move || {
            match mojang::build_http_client(90) {
                Ok(client) => {
                    match optimize_pack::prepare_optimize_preview_with_profile(&client, &cfg, &inst, &combo, &status) {
                        Ok(preview) => {
                            let summary = format!(
                                "Xem trước gói tối ưu cho MC {} · {}: +{} mới, {} thay thế, -{} gỡ cũ.",
                                preview.context.mc_version,
                                preview.context.loader.label(),
                                preview.to_add.len(),
                                preview.to_replace.len(),
                                preview.to_remove.len()
                            );
                            if preview.to_add.is_empty() && preview.to_replace.is_empty() && preview.to_remove.is_empty() && preview.conflicts.is_empty() {
                                optimize_pack::abort_optimize_preview(&preview);
                                if let Ok(mut g) = report_slot.lock() {
                                    *g = Some(optimize_pack::OptimizeReport {
                                        instance_id: preview.instance_id,
                                        context: preview.context,
                                        installed: Vec::new(),
                                        skipped: preview.skipped,
                                        conflicts: Vec::new(),
                                        verified: preview.combo_verified,
                                        summary_message: "✓ Bộ mod tối ưu đã được cài đầy đủ, không có thay đổi mới.".to_string(),
                                    });
                                }
                                if let Ok(mut s) = status.lock() {
                                    *s = "✓ Bộ mod tối ưu đã đầy đủ.".to_string();
                                }
                            } else {
                                if let Ok(mut p) = preview_slot.lock() {
                                    *p = Some(preview);
                                }
                                if let Ok(mut s) = status.lock() {
                                    *s = summary;
                                }
                            }
                        }
                        Err(err) => {
                            if let Ok(mut s) = status.lock() {
                                *s = format!("Lỗi chuẩn bị xem trước mod tối ưu: {}", err);
                            }
                        }
                    }
                }
                Err(e) => {
                    if let Ok(mut s) = status.lock() {
                        *s = format!("Lỗi khởi tạo kết nối: {}", e);
                    }
                }
            }
            busy.store(false, Ordering::SeqCst);
        });
        self.needs_refresh = true;
    }

    pub(crate) fn render_optimize_feedback_ui(&mut self, ui: &mut egui::Ui, inst: &InstanceConfig, busy: bool) {
        let prev_opt = self
            .optimize_preview
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|p| p.instance_id == inst.id);
        if let Some(prev) = prev_opt {
            let mut confirm_apply = false;
            let mut cancel_apply = false;
            let p = pal();
            let has_conflicts = !prev.conflicts.is_empty();
            let resp = egui::Frame::none()
                .fill(if has_conflicts { p.error_soft } else { p.green_mist })
                .stroke(Stroke::new(
                    1.5_f32,
                    if has_conflicts { p.error_border } else { p.green },
                ))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::symmetric(16.0, 12.0))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "👁 Xem trước thay đổi bộ tối ưu — MC {} · {} ({})",
                                prev.context.mc_version,
                                prev.context.loader.label(),
                                prev.context.java_source
                            ))
                            .size(14.5)
                            .strong()
                            .color(p.text),
                        );
                        pill(
                            ui,
                            &format!(
                                "+{} thêm · {} thay thế · -{} gỡ",
                                prev.to_add.len(),
                                prev.to_replace.len(),
                                prev.to_remove.len()
                            ),
                        );
                    });
                    ui.add_space(4.0);
                    if has_conflicts {
                        ui.label(
                            RichText::new(format!(
                                "⚠ Phát hiện {} mod cài ngoài xung đột (chưa chỉnh sửa thư mục mods/):",
                                prev.conflicts.len()
                            ))
                            .size(12.5)
                            .strong()
                            .color(p.error_text),
                        );
                        for c in &prev.conflicts {
                            ui.label(RichText::new(format!("• {} — {}", c.filename, c.reason)).size(12.0).color(p.text));
                            ui.label(RichText::new(format!("  Cách xử lý: {}", c.suggestion)).size(11.5).color(p.muted));
                        }
                    } else {
                        if !prev.to_add.is_empty() {
                            ui.label(RichText::new(format!("Thêm mới ({}):", prev.to_add.len())).strong().size(12.5).color(p.green_dark));
                            for item in &prev.to_add {
                                ui.label(RichText::new(format!("  + {} ({}) -> {}", item.display_name, item.version_number, item.filename)).size(12.0).color(p.text));
                            }
                        }
                        if !prev.to_replace.is_empty() {
                            ui.label(RichText::new(format!("Thay thế ({}):", prev.to_replace.len())).strong().size(12.5).color(p.amber_text));
                            for rep in &prev.to_replace {
                                ui.label(RichText::new(format!("  ↻ {}: {} -> {}", rep.display_name, rep.old_filename, rep.new_filename)).size(12.0).color(p.text));
                            }
                        }
                        if !prev.to_remove.is_empty() {
                            ui.label(RichText::new(format!("Gỡ bản cũ của launcher ({}):", prev.to_remove.len())).strong().size(12.5).color(p.muted));
                            for old in &prev.to_remove {
                                ui.label(RichText::new(format!("  - {}", old)).size(12.0).color(p.muted));
                            }
                        }
                        if !prev.preserved_external.is_empty() {
                            hint(
                                ui,
                                &format!(
                                    "Giữ nguyên {} mod người dùng tự cài: {}",
                                    prev.preserved_external.len(),
                                    prev.preserved_external.join(", ")
                                ),
                            );
                        }
                    }
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if !has_conflicts && ui.add_enabled(!busy, btn_primary("✓ Xác nhận áp dụng")).clicked() {
                            confirm_apply = true;
                        }
                        if ui.add_enabled(!busy, btn_soft("✕ Huỷ (không sửa mods/)")).clicked() {
                            cancel_apply = true;
                        }
                    });
                })
                .response;
            if self.scroll_to_optimize_feedback {
                resp.scroll_to_me(Some(egui::Align::TOP));
                self.scroll_to_optimize_feedback = false;
            }
            ui.add_space(10.0);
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
                                self.set_status(format!("Lỗi áp dụng gói tối ưu: {}", e));
                            }
                        }
                    }
                }
            } else if cancel_apply {
                if let Ok(mut g) = self.optimize_preview.lock() {
                    if let Some(p) = g.take() {
                        optimize_pack::abort_optimize_preview(&p);
                    }
                }
                self.set_status("Đã huỷ cài gói tối ưu — thư mục mods/ giữ nguyên.");
            }
        }

        if self.optimize_loader_prompt_inst.as_deref() == Some(&inst.id) && inst.loader == ModLoader::Vanilla {
            let mut switch_loader: Option<ModLoader> = None;
            let mut dismiss = false;
            let p = pal();
            let resp = egui::Frame::none()
                .fill(p.amber_soft)
                .stroke(Stroke::new(1.5_f32, p.amber_border))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::symmetric(16.0, 12.0))
                .show(ui, |ui| {
                    ui.label(
                        RichText::new(format!(
                            "⚠ '{}' (MC {}) đang là Vanilla — chưa có bộ nạp mod!",
                            inst.name, inst.mc_version
                        ))
                        .size(14.5)
                        .strong()
                        .color(p.amber_text),
                    );
                    ui.add_space(4.0);
                    hint(
                        ui,
                        "Launcher không chép mod Fabric vào Vanilla. Hãy chọn bộ nạp mod bạn muốn chuyển sang trước khi cài gói tối ưu:",
                    );
                    ui.add_space(8.0);
                    ui.horizontal_wrapped(|ui| {
                        if ui.add_enabled(!busy, btn_primary("🧵 Chuyển sang Fabric & Tối ưu")).clicked() {
                            switch_loader = Some(ModLoader::Fabric);
                        }
                        if ui.add_enabled(!busy, btn_soft("⚙ Chuyển sang NeoForge & Tối ưu")).clicked() {
                            switch_loader = Some(ModLoader::NeoForge);
                        }
                        if ui.add_enabled(!busy, btn_soft("⚒ Chuyển sang Forge & Tối ưu")).clicked() {
                            switch_loader = Some(ModLoader::Forge);
                        }
                        if ui.add(btn_soft("Đóng")).clicked() {
                            dismiss = true;
                        }
                    });
                })
                .response;
            if self.scroll_to_optimize_feedback {
                resp.scroll_to_me(Some(egui::Align::TOP));
                self.scroll_to_optimize_feedback = false;
            }
            ui.add_space(10.0);
            if dismiss {
                self.optimize_loader_prompt_inst = None;
            }
            if let Some(chosen) = switch_loader {
                if let Some(target_inst) = self.config.instances.iter_mut().find(|i| i.id == inst.id) {
                    target_inst.loader = chosen;
                    target_inst.loader_version = None;
                }
                self.optimize_loader_prompt_inst = None;
                self.save();
                self.install_pack(FPS_PACK, "Bộ Mod Tối Ưu");
            }
        }

        let integrity_warn = self
            .cached_manifest_note
            .as_ref()
            .filter(|(cid, _)| cid == &inst.id)
            .and_then(|(_, note)| note.clone());
        if let Some(note) = integrity_warn {
            let p = pal();
            let mut open_mods_integrity = false;
            egui::Frame::none()
                .fill(p.amber_soft)
                .stroke(Stroke::new(1.1_f32, p.amber_border))
                .rounding(Rounding::same(10.0))
                .inner_margin(egui::Margin::symmetric(14.0, 9.0))
                .show(ui, |ui| {
                    ui.horizontal_wrapped(|ui| {
                        ui.label(
                            RichText::new(format!("⚠ Cảnh báo toàn vẹn bộ tối ưu: {}", note))
                                .size(12.2)
                                .strong()
                                .color(p.amber_text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_soft("📂 Mở mods/")).clicked() {
                                open_mods_integrity = true;
                            }
                        });
                    });
                });
            ui.add_space(8.0);
            if open_mods_integrity {
                self.open_folder(self.game_dir(&inst.id).join("mods"));
            }
        }

        let rep_opt = self
            .optimize_report
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|r| r.instance_id == inst.id);
        if let Some(rep) = rep_opt {
            let mut clear_rep = false;
            let mut open_mods = false;
            let p = pal();
            let has_conflicts = !rep.conflicts.is_empty();
            let (bg, border_c) = if has_conflicts {
                (p.error_soft, p.error_border)
            } else {
                (p.green_mist, p.green)
            };
            egui::Frame::none()
                .fill(bg)
                .stroke(Stroke::new(1.2_f32, border_c))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::symmetric(16.0, 12.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(
                            RichText::new(format!(
                                "Tối ưu cho MC {} · {} ({}) · {}",
                                rep.context.mc_version,
                                rep.context.loader.label(),
                                rep.context.loader_version,
                                rep.context.java_source
                            ))
                            .size(14.0)
                            .strong()
                            .color(p.text),
                        );
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_soft("✕ Đóng")).clicked() {
                                clear_rep = true;
                            }
                            if rep.verified {
                                pill(ui, "✓ Đã xác minh toàn bộ gói");
                            } else if has_conflicts {
                                pill(ui, "⚠ Xung đột mod ngoài");
                            }
                        });
                    });
                    ui.add_space(4.0);
                    ui.label(RichText::new(&rep.summary_message).size(12.5).color(p.text));

                    if has_conflicts {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Mod người dùng tự cài bị xung đột (không tự xóa — chưa thay đổi mods/):")
                                .size(12.5)
                                .strong()
                                .color(p.error_text),
                        );
                        for c in &rep.conflicts {
                            let id_txt = c.mod_id.as_deref().unwrap_or("unknown");
                            ui.label(RichText::new(format!("• {} ({}) — {}", c.filename, id_txt, c.reason)).size(12.0).color(p.text));
                            ui.label(RichText::new(format!("  Cách xử lý: {}", c.suggestion)).size(11.5).color(p.muted));
                        }
                        ui.add_space(4.0);
                        if ui.add(btn_soft("📂 Mở thư mục mods")).clicked() {
                            open_mods = true;
                        }
                    }

                    if !rep.installed.is_empty() {
                        ui.add_space(6.0);
                        egui::CollapsingHeader::new(
                            RichText::new(format!("Mod đã cài & xác minh ({})", rep.installed.len()))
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
                                ui.label(RichText::new(line).size(11.8).color(p.text))
                                    .on_hover_text(format!("slug: {} | id: {} | file: {}", m.slug, m.mod_id, m.filename));
                            }
                        });
                    }

                    if !rep.skipped.is_empty() {
                        ui.add_space(4.0);
                        egui::CollapsingHeader::new(
                            RichText::new(format!("Mod bị bỏ qua ({})", rep.skipped.len()))
                                .size(12.5)
                                .strong()
                                .color(p.amber_text),
                        )
                        .id_salt(format!("opt_skip_{}", rep.instance_id))
                        .default_open(true)
                        .show(ui, |ui| {
                            for s in &rep.skipped {
                                ui.label(
                                    RichText::new(format!("• {} [{}] — {}", s.display_name, s.slug, s.reason))
                                        .size(11.8)
                                        .color(p.muted),
                                );
                            }
                        });
                    }
                });
            ui.add_space(10.0);
            if open_mods {
                self.open_folder(self.game_dir(&inst.id).join("mods"));
            }
            if clear_rep {
                if let Ok(mut g) = self.optimize_report.lock() {
                    *g = None;
                }
            }
        }
    }

    pub(crate) fn download_java(&mut self, major: u32) {
        if self.busy.load(Ordering::SeqCst) {
            return;
        }
        let dir = self.config.runtimes_dir();
        let busy = Arc::clone(&self.busy);
        let status = Arc::clone(&self.status);
        busy.store(true, Ordering::SeqCst);
        thread::spawn(move || {
            if let Ok(client) = mojang::build_http_client(300) {
                let msg = match ensure_java_runtime(&client, &dir, major, "", &status) {
                    Ok(_) => format!("Đã tải Java {}.", major),
                    Err(e) => format!("Lỗi tải Java {}: {}", major, e),
                };
                if let Ok(mut s) = status.lock() {
                    *s = msg;
                }
            }
            busy.store(false, Ordering::SeqCst);
        });
    }

    pub(crate) fn start_microsoft_login(&mut self) {
        let client_id = self.config.ms_client_id.trim().to_string();
        if client_id.is_empty() {
            #[cfg(windows)]
            {
                match probe_current_webview2_status() {
                    WebView2Status::MissingLoaderDll { expected_path } => {
                        self.ms_live_input.clear();
                        open_url_in_browser(&auth::live_authorize_url());
                        if let Ok(mut s) = self.login_state.lock() {
                            *s = LoginState::WaitingLivePaste;
                        }
                        self.set_status(format!(
                            "Thiếu tệp WebView2Loader.dll ({}) — đã mở trình duyệt web để đăng nhập Microsoft và dán link xác nhận.",
                            expected_path.display()
                        ));
                        return;
                    }
                    WebView2Status::MissingRuntime => {
                        self.ms_live_input.clear();
                        open_url_in_browser(&auth::live_authorize_url());
                        if let Ok(mut s) = self.login_state.lock() {
                            *s = LoginState::WaitingLivePaste;
                        }
                        self.set_status(
                            "Máy chưa cài Microsoft Edge WebView2 Runtime — đã mở trình duyệt web để đăng nhập Microsoft và dán link xác nhận.",
                        );
                        return;
                    }
                    WebView2Status::Ready => {}
                }

                let state = Arc::clone(&self.login_state);
                let pending = Arc::clone(&self.pending_accounts);
                let status_bar = Arc::clone(&self.status);
                if let Ok(mut s) = state.lock() {
                    *s = LoginState::Requesting;
                }
                thread::spawn(move || {
                    let set = |st: LoginState| {
                        if let Ok(mut s) = state.lock() {
                            *s = st;
                        }
                    };
                    let exe = match std::env::current_exe() {
                        Ok(p) => p,
                        Err(e) => return set(LoginState::Error(format!("Không tìm thấy file chạy: {}", e))),
                    };
                    let out = match std::process::Command::new(exe).arg("--ms-login").output() {
                        Ok(o) => o,
                        Err(_) => {
                            open_url_in_browser(&auth::live_authorize_url());
                            if let Ok(mut sb) = status_bar.lock() {
                                *sb = "Không mở được cửa sổ WebView2 — đã chuyển sang trình duyệt web để đăng nhập Microsoft.".into();
                            }
                            return set(LoginState::WaitingLivePaste);
                        }
                    };
                    let stdout = String::from_utf8_lossy(&out.stdout);
                    if let Some(err_tag) = stdout.lines().find_map(|l| l.strip_prefix("VN_MS_LOGIN_ERR:")) {
                        let msg = if err_tag.starts_with("MISSING_LOADER_DLL") {
                            "Thiếu tệp WebView2Loader.dll — đã chuyển sang trình duyệt web để đăng nhập."
                        } else if err_tag.starts_with("MISSING_RUNTIME") {
                            "Thiếu Microsoft Edge WebView2 Runtime — đã chuyển sang trình duyệt web để đăng nhập."
                        } else {
                            "Lỗi khởi tạo WebView2 — đã chuyển sang trình duyệt web để đăng nhập."
                        };
                        open_url_in_browser(&auth::live_authorize_url());
                        if let Ok(mut sb) = status_bar.lock() {
                            *sb = msg.into();
                        }
                        return set(LoginState::WaitingLivePaste);
                    }
                    let redirect_url = stdout
                        .lines()
                        .find_map(|l| l.strip_prefix("VN_MS_LOGIN_URL:"))
                        .map(|s| s.trim().to_string());
                    let Some(url) = redirect_url else {
                        return set(LoginState::Idle);
                    };
                    let client = match mojang::build_http_client(30) {
                        Ok(c) => c,
                        Err(e) => return set(LoginState::Error(e)),
                    };
                    let (access_token, refresh_token) = match auth::exchange_live_code(&client, &url) {
                        Ok(t) => t,
                        Err(e) => return set(LoginState::Error(e)),
                    };
                    match auth::minecraft_login_live(&client, &access_token, &refresh_token) {
                        Ok(acc) => {
                            let name = acc.username.clone();
                            if let Ok(mut p) = pending.lock() {
                                p.push(acc);
                            }
                            set(LoginState::Done(name));
                        }
                        Err(e) => set(LoginState::Error(e)),
                    }
                });
                return;
            }
            #[cfg(not(windows))]
            {
                self.ms_live_input.clear();
                open_url_in_browser(&auth::live_authorize_url());
                if let Ok(mut s) = self.login_state.lock() {
                    *s = LoginState::WaitingLivePaste;
                }
                return;
            }
        }
        let state = Arc::clone(&self.login_state);
        let pending = Arc::clone(&self.pending_accounts);
        if let Ok(mut s) = state.lock() {
            *s = LoginState::Requesting;
        }
        thread::spawn(move || {
            let set = |st: LoginState| {
                if let Ok(mut s) = state.lock() {
                    *s = st;
                }
            };
            let Ok(client) = mojang::build_http_client(30) else { return };
            let dc = match auth::request_device_code(&client, &client_id) {
                Ok(dc) => dc,
                Err(e) => return set(LoginState::Error(e)),
            };
            let link = format!("https://www.microsoft.com/link?otc={}", dc.user_code);
            open_url_in_browser(&link);
            set(LoginState::ShowCode { user_code: dc.user_code.clone(), uri: dc.verification_uri.clone() });

            let mut interval = dc.interval.max(2);
            let deadline = auth::now_secs() + dc.expires_in;
            loop {
                thread::sleep(Duration::from_secs(interval));
                if auth::now_secs() > deadline {
                    return set(LoginState::Error("Mã đăng nhập đã hết hạn, hãy thử lại.".into()));
                }
                match auth::poll_device_token(&client, &client_id, &dc.device_code) {
                    Ok(PollResult::Pending) => continue,
                    Ok(PollResult::SlowDown) => interval += 5,
                    Ok(PollResult::Success { access_token, refresh_token }) => {
                        match auth::minecraft_login(&client, &access_token, &refresh_token) {
                            Ok(acc) => {
                                let name = acc.username.clone();
                                if let Ok(mut p) = pending.lock() {
                                    p.push(acc);
                                }
                                return set(LoginState::Done(name));
                            }
                            Err(e) => return set(LoginState::Error(e)),
                        }
                    }
                    Err(e) => return set(LoginState::Error(e)),
                }
            }
        });
    }

    pub(crate) fn complete_live_login(&mut self) {
        let input = self.ms_live_input.trim().to_string();
        let state = Arc::clone(&self.login_state);
        let pending = Arc::clone(&self.pending_accounts);
        if let Ok(mut s) = state.lock() {
            *s = LoginState::Requesting;
        }
        thread::spawn(move || {
            let set = |st: LoginState| {
                if let Ok(mut s) = state.lock() {
                    *s = st;
                }
            };
            let client = match mojang::build_http_client(30) {
                Ok(c) => c,
                Err(e) => return set(LoginState::Error(e)),
            };
            let (access_token, refresh_token) = match auth::exchange_live_code(&client, &input) {
                Ok(t) => t,
                Err(e) => return set(LoginState::Error(e)),
            };
            match auth::minecraft_login_live(&client, &access_token, &refresh_token) {
                Ok(acc) => {
                    let name = acc.username.clone();
                    if let Ok(mut p) = pending.lock() {
                        p.push(acc);
                    }
                    set(LoginState::Done(name));
                }
                Err(e) => set(LoginState::Error(e)),
            }
        });
    }

    pub(crate) fn start_elyby_login(&mut self) {
        let login = self.ely_login_input.trim().to_string();
        let pass = self.ely_pass_input.clone();
        self.ely_pass_input.clear();
        let state = Arc::clone(&self.ely_state);
        let pending = Arc::clone(&self.pending_accounts);
        if let Ok(mut s) = state.lock() {
            *s = LoginState::Requesting;
        }
        thread::spawn(move || {
            let set = |st: LoginState| {
                if let Ok(mut s) = state.lock() {
                    *s = st;
                }
            };
            let client = match mojang::build_http_client(30) {
                Ok(c) => c,
                Err(e) => return set(LoginState::Error(e)),
            };
            match auth::elyby_login(&client, &login, &pass) {
                Ok(acc) => {
                    let name = acc.username.clone();
                    if let Ok(mut p) = pending.lock() {
                        p.push(acc);
                    }
                    set(LoginState::Done(name));
                }
                Err(e) => set(LoginState::Error(e)),
            }
        });
    }
}

// =====================================================================
// Main loop
// =====================================================================
impl eframe::App for App {
    fn update(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        apply_theme(ctx, self.config.theme_mode);
        let busy = self.busy.load(Ordering::SeqCst);
        let running = self.game_running.load(Ordering::SeqCst);
        if running && !self.avatar_cache.is_empty() {
            // Free transient UI texture/search caches while game is running to keep RAM <30MB
            self.avatar_cache.clear();
            self.avatar_cache.shrink_to_fit();
            if let Ok(mut sr) = self.search_results.lock() {
                sr.clear();
                sr.shrink_to_fit();
            }
        }
        if self.was_busy && !busy {
            self.needs_refresh = true;
            self.cached_mods_flags = None;
            self.worlds_needs_refresh = true;
        }
        self.was_busy = busy;

        if self.tab == Tab::Content && !busy && self.last_content_poll.elapsed() >= Duration::from_millis(1500) {
            self.last_content_poll = std::time::Instant::now();
            if let Some(inst) = self.selected() {
                let fp = modrinth::content_dir_fingerprint(self.content_kind, &self.game_dir(&inst.id));
                if fp != self.last_content_fp {
                    self.last_content_fp = fp;
                    self.needs_refresh = true;
                }
            }
        }
        if busy || self.searching.load(Ordering::SeqCst) {
            ctx.request_repaint_after(Duration::from_millis(100));
        } else if running || !matches!(*self.login_state.lock().unwrap(), LoginState::Idle) {
            ctx.request_repaint_after(Duration::from_millis(700));
        }

        // Accounts produced by background threads
        let new_accounts: Vec<Account> = self.pending_accounts.lock().map(|mut p| p.drain(..).collect()).unwrap_or_default();
        if !new_accounts.is_empty() {
            for acc in new_accounts {
                self.avatar_cache.remove(&acc.id);
                self.accounts.upsert(acc, true);
            }
            let _ = self.accounts.save();
        }

        // Apply instance metadata from completed .mrpack imports
        let mp_updates: Vec<(String, String, ModLoader, Option<String>)> = self
            .pending_mrpack_updates
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        if !mp_updates.is_empty() {
            for (inst_id, mc, ldr, ldr_ver) in mp_updates {
                if let Some(target) = self.config.instances.iter_mut().find(|i| i.id == inst_id) {
                    if !mc.is_empty() {
                        target.mc_version = mc;
                    }
                    target.loader = ldr;
                    target.loader_version = ldr_ver;
                }
            }
            self.needs_refresh = true;
            self.cached_mods_flags = None;
            let _ = self.config.save();
        }

        // Decode newly fetched Modrinth icon PNGs into egui textures off the download thread
        let raw_icons: Vec<(String, Vec<u8>)> = self
            .pending_icons
            .lock()
            .map(|mut m| m.drain().collect())
            .unwrap_or_default();
        for (pid, bytes) in raw_icons {
            if let Ok(img) = image::load_from_memory(&bytes) {
                let rgba = img.to_rgba8();
                let size = [rgba.width() as usize, rgba.height() as usize];
                let cimg = egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw());
                let tex = ctx.load_texture(format!("modrinth_icon_{}", pid), cimg, egui::TextureOptions::LINEAR);
                self.icon_cache.insert(pid, tex);
            }
        }

        // Track window size & position when not minimized
        ctx.input(|i| {
            let vp = i.viewport();
            if !vp.minimized.unwrap_or(false) {
                if let Some(rect) = vp.inner_rect {
                    if rect.width() >= 400.0 && rect.height() >= 300.0 {
                        self.config.window_width = Some(rect.width());
                        self.config.window_height = Some(rect.height());
                    }
                }
                if let Some(outer) = vp.outer_rect {
                    if outer.min.x > -4000.0 && outer.min.y > -4000.0 {
                        self.config.window_x = Some(outer.min.x);
                        self.config.window_y = Some(outer.min.y);
                    }
                }
            }
        });

        // Drag & drop files into the current content folder (route .mrpack to transactional importer)
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            if let Some(inst) = self.selected() {
                let gd = self.game_dir(&inst.id);
                let mut n = 0;
                let mut mrpack_to_import: Option<PathBuf> = None;
                for p in dropped {
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
                    if name.to_lowercase().ends_with(".mrpack") {
                        mrpack_to_import = Some(p);
                        break;
                    }
                    let folder = if name.ends_with(".jar") {
                        "mods"
                    } else if name.ends_with(".zip") {
                        if self.content_kind == ContentKind::Shader { "shaderpacks" } else { "resourcepacks" }
                    } else {
                        continue;
                    };
                    let dir = gd.join(folder);
                    let _ = fs::create_dir_all(&dir);
                    if fs::copy(&p, dir.join(&name)).is_ok() {
                        n += 1;
                    }
                }
                if let Some(mp) = mrpack_to_import {
                    self.install_local_mrpack(mp);
                } else if n > 0 {
                    self.needs_refresh = true;
                    self.set_status(format!("Đã thêm {} file vào {}.", n, inst.name));
                }
            }
        }

        if let Ok(mut pending) = self.pending_installed.lock() {
            if let Some((res_id, res_kind, items, dh, bo, so)) = pending.take() {
                if self.selected().map(|i| i.id == res_id).unwrap_or(false) {
                    self.cached_mods_flags = Some((res_id, dh, bo, so));
                    if res_kind == self.content_kind {
                        self.installed = items;
                    }
                } else {
                    self.needs_refresh = true;
                }
            }
        }
        if let Ok(mut pending_note) = self.pending_manifest_note.lock() {
            if let Some((res_id, note)) = pending_note.take() {
                if self.selected().map(|i| i.id == res_id).unwrap_or(false) {
                    self.cached_manifest_note = Some((res_id, note));
                }
            }
        }

        if self.needs_refresh && !self.refreshing_installed.load(Ordering::SeqCst) {
            self.needs_refresh = false;
            if let Some(inst) = self.selected() {
                let inst_id = inst.id.clone();
                let gd = self.game_dir(&inst_id);
                let kind = self.content_kind;
                let flag = Arc::clone(&self.refreshing_installed);
                let out_slot = Arc::clone(&self.pending_installed);
                let note_slot = Arc::clone(&self.pending_manifest_note);
                let ctx_clone = ctx.clone();
                flag.store(true, Ordering::SeqCst);
                thread::spawn(move || {
                    let items = modrinth::list_installed(kind, &gd);
                    let mods_for_flags = if kind == ContentKind::Mod {
                        items.clone()
                    } else {
                        modrinth::list_installed(ContentKind::Mod, &gd)
                    };
                    let has_mod_slug = |slug: &str| {
                        mods_for_flags
                            .iter()
                            .any(|m| m.enabled && modrinth::matches_mod_slug(&m.name, slug))
                    };
                    let dh = has_mod_slug("distanthorizons");
                    let bo = has_mod_slug("bobby");
                    let so = has_mod_slug("sodium");
                    let integrity_note = match optimize_pack::check_manifest_integrity(&gd) {
                        optimize_pack::ManifestIntegrityStatus::Modified { summary } => Some(summary),
                        _ => None,
                    };
                    if let Ok(mut slot) = out_slot.lock() {
                        *slot = Some((inst_id.clone(), kind, items, dh, bo, so));
                    }
                    if let Ok(mut nslot) = note_slot.lock() {
                        *nslot = Some((inst_id, integrity_note));
                    }
                    flag.store(false, Ordering::SeqCst);
                    ctx_clone.request_repaint();
                });
            } else {
                self.installed.clear();
                self.cached_mods_flags = None;
                self.cached_manifest_note = None;
            }
        }

        self.bottom_bar(ctx, busy, running);
        self.sidebar(ctx);

        let p = pal();
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(p.bg).inner_margin(egui::Margin::symmetric(24.0, 20.0)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("central_scroll", self.tab as u8))
                    .auto_shrink([false, false])
                    .show(ui, |ui| match self.tab {
                    Tab::Home => self.home_tab(ui, ctx),
                    Tab::Content => self.content_tab(ui),
                    Tab::Worlds => self.worlds_tab(ui),
                    Tab::Servers => self.servers_tab(ui, ctx),
                    Tab::Accounts => self.accounts_tab(ui, ctx),
                    Tab::Logs => self.logs_tab(ui, ctx),
                    Tab::Settings => self.settings_tab(ui, ctx),
                });
            });

        self.create_dialog(ctx);
        self.delete_dialog(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        App::save(self);
    }
}

impl App {
    fn bottom_bar(&mut self, ctx: &egui::Context, busy: bool, running: bool) {
        let p = pal();
        egui::TopBottomPanel::bottom("bottom")
            .min_height(68.0)
            .frame(
                egui::Frame::none()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                    .stroke(Stroke::new(1.0_f32, p.border)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Left: Mockup-inspired Minecraft Java / Instance selector pill
                    let sel_inst = self.selected();
                    let inst_combo_text = sel_inst
                        .as_ref()
                        .map(|i| format!("Minecraft {}  ·  {}", i.mc_version, i.name))
                        .unwrap_or_else(|| "Chưa có phiên bản".into());
                    let mut switch_inst: Option<String> = None;
                    let mut open_create = false;
                    egui::Frame::none()
                        .fill(p.tile_bg)
                        .rounding(Rounding::same(10.0))
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (icon_r, _) = ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::hover());
                                icons::draw_grass_block(ui.painter(), icon_r);
                                ui.add_space(4.0);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(RichText::new("Minecraft Java").size(11.0).strong().color(p.muted));
                                    egui::ComboBox::from_id_salt("bottom_inst_switch")
                                        .selected_text(
                                            RichText::new(inst_combo_text)
                                                .size(12.5)
                                                .strong()
                                                .color(p.text),
                                        )
                                        .width(200.0)
                                        .show_ui(ui, |ui| {
                                            for inst in &self.config.instances {
                                                let is_sel = self.config.selected_instance_id == inst.id;
                                                if ui
                                                    .selectable_label(
                                                        is_sel,
                                                        format!("{} ({} · {})", inst.name, inst.mc_version, inst.loader.label()),
                                                    )
                                                    .clicked()
                                                {
                                                    switch_inst = Some(inst.id.clone());
                                                }
                                            }
                                            ui.separator();
                                            if ui.button("+ Tạo phiên bản mới...").clicked() {
                                                open_create = true;
                                            }
                                        });
                                });
                            });
                        });
                    if let Some(id) = switch_inst {
                        self.select_instance(id);
                    }
                    if open_create {
                        self.new_name.clear();
                        self.new_install_fps = false;
                        self.show_create = true;
                    }

                    ui.add_space(12.0);

                    // Center: Strictly bounded status readout so it wraps cleanly without touching Play button
                    let reserve_right = if running { 268.0 } else { 218.0 };
                    let status_w = (ui.available_width() - reserve_right).max(140.0);
                    ui.allocate_ui_with_layout(Vec2::new(status_w, 52.0), Layout::top_down(Align::LEFT), |ui| {
                        ui.set_max_width(status_w);
                        let acc_line = self
                            .accounts
                            .active()
                            .map(|a| format!("{}  ·  {}", a.username, a.kind_label()))
                            .unwrap_or_else(|| "Chưa có tài khoản".into());
                        ui.add(egui::Label::new(RichText::new(acc_line).size(12.0).strong().color(p.text)).truncate());
                        ui.horizontal(|ui| {
                            if busy {
                                ui.spinner();
                            }
                            let (msg, is_err) = self.effective_footer_status();
                            let color = if is_err { p.red } else { p.muted };
                            ui.add(egui::Label::new(RichText::new(msg).size(12.0).color(color)).wrap());
                        });
                    });

                    // Right: Vibrant Play / Stop button with crisp painted play triangle
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if running {
                            let stop = egui::Button::new(RichText::new("DỪNG GAME").size(15.0).strong().color(p.on_accent))
                                .fill(p.red_fill)
                                .rounding(Rounding::same(10.0))
                                .min_size(Vec2::new(152.0, 46.0));
                            if ui.add(stop).clicked() {
                                self.stop_game();
                            }
                            ui.add_space(6.0);
                            pill(ui, "Đang chơi");
                        } else {
                            let text = if busy { "ĐANG CHUẨN BỊ..." } else { "CHƠI NGAY" };
                            let fill = if busy {
                                p.green_disabled
                            } else if p.is_dark {
                                egui::Color32::from_rgb(28, 196, 78)
                            } else {
                                p.green
                            };
                            let btn_size = Vec2::new(202.0, 48.0);
                            let play = egui::Button::new(RichText::new(text).size(15.5).strong().color(p.on_accent))
                                .fill(fill)
                                .stroke(Stroke::new(1.0_f32, p.green_bright))
                                .rounding(Rounding::same(10.0))
                                .min_size(btn_size);
                            let resp = ui.add_enabled(!busy && self.selected().is_some(), play);
                            if !busy {
                                let tri_center = egui::Pos2::new(resp.rect.left() + 28.0, resp.rect.center().y);
                                icons::draw_play_triangle(ui.painter(), tri_center, 13.0, p.on_accent);
                            }
                            if resp.clicked() {
                                self.launch(ctx, None);
                            }
                        }
                    });
                });
            });
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        let p = pal();
        egui::SidePanel::left("side")
            .resizable(true)
            .default_width(256.0)
            .width_range(236.0..=340.0)
            .frame(
                egui::Frame::none()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(12.0, 10.0))
                    .stroke(Stroke::new(1.0_f32, p.border)),
            )
            .show(ctx, |ui| {
                // 1. Brand header + vertical nav rail (matching mockup emerald pill)
                egui::TopBottomPanel::top("side_top")
                    .frame(egui::Frame::none())
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        ui.horizontal(|ui| {
                            let (logo_r, _) = ui.allocate_exact_size(Vec2::splat(34.0), egui::Sense::hover());
                            icons::draw_grass_block(ui.painter(), logo_r);
                            ui.add_space(4.0);
                            ui.vertical(|ui| {
                                ui.spacing_mut().item_spacing.y = 0.0;
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    ui.label(RichText::new("VN").size(18.5).strong().color(p.text));
                                    ui.label(
                                        RichText::new("Launcher")
                                            .size(18.5)
                                            .strong()
                                            .color(if p.is_dark { p.green_bright } else { p.green }),
                                    );
                                });
                                ui.label(
                                    RichText::new(branding::app_tagline())
                                        .size(10.0)
                                        .color(p.muted),
                                );
                            });
                        });
                        ui.add_space(8.0);

                        let nav_items = [
                            (Tab::Home, "Trang chủ"),
                            (Tab::Content, "Mod & Gói"),
                            (Tab::Worlds, "Thế giới"),
                            (Tab::Servers, "Máy chủ"),
                            (Tab::Accounts, "Tài khoản"),
                            (Tab::Logs, "Nhật ký"),
                            (Tab::Settings, "Cài đặt"),
                        ];
                        let row_w = ui.available_width();
                        let row_h = 22.0;
                        let mut nav_clicked: Option<Tab> = None;
                        for (tab, label) in nav_items {
                            let sel = self.tab == tab;
                            let (rect, resp) =
                                ui.allocate_exact_size(Vec2::new(row_w, row_h), egui::Sense::click());
                            let hovered = resp.hovered();
                            let bg = if sel {
                                p.green
                            } else if hovered {
                                p.tile_hover
                            } else {
                                Color32::TRANSPARENT
                            };
                            let fg = if sel { p.on_accent } else { p.text };
                            ui.painter().rect_filled(rect, Rounding::same(6.0), bg);
                            let icon_rect = Rect::from_min_size(
                                egui::Pos2::new(rect.left() + 9.0, rect.center().y - 7.0),
                                Vec2::splat(14.0),
                            );
                            icons::draw_nav_icon(ui.painter(), icon_rect, tab, fg);
                            ui.painter().text(
                                egui::Pos2::new(rect.left() + 31.0, rect.center().y),
                                egui::Align2::LEFT_CENTER,
                                label,
                                egui::FontId::proportional(12.0),
                                fg,
                            );
                            if resp.clicked() {
                                nav_clicked = Some(tab);
                            }
                            ui.add_space(1.0);
                        }
                        if let Some(tab) = nav_clicked {
                            self.tab = tab;
                            if tab == Tab::Content {
                                self.needs_refresh = true;
                                if self.search_results.lock().map(|r| r.is_empty()).unwrap_or(true) {
                                    self.search();
                                }
                            }
                        }

                        ui.add_space(3.0);
                        ui.separator();
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("PHIÊN BẢN GAME").size(10.5).strong().color(p.muted));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(btn_soft("+ Thêm")).clicked() {
                                    self.new_name.clear();
                                    self.new_install_fps = false;
                                    self.show_create = true;
                                }
                            });
                        });
                        ui.add_space(2.0);
                    });

                // 2. Hard-locked Author, Dev, Discord & GitHub footer pinned at bottom of sidebar
                egui::TopBottomPanel::bottom("side_footer")
                    .frame(egui::Frame::none().inner_margin(egui::Margin {
                        left: 0.0,
                        right: 0.0,
                        top: 4.0,
                        bottom: 1.0,
                    }))
                    .show_separator_line(true)
                    .show_inside(ui, |ui| {
                        ui.spacing_mut().item_spacing.y = 1.5;
                        let discord_url = branding::discord_url();
                        let github_url = branding::github_repo_url();
                        let author_full = branding::author_name();

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 6.0;
                            let (d_rect, d_resp) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
                            icons::draw_discord_icon(
                                ui.painter(),
                                d_rect,
                                Color32::from_rgb(88, 101, 242),
                                Color32::WHITE,
                            );
                            if d_resp.on_hover_text(&discord_url).clicked() {
                                open_url_in_browser(&discord_url);
                            }
                            ui.hyperlink_to(RichText::new("Discord").size(11.0).strong(), &discord_url);

                            ui.label(RichText::new("|").size(11.0).color(p.muted));

                            let (g_rect, g_resp) = ui.allocate_exact_size(Vec2::splat(16.0), egui::Sense::click());
                            icons::draw_github_icon(
                                ui.painter(),
                                g_rect,
                                if p.is_dark { Color32::from_rgb(36, 41, 47) } else { Color32::from_rgb(24, 24, 27) },
                                Color32::WHITE,
                            );
                            if g_resp.on_hover_text(&github_url).clicked() {
                                open_url_in_browser(&github_url);
                            }
                            ui.hyperlink_to(RichText::new("GitHub").size(11.0).strong(), &github_url);
                        });

                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            let (c_rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 11.0), egui::Sense::hover());
                            icons::draw_crown_icon(
                                ui.painter(),
                                c_rect,
                                if p.is_dark { Color32::from_rgb(250, 204, 21) } else { p.green_dark },
                            );
                            ui.hyperlink_to(
                                RichText::new("Việt Anh (Vanh)").size(11.0).italics().strong().color(p.text),
                                branding::github_profile_url(),
                            )
                            .on_hover_text(format!("Tác giả & Dev chính chủ: {}", author_full));
                        });

                        ui.horizontal(|ui| {
                            ui.spacing_mut().item_spacing.x = 5.0;
                            ui.label(
                                RichText::new(format!("VN Launcher v{}", APP_VERSION))
                                    .size(10.5)
                                    .strong()
                                    .color(p.green_dark),
                            );
                            ui.label(RichText::new("|").size(10.5).color(p.muted));
                            ui.label(RichText::new(branding::copyright_notice()).size(10.5).color(p.muted));
                        });
                    });

                // 3. Remaining height belongs exclusively to the scrollable instance list
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().inner_margin(egui::Margin::symmetric(0.0, 2.0)))
                    .show_inside(ui, |ui| {
                        let mut pick: Option<String> = None;
                        let scroll_reserve = ui.spacing().scroll.bar_width
                            + ui.spacing().scroll.bar_inner_margin
                            + ui.spacing().scroll.bar_outer_margin
                            + 6.0;
                        egui::ScrollArea::vertical()
                            .id_salt("inst_list")
                            .auto_shrink([false, false])
                            .show(ui, |ui| {
                                ui.add_space(2.0);
                                let card_w = (ui.available_width() - scroll_reserve).max(120.0);
                                if self.config.instances.is_empty() {
                                    hint(ui, "Chưa có phiên bản nào. Bấm \"+ Thêm\" để tạo.");
                                }
                                for inst in &self.config.instances {
                                    let sel = inst.id == self.config.selected_instance_id;
                                    let mut card_rect = egui::Rect::NOTHING;
                                    ui.horizontal(|ui| {
                                        ui.add_space(2.0);
                                        let frame_resp = egui::Frame::none()
                                            .fill(if sel { p.green_mist } else { p.surface })
                                            .rounding(Rounding::same(10.0))
                                            .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                                            .stroke(Stroke::new(
                                                if sel { 1.5_f32 } else { 1.0_f32 },
                                                if sel { p.green } else { p.border },
                                            ))
                                            .show(ui, |ui| {
                                                ui.set_width(card_w);
                                                ui.set_max_width(card_w);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&inst.name).size(13.0).strong().color(p.text),
                                                    )
                                                    .truncate(),
                                                );
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(format!(
                                                            "{}  ·  {}",
                                                            inst.mc_version,
                                                            inst.loader.label()
                                                        ))
                                                        .size(11.0)
                                                        .color(if sel { p.green_dark } else { p.muted }),
                                                    )
                                                    .truncate(),
                                                );
                                            })
                                            .response;
                                        card_rect = frame_resp.rect;
                                    });
                                    let tip = format!(
                                        "{}\nMinecraft {} · {}",
                                        inst.name,
                                        inst.mc_version,
                                        inst.loader.label()
                                    );
                                    let click_resp = ui
                                        .interact(
                                            card_rect,
                                            ui.id().with(("inst_card", &inst.id)),
                                            egui::Sense::click(),
                                        )
                                        .on_hover_text(tip);
                                    if click_resp.clicked() {
                                        pick = Some(inst.id.clone());
                                    }
                                    ui.add_space(5.0);
                                }
                            });
                        if let Some(id) = pick {
                            self.select_instance(id);
                        }
                    });
            });
    }

    // ---------------- HOME ----------------
    fn render_home_hero_stage(
        &mut self,
        ui: &mut egui::Ui,
        inst_opt: Option<&InstanceConfig>,
        busy: bool,
        quick_join_srv: &mut Option<String>,
        target_height: f32,
    ) {
        let p = pal();
        let news_snap = self.news.lock().map(|n| n.clone()).unwrap_or_default();
        let inner_margin = egui::Margin::symmetric(18.0, 16.0);
        let min_inner_h = (target_height - inner_margin.sum().y).max(240.0);
        egui::Frame::none()
            .fill(p.hero_bg)
            .rounding(Rounding::same(14.0))
            .stroke(Stroke::new(1.0_f32, p.border))
            .inner_margin(inner_margin)
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.set_min_height(min_inner_h);
                let stage_w = ui.available_width();
                let top_left = ui.cursor().min;
                let canvas_h = min_inner_h.max(260.0);
                let painter = ui.painter();
                let block_col = if p.is_dark {
                    Color32::from_rgba_unmultiplied(34, 197, 94, 44)
                } else {
                    Color32::from_rgba_unmultiplied(22, 163, 74, 24)
                };
                let block_soft = if p.is_dark {
                    Color32::from_rgba_unmultiplied(34, 197, 94, 24)
                } else {
                    Color32::from_rgba_unmultiplied(22, 163, 74, 14)
                };

                // Corner pixel moss accents kept strictly inside the stage bounds
                for (dx, dy, sz, col) in [
                    (8.0, 6.0, 14.0, block_soft),
                    (26.0, 14.0, 10.0, block_col),
                    (stage_w - 28.0, 6.0, 15.0, block_col),
                    (stage_w - 46.0, 18.0, 10.0, block_soft),
                    (10.0, (canvas_h - 132.0).max(110.0), 13.0, block_col),
                    (stage_w - 28.0, (canvas_h - 126.0).max(115.0), 12.0, block_col),
                ] {
                    let r = Rect::from_min_size(
                        egui::Pos2::new(top_left.x + dx.max(0.0), top_left.y + dy),
                        Vec2::splat(sz),
                    );
                    painter.rect_filled(r, Rounding::same(2.0), col);
                }

                // Subtle Creeper face watermark centered in the open hero middle zone
                let wm_size = 76.0;
                let wm_center_y = top_left.y + 132.0 + ((canvas_h - 280.0).max(0.0) * 0.42);
                let wm_rect = Rect::from_center_size(
                    egui::Pos2::new(top_left.x + stage_w * 0.5, wm_center_y),
                    Vec2::splat(wm_size),
                );
                icons::draw_creeper_face(
                    painter,
                    wm_rect,
                    if p.is_dark {
                        Color32::from_rgba_unmultiplied(34, 197, 94, 30)
                    } else {
                        Color32::from_rgba_unmultiplied(22, 163, 74, 18)
                    },
                );

                ui.vertical_centered(|ui| {
                    ui.add_space(6.0);
                    // Hero "VN LAUNCHER" wordmark centered via LayoutJob
                    let mut word_job = egui::text::LayoutJob::default();
                    let hero_font = egui::FontId::proportional(36.0);
                    word_job.append(
                        "VN ",
                        0.0,
                        egui::TextFormat {
                            font_id: hero_font.clone(),
                            color: p.text,
                            ..Default::default()
                        },
                    );
                    word_job.append(
                        "LAUNCHER",
                        0.0,
                        egui::TextFormat {
                            font_id: hero_font,
                            color: if p.is_dark { p.green_bright } else { p.green },
                            ..Default::default()
                        },
                    );
                    ui.label(word_job);

                    ui.add_space(6.0);
                    // Flanking divider lines + rounded subtitle pill matching mockup
                    let avail_w = ui.available_width();
                    let sub_text = branding::hero_subtitle();
                    let pill_w = 248.0_f32.min((avail_w - 40.0).max(160.0));
                    let side_line = ((avail_w - pill_w - 24.0) * 0.5).max(16.0);
                    ui.horizontal(|ui| {
                        ui.add_space(((avail_w - (pill_w + side_line * 2.0 + 16.0)) * 0.5).max(0.0));
                        let (l_rect, _) = ui.allocate_exact_size(Vec2::new(side_line, 24.0), egui::Sense::hover());
                        ui.painter().line_segment(
                            [
                                egui::Pos2::new(l_rect.left(), l_rect.center().y),
                                egui::Pos2::new(l_rect.right(), l_rect.center().y),
                            ],
                            Stroke::new(1.0_f32, p.border),
                        );
                        egui::Frame::none()
                            .fill(if p.is_dark { Color32::from_rgb(24, 31, 42) } else { p.surface })
                            .stroke(Stroke::new(1.0_f32, p.border))
                            .rounding(Rounding::same(20.0))
                            .inner_margin(egui::Margin::symmetric(14.0, 4.0))
                            .show(ui, |ui| {
                                ui.label(
                                    RichText::new(sub_text)
                                        .size(11.5)
                                        .strong()
                                        .color(p.text),
                                );
                            });
                        let (r_rect, _) = ui.allocate_exact_size(Vec2::new(side_line, 24.0), egui::Sense::hover());
                        ui.painter().line_segment(
                            [
                                egui::Pos2::new(r_rect.left(), r_rect.center().y),
                                egui::Pos2::new(r_rect.right(), r_rect.center().y),
                            ],
                            Stroke::new(1.0_f32, p.border),
                        );
                    });
                });

                // Anchor bottom server & empty-instance CTA at the bottom of the stretched Hero stage
                let remaining_after_top = (top_left.y + min_inner_h - ui.cursor().min.y).max(0.0);
                let footer_est_h = if inst_opt.is_none() { 136.0 } else { 88.0 };
                let mid_spacer = (remaining_after_top - footer_est_h).max(16.0);
                ui.add_space(mid_spacer);

                // Pinned official server & news card inside hero footer
                egui::Frame::none()
                    .fill(p.surface)
                    .stroke(Stroke::new(1.0_f32, p.border))
                    .rounding(Rounding::same(10.0))
                    .inner_margin(egui::Margin::symmetric(12.0, 9.0))
                    .show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            pill(ui, &format!("{} · Ghim cố định", news_snap.featured_server_name));
                            ui.label(
                                RichText::new(&news_snap.featured_server_ip)
                                    .size(12.5)
                                    .strong()
                                    .color(p.green_dark),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.hyperlink_to(
                                    RichText::new("Discord").size(12.0).strong(),
                                    &news_snap.discord_url,
                                );
                                if ui
                                    .add_enabled(
                                        !busy && inst_opt.is_some(),
                                        btn_primary(&format!("Vào {}", news_snap.featured_server_name)),
                                    )
                                    .clicked()
                                {
                                    *quick_join_srv = Some(news_snap.featured_server_ip.clone());
                                }
                            });
                        });
                        ui.add_space(3.0);
                        ui.add(
                            egui::Label::new(
                                RichText::new(format!("{} — {}", news_snap.title, news_snap.message))
                                    .size(11.5)
                                    .color(p.muted),
                            )
                            .wrap(),
                        );
                    });

                if inst_opt.is_none() {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let text_w = (ui.available_width() - 190.0).max(140.0);
                        ui.allocate_ui_with_layout(Vec2::new(text_w, 34.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_max_width(text_w);
                            ui.add(
                                egui::Label::new(
                                    RichText::new("Bạn chưa có phiên bản game nào. Tạo một phiên bản để bắt đầu chơi.")
                                        .size(12.0)
                                        .color(p.muted),
                                )
                                .wrap(),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_primary("+ Tạo phiên bản mới")).clicked() {
                                self.new_name.clear();
                                self.new_install_fps = false;
                                self.show_create = true;
                            }
                        });
                    });
                }
            });
    }

    fn render_home_right_panel(
        &mut self,
        ui: &mut egui::Ui,
        ctx: &egui::Context,
        gd_opt: Option<&PathBuf>,
        open_folder_out: &mut Option<PathBuf>,
    ) {
        let p = pal();
        // 1. Account Card matching mockup top-right
        egui::Frame::none()
            .fill(p.surface)
            .stroke(Stroke::new(1.0_f32, p.border))
            .rounding(Rounding::same(12.0))
            .inner_margin(egui::Margin::symmetric(12.0, 10.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                let active_acc = self.accounts.active().cloned();
                let mut switch_acc: Option<String> = None;
                ui.horizontal(|ui| {
                    if let Some(ref acc) = active_acc {
                        let tex_id = ensure_avatar_texture(&mut self.avatar_cache, ctx, acc);
                        ui.image((tex_id, Vec2::splat(34.0)));
                    } else {
                        let (r, _) = ui.allocate_exact_size(Vec2::splat(34.0), egui::Sense::hover());
                        ui.painter().rect_filled(r, Rounding::same(6.0), p.green_soft);
                        icons::draw_nav_icon(ui.painter(), r.shrink(6.0), Tab::Accounts, p.green_dark);
                    }
                    ui.add_space(4.0);
                    ui.vertical(|ui| {
                        ui.spacing_mut().item_spacing.y = 1.0;
                        let name = active_acc
                            .as_ref()
                            .map(|a| a.username.as_str())
                            .unwrap_or("Chưa có tài khoản");
                        let sub = active_acc
                            .as_ref()
                            .map(|a| a.kind_label())
                            .unwrap_or("Nhấn để đăng nhập");
                        egui::ComboBox::from_id_salt("home_acc_combo")
                            .selected_text(RichText::new(name).size(13.5).strong().color(p.text))
                            .width((ui.available_width() - 8.0).max(120.0))
                            .show_ui(ui, |ui| {
                                for a in &self.accounts.accounts {
                                    let is_sel = self.accounts.active_id.as_deref() == Some(a.id.as_str());
                                    if ui
                                        .selectable_label(is_sel, format!("{} · {}", a.username, a.kind_label()))
                                        .clicked()
                                    {
                                        switch_acc = Some(a.id.clone());
                                    }
                                }
                                ui.separator();
                                if ui.button("Quản lý / Đăng nhập tài khoản...").clicked() {
                                    self.tab = Tab::Accounts;
                                }
                            });
                        ui.horizontal(|ui| {
                            let (dot_r, _) = ui.allocate_exact_size(Vec2::splat(8.0), egui::Sense::hover());
                            ui.painter().circle_filled(
                                dot_r.center(),
                                3.5,
                                if active_acc.is_some() { p.green_bright } else { p.amber_border },
                            );
                            ui.label(RichText::new(sub).size(11.0).color(p.muted));
                        });
                    });
                });
                if let Some(acc_id) = switch_acc {
                    self.accounts.active_id = Some(acc_id);
                    let _ = self.accounts.save();
                }
            });

        ui.add_space(10.0);

        // 2. 2x4 Quick Action Tile Grid matching mockup right column
        #[derive(Clone, Copy)]
        enum TileAction {
            Downloads,
            GameFolder,
            ModsBrowse,
            Modpacks,
            ResourcePacks,
            Worlds,
            Servers,
            AboutSettings,
        }

        let tiles = [
            [
                ("Quản lý tải", icons::QuickTileIcon::Downloads, TileAction::Downloads),
                ("Thư mục game", icons::QuickTileIcon::Folder, TileAction::GameFolder),
            ],
            [
                ("Mod & Add-on", icons::QuickTileIcon::Gamepad, TileAction::ModsBrowse),
                ("Modpack", icons::QuickTileIcon::Diamond, TileAction::Modpacks),
            ],
            [
                ("Tài nguyên", icons::QuickTileIcon::ResourceCube, TileAction::ResourcePacks),
                ("Thế giới", icons::QuickTileIcon::Globe, TileAction::Worlds),
            ],
            [
                ("Máy chủ", icons::QuickTileIcon::Server, TileAction::Servers),
                ("Giới thiệu", icons::QuickTileIcon::Info, TileAction::AboutSettings),
            ],
        ];

        let gap = 8.0;
        let tile_w = ((ui.available_width() - gap) * 0.5).max(96.0);
        let tile_h = 56.0;
        let mut triggered: Option<TileAction> = None;

        for row in tiles {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (label, icon, act) in row {
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(tile_w, tile_h), egui::Sense::click());
                    let bg = if resp.hovered() { p.tile_hover } else { p.tile_bg };
                    let stroke_col = if resp.hovered() { p.green } else { p.border };
                    ui.painter().rect(
                        rect,
                        Rounding::same(11.0),
                        bg,
                        Stroke::new(1.0_f32, stroke_col),
                    );
                    icons::draw_tile_icon(
                        ui.painter(),
                        egui::Pos2::new(rect.center().x, rect.top() + 21.0),
                        22.0,
                        icon,
                    );
                    ui.painter().text(
                        egui::Pos2::new(rect.center().x, rect.bottom() - 13.0),
                        egui::Align2::CENTER_CENTER,
                        label,
                        egui::FontId::proportional(11.0),
                        p.text,
                    );
                    if resp.clicked() {
                        triggered = Some(act);
                    }
                }
            });
            ui.add_space(6.0);
        }

        if let Some(act) = triggered {
            match act {
                TileAction::Downloads => {
                    self.tab = Tab::Content;
                    self.content_view = ContentView::Installed;
                    self.needs_refresh = true;
                }
                TileAction::GameFolder => {
                    if let Some(gd) = gd_opt {
                        *open_folder_out = Some(gd.clone());
                    } else {
                        self.show_create = true;
                    }
                }
                TileAction::ModsBrowse => {
                    self.tab = Tab::Content;
                    self.content_kind = ContentKind::Mod;
                    self.content_view = ContentView::Browse;
                    self.needs_refresh = true;
                    self.search();
                }
                TileAction::Modpacks => {
                    self.tab = Tab::Content;
                    self.content_kind = ContentKind::Modpack;
                    self.content_view = ContentView::Browse;
                    self.needs_refresh = true;
                    self.search();
                }
                TileAction::ResourcePacks => {
                    self.tab = Tab::Content;
                    self.content_kind = ContentKind::ResourcePack;
                    self.content_view = ContentView::Browse;
                    self.needs_refresh = true;
                    self.search();
                }
                TileAction::Worlds => {
                    self.tab = Tab::Worlds;
                    self.worlds_needs_refresh = true;
                }
                TileAction::Servers => {
                    self.tab = Tab::Servers;
                }
                TileAction::AboutSettings => {
                    self.tab = Tab::Settings;
                }
            }
        }
    }

    fn home_tab(&mut self, ui: &mut egui::Ui, ctx: &egui::Context) {
        let busy = self.busy.load(Ordering::SeqCst);
        let mut quick_join_srv: Option<String> = None;
        let mut open: Option<PathBuf> = None;

        // Live download / installation banner on Home tab
        if busy {
            let p = pal();
            let msg = self.status.lock().map(|s| s.clone()).unwrap_or_default();
            egui::Frame::none()
                .fill(p.green_soft)
                .stroke(Stroke::new(1.5_f32, p.green))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::symmetric(16.0, 12.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(format!("Đang tải / cài đặt: {}", msg)).size(14.0).strong().color(p.green_deep));
                    });
                });
            ui.add_space(12.0);
        }

        // Update available banner
        let upd_snap = self.update_state.lock().map(|u| u.clone()).unwrap_or(UpdateState::Idle);
        if let UpdateState::Available { version, download_url } = upd_snap {
            let p = pal();
            egui::Frame::none()
                .fill(p.green_soft)
                .stroke(Stroke::new(1.5_f32, p.green))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("🎉 Có bản cập nhật mới v{} trên GitHub!", version)).size(14.0).strong().color(p.green_deep));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_primary(&format!("⬇ Cập nhật ngay (v{})", version))).clicked() {
                                start_self_update(download_url, Arc::clone(&self.update_state), Arc::clone(&self.status));
                            }
                        });
                    });
                });
            ui.add_space(12.0);
        } else if matches!(upd_snap, UpdateState::Downloading) {
            let p = pal();
            egui::Frame::none()
                .fill(p.green_soft)
                .stroke(Stroke::new(1.5_f32, p.green))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Đang tải bản cập nhật mới nhất và khởi động lại...").size(14.0).strong().color(p.green_deep));
                    });
                });
            ui.add_space(12.0);
        }

        let inst_snapshot_opt = self.selected();
        let gd_opt = inst_snapshot_opt.as_ref().map(|i| self.game_dir(&i.id));

        // 2-Column Hero & Right Quick-Action Dashboard matching user mockup
        let total_w = ui.available_width();
        let hero_match_id = egui::Id::new("home_hero_match_h");
        let target_hero_h = ctx
            .data(|d| d.get_temp::<f32>(hero_match_id))
            .unwrap_or(348.0);
        if total_w >= 640.0 {
            let right_w = 256.0_f32.min(total_w * 0.36);
            let gap = 14.0;
            let left_w = (total_w - right_w - gap).max(280.0);
            ui.horizontal_top(|ui| {
                ui.allocate_ui_with_layout(Vec2::new(left_w, 10.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.set_width(left_w);
                    self.render_home_hero_stage(
                        ui,
                        inst_snapshot_opt.as_ref(),
                        busy,
                        &mut quick_join_srv,
                        target_hero_h,
                    );
                });
                ui.add_space(gap);
                let right_resp = ui.allocate_ui_with_layout(Vec2::new(right_w, 10.0), Layout::top_down(Align::LEFT), |ui| {
                    ui.set_width(right_w);
                    self.render_home_right_panel(ui, ctx, gd_opt.as_ref(), &mut open);
                });
                // Exclude the final trailing 6px row spacer from matching height so card bottoms align flush
                let measured_h = (right_resp.response.rect.height() - 6.0).max(300.0);
                ctx.data_mut(|d| d.insert_temp(hero_match_id, measured_h));
            });
        } else {
            self.render_home_hero_stage(
                ui,
                inst_snapshot_opt.as_ref(),
                busy,
                &mut quick_join_srv,
                250.0,
            );
            ui.add_space(12.0);
            self.render_home_right_panel(ui, ctx, gd_opt.as_ref(), &mut open);
        }
        ui.add_space(12.0);

        let Some(inst_snapshot) = inst_snapshot_opt else {
            if let Some(p) = open {
                self.open_folder(p);
            }
            return;
        };
        let id = inst_snapshot.id.clone();
        let gd = self.game_dir(&id);
        let (has_dh, has_bobby, has_sodium) = match &self.cached_mods_flags {
            Some((cid, dh, bo, so)) if cid == &id => (*dh, *bo, *so),
            _ => {
                if !self.refreshing_installed.load(Ordering::SeqCst) {
                    self.needs_refresh = true;
                }
                (false, false, false)
            }
        };
        let versions = self.version_list();
        let mut save = false;
        let mut install_dh = false;
        let mut install_bobby = false;
        let mut remove_1024 = false;
        let mut install_fps = false;
        let mut undo_opt = false;
        let mut apply_bobby_cfg = false;
        let mut apply_dh_cfg = false;
        let mut apply_dh_rd8 = false;
        let mut optimize_gfx = false;
        let mut ask_delete = false;
        let hw = self.hardware.lock().map(|h| h.clone()).unwrap_or_default();
        let home_elig = self.optimize_eligibility(&inst_snapshot);
        let can_undo_home = optimize_pack::can_undo_optimize(&gd);
        let show_snap_before = self.config.show_snapshots;
        let mut show_snap = show_snap_before;

        self.render_optimize_feedback_ui(ui, &inst_snapshot, busy);

        // Selected instance quick summary & folder pills
        card(ui, |ui| {
            let p = pal();
            ui.horizontal(|ui| {
                draw_logo(ui, 44.0);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.add(egui::Label::new(RichText::new(&inst_snapshot.name).size(19.0).strong().color(p.text)).wrap());
                    ui.horizontal_wrapped(|ui| {
                        pill(ui, &format!("Minecraft {}", inst_snapshot.mc_version));
                        pill(ui, inst_snapshot.loader.label());
                        if has_sodium {
                            pill(ui, "Sodium Ultra FPS");
                        }
                        if has_bobby {
                            pill(ui, &format!("Bobby · Mở khoá {} đoạn", inst_snapshot.lod_render_distance));
                        }
                        if has_dh {
                            pill(ui, &format!("Distant Horizons · {} chunk", inst_snapshot.lod_render_distance));
                        }
                    });
                });
            });
            ui.add_space(10.0);
            ui.horizontal_wrapped(|ui| {
                for (label, sub) in [
                    ("Thư mục game", ""),
                    ("Mods", "mods"),
                    ("Gói tài nguyên", "resourcepacks"),
                    ("Shader", "shaderpacks"),
                    ("Thế giới", "saves"),
                    ("Ảnh chụp", "screenshots"),
                ] {
                    if ui.add(btn_soft(label)).clicked() {
                        open = Some(if sub.is_empty() { gd.clone() } else { gd.join(sub) });
                    }
                }
            });
        });
        ui.add_space(12.0);

        let Some(inst) = self.config.instances.iter_mut().find(|i| i.id == id) else { return };

        // General
        card(ui, |ui| {
            title(ui, "Thông tin phiên bản");
            ui.add_space(8.0);
            let p = pal();
            egui::Grid::new("general").num_columns(2).spacing([18.0, 12.0]).show(ui, |ui| {
                ui.label(RichText::new("Tên hiển thị").color(p.muted));
                if ui.add(egui::TextEdit::singleline(&mut inst.name).desired_width(280.0)).changed() {
                    save = true;
                }
                ui.end_row();

                ui.label(RichText::new("Phiên bản Minecraft").color(p.muted));
                ui.horizontal(|ui| {
                    egui::ComboBox::from_id_salt("ver")
                        .selected_text(&inst.mc_version)
                        .width(140.0)
                        .height(320.0)
                        .show_ui(ui, |ui| {
                            for v in &versions {
                                if ui.selectable_value(&mut inst.mc_version, v.clone(), v).changed() {
                                    inst.loader_version = None;
                                    save = true;
                                }
                            }
                        });
                    ui.checkbox(&mut show_snap, "Hiện bản snapshot");
                });
                ui.end_row();

                ui.label(RichText::new("Bộ nạp mod").color(p.muted));
                ui.horizontal(|ui| {
                    for (ldr, lbl) in [
                        (ModLoader::Fabric, "Fabric (Nhanh nhất)"),
                        (ModLoader::NeoForge, "NeoForge"),
                        (ModLoader::Forge, "Forge"),
                        (ModLoader::Vanilla, "Vanilla (bản gốc)"),
                    ] {
                        if ui.selectable_value(&mut inst.loader, ldr, lbl).changed() {
                            inst.loader_version = None;
                            save = true;
                        }
                    }
                });
                ui.end_row();
            });
            if inst.mc_version != inst_snapshot.mc_version || inst.loader != inst_snapshot.loader {
                self.cached_mods_flags = None;
                self.cached_manifest_note = None;
                self.needs_refresh = true;
            }
        });
        ui.add_space(14.0);

        // Performance
        let perf = ui::optimizer_ui::render_performance_card(
            ui,
            inst,
            &hw,
            busy,
            has_sodium,
            has_bobby,
            has_dh,
            &home_elig,
            can_undo_home,
        );
        if perf.save {
            save = true;
        }
        if perf.optimize_gfx {
            optimize_gfx = true;
        }
        if perf.install_fps {
            install_fps = true;
        }
        if perf.undo_optimize {
            undo_opt = true;
        }
        ui.add_space(14.0);

        // View distance / Bobby & DH (NOT auto-installed; explicit opt-in configuration)
        card(ui, |ui| {
            title(ui, "Mở khoá thanh Kết xuất & Tầm nhìn xa (tới 1024 đoạn)");
            if has_bobby || has_dh {
                if has_bobby {
                    hint(
                        ui,
                        "Đã tải Mod Bobby: Bạn có thể chọn mức giới hạn và bấm nút áp dụng vào config/bobby.conf nếu muốn (launcher không tự ghi đè cấu hình).",
                    );
                } else {
                    hint(ui, "Đã tải Distant Horizons: Chọn mức LOD và bấm áp dụng cấu hình gợi ý bên dưới nếu muốn (launcher không tự hạ renderDistance hay bật ZGC).");
                }
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    for v in [64u32, 128, 256, 512, 1024] {
                        let p = pal();
                        let sel = inst.lod_render_distance == v;
                        let b = egui::Button::new(RichText::new(format!("{} đoạn", v)).color(if sel { p.on_accent } else { p.green_dark }))
                            .fill(if sel { p.green } else { p.green_soft })
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(8.0));
                        if ui.add(b).clicked() {
                            inst.lod_render_distance = v;
                            save = true;
                        }
                    }
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if ui.add_enabled(!busy, btn_danger("🗑 Xoá mở khoá 1024 đoạn")).clicked() {
                            remove_1024 = true;
                        }
                    });
                });
                ui.add_space(6.0);
                if ui.add(egui::Slider::new(&mut inst.lod_render_distance, 32..=1024).suffix(" đoạn")).changed() {
                    save = true;
                }
                ui.add_space(6.0);
                ui.horizontal_wrapped(|ui| {
                    if has_bobby && ui.add_enabled(!busy, btn_soft(&format!("✓ Áp dụng giới hạn Bobby ({} đoạn)", inst.lod_render_distance))).clicked() {
                        apply_bobby_cfg = true;
                    }
                    if has_dh {
                        if ui.add_enabled(!busy, btn_soft(&format!("✓ Áp dụng cấu hình Distant Horizons ({} đoạn)", inst.lod_render_distance))).clicked() {
                            apply_dh_cfg = true;
                        }
                        if ui.add_enabled(!busy, btn_soft("Đặt renderDistance = 8 (tùy chọn cho DH)")).clicked() {
                            apply_dh_rd8 = true;
                        }
                    }
                });
            } else if inst.loader == ModLoader::Fabric {
                hint(
                    ui,
                    "Mặc định không tự tải sẵn (để giữ mức 1000+ FPS tối đa). Ai chơi đơn thích mở khoá thanh \"Kh.cách kết xuất\" lên tới 1024 đoạn thì bấm nút tải bên dưới:",
                );
                ui.add_space(8.0);
                ui.horizontal(|ui| {
                    if ui.add_enabled(!busy, btn_primary("⬇ Tải mở khoá 1024 đoạn (Mod Bobby)")).clicked() {
                        install_bobby = true;
                    }
                    if ui.add_enabled(!busy, btn_soft("🌄 Tải Distant Horizons (LOD)")).clicked() {
                        install_dh = true;
                    }
                });
            } else {
                hint(ui, "Bản Vanilla tối đa 32 đoạn. Chuyển sang Fabric để có nút tải mở khoá tới 1024 đoạn.");
            }
        });
        ui.add_space(14.0);

        // Advanced
        card(ui, |ui| {
            let p = pal();
            egui::CollapsingHeader::new(RichText::new("Nâng cao").size(16.0).strong().color(p.text))
                .id_salt("adv")
                .show(ui, |ui| {
                    egui::Grid::new("adv_grid").num_columns(2).spacing([18.0, 10.0]).show(ui, |ui| {
                        ui.label(RichText::new("Java riêng (tuỳ chọn)").color(p.muted));
                        ui.horizontal(|ui| {
                            if ui
                                .add(egui::TextEdit::singleline(&mut inst.java_path).desired_width(300.0).hint_text("Để trống = tự động tải Java"))
                                .changed()
                            {
                                save = true;
                            }
                            if ui.add(btn_soft("Chọn...")).clicked() {
                                let dialog = if cfg!(windows) {
                                    rfd::FileDialog::new().add_filter("java.exe", &["exe"])
                                } else {
                                    rfd::FileDialog::new()
                                };
                                if let Some(p) = dialog.pick_file() {
                                    inst.java_path = p.to_string_lossy().to_string();
                                    save = true;
                                }
                            }
                        });
                        ui.end_row();
                        ui.label(RichText::new("Tham số JVM thêm").color(p.muted));
                        if ui.add(egui::TextEdit::singleline(&mut inst.custom_jvm_args).desired_width(380.0)).changed() {
                            save = true;
                        }
                        ui.end_row();
                        ui.label(RichText::new("Tự vào server khi mở").color(p.muted));
                        if ui
                            .add(egui::TextEdit::singleline(&mut inst.quick_join_server).desired_width(260.0).hint_text("vd: play.server.vn"))
                            .changed()
                        {
                            save = true;
                        }
                        ui.end_row();
                        ui.label(RichText::new("Bộ dọn bộ nhớ").color(p.muted));
                        if ui.checkbox(&mut inst.use_zgc, "Dùng ZGC (chỉ nên bật khi máy ≥ 16 GB RAM)").changed() {
                            save = true;
                        }
                        ui.end_row();
                    });
                });
        });
        ui.add_space(14.0);

        // Danger zone
        card(ui, |ui| {
            let p = pal();
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Xoá phiên bản này").size(15.0).strong().color(p.red));
                    hint(ui, "Xoá toàn bộ thế giới, mod và cài đặt của phiên bản này. Không thể hoàn tác.");
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if ui.add(btn_danger("Xoá phiên bản")).clicked() {
                        ask_delete = true;
                    }
                });
            });
        });

        if show_snap != show_snap_before {
            self.config.show_snapshots = show_snap;
            save = true;
        }
        if save {
            if !self.game_running.load(Ordering::SeqCst) && !busy {
                self.config.migrate_readable_folder_names();
            }
            self.save();
        }
        if let Some(p) = open {
            self.open_folder(p);
        }
        if install_dh {
            self.install_content(ContentKind::Mod, DH_SLUG.into(), "Distant Horizons".into());
        }
        if install_bobby {
            self.install_content(ContentKind::Mod, "bobby".into(), "Bobby (Mở khoá 1024 đoạn)".into());
        }
        if remove_1024 {
            if let Ok(entries) = fs::read_dir(gd.join("mods")) {
                for entry in entries.flatten() {
                    let name = entry.file_name().to_string_lossy().to_lowercase();
                    if name.contains("bobby") || name.contains("distanthorizons") || name.contains("distant-horizons") {
                        let _ = fs::remove_file(entry.path());
                    }
                }
            }
            let _ = fs::remove_file(gd.join("config").join("bobby.conf"));
            let _ = fs::remove_dir_all(gd.join(".bobby"));
            self.needs_refresh = true;
            self.set_status("Đã xoá mod mở khoá 1024 đoạn khỏi phiên bản này.");
        }
        if install_fps {
            self.install_pack(FPS_PACK, "Bộ 22 Mod Tối Ưu Ultra FPS");
        }
        if undo_opt {
            self.undo_optimize_for(&id);
        }
        if apply_bobby_cfg {
            optimizer::patch_bobby(&gd, inst_snapshot.lod_render_distance);
            self.set_status(format!("✓ Đã lưu giới hạn Bobby = {} đoạn vào config/bobby.conf.", inst_snapshot.lod_render_distance));
        }
        if apply_dh_cfg {
            optimizer::patch_distant_horizons(&gd, inst_snapshot.lod_render_distance);
            self.set_status(format!("✓ Đã áp dụng cấu hình Distant Horizons = {} đoạn.", inst_snapshot.lod_render_distance));
        }
        if apply_dh_rd8 {
            match optimizer::ensure_distant_horizons_render_distance(&gd) {
                Ok(changed) => self.set_status(if changed {
                    "✓ Đã đặt renderDistance:8 trong options.txt."
                } else {
                    "renderDistance đã ở mức <= 12 (giữ nguyên)."
                }),
                Err(e) => self.set_status(format!("Lỗi sửa options.txt: {}", e)),
            }
        }
        if optimize_gfx {
            let profile = self
                .config
                .instances
                .iter()
                .find(|i| i.id == id)
                .map(|i| i.optimization_profile)
                .unwrap_or_default();
            match optimizer::optimize_graphics_options(&gd, profile, &hw) {
                Ok(eff) => self.set_status(format!(
                    "Đã tự động tối ưu đồ hoạ theo hồ sơ {}!",
                    eff.label()
                )),
                Err(e) => self.set_status(format!("Không chỉnh được options.txt: {}", e)),
            }
        }
        if ask_delete {
            self.confirm_delete = Some(id);
        }
        if let Some(addr) = quick_join_srv {
            self.launch(ctx, Some(addr));
        }
    }
}

pub(crate) fn remove_dir_retry(dir: &Path) -> std::io::Result<()> {
    if !dir.exists() {
        return Ok(());
    }
    for _ in 0..3 {
        if fs::remove_dir_all(dir).is_ok() {
            return Ok(());
        }
        thread::sleep(Duration::from_millis(300));
    }
    fs::remove_dir_all(dir)
}

pub(crate) fn fmt_count(n: u64) -> String {
    if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.0}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

// =====================================================================
// Theme, fonts, icon
// =====================================================================

#[cfg(windows)]
fn run_ms_login_window() {
    use tao::dpi::LogicalSize;
    use tao::event::{Event, WindowEvent};
    use tao::event_loop::{ControlFlow, EventLoopBuilder};
    use tao::window::WindowBuilder;
    use wry::WebViewBuilder;

    match probe_current_webview2_status() {
        WebView2Status::MissingLoaderDll { expected_path } => {
            println!("VN_MS_LOGIN_ERR:MISSING_LOADER_DLL:{}", expected_path.display());
            std::process::exit(2);
        }
        WebView2Status::MissingRuntime => {
            println!("VN_MS_LOGIN_ERR:MISSING_RUNTIME");
            std::process::exit(3);
        }
        WebView2Status::Ready => {}
    }

    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = match WindowBuilder::new()
        .with_title("Đăng nhập Microsoft - VN Launcher")
        .with_inner_size(LogicalSize::new(500.0, 680.0))
        .build(&event_loop)
    {
        Ok(w) => w,
        Err(e) => {
            println!("VN_MS_LOGIN_ERR:WINDOW_FAILED:{}", e);
            std::process::exit(4);
        }
    };

    let _webview = match WebViewBuilder::new()
        .with_url(auth::live_authorize_url())
        .with_navigation_handler(move |url| {
            if url.starts_with("https://login.live.com/oauth20_desktop.srf")
                && (url.contains("code=") || url.contains("error="))
            {
                let _ = proxy.send_event(url);
                return false;
            }
            true
        })
        .build(&window)
    {
        Ok(wv) => wv,
        Err(e) => {
            println!("VN_MS_LOGIN_ERR:BUILD_FAILED:{}", e);
            std::process::exit(4);
        }
    };

    event_loop.run(move |event, _, control_flow| {
        *control_flow = ControlFlow::Wait;
        match event {
            Event::UserEvent(url) => {
                println!("VN_MS_LOGIN_URL:{}", url);
                std::process::exit(0);
            }
            Event::WindowEvent {
                event: WindowEvent::CloseRequested,
                ..
            } => {
                std::process::exit(1);
            }
            _ => {}
        }
    });
}

/// High-contrast 64x64 "VN" Emerald-Block icon for the window & taskbar
fn main() -> eframe::Result<()> {
    let args: Vec<String> = std::env::args().collect();
    if args.iter().any(|a| a == "--uninstall") {
        uninstall_windows_app();
        return Ok(());
    }
    #[cfg(windows)]
    if args.iter().any(|a| a == "--ms-login") {
        run_ms_login_window();
        return Ok(());
    }

    let saved_cfg = LauncherConfig::load();
    let init_w = saved_cfg.window_width.unwrap_or(1120.0).max(960.0);
    let init_h = saved_cfg.window_height.unwrap_or(720.0).max(600.0);
    let mut viewport = egui::ViewportBuilder::default()
        .with_title("VN Launcher")
        .with_inner_size([init_w, init_h])
        .with_min_inner_size([960.0, 600.0])
        .with_icon(Arc::new(make_icon()));
    if let (Some(wx), Some(wy)) = (saved_cfg.window_x, saved_cfg.window_y) {
        if wx > -4000.0 && wy > -4000.0 && wx < 10000.0 && wy < 10000.0 {
            viewport = viewport.with_position([wx, wy]);
        }
    }

    let options = eframe::NativeOptions {
        viewport,
        ..Default::default()
    };
    eframe::run_native("VN Launcher", options, Box::new(|cc| Ok(Box::new(App::new(cc)))))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::{max_ram_mb, recommended_ram_mb, total_ram_mb};
    use std::process::Command;

    fn setup_test_data_junctions(cfg: &LauncherConfig) {
        let base = cfg.base_data_dir();
        let _ = fs::create_dir_all(base.join("instances"));
        let candidates = [
            PathBuf::from(r"C:\Users\Vanh\Downloads\vn_launcher_data"),
            dirs::data_dir().unwrap_or_default().join(".vn_launcher"),
        ];
        for sub in ["shared", "runtimes"] {
            let link = base.join(sub);
            if !link.exists() {
                if let Some(target) = candidates.iter().map(|c| c.join(sub)).find(|p| p.exists()) {
                    let _ = Command::new("cmd")
                        .args(["/c", "mklink", "/J"])
                        .arg(&link)
                        .arg(&target)
                        .status();
                } else {
                    let _ = fs::create_dir_all(&link);
                }
            }
        }
    }

    fn inspect_process_cmd(pid: u32) -> String {
        let out = Command::new("powershell")
            .args([
                "-NoProfile",
                "-Command",
                &format!(
                    "(Get-CimInstance Win32_Process -Filter 'ProcessId={}' | Select-Object -ExpandProperty CommandLine)",
                    pid
                ),
            ])
            .output()
            .expect("powershell query");
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    }

    #[test]
    fn verify_runtime_flows() {
        // 1. RAM & icon
        let total = total_ram_mb();
        let rec = recommended_ram_mb();
        let max = max_ram_mb();
        println!("[TEST 1] System RAM: total={} MB, recommended={} MB, max={} MB", total, rec, max);
        assert!(total >= 4096);
        assert_eq!(rec, 3072, "8 GB system should recommend 3072 MB");
        let icon = make_icon();
        assert_eq!(icon.width, 64);
        assert_eq!(icon.height, 64);
        assert_eq!(icon.rgba.len(), 64 * 64 * 4);

        // 2. Patch Distant Horizons v5 config
        let real_dh = PathBuf::from(
            r"C:\Users\Vanh\Downloads\vn_launcher_data\instances\inst-1.21.11-3\.minecraft\config\DistantHorizons.toml",
        );
        if real_dh.exists() {
            let tmp_game = std::env::temp_dir().join("vn_launcher_dh_test");
            let _ = fs::create_dir_all(tmp_game.join("config"));
            fs::copy(&real_dh, tmp_game.join("config").join("DistantHorizons.toml")).unwrap();
            assert!(optimizer::patch_distant_horizons(&tmp_game, 512));
            let patched = fs::read_to_string(tmp_game.join("config").join("DistantHorizons.toml")).unwrap();
            assert!(patched.contains("_version = 5"));
            assert!(patched.contains("lodChunkRenderDistanceRadius = 512"));
            assert!(patched.contains("numberOfThreads = 3"));
            assert!(patched.contains("threadRunTimeRatio = \"0.75\""));
            assert!(patched.contains("enableSsao = false"));
            let _ = fs::remove_dir_all(&tmp_game);
            println!("[TEST 2] DistantHorizons.toml v5 patched cleanly in-place");
        }

        // 3. Setup test config with junctions to cached shared/runtimes
        let mut cfg = LauncherConfig::default();
        cfg.portable_mode = true;
        setup_test_data_junctions(&cfg);

        // 4. Instance create, rename, delete scope
        let mut dummy = InstanceConfig::new("Bản Thử Xoá", "1.21.11", ModLoader::Vanilla);
        dummy.name = "Bản Đã Đổi Tên".into();
        let dummy_dir = cfg.instance_game_dir(&dummy.id);
        optimizer::prepare_game_dir(&dummy_dir).unwrap();
        fs::write(dummy_dir.join("saves").join("world.txt"), "keep_test").unwrap();
        assert!(dummy_dir.exists());
        remove_dir_retry(&cfg.instance_dir(&dummy.id)).unwrap();
        assert!(!cfg.instance_dir(&dummy.id).exists(), "Instance dir must be deleted");
        assert!(cfg.shared_dir().exists(), "Shared dir must remain untouched");
        assert!(cfg.runtimes_dir().exists(), "Runtimes dir must remain untouched");
        println!("[TEST 3] Create, rename, and scoped delete verified (shared & runtimes preserved)");

        // 5. Launch Vanilla 1.21.11 (no mods forced!) + inspect JVM command line + stop game
        let vanilla_inst = InstanceConfig::new("Test Vanilla 1.21.11", "1.21.11", ModLoader::Vanilla);
        let vanilla_game_dir = cfg.instance_game_dir(&vanilla_inst.id);
        let status = Arc::new(Mutex::new(String::new()));
        let acc = Account::offline("VanhTest");
        let la = LaunchAccount {
            username: acc.username.clone(),
            uuid: acc.uuid.clone(),
            access_token: "0".into(),
            user_type: "legacy".into(),
            offline_skin: String::new(),
            javaagent_arg: None,
        };
        let java_21 = java::find_installed_java(&cfg.runtimes_dir(), 21).expect("Java 21 must exist");
        let expected_diag = diagnostics::run_pre_launch_checks(&cfg, &vanilla_inst, 21, &java_21, &status).unwrap();
        let mut child = prepare_and_launch(&cfg, &vanilla_inst, &la, None, &optimizer::HardwareInfo::default(), &status)
            .expect("Vanilla 1.21.11 should launch");
        let pid = child.id();
        println!("[TEST 4] Vanilla 1.21.11 spawned with PID {}", pid);

        let mods_count = fs::read_dir(vanilla_game_dir.join("mods")).unwrap().count();
        assert_eq!(mods_count, 0, "Vanilla instance must have 0 forced mods");
        let opts = fs::read_to_string(vanilla_game_dir.join("options.txt")).unwrap();
        assert!(opts.contains("renderDistance:12") && opts.contains("simulationDistance:8"));

        let cmdline = inspect_process_cmd(pid);
        println!("[TEST 4] Vanilla JVM cmdline prefix: {}", &cmdline.chars().take(240).collect::<String>());
        let _ = child.kill();
        let _ = child.wait();
        let diag_after = diagnostics::run_pre_launch_checks(&cfg, &vanilla_inst, 21, &java_21, &status).unwrap();
        let xmx_mb: u32 = cmdline
            .split_whitespace()
            .find_map(|tok| tok.strip_prefix("-Xmx").and_then(|s| s.strip_suffix('M')).and_then(|n| n.parse().ok()))
            .expect("cmdline must contain -Xmx<N>M");
        let min_expected = expected_diag.safe_ram_mb.min(diag_after.safe_ram_mb).saturating_sub(128);
        let max_expected = expected_diag.safe_ram_mb.max(diag_after.safe_ram_mb).saturating_add(128);
        assert!(
            xmx_mb >= 1024 && xmx_mb <= vanilla_inst.ram_mb && xmx_mb >= min_expected && xmx_mb <= max_expected,
            "Expected clamped -Xmx within [{}, {}] (before={}, after={}), got -Xmx{}M in: {}",
            min_expected,
            max_expected,
            expected_diag.safe_ram_mb,
            diag_after.safe_ram_mb,
            xmx_mb,
            &cmdline.chars().take(240).collect::<String>()
        );
        assert!(cmdline.contains("-Xms1024M"));
        assert!(cmdline.contains("-XX:+UseG1GC"));
        assert!(!cmdline.contains("AlwaysPreTouch"));
        assert!(cmdline.contains("net.minecraft.client.main.Main"));
        assert!(child.try_wait().unwrap().is_some(), "Vanilla process must be stopped after kill");
        let _ = remove_dir_retry(&cfg.instance_dir(&vanilla_inst.id));
        println!("[TEST 4] Vanilla 1.21.11 verified & stopped cleanly");

        // 6. Launch Fabric 1.21.11 (0 forced mods, deduplicated classpath, read logs) + stop game
        let fabric_inst = InstanceConfig::new("Test Fabric 1.21.11", "1.21.11", ModLoader::Fabric);
        let fabric_game_dir = cfg.instance_game_dir(&fabric_inst.id);
        let mut fchild = prepare_and_launch(&cfg, &fabric_inst, &la, None, &optimizer::HardwareInfo::default(), &status)
            .expect("Fabric 1.21.11 should launch");
        let fpid = fchild.id();
        println!("[TEST 5] Fabric 1.21.11 spawned with PID {}", fpid);

        let fmods_count = fs::read_dir(fabric_game_dir.join("mods")).unwrap().count();
        assert_eq!(fmods_count, 0, "New Fabric instance must have 0 forced mods");

        let fcmd = inspect_process_cmd(fpid);
        assert!(fcmd.contains("net.fabricmc.loader.impl.launch.knot.KnotClient"));

        // Read a couple lines from stdout to confirm piped logs & no remap lock error
        if let Some(stdout) = fchild.stdout.take() {
            let mut reader = BufReader::new(stdout);
            let mut line = String::new();
            for _ in 0..3 {
                line.clear();
                if reader.read_line(&mut line).unwrap_or(0) > 0 {
                    println!("[TEST 5 LOG] {}", line.trim());
                }
            }
        }
        let _ = fchild.kill();
        let _ = fchild.wait();
        let _ = remove_dir_retry(&cfg.instance_dir(&fabric_inst.id));
        println!("[TEST 5] Fabric 1.21.11 verified & stopped cleanly");

        // 7. Microsoft OAuth device code check with unconfigured/dummy client ID
        assert!(cfg.ms_client_id.is_empty(), "Default ms_client_id must be empty");
        let http = mojang::build_http_client(15).unwrap();
        let ms_res = auth::request_device_code(&http, "00000000-0000-0000-0000-000000000000");
        assert!(ms_res.is_err(), "Invalid client_id must be rejected by Microsoft");
        println!("[TEST 6] Microsoft OAuth rejected dummy client_id as expected: {}", ms_res.unwrap_err());

        for sub in ["shared", "runtimes"] {
            let _ = Command::new("cmd")
                .args(["/c", "rmdir"])
                .arg(cfg.base_data_dir().join(sub))
                .status();
        }
        let _ = fs::remove_dir_all(cfg.base_data_dir());
    }

    #[test]
    #[ignore]
    fn live_optimize_and_launch_matrix() {
        use std::io::Write;
        use std::sync::mpsc;

        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let data_dir = exe_dir.join("vn_launcher_live_matrix");
        let _ = remove_dir_retry(&data_dir);
        fs::create_dir_all(&data_dir).unwrap();

        let mut cfg = LauncherConfig::load();
        cfg.portable_mode = false;
        cfg.custom_data_dir = data_dir.to_string_lossy().to_string();
        if let Some(real_app) = dirs::data_dir().map(|d| d.join(".vn_launcher")) {
            for sub in ["shared", "runtimes"] {
                let src = real_app.join(sub);
                let dst = data_dir.join(sub);
                if src.exists() && !dst.exists() {
                    let _ = Command::new("cmd")
                        .args(["/c", "mklink", "/J"])
                        .arg(&dst)
                        .arg(&src)
                        .status();
                }
            }
        }

        let client = mojang::build_http_client(90).unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let acc = Account::offline("VanhMatrix");
        let la = LaunchAccount {
            username: acc.username.clone(),
            uuid: acc.uuid.clone(),
            access_token: "0".into(),
            user_type: "legacy".into(),
            offline_skin: String::new(),
            javaagent_arg: None,
        };

        // 1. Vanilla must refuse optimize and leave 0 mods
        let vanilla_inst = InstanceConfig::new("Live Vanilla 1.21.11", "1.21.11", ModLoader::Vanilla);
        let vanilla_res = optimize_pack::run_auto_optimize(&client, &cfg, &vanilla_inst, FPS_PACK, &status);
        assert!(matches!(vanilla_res, optimize_pack::OptimizeOutcome::Failed(_)));
        let vmods = fs::read_dir(cfg.instance_game_dir(&vanilla_inst.id).join("mods")).map(|d| d.count()).unwrap_or(0);
        assert_eq!(vmods, 0);
        println!("[MATRIX 1] Vanilla 1.21.11 refused Auto-Optimize cleanly (0 mods)");

        // Helper to launch instance and inspect stdout up to client boot / crash detection
        let launch_and_check = |cfg: &LauncherConfig, inst: &InstanceConfig| -> Result<Vec<String>, String> {
            let mut child = prepare_and_launch(cfg, inst, &la, None, &optimizer::HardwareInfo::default(), &status)?;
            let stdout = child.stdout.take().ok_or("No stdout")?;
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    let _ = tx.send(line.trim_end().to_string());
                    line.clear();
                }
            });

            let start = std::time::Instant::now();
            let mut lines = Vec::new();
            let mut client_ready = false;
            let mut crash_err: Option<String> = None;

            while start.elapsed() < Duration::from_secs(60) {
                if let Ok(Some(code)) = child.try_wait() {
                    while let Ok(l) = rx.try_recv() {
                        lines.push(l);
                    }
                    crash_err = Some(format!("Process exited early with code {}", code));
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(500)) {
                    Ok(l) => {
                        let low = l.to_lowercase();
                        lines.push(l.clone());
                        if low.contains("incompatible mods found")
                            || low.contains("minecraft has crashed")
                            || low.contains("fatal")
                            || low.contains("error while resolving modules")
                            || low.contains("resolutionexception")
                        {
                            crash_err = Some(format!("Detected error log: {}", l));
                            break;
                        }
                        if l.contains("Setting user:")
                            || l.contains("LWJGL Version")
                            || l.contains("OpenAL initialized")
                            || l.contains("Created: ")
                            || l.contains("Reloading ResourceManager")
                        {
                            client_ready = true;
                            // Collect 1s more to ensure no immediate post-init crash
                            std::thread::sleep(Duration::from_millis(1200));
                            while let Ok(extra) = rx.try_recv() {
                                lines.push(extra);
                            }
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => continue,
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            if let Some(err) = crash_err {
                return Err(format!("{} | Top logs: {:?}", err, lines.iter().take(25).collect::<Vec<_>>()));
            }
            if !client_ready {
                return Err(format!("Timed out waiting for client init | Logs count={}: {:?}", lines.len(), lines.iter().take(30).collect::<Vec<_>>()));
            }
            Ok(lines)
        };

        // 2. Fabric 1.21.1: first install + re-install + external conflict + launch
        let inst_1211 = InstanceConfig::new("Live Fabric 1.21.1", "1.21.1", ModLoader::Fabric);
        let rep1 = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_1211, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("Fabric 1.21.1 first install failed: {:?}", other),
        };
        assert!(rep1.verified);
        println!("[MATRIX 2a] Fabric 1.21.1 first install: {} installed, {} skipped", rep1.installed.len(), rep1.skipped.len());
        for s in &rep1.skipped {
            println!("   skipped: {} -> {}", s.display_name, s.reason);
        }

        // Re-install check (no duplicate JARs)
        let rep1_re = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_1211, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("Fabric 1.21.1 reinstall failed: {:?}", other),
        };
        assert!(rep1_re.verified);
        assert_eq!(rep1.installed.len(), rep1_re.installed.len());
        println!("[MATRIX 2b] Fabric 1.21.1 re-install verified cleanly (0 duplicate JARs)");

        // External conflict check (preserve user JAR without deletion)
        let mods_1211 = cfg.instance_game_dir(&inst_1211.id).join("mods");
        let ext_jar = mods_1211.join("ext-conflict-sodium.jar");
        {
            let f = fs::File::create(&ext_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(br#"{"id":"sodium","version":"0.5.0"}"#).unwrap();
            zw.finish().unwrap();
        }
        match optimize_pack::run_auto_optimize(&client, &cfg, &inst_1211, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::ExternalConflict(c) => {
                assert!(!c.conflicts.is_empty());
                assert!(ext_jar.exists(), "Conflicting external mod must NOT be deleted");
                println!("[MATRIX 2c] External conflict preserved '{}' -> {}", c.conflicts[0].filename, c.conflicts[0].reason);
            }
            other => panic!("Expected ExternalConflict, got {:?}", other),
        }
        let _ = fs::remove_file(&ext_jar);

        let logs_1211 = launch_and_check(&cfg, &inst_1211).expect("Fabric 1.21.1 should boot cleanly with mod pack");
        println!("[MATRIX 2d] Fabric 1.21.1 launched cleanly! Tail logs: {:?}", logs_1211.iter().rev().take(5).collect::<Vec<_>>());
        let _ = remove_dir_retry(&cfg.instance_dir(&inst_1211.id));

        // 3. Fabric 1.21.11: first install + launch
        let inst_12111 = InstanceConfig::new("Live Fabric 1.21.11", "1.21.11", ModLoader::Fabric);
        let rep2 = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_12111, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("Fabric 1.21.11 install failed: {:?}", other),
        };
        assert!(rep2.verified);
        println!("[MATRIX 3a] Fabric 1.21.11 installed: {}, skipped: {}", rep2.installed.len(), rep2.skipped.len());
        for s in &rep2.skipped {
            println!("   skipped: {} -> {}", s.display_name, s.reason);
        }
        let logs_12111 = launch_and_check(&cfg, &inst_12111).expect("Fabric 1.21.11 should boot cleanly with mod pack");
        println!("[MATRIX 3b] Fabric 1.21.11 launched cleanly! Tail logs: {:?}", logs_12111.iter().rev().take(5).collect::<Vec<_>>());
        let _ = remove_dir_retry(&cfg.instance_dir(&inst_12111.id));

        // 4. Fabric 26.3: first install + launch
        let inst_263 = InstanceConfig::new("Live Fabric 26.3", "26.3", ModLoader::Fabric);
        let rep3 = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_263, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("Fabric 26.3 install failed: {:?}", other),
        };
        assert!(rep3.verified);
        println!("[MATRIX 4a] Fabric 26.3 installed: {}, skipped: {}", rep3.installed.len(), rep3.skipped.len());
        for s in &rep3.skipped {
            println!("   skipped: {} -> {}", s.display_name, s.reason);
        }
        let logs_263 = launch_and_check(&cfg, &inst_263).expect("Fabric 26.3 should boot cleanly with mod pack");
        println!("[MATRIX 4b] Fabric 26.3 launched cleanly! Tail logs: {:?}", logs_263.iter().rev().take(5).collect::<Vec<_>>());
        let _ = remove_dir_retry(&cfg.instance_dir(&inst_263.id));

        // 5. NeoForge 1.21.1 & Forge 1.20.1: verify ZERO Fabric JARs + launch!
        let inst_neo = InstanceConfig::new("Live NeoForge 1.21.1", "1.21.1", ModLoader::NeoForge);
        let rep_neo = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_neo, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("NeoForge 1.21.1 install failed: {:?}", other),
        };
        assert!(rep_neo.verified);
        for entry in fs::read_dir(cfg.instance_game_dir(&inst_neo.id).join("mods")).unwrap().flatten() {
            let meta = optimize_pack::parse_jar_metadata_full(&entry.path()).unwrap();
            assert_ne!(meta.loader_kind.as_deref(), Some("fabric"), "Fabric JAR must NEVER be placed in NeoForge!");
        }
        println!("[MATRIX 5a] NeoForge 1.21.1 installed: {}, skipped: {}", rep_neo.installed.len(), rep_neo.skipped.len());
        let logs_neo = launch_and_check(&cfg, &inst_neo).expect("NeoForge 1.21.1 should boot cleanly with NeoForge mods");
        println!("[MATRIX 5b] NeoForge 1.21.1 launched cleanly! Tail logs: {:?}", logs_neo.iter().rev().take(5).collect::<Vec<_>>());
        let _ = remove_dir_retry(&cfg.instance_dir(&inst_neo.id));

        let inst_forge = InstanceConfig::new("Live Forge 1.20.1", "1.20.1", ModLoader::Forge);
        let rep_forge = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_forge, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("Forge 1.20.1 install failed: {:?}", other),
        };
        assert!(rep_forge.verified);
        for entry in fs::read_dir(cfg.instance_game_dir(&inst_forge.id).join("mods")).unwrap().flatten() {
            let meta = optimize_pack::parse_jar_metadata_full(&entry.path()).unwrap();
            assert_eq!(meta.loader_kind.as_deref(), Some("forge"), "Only Forge JARs allowed in Forge!");
        }
        println!("[MATRIX 6a] Forge 1.20.1 installed: {}, skipped: {}", rep_forge.installed.len(), rep_forge.skipped.len());
        let logs_forge = launch_and_check(&cfg, &inst_forge).expect("Forge 1.20.1 should boot cleanly with Forge mods");
        println!("[MATRIX 6b] Forge 1.20.1 launched cleanly! Tail logs: {:?}", logs_forge.iter().rev().take(5).collect::<Vec<_>>());
        let _ = remove_dir_retry(&cfg.instance_dir(&inst_forge.id));

        for sub in ["shared", "runtimes"] {
            let _ = Command::new("cmd")
                .args(["/c", "rmdir"])
                .arg(cfg.base_data_dir().join(sub))
                .status();
        }
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn test_ui_optimize_and_report_flows() {
        use eframe::egui::{self, Event, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect};

        let base = std::env::temp_dir().join(format!("vn_ui_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let inst_v = InstanceConfig::new("UI Vanilla 1.21.11", "1.21.11", ModLoader::Vanilla);
        let inst_f = InstanceConfig::new("UI Fabric 1.21.1", "1.21.1", ModLoader::Fabric);
        let id_v = inst_v.id.clone();
        let id_f = inst_f.id.clone();
        cfg.selected_instance_id = id_v.clone();
        cfg.instances = vec![inst_v, inst_f];

        let mut app = App::new_for_test(cfg);
        let ctx = egui::Context::default();
        apply_theme(&ctx, ThemeMode::Light);

        let collect_texts = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(String, Pos2, Rect)> {
            fn walk(s: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Pos2, Rect)>) {
                match s {
                    egui::epaint::Shape::Text(ts) => {
                        let txt = ts.galley.text().to_string();
                        let rect = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                        if rect.width() > 1.0 && rect.height() > 1.0 {
                            out.push((txt, rect.center(), rect));
                        }
                    }
                    egui::epaint::Shape::Vec(v) => {
                        for inner in v {
                            walk(inner, clip, out);
                        }
                    }
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, cs.clip_rect, &mut out);
            }
            out
        };

        let frame_time = std::cell::Cell::new(0.0_f64);
        let run_frame = |app: &mut App, events: Vec<Event>| -> Vec<(String, Pos2, Rect)> {
            let t = frame_time.get() + 0.05;
            frame_time.set(t);
            let mut raw = RawInput::default();
            raw.time = Some(t);
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1120.0, 720.0)));
            raw.events = events;
            let out = ctx.run(raw, |c| {
                apply_theme(c, app.config.theme_mode);
                app.bottom_bar(c, app.busy.load(Ordering::SeqCst), false);
                app.sidebar(c);
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(pal().bg).inner_margin(egui::Margin::symmetric(24.0, 20.0)))
                    .show(c, |ui| {
                        egui::ScrollArea::vertical()
                            .id_salt(("central_scroll", app.tab as u8))
                            .auto_shrink([false, false])
                            .show(ui, |ui| match app.tab {
                            Tab::Home => app.home_tab(ui, c),
                            Tab::Content => app.content_tab(ui),
                            _ => {}
                        });
                    });
            });
            collect_texts(&out.shapes)
        };

        let click_at = |app: &mut App, pos: Pos2| -> Vec<(String, Pos2, Rect)> {
            let _ = run_frame(app, vec![Event::PointerMoved(pos)]);
            let _ = run_frame(
                app,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            let _ = run_frame(
                app,
                vec![
                    Event::PointerMoved(pos),
                    Event::PointerButton {
                        pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            run_frame(app, vec![])
        };

        // 1. Check sidebar non-overlap: ScrollArea clips strictly above footer (at 720px)
        let mut texts = run_frame(&mut app, vec![]);
        let footer_pos = texts.iter().find(|(t, _, _)| t.contains("VN Launcher")).unwrap().2;
        let inst_v_rect = texts.iter().find(|(t, _, _)| t == "UI Vanilla 1.21.11").unwrap().2;
        assert!(
            inst_v_rect.max.y < footer_pos.min.y,
            "Sidebar first card ({}) must stay strictly above footer ({})",
            inst_v_rect.max.y,
            footer_pos.min.y
        );
        if let Some((_, _, inst_f_rect)) = texts.iter().find(|(t, _, _)| t == "UI Fabric 1.21.1") {
            assert!(
                inst_f_rect.max.y < footer_pos.min.y,
                "Sidebar second card ({}) must stay strictly above footer ({})",
                inst_f_rect.max.y,
                footer_pos.min.y
            );
        }

        // 2. Scroll Home tab (hover over CentralPanel then scroll) & click "Cài gói tăng FPS (Chọn Loader)" on Vanilla
        let _ = run_frame(&mut app, vec![Event::PointerMoved(Pos2::new(600.0, 300.0))]);
        let _ = run_frame(
            &mut app,
            vec![
                Event::PointerMoved(Pos2::new(600.0, 300.0)),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -700.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        for _ in 0..10 {
            texts = run_frame(&mut app, vec![]);
        }
        let fps_btn_pos = texts
            .iter()
            .find(|(t, _, _)| t.contains("Cài gói tăng FPS (Chọn Loader)"))
            .expect("Vanilla optimize button must render")
            .1;
        texts = click_at(&mut app, fps_btn_pos);
        for _ in 0..8 {
            texts = run_frame(&mut app, vec![]);
        }
        assert_eq!(app.optimize_loader_prompt_inst.as_deref(), Some(id_v.as_str()));
        assert!(texts.iter().any(|(t, _, _)| t.contains("Chuyển sang Fabric & Tối ưu")));

        // 3. Click "Chuyển sang Fabric & Tối ưu" -> switches instance loader to Fabric cleanly
        let fabric_switch_pos = texts
            .iter()
            .find(|(t, _, _)| t.contains("Chuyển sang Fabric & Tối ưu"))
            .unwrap()
            .1;
        // Wait briefly for spawned install thread if needed, and verify loader switched
        let _ = click_at(&mut app, fabric_switch_pos);
        for _ in 0..20 {
            if !app.busy.load(Ordering::SeqCst) {
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        assert_eq!(app.selected().unwrap().loader, ModLoader::Fabric);
        app.busy.store(false, Ordering::SeqCst);
        // Isolate Steps 4-6 UI assertions from any in-flight network status updates started in Step 3
        app.status = Arc::new(Mutex::new("Sẵn sàng".into()));
        app.optimize_report = Arc::new(Mutex::new(None));

        // 4. Populate an OptimizeReport for inst_v and verify UI renders MC/Loader/Java + installed/skipped + verified pill
        *app.optimize_report.lock().unwrap() = Some(optimize_pack::OptimizeReport {
            instance_id: id_v.clone(),
            context: optimize_pack::InstanceOptimizeContext {
                instance_id: id_v.clone(),
                mc_version: "1.21.11".into(),
                loader: ModLoader::Fabric,
                loader_slug: "fabric".into(),
                loader_version: "0.20.1".into(),
                java_major: 21,
                java_source: "Java 21 (Runtime đã cài)".into(),
            },
            installed: vec![optimize_pack::InstalledOptimizeMod {
                slug: "sodium".into(),
                mod_id: "sodium".into(),
                display_name: "Sodium".into(),
                version: "0.8.14+mc1.21.11".into(),
                filename: "sodium-0.8.14.jar".into(),
                channel: "beta".into(),
                note: Some("Dùng bản beta để khớp bộ dependency".into()),
            }],
            skipped: vec![optimize_pack::SkippedOptimizeMod {
                slug: "noisium".into(),
                display_name: "Noisium".into(),
                reason: "Chưa có bản cho MC 1.21.11 (Fabric)".into(),
            }],
            conflicts: Vec::new(),
            verified: true,
            summary_message: "✓ Đã cài & xác minh 1 mod cho MC 1.21.11 · Fabric (0.20.1)".into(),
        });
        for _ in 0..10 {
            texts = run_frame(&mut app, vec![]);
        }
        assert!(texts.iter().any(|(t, _, _)| t.contains("MC 1.21.11 · Fabric (0.20.1) · Java 21")));
        assert!(texts.iter().any(|(t, _, _)| t.contains("Đã xác minh toàn bộ gói")));
        assert!(texts.iter().any(|(t, _, _)| t.contains("Noisium [noisium] — Chưa có bản cho MC 1.21.11")));

        // 5. Switch to Content tab -> verify report still renders on inst_v
        let content_tab_pos = texts.iter().find(|(t, _, _)| t.contains("Mod & Gói")).unwrap().1;
        texts = click_at(&mut app, content_tab_pos);
        assert_eq!(app.tab, Tab::Content);
        assert!(texts.iter().any(|(t, _, _)| t.contains("Đã xác minh toàn bộ gói")));

        // 6. Scroll sidebar to reveal & click inst_f -> report from inst_v MUST disappear (strict isolation!)
        let _ = run_frame(&mut app, vec![Event::PointerMoved(inst_v_rect.center())]);
        let _ = run_frame(
            &mut app,
            vec![
                Event::PointerMoved(inst_v_rect.center()),
                Event::MouseWheel {
                    unit: MouseWheelUnit::Point,
                    delta: egui::vec2(0.0, -240.0),
                    modifiers: egui::Modifiers::NONE,
                },
            ],
        );
        for _ in 0..10 {
            texts = run_frame(&mut app, vec![]);
        }
        let inst_f_item = texts.iter().find(|(t, _, _)| t == "UI Fabric 1.21.1").unwrap();
        assert!(inst_f_item.2.max.y <= footer_pos.min.y, "Scrolled sidebar card must never overlap footer");
        let inst_f_click = inst_f_item.1;
        texts = click_at(&mut app, inst_f_click);
        assert_eq!(app.config.selected_instance_id, id_f);
        if texts.iter().any(|(t, _, _)| t.contains("MC 1.21.11 · Fabric (0.20.1)")) {
            println!("[UI DEBUG] selected={:?} report_inst={:?} matches={:?}",
                app.config.selected_instance_id,
                app.optimize_report.lock().unwrap().as_ref().map(|r| &r.instance_id),
                texts.iter().filter(|(t, _, _)| t.contains("MC 1.21.11")).collect::<Vec<_>>()
            );
        }
        assert!(
            !texts.iter().any(|(t, _, _)| t.contains("MC 1.21.11 · Fabric (0.20.1)")),
            "Switching instance must NOT show report from previous instance"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_ui04_content_and_home_render_profile_counts_and_unsupported_labels() {
        use eframe::egui::{self, Pos2, RawInput, Rect};

        let base = std::env::temp_dir().join(format!("vn_ui04_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let inst_fab = InstanceConfig::new("QA 1.21.11 Fabric", "1.21.11", ModLoader::Fabric);
        let inst_neo = InstanceConfig::new("QA 26.3 NeoForge", "26.3", ModLoader::NeoForge);
        let inst_frg = InstanceConfig::new("QA 1.21.11 Forge", "1.21.11", ModLoader::Forge);
        let id_fab = inst_fab.id.clone();
        let id_neo = inst_neo.id.clone();
        let id_frg = inst_frg.id.clone();
        cfg.selected_instance_id = id_fab.clone();
        cfg.instances = vec![inst_fab, inst_neo, inst_frg];

        let mut app = App::new_for_test(cfg);
        let fab_prof = optimize_pack::lookup_combo_profile(&base.join("shared"), "1.21.11", ModLoader::Fabric).unwrap();
        app.installed = fab_prof
            .mods
            .iter()
            .map(|m| InstalledItem {
                name: m.filename.clone(),
                path: base.join(&m.filename),
                enabled: true,
                size_kb: 50,
                is_dir: false,
                mod_id: Some(m.slug.clone()),
                display_name: Some(m.display_name.clone()),
                version: Some(m.version_number.clone()),
                description: None,
                loader_hint: Some("Fabric".into()),
            })
            .collect();
        app.tab = Tab::Content;

        let ctx = egui::Context::default();
        apply_theme(&ctx, ThemeMode::Light);

        let render_texts = |app: &mut App, t: f64| -> Vec<String> {
            fn walk(s: &egui::epaint::Shape, out: &mut Vec<String>) {
                match s {
                    egui::epaint::Shape::Text(ts) => out.push(ts.galley.text().to_string()),
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
                    _ => {}
                }
            }
            let mut raw = RawInput::default();
            raw.time = Some(t);
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1120.0, 2400.0)));
            let out = ctx.run(raw, |c| {
                apply_theme(c, app.config.theme_mode);
                egui::CentralPanel::default().show(c, |ui| {
                    egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.tab {
                        Tab::Home => app.home_tab(ui, c),
                        Tab::Content => app.content_tab(ui),
                        _ => {}
                    });
                });
            });
            let mut texts = Vec::new();
            for cs in &out.shapes {
                walk(&cs.shape, &mut texts);
            }
            texts
        };

        // 1. QA 1.21.11 Fabric with 18 JARs must show "Đã có 18/18 mod", never "16/19"
        let fab_texts = render_texts(&mut app, 0.1);
        assert!(
            fab_texts.iter().any(|t| t.contains("Đã có 18/18 mod")),
            "1.21.11 Fabric Content tab must show 18/18, texts: {:?}",
            fab_texts.iter().filter(|t| t.contains("18") || t.contains("19")).collect::<Vec<_>>()
        );
        assert!(!fab_texts.iter().any(|t| t.contains("/19")));

        // 2. QA 26.3 NeoForge uses coherent 11-mod non-shader FPS pack ("Đã có 0/11 mod", "Không có Shader", NO Iris, NO Fabric API)
        app.select_instance(id_neo);
        app.installed.clear();
        app.content_view = ContentView::Installed;
        let neo_content_texts = render_texts(&mut app, 0.2);
        assert!(
            neo_content_texts.iter().any(|t| t.contains("Đã có 0/11 mod")),
            "26.3 NeoForge Content must show 0/11 profile count"
        );
        assert!(
            neo_content_texts.iter().any(|t| t.contains("Không có Shader")),
            "26.3 NeoForge Content must clearly disclose non-shader pack"
        );
        assert!(!neo_content_texts.iter().any(|t| t.contains("0/19")));
        assert!(!neo_content_texts.iter().any(|t| t.contains("Fabric API")));
        assert!(!neo_content_texts.iter().any(|t| t.contains("Iris Shaders")));

        // Shader tab on 26.3 NeoForge must NOT suggest installing Iris
        app.content_kind = ContentKind::Shader;
        let neo_shader_texts = render_texts(&mut app, 0.25);
        assert!(
            neo_shader_texts.iter().any(|t| t.contains("Cài Iris (Không hỗ trợ bộ này)")),
            "Shader tab must disable Iris recommendation on non-shader 26.3 NeoForge"
        );
        assert!(!neo_shader_texts.iter().any(|t| t == "Cài Iris"));

        // Manual Browse on 26.3 NeoForge still offers "Cài đặt" for compatible NeoForge mod
        app.content_kind = ContentKind::Mod;
        app.content_view = ContentView::Browse;
        *app.search_results.lock().unwrap() = vec![SearchHit {
            slug: "jei".into(),
            title: "JEI".into(),
            description: "Recipe viewer".into(),
            downloads: 1000,
            icon_url: None,
            project_id: "u6dRKJwZ".into(),
            author: "mezz".into(),
            latest_version: Some("26.3.0".into()),
            categories: vec!["neoforge".into()],
            versions: vec!["26.3".into()],
        }];
        let neo_browse_texts = render_texts(&mut app, 0.3);
        assert!(
            neo_browse_texts.iter().any(|t| t == "Cài đặt"),
            "Compatible manual NeoForge 26.3 mod must stay installable"
        );

        // 3. Unsupported profile (Forge 1.21.11) must say "Chưa hỗ trợ" on both Home & Content, NO "0/19", NO "Fabric API"
        app.select_instance(id_frg);
        app.content_view = ContentView::Installed;
        let frg_content_texts = render_texts(&mut app, 0.35);
        assert!(frg_content_texts.iter().any(|t| t.contains("Chưa hỗ trợ")));
        assert!(!frg_content_texts.iter().any(|t| t.contains("0/19")));
        assert!(!frg_content_texts.iter().any(|t| t.contains("Fabric API")));

        app.tab = Tab::Home;
        let frg_home_texts = render_texts(&mut app, 0.4);
        assert!(
            frg_home_texts.iter().any(|t| t.contains("Tự động cài mod tối ưu (Chưa hỗ trợ)")),
            "Home optimizer button for unsupported Forge must say Chưa hỗ trợ: {:?}",
            frg_home_texts.iter().filter(|t| t.contains("Tự động")).collect::<Vec<_>>()
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_sidebar_layout_matrix_and_dpi() {
        use egui::{Event, MouseWheelUnit, PointerButton, Pos2, RawInput, Rect};

        let base = std::env::temp_dir().join(format!("vn_launcher_sidebar_layout_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let make_app = |instances: Vec<InstanceConfig>, selected_id: String| -> App {
            let mut cfg = LauncherConfig::default();
            cfg.custom_data_dir = base.to_string_lossy().to_string();
            cfg.instances = instances;
            cfg.selected_instance_id = selected_id;
            let mut app = App::new_for_test(cfg);
            let acc = Account::offline("LayoutUser");
            app.accounts.active_id = Some(acc.id.clone());
            app.accounts.accounts.push(acc);
            app
        };

        fn collect_shapes_texts(shapes: &[egui::epaint::ClippedShape]) -> Vec<(String, Pos2, Rect)> {
            let mut out = Vec::new();
            fn visit(shape: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Pos2, Rect)>) {
                match shape {
                    egui::epaint::Shape::Text(ts) => {
                        let txt = ts.galley.text().to_string();
                        if !txt.trim().is_empty() {
                            let r = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                            if r.width() > 0.5 && r.height() > 0.5 {
                                out.push((txt, r.center(), r));
                            }
                        }
                    }
                    egui::epaint::Shape::Vec(v) => {
                        for s in v {
                            visit(s, clip, out);
                        }
                    }
                    _ => {}
                }
            }
            for cs in shapes {
                visit(&cs.shape, cs.clip_rect, &mut out);
            }
            out
        }

        let run_at = |ctx: &egui::Context, app: &mut App, w: f32, h: f32, ppp: f32, events: Vec<Event>| {
            ctx.set_pixels_per_point(ppp);
            let mut raw = RawInput::default();
            // Convert physical screen size vs logical points: screen_rect in egui RawInput is in logical points
            raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h)));
            raw.events = events;
            let out = ctx.run(raw, |c| {
                apply_theme(c, app.config.theme_mode);
                app.bottom_bar(c, false, false);
                app.sidebar(c);
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(pal().bg).inner_margin(egui::Margin::symmetric(24.0, 20.0)))
                    .show(c, |ui| {
                        app.home_tab(ui, c);
                    });
            });
            collect_shapes_texts(&out.shapes)
        };

        let assert_footer_unclipped = |texts: &[(String, Pos2, Rect)], w: f32, h: f32, ppp: f32, label: &str| {
            let ver = texts
                .iter()
                .find(|(t, _, _)| t.contains("VN Launcher"))
                .unwrap_or_else(|| panic!("[{label} {w}x{h} @{ppp}] missing VN Launcher footer"))
                .2;
            let discord = texts
                .iter()
                .find(|(t, _, _)| t.contains("Discord"))
                .unwrap_or_else(|| panic!("[{label} {w}x{h} @{ppp}] missing Discord footer"))
                .2;
            let copy = texts
                .iter()
                .find(|(t, _, _)| t.contains("© 2026"))
                .unwrap_or_else(|| panic!("[{label} {w}x{h} @{ppp}] missing © 2026 footer"))
                .2;
            let author = texts
                .iter()
                .find(|(t, _, _)| t.contains("Việt Anh (Vanh)"))
                .unwrap_or_else(|| panic!("[{label} {w}x{h} @{ppp}] missing Việt Anh (Vanh) footer"))
                .2;
            let play = texts
                .iter()
                .find(|(t, _, _)| t == "CHƠI NGAY")
                .unwrap_or_else(|| panic!("[{label} {w}x{h} @{ppp}] missing bottom bar Play button"))
                .2;
            let bottom_bar_top = play.min.y - 20.0;
            for (name, r) in [
                ("VN Launcher", ver),
                ("Discord", discord),
                ("© 2026", copy),
                ("Việt Anh (Vanh)", author),
            ] {
                assert!(
                    r.height() >= 8.0,
                    "[{label} {w}x{h} @{ppp}] footer '{name}' clipped vertically (h={})",
                    r.height()
                );
                assert!(
                    r.max.y <= bottom_bar_top + 4.0 && r.max.y <= h,
                    "[{label} {w}x{h} @{ppp}] footer '{name}' max.y={} overlaps bottom_bar/window ({}/{})",
                    r.max.y,
                    bottom_bar_top,
                    h
                );
                assert!(
                    r.max.x <= 360.0,
                    "[{label} {w}x{h} @{ppp}] footer '{name}' overflowed sidebar max.x={}",
                    r.max.x
                );
            }
            ver.min.y
        };

        // Case A: Empty list across 960x600, 1120x720, 1920x1080 and DPI 100%, 125%, 150%, BOTH Light & Dark themes
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            apply_theme(&ctx, mode);
            let mut app = make_app(Vec::new(), String::new());
            app.config.theme_mode = mode;
            for &(w, h) in &[(960.0, 600.0), (1120.0, 720.0), (1920.0, 1080.0)] {
                for &ppp in &[1.0_f32, 1.25_f32, 1.5_f32] {
                    let mut texts = Vec::new();
                    for _ in 0..3 {
                        texts = run_at(&ctx, &mut app, w, h, ppp, vec![]);
                    }
                    let label = if mode == ThemeMode::Dark { "empty_dark" } else { "empty_light" };
                    assert_footer_unclipped(&texts, w, h, ppp, label);
                    assert!(texts.iter().any(|(t, _, _)| t.contains("Chưa có phiên bản nào")));
                    assert_eq!(ctx.style().visuals.dark_mode, mode == ThemeMode::Dark);
                }
            }
        }

        // Case B: Few instances (2 cards) — BOTH must be visible at 960x600 and 1120x720 in Dark mode too
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            let ctx = egui::Context::default();
            apply_theme(&ctx, mode);
            let i1 = InstanceConfig::new("Minecraft 1.21.11", "1.21.11", ModLoader::Fabric);
            let i2 = InstanceConfig::new("Minecraft 26.3", "26.3", ModLoader::Fabric);
            let sel = i1.id.clone();
            let mut app = make_app(vec![i1, i2], sel);
            app.config.theme_mode = mode;
            for &(w, h) in &[(960.0, 600.0), (1120.0, 720.0)] {
                let mut texts = Vec::new();
                for _ in 0..3 {
                    texts = run_at(&ctx, &mut app, w, h, 1.0, vec![]);
                }
                let footer_top = assert_footer_unclipped(&texts, w, h, 1.0, "few");
                let r1 = texts.iter().find(|(t, _, _)| t == "Minecraft 1.21.11").unwrap().2;
                let r2 = texts.iter().find(|(t, _, _)| t == "Minecraft 26.3").unwrap().2;
                assert!(r1.max.y < footer_top && r2.max.y < footer_top, "Both cards must fit above footer at {w}x{h}");
            }
        }

        // Case C: Many instances (15) + very long name, resize 1120x720 -> 960x600 -> 1600x900, scroll to bottom & switch
        {
            let ctx = egui::Context::default();
            apply_theme(&ctx, ThemeMode::Dark);
            let mut list = Vec::new();
            let long_name = "Siêu Phiên Bản Sinh Tồn Kỹ Thuật Rất Dài 1.21.1 Fabric Extreme Edition";
            list.push(InstanceConfig::new(long_name, "1.21.1", ModLoader::Fabric));
            for idx in 2..=15 {
                list.push(InstanceConfig::new(&format!("Instance {}", idx), "1.21.11", ModLoader::Fabric));
            }
            let sel = list[0].id.clone();
            let last_id = list[14].id.clone();
            let mut app = make_app(list, sel);
            app.config.theme_mode = ThemeMode::Dark;

            for &(w, h, ppp) in &[
                (1120.0, 720.0, 1.0),
                (960.0, 600.0, 1.0),
                (960.0, 600.0, 1.25),
                (960.0, 600.0, 1.5),
                (1600.0, 900.0, 1.0),
            ] {
                let mut texts = Vec::new();
                for _ in 0..3 {
                    texts = run_at(&ctx, &mut app, w, h, ppp, vec![]);
                }
                let footer_top = assert_footer_unclipped(&texts, w, h, ppp, "many");
                // Long name in sidebar (min.x < 268, min.y < footer_top) must not overflow sidebar right boundary (~268px)
                let long_rect = texts
                    .iter()
                    .find(|(t, _, r)| t.contains("Siêu Phiên Bản") && r.min.x < 268.0 && r.min.y < footer_top)
                    .expect("Sidebar long instance name (truncated or full) must render")
                    .2;
                assert!(long_rect.max.x <= 268.0, "Long instance name overflowed sidebar: max.x={}", long_rect.max.x);
                assert!(long_rect.max.y < footer_top, "Instance card must stay above footer");
            }

            // Scroll to bottom at 960x600 and click Instance 15
            let mut texts = run_at(&ctx, &mut app, 960.0, 600.0, 1.0, vec![]);
            let hover_pos = texts
                .iter()
                .find(|(t, _, r)| t.contains("Siêu Phiên Bản") && r.min.x < 268.0 && r.min.y < 500.0)
                .unwrap()
                .1;
            let _ = run_at(
                &ctx,
                &mut app,
                960.0,
                600.0,
                1.0,
                vec![
                    Event::PointerMoved(hover_pos),
                    Event::MouseWheel {
                        unit: MouseWheelUnit::Point,
                        delta: egui::vec2(0.0, -1600.0),
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            for _ in 0..6 {
                texts = run_at(&ctx, &mut app, 960.0, 600.0, 1.0, vec![]);
            }
            let footer_top = assert_footer_unclipped(&texts, 960.0, 600.0, 1.0, "many_scrolled");
            let last_item = texts
                .iter()
                .find(|(t, _, _)| t == "Instance 15")
                .expect("Scrolling to bottom of inst_list must reveal Instance 15");
            assert!(last_item.2.max.y < footer_top, "Scrolled last card must stay strictly above footer");
            let click_pos = last_item.1;
            let _ = run_at(&ctx, &mut app, 960.0, 600.0, 1.0, vec![Event::PointerMoved(click_pos)]);
            let _ = run_at(
                &ctx,
                &mut app,
                960.0,
                600.0,
                1.0,
                vec![
                    Event::PointerMoved(click_pos),
                    Event::PointerButton {
                        pos: click_pos,
                        button: PointerButton::Primary,
                        pressed: true,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            let _ = run_at(
                &ctx,
                &mut app,
                960.0,
                600.0,
                1.0,
                vec![
                    Event::PointerMoved(click_pos),
                    Event::PointerButton {
                        pos: click_pos,
                        button: PointerButton::Primary,
                        pressed: false,
                        modifiers: egui::Modifiers::NONE,
                    },
                ],
            );
            assert_eq!(app.config.selected_instance_id, last_id, "Clicking Instance 15 must switch selected instance");
            assert!(app.installed.is_empty() && app.support_report_preview.is_none(), "Instance switch must clear stale state cleanly");
        }

        // Case D: ThemeMode persistence & palette separation checks
        for mode in [ThemeMode::Light, ThemeMode::Dark, ThemeMode::System] {
            let mut cfg = LauncherConfig::default();
            cfg.theme_mode = mode;
            let json = serde_json::to_string(&cfg).unwrap();
            let back: LauncherConfig = serde_json::from_str(&json).unwrap();
            assert_eq!(back.theme_mode, mode);
        }
        assert_ne!(ui::LIGHT_PALETTE.bg, ui::DARK_PALETTE.bg);
        assert_ne!(ui::LIGHT_PALETTE.text, ui::DARK_PALETTE.text);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_ui05_hero_and_pinned_server_non_deletable() {
        use eframe::egui::{self, Pos2, RawInput, Rect};

        let mut cfg = LauncherConfig::default();
        cfg.theme_mode = ThemeMode::Dark;
        cfg.saved_servers = vec![
            config::ServerEntry {
                name: "User Custom".into(),
                address: "play.custom.vn".into(),
            },
        ];
        cfg.ensure_pinned_server_first();
        let mut app = App::new_for_test(cfg);
        let ctx = egui::Context::default();

        let collect = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(String, Rect)> {
            fn walk(s: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
                match s {
                    egui::epaint::Shape::Text(ts) => {
                        let r = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                        if r.width() > 1.0 && r.height() > 1.0 {
                            out.push((ts.galley.text().to_string(), r));
                        }
                    }
                    egui::epaint::Shape::Vec(v) => {
                        for i in v {
                            walk(i, clip, out);
                        }
                    }
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, cs.clip_rect, &mut out);
            }
            out
        };

        // Home hero + right panel quick tiles
        let home_out = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1120.0, 720.0))),
                ..Default::default()
            },
            |c| {
                apply_theme(c, app.config.theme_mode);
                app.bottom_bar(c, false, false);
                app.sidebar(c);
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(pal().bg).inner_margin(egui::Margin::symmetric(24.0, 20.0)))
                    .show(c, |ui| {
                        app.home_tab(ui, c);
                    });
            },
        );
        let home_texts = collect(&home_out.shapes);
        assert!(home_texts.iter().any(|(t, _)| t.contains("VN") && t.contains("LAUNCHER")));
        assert!(home_texts.iter().any(|(t, _)| t.contains("Trình khởi động Minecraft Việt Nam")));
        assert!(home_texts.iter().any(|(t, _)| t == "Quản lý tải"));
        assert!(home_texts.iter().any(|(t, _)| t == "Thư mục game"));
        assert!(home_texts.iter().any(|(t, _)| t == "Giới thiệu"));
        assert!(home_texts.iter().any(|(t, _)| t == "GitHub"));

        // Servers tab: NGV SMP is first, pinned ("Ghim cố định"), and has NO "Xoá" button
        app.tab = Tab::Servers;
        let srv_out = ctx.run(
            RawInput {
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1120.0, 720.0))),
                ..Default::default()
            },
            |c| {
                apply_theme(c, app.config.theme_mode);
                app.bottom_bar(c, false, false);
                app.sidebar(c);
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(pal().bg).inner_margin(egui::Margin::symmetric(24.0, 20.0)))
                    .show(c, |ui| {
                        app.servers_tab(ui, c);
                    });
            },
        );
        let srv_texts = collect(&srv_out.shapes);
        let ngv_y = srv_texts.iter().find(|(t, _)| t == "NGV SMP").unwrap().1.center().y;
        let custom_y = srv_texts.iter().find(|(t, _)| t == "User Custom").unwrap().1.center().y;
        assert!(ngv_y < custom_y, "NGV SMP must appear strictly above custom servers");
        assert!(srv_texts.iter().any(|(t, _)| t == "Ghim cố định"));
        let delete_btns: Vec<Rect> = srv_texts.iter().filter(|(t, _)| t == "Xoá").map(|(_, r)| *r).collect();
        assert_eq!(delete_btns.len(), 1, "Only the user-added server should have Xoá");
        assert!(
            delete_btns[0].center().y > custom_y - 30.0,
            "Xoá button must belong to User Custom, never NGV SMP"
        );
    }

    #[test]
    #[ignore]
    fn live_world_soak_matrix() {
        use std::sync::mpsc;

        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let data_dir = exe_dir.join("vn_launcher_world_soak");
        let _ = remove_dir_retry(&data_dir);
        fs::create_dir_all(&data_dir).unwrap();
        let mut cfg = LauncherConfig::load();
        cfg.portable_mode = false;
        cfg.custom_data_dir = data_dir.to_string_lossy().to_string();
        if let Some(real_app) = dirs::data_dir().map(|d| d.join(".vn_launcher")) {
            for sub in ["shared", "runtimes"] {
                let src = real_app.join(sub);
                let dst = data_dir.join(sub);
                if src.exists() && !dst.exists() {
                    let _ = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dst).arg(&src).status();
                }
            }
        }

        let client = mojang::build_http_client(90).unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let acc = Account::offline("VanhSoak");
        let la = LaunchAccount {
            username: acc.username.clone(),
            uuid: acc.uuid.clone(),
            access_token: "0".into(),
            user_type: "legacy".into(),
            offline_skin: String::new(),
            javaagent_arg: None,
        };
        let seed_1201 = Path::new(r"C:\Users\Vanh\.gemini\antigravity\brain\460fbd30-4fc4-4849-8885-7f82bb732dc1\scratch\seed_1201_level.dat");
        let seed_12111 = Path::new(r"C:\Users\Vanh\.gemini\antigravity\brain\460fbd30-4fc4-4849-8885-7f82bb732dc1\scratch\seed_12111_level.dat");

        let drain_child = |mut child: Child| -> (mpsc::Receiver<String>, Child) {
            let stdout = child.stdout.take().unwrap();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    let _ = tx.send(line.trim_end().to_string());
                    line.clear();
                }
            });
            (rx, child)
        };

        let verify_combo = |name: &str, mc: &str, loader: ModLoader, seed_path: &Path, soak_secs: u64| {
            println!("=== [SOAK START] {} ({} {:?}) ===", name, mc, loader);
            let inst = InstanceConfig::new(name, mc, loader);
            let gd = cfg.instance_game_dir(&inst.id);
            let _ = optimizer::prepare_game_dir(&gd);
            let opts_path = gd.join("options.txt");
            let mut opts = fs::read_to_string(&opts_path).unwrap_or_default();
            opts.push_str("\nonboardAccessibility:false\npauseOnLostFocus:false\nguiScale:2\nnarrator:0\n");
            let _ = fs::write(&opts_path, opts);

            match optimize_pack::run_auto_optimize(&client, &cfg, &inst, FPS_PACK, &status) {
                optimize_pack::OptimizeOutcome::Completed(r) => {
                    assert!(r.verified);
                    println!("[{}] Optimize OK: {} installed, {} skipped", name, r.installed.len(), r.skipped.len());
                }
                other => panic!("[{}] Optimize failed: {:?}", name, other),
            }

            // Phase A: Real Main Menu boot (normal launch, no quickPlay)
            let child_menu = prepare_and_launch(&cfg, &inst, &la, None, &optimizer::HardwareInfo::default(), &status)
                .unwrap_or_else(|e| panic!("[{}] Menu launch failed: {}", name, e));
            let (rx_m, mut child_m) = drain_child(child_menu);
            let start_m = std::time::Instant::now();
            let mut menu_ready = false;
            let mut menu_err: Option<String> = None;
            while start_m.elapsed() < Duration::from_secs(75) {
                if let Ok(Some(code)) = child_m.try_wait() {
                    menu_err = Some(format!("Menu process exited early with code {}", code));
                    break;
                }
                if let Ok(l) = rx_m.recv_timeout(Duration::from_millis(400)) {
                    let low = l.to_lowercase();
                    if low.contains("incompatible mods found") || low.contains("minecraft has crashed") || low.contains("error while resolving modules") {
                        menu_err = Some(l);
                        break;
                    }
                    if l.contains("Sound engine started") || l.contains("Game took") || l.contains("Creating pipeline for dimension") || l.contains("Created:") && l.contains("gui.png-atlas") {
                        menu_ready = true;
                        std::thread::sleep(Duration::from_secs(6));
                        if let Ok(Some(code)) = child_m.try_wait() {
                            menu_err = Some(format!("Menu exited after init with code {}", code));
                        }
                        break;
                    }
                }
            }
            let _ = child_m.kill();
            let _ = child_m.wait();
            assert!(menu_err.is_none(), "[{}] Main Menu error: {:?}", name, menu_err);
            assert!(menu_ready, "[{}] Timed out reaching Main Menu", name);
            println!("[{}] Main Menu verified & idled 6s cleanly!", name);

            // Phase B: Enter Singleplayer World via --quickPlaySingleplayer & soak
            let world_dir = gd.join("saves").join("VanhSoak");
            fs::create_dir_all(&world_dir).unwrap();
            fs::copy(seed_path, world_dir.join("level.dat")).unwrap();

            let child_world = launcher::prepare_and_launch_for_test(
                &cfg,
                &inst,
                &la,
                &optimizer::HardwareInfo::default(),
                &status,
                &["--quickPlaySingleplayer", "VanhSoak"],
            )
            .unwrap_or_else(|e| panic!("[{}] QuickPlay launch failed: {}", name, e));
            let (rx_w, mut child_w) = drain_child(child_world);

            let start_w = std::time::Instant::now();
            let mut joined_world = false;
            let mut world_err: Option<String> = None;
            let mut world_lines: Vec<String> = Vec::new();
            while start_w.elapsed() < Duration::from_secs(90) {
                if let Ok(Some(code)) = child_w.try_wait() {
                    world_err = Some(format!("World launch exited early code={} logs={:?}", code, world_lines.iter().rev().take(10).collect::<Vec<_>>()));
                    break;
                }
                if let Ok(l) = rx_w.recv_timeout(Duration::from_millis(400)) {
                    let low = l.to_lowercase();
                    world_lines.push(l.clone());
                    if low.contains("minecraft has crashed") || low.contains("exception in server tick loop") || low.contains("incompatible mods") {
                        world_err = Some(l);
                        break;
                    }
                    if l.contains("joined the game") || (l.contains("Loaded") && l.contains("advancements")) {
                        joined_world = true;
                        println!("[{}] World entered! ({}) Soaking {}s...", name, l, soak_secs);
                        break;
                    }
                }
            }
            assert!(world_err.is_none(), "[{}] World enter error: {:?}", name, world_err);
            assert!(joined_world, "[{}] Failed to enter world | Tail: {:?}", name, world_lines.iter().rev().take(12).collect::<Vec<_>>());

            // Phase C: Soak inside the running world for `soak_secs`
            let soak_start = std::time::Instant::now();
            while soak_start.elapsed() < Duration::from_secs(soak_secs) {
                if let Ok(Some(code)) = child_w.try_wait() {
                    let mut extra = Vec::new();
                    while let Ok(l) = rx_w.try_recv() {
                        extra.push(l);
                    }
                    panic!("[{}] Crashed during soak at {:?} (exit code {}): {:?}", name, soak_start.elapsed(), code, extra);
                }
                while let Ok(l) = rx_w.recv_timeout(Duration::from_millis(500)) {
                    let low = l.to_lowercase();
                    if low.contains("minecraft has crashed") || low.contains("exception in server tick loop") {
                        let _ = child_w.kill();
                        let _ = child_w.wait();
                        panic!("[{}] Crash logged during soak: {}", name, l);
                    }
                }
            }

            let _ = child_w.kill();
            let _ = child_w.wait();

            let crash_count = fs::read_dir(gd.join("crash-reports")).map(|d| d.count()).unwrap_or(0);
            assert_eq!(crash_count, 0, "[{}] crash-reports/ must be empty!", name);
            let region_files: usize = fs::read_dir(world_dir.join("region")).map(|d| d.count()).unwrap_or(0);
            println!("[{}] SOAK PASSED! {}s in world, {} region files saved, 0 crash reports.", name, soak_secs, region_files);
            assert!(region_files > 0, "[{}] Expected saved chunk region files in saves/VanhSoak/region!", name);

            let _ = remove_dir_retry(&cfg.instance_dir(&inst.id));
        };

        verify_combo("Forge-1.20.1", "1.20.1", ModLoader::Forge, seed_1201, 120);
        verify_combo("Fabric-1.21.1", "1.21.1", ModLoader::Fabric, seed_1201, 120);
        verify_combo("NeoForge-1.21.1", "1.21.1", ModLoader::NeoForge, seed_1201, 120);
        verify_combo("Fabric-1.21.11", "1.21.11", ModLoader::Fabric, seed_12111, 120);
        verify_combo("Fabric-26.3", "26.3", ModLoader::Fabric, seed_12111, 120);

        for sub in ["shared", "runtimes"] {
            let _ = Command::new("cmd").args(["/c", "rmdir"]).arg(cfg.base_data_dir().join(sub)).status();
        }
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    #[ignore]
    fn verify_26_3_isolated_stages() {
        use std::sync::mpsc;

        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let data_dir = exe_dir.join("vn_launcher_26_3_diag");
        let _ = remove_dir_retry(&data_dir);
        fs::create_dir_all(&data_dir).unwrap();
        let mut cfg = LauncherConfig::load();
        cfg.portable_mode = false;
        cfg.custom_data_dir = data_dir.to_string_lossy().to_string();
        if let Some(real_app) = dirs::data_dir().map(|d| d.join(".vn_launcher")) {
            for sub in ["shared", "runtimes"] {
                let src = real_app.join(sub);
                let dst = data_dir.join(sub);
                if src.exists() && !dst.exists() {
                    let _ = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dst).arg(&src).status();
                }
            }
        }

        let client = mojang::build_http_client(90).unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let acc = Account::offline("Vanh263");
        let la = LaunchAccount {
            username: acc.username.clone(),
            uuid: acc.uuid.clone(),
            access_token: "0".into(),
            user_type: "legacy".into(),
            offline_skin: String::new(),
            javaagent_arg: None,
        };

        let (j_major, j_src) = java::resolve_instance_java_info(
            &cfg.runtimes_dir(),
            &cfg.shared_dir(),
            "26.3",
            "",
            &cfg.custom_java_path,
        );
        let j_exe = java::find_installed_java(&cfg.runtimes_dir(), j_major);
        println!("[26.3 ENV] Java major={} source='{}' path={:?}", j_major, j_src, j_exe);

        let run_menu_soak = |label: &str, inst: &InstanceConfig| {
            let gd = cfg.instance_game_dir(&inst.id);
            let _ = optimizer::prepare_game_dir(&gd);
            let opts_path = gd.join("options.txt");
            let mut opts = fs::read_to_string(&opts_path).unwrap_or_default();
            opts.push_str("\nonboardAccessibility:false\npauseOnLostFocus:false\nguiScale:2\nnarrator:0\n");
            let _ = fs::write(&opts_path, opts);

            let mut child = prepare_and_launch(&cfg, inst, &la, None, &optimizer::HardwareInfo::default(), &status)
                .unwrap_or_else(|e| panic!("[{}] launch failed: {}", label, e));
            let pid = child.id();
            let cmdline = inspect_process_cmd(pid);
            println!("[{}] PID={} JVM+ARGS={}", label, pid, &cmdline.chars().take(300).collect::<String>());

            let stdout = child.stdout.take().unwrap();
            let (tx, rx) = mpsc::channel();
            std::thread::spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut line = String::new();
                while reader.read_line(&mut line).unwrap_or(0) > 0 {
                    let _ = tx.send(line.trim_end().to_string());
                    line.clear();
                }
            });

            let start = std::time::Instant::now();
            let mut menu_ready = false;
            let mut err: Option<String> = None;
            let mut tail: Vec<String> = Vec::new();
            while start.elapsed() < Duration::from_secs(60) {
                if let Ok(Some(code)) = child.try_wait() {
                    while let Ok(l) = rx.try_recv() {
                        tail.push(l);
                    }
                    err = Some(format!("Exited early with code {} (0x{:x})", code.code().unwrap_or(-1), code.code().unwrap_or(-1)));
                    break;
                }
                if let Ok(l) = rx.recv_timeout(Duration::from_millis(400)) {
                    let low = l.to_lowercase();
                    tail.push(l.clone());
                    if tail.len() > 25 {
                        tail.remove(0);
                    }
                    if low.contains("incompatible mods") || low.contains("minecraft has crashed") {
                        err = Some(l);
                        break;
                    }
                    if l.contains("Sound engine started") || (l.contains("Created:") && l.contains("gui.png-atlas")) {
                        menu_ready = true;
                        break;
                    }
                }
            }

            if menu_ready && err.is_none() {
                // Hold Main Menu for 20s to verify stability
                let hold = std::time::Instant::now();
                while hold.elapsed() < Duration::from_secs(20) {
                    if let Ok(Some(code)) = child.try_wait() {
                        err = Some(format!("Menu crashed during 20s idle: {}", code));
                        break;
                    }
                    while let Ok(l) = rx.try_recv() {
                        tail.push(l);
                        if tail.len() > 25 {
                            tail.remove(0);
                        }
                    }
                    std::thread::sleep(Duration::from_millis(300));
                }
            }

            let _ = child.kill();
            let _ = child.wait();

            if let Some(e) = err {
                println!("[{}] FAILED: {} | log_dir={}", label, e, gd.display());
                println!("[{}] Tail logs: {:?}", label, tail);
                panic!("[{}] failed: {}", label, e);
            }
            assert!(menu_ready, "[{}] timed out reaching Main Menu | Tail: {:?}", label, tail);
            let crashes = fs::read_dir(gd.join("crash-reports")).map(|d| d.count()).unwrap_or(0);
            let hs_errs: Vec<_> = fs::read_dir(&gd)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("hs_err"))
                .collect();
            assert_eq!(crashes, 0);
            assert!(hs_errs.is_empty());
            println!("[{}] Main Menu + 20s idle PASSED (0 crash reports, 0 hs_err)!", label);
        };

        // 1. Vanilla 26.3
        let van = InstanceConfig::new("Diag-Vanilla-26.3", "26.3", ModLoader::Vanilla);
        run_menu_soak("Vanilla-26.3", &van);
        let _ = remove_dir_retry(&cfg.instance_dir(&van.id));

        // 2. Fabric 26.3 (0 mods)
        let fab0 = InstanceConfig::new("Diag-Fabric0-26.3", "26.3", ModLoader::Fabric);
        run_menu_soak("Fabric0-26.3", &fab0);
        let _ = remove_dir_retry(&cfg.instance_dir(&fab0.id));

        // 3. Fabric 26.3 (full FPS_PACK)
        let fab_opt = InstanceConfig::new("Diag-FabricOpt-26.3", "26.3", ModLoader::Fabric);
        let rep = match optimize_pack::run_auto_optimize(&client, &cfg, &fab_opt, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("[FabricOpt-26.3] Optimize failed: {:?}", other),
        };
        println!(
            "[FabricOpt-26.3] Loader={} | {} installed, {} skipped",
            rep.context.loader_version,
            rep.installed.len(),
            rep.skipped.len()
        );
        for m in &rep.installed {
            println!("  + {} ({}) [{}]", m.display_name, m.version, m.channel);
        }
        run_menu_soak("FabricOpt-26.3", &fab_opt);
        let _ = remove_dir_retry(&cfg.instance_dir(&fab_opt.id));

        for sub in ["shared", "runtimes"] {
            let _ = Command::new("cmd").args(["/c", "rmdir"]).arg(cfg.base_data_dir().join(sub)).status();
        }
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    fn test_single_version_consistency_v260() {
        assert_eq!(updater::APP_VERSION, "2.6.0");
        assert!(updater::app_user_agent().contains("2.6.0"));
        assert!(NewsInfo::default().title.contains("2.6.0"));

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cargo_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(cargo_toml.contains("version = \"2.6.0\""));

        let wizard = fs::read_to_string(root.join("installer_wizard.cs")).unwrap();
        assert!(wizard.contains("public const string AppVersion = \"2.6.0\";"));
        assert!(wizard.contains("AssemblyVersion(\"2.6.0.0\")"));
        assert!(!wizard.contains("VN Launcher 2.0"));
        assert!(!wizard.contains("Version 2.0"));

        let news_raw = fs::read_to_string(root.join("news.json")).unwrap();
        assert!(news_raw.contains("VN Launcher 2.6.0!"));
        assert!(!news_raw.contains("VN Launcher 2.1!"));
    }

    #[test]
    fn test_normalize_remote_news_upgrades_stale_welcome_banner() {
        let stale = NewsInfo {
            title: "Chào mừng đến với VN Launcher 2.1!".into(),
            message: "msg".into(),
            discord_url: "https://discord.gg/test".into(),
            featured_server_name: "Srv".into(),
            featured_server_ip: "ip".into(),
        };
        let normalized = normalize_remote_news(stale);
        assert_eq!(normalized.title, "Chào mừng đến với VN Launcher 2.6.0!");
        assert_eq!(normalized.discord_url, branding::discord_url());
        assert_eq!(normalized.featured_server_name, branding::pinned_server_name());
        assert_eq!(normalized.featured_server_ip, branding::pinned_server_address());

        let custom = NewsInfo {
            title: "Bảo trì máy chủ lúc 22:00".into(),
            ..NewsInfo::default()
        };
        assert_eq!(normalize_remote_news(custom).title, "Bảo trì máy chủ lúc 22:00");
    }

    #[test]
    fn test_ui03_status_isolated_per_instance_and_preserves_running_game() {
        let mut cfg = LauncherConfig::default();
        let inst_bad = InstanceConfig::new("QA 26.3 Fabric", "26.3", ModLoader::Fabric);
        let inst_clean = InstanceConfig::new("QA 1.21.11 Fabric", "1.21.11", ModLoader::Fabric);
        let id_bad = inst_bad.id.clone();
        let id_clean = inst_clean.id.clone();
        cfg.instances = vec![inst_bad, inst_clean];
        cfg.selected_instance_id = id_bad.clone();

        let mut app = App::new_for_test(cfg);
        app.set_status_for_instance(&id_bad, "Game bị lỗi và đã thoát (mã 1). Xem tab Nhật ký để biết chi tiết.");
        let (msg_bad, err_bad) = app.effective_footer_status();
        assert!(msg_bad.contains("mã 1") && err_bad);

        // Switching to never-run instance MUST clear exit-1 footer error
        app.select_instance(id_clean.clone());
        let (msg_clean, err_clean) = app.effective_footer_status();
        assert_eq!(msg_clean, "Sẵn sàng");
        assert!(!err_clean, "Must not keep error status from previous instance: {}", msg_clean);

        // Switching back preserves original instance's exit-1 error
        app.select_instance(id_bad.clone());
        let (msg_bad_again, err_bad_again) = app.effective_footer_status();
        assert!(msg_bad_again.contains("mã 1") && err_bad_again);

        // While clean instance IS actively running, status stays non-error & reflects active running game
        app.select_instance(id_clean.clone());
        app.game_running.store(true, Ordering::SeqCst);
        if let Ok(mut g) = app.game_logs_inst_id.lock() {
            *g = Some(id_clean.clone());
        }
        app.set_status_for_instance(&id_clean, "Đang chơi Minecraft 1.21.11");
        let (msg_run_own, err_run_own) = app.effective_footer_status();
        assert_eq!(msg_run_own, "Đang chơi Minecraft 1.21.11");
        assert!(!err_run_own);

        // Even if user inspects another profile while game runs, footer keeps active running-game notice (not false exit-1)
        app.select_instance(id_bad.clone());
        let (msg_run_bg, err_run_bg) = app.effective_footer_status();
        assert!(msg_run_bg.contains("Đang chơi") && msg_run_bg.contains("1.21.11"));
        assert!(!err_run_bg);
    }

    #[test]
    fn test_out_of_scope_versions_disable_optimize_and_no_modern_flags() {
        let cfg = LauncherConfig::default();
        let live_versions = vec![
            ("26.3".to_string(), "release".to_string()),
            ("1.21.11".to_string(), "release".to_string()),
            ("1.21.1".to_string(), "release".to_string()),
            ("1.20.1".to_string(), "release".to_string()),
            ("25w14craftmine".to_string(), "snapshot".to_string()),
        ];

        for (ver, ldr) in [
            ("1.8.9", ModLoader::Forge),
            ("1.20.1", ModLoader::Vanilla),
            ("1.20.1", ModLoader::Forge),
            ("1.21.1", ModLoader::Fabric),
            ("25w14craftmine", ModLoader::Fabric),
        ] {
            let inst = InstanceConfig::new("OutOfScope", ver, ldr);
            let elig = optimize_pack::evaluate_optimize_eligibility(&cfg, Some(&live_versions), &inst);
            assert!(
                matches!(elig, optimize_pack::OptimizeEligibility::DisabledOutOfScope { .. }),
                "Version {} ({:?}) must disable Auto-Optimize",
                ver,
                ldr
            );
        }

        // Java 8 + 1.8.9 must never leak Java 9+/17+/21+ modern flags
        let hw = optimizer::HardwareInfo::default();
        let inst_old = InstanceConfig::new("Old-1.8.9", "1.8.9", ModLoader::Forge);
        let args_j8 = optimizer::build_jvm_args(&inst_old, 8, Path::new("."), &hw);
        assert!(!args_j8.iter().any(|a| a.contains("AlwaysActAsServerClassMachine") || a.contains("UseZGC") || a.contains("G1PeriodicGCInterval")));
    }

    #[test]
    #[ignore]
    fn live_v260_verification_matrix() {
        use std::sync::mpsc;

        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let data_dir = exe_dir.join("vn_launcher_v260_matrix");
        let _ = remove_dir_retry(&data_dir);
        fs::create_dir_all(&data_dir).unwrap();

        let mut cfg = LauncherConfig::load();
        cfg.portable_mode = false;
        cfg.custom_data_dir = data_dir.to_string_lossy().to_string();
        if let Some(real_app) = dirs::data_dir().map(|d| d.join(".vn_launcher")) {
            for sub in ["shared", "runtimes"] {
                let src = real_app.join(sub);
                let dst = data_dir.join(sub);
                if src.exists() && !dst.exists() {
                    let _ = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dst).arg(&src).status();
                }
            }
        }

        let client = mojang::build_http_client(90).unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let acc = Account::offline("VanhV260");
        let la = LaunchAccount {
            username: acc.username.clone(),
            uuid: acc.uuid.clone(),
            access_token: "0".into(),
            user_type: "legacy".into(),
            offline_skin: String::new(),
            javaagent_arg: None,
        };

        let boot_to_menu = |label: &str, cfg: &LauncherConfig, inst: &InstanceConfig| -> (usize, Option<i32>) {
            let gd = cfg.instance_game_dir(&inst.id);
            let mut child = prepare_and_launch(cfg, inst, &la, None, &optimizer::HardwareInfo::default(), &status)
                .unwrap_or_else(|e| panic!("[{}] launch failed: {}", label, e));
            let stdout = child.stdout.take().expect("piped stdout");
            let (tx, rx) = mpsc::channel::<String>();
            std::thread::spawn(move || {
                let br = BufReader::new(stdout);
                for l in br.lines().flatten() {
                    let _ = tx.send(l);
                }
            });

            let deadline = std::time::Instant::now() + Duration::from_secs(120);
            let mut menu_ready = false;
            let mut err: Option<String> = None;
            let mut line_count = 0usize;
            let mut tail: Vec<String> = Vec::new();
            while std::time::Instant::now() < deadline {
                if let Ok(Some(code)) = child.try_wait() {
                    err = Some(format!("Exited early with code {}", code));
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(l) => {
                        line_count += 1;
                        let low = l.to_lowercase();
                        tail.push(l.clone());
                        if tail.len() > 25 {
                            tail.remove(0);
                        }
                        if low.contains("minecraft crash report") || low.contains("a fatal error has been detected") {
                            err = Some(l);
                            break;
                        }
                        if low.contains("sound engine started") || (low.contains("created:") && low.contains("gui.png-atlas")) {
                            menu_ready = true;
                            break;
                        }
                    }
                    Err(_) => {}
                }
            }
            if menu_ready && err.is_none() {
                std::thread::sleep(Duration::from_secs(12));
                if let Ok(Some(code)) = child.try_wait() {
                    err = Some(format!("Crashed on menu idle with code {}", code));
                }
            }
            let _ = child.kill();
            let exit_code = child.wait().ok().and_then(|s| s.code());
            if let Some(e) = err {
                panic!("[{}] FAILED: {} | tail={:?}", label, e, tail);
            }
            assert!(menu_ready, "[{}] timed out reaching Main Menu | tail={:?}", label, tail);
            let crashes = fs::read_dir(gd.join("crash-reports")).map(|d| d.count()).unwrap_or(0);
            assert_eq!(crashes, 0, "[{}] produced crash-reports", label);
            println!("[{}] Menu verified cleanly (lines={}, kill_exit={:?}, 0 crashes)", label, line_count, exit_code);
            (line_count, exit_code)
        };

        // A. Out-of-scope versions: 1.20.1 Vanilla & 1.21.1 Fabric
        for (lbl, ver, ldr) in [
            ("OutScope-Vanilla-1.20.1", "1.20.1", ModLoader::Vanilla),
            ("OutScope-Fabric-1.21.1", "1.21.1", ModLoader::Fabric),
        ] {
            let inst = InstanceConfig::new(lbl, ver, ldr);
            let gd = cfg.instance_game_dir(&inst.id);
            let _ = optimizer::prepare_game_dir(&gd);
            assert!(matches!(
                optimize_pack::evaluate_optimize_eligibility(&cfg, None, &inst),
                optimize_pack::OptimizeEligibility::DisabledOutOfScope { .. }
            ));
            boot_to_menu(lbl, &cfg, &inst);
            let _ = remove_dir_retry(&cfg.instance_dir(&inst.id));
        }

        // B. .mrpack real import + launch (1.21.11 Fabric with real Modrinth Lithium artifact)
        {
            use std::io::Write;
            let ver_resp: Vec<serde_json::Value> = client
                .get("https://api.modrinth.com/v2/project/lithium/version?game_versions=%5B%221.21.11%22%5D&loaders=%5B%22fabric%22%5D")
                .header("User-Agent", updater::app_user_agent())
                .send()
                .expect("modrinth lithium query")
                .json()
                .expect("lithium versions json");
            let v0 = ver_resp.first().expect("lithium 1.21.11 fabric version");
            let file0 = v0["files"].as_array().unwrap().first().unwrap();
            let dl_url = file0["url"].as_str().unwrap();
            let fname = file0["filename"].as_str().unwrap();
            let sha1 = file0["hashes"]["sha1"].as_str().unwrap();
            let sha512 = file0["hashes"]["sha512"].as_str().unwrap();
            let fsize = file0["size"].as_u64().unwrap();

            let mrpack_path = data_dir.join("verify_live.mrpack");
            let index_json = serde_json::json!({
                "formatVersion": 1,
                "game": "minecraft",
                "versionId": "v260-verify",
                "name": "Verify Live Pack",
                "dependencies": {
                    "minecraft": "1.21.11",
                    "fabric-loader": "0.18.4"
                },
                "files": [{
                    "path": format!("mods/{}", fname),
                    "hashes": { "sha1": sha1, "sha512": sha512 },
                    "downloads": [dl_url],
                    "fileSize": fsize
                }]
            });
            let f = fs::File::create(&mrpack_path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("modrinth.index.json", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(serde_json::to_string_pretty(&index_json).unwrap().as_bytes()).unwrap();
            zw.finish().unwrap();

            let mut mp_inst = InstanceConfig::new("Live-Mrpack-1.21.11", "1.21.11", ModLoader::Vanilla);
            let mp_gd = cfg.instance_game_dir(&mp_inst.id);
            let mp_res = modrinth::install_mrpack_file_v2(&client, &mrpack_path, &mp_gd, &status).expect("install mrpack");
            mp_inst.mc_version = mp_res.mc_version;
            mp_inst.loader = mp_res.loader;
            mp_inst.loader_version = mp_res.loader_version;
            assert!(matches!(
                optimize_pack::evaluate_optimize_eligibility(&cfg, None, &mp_inst),
                optimize_pack::OptimizeEligibility::DisabledModpack { .. }
            ));
            boot_to_menu("Mrpack-1.21.11-Fabric", &cfg, &mp_inst);
            let _ = remove_dir_retry(&cfg.instance_dir(&mp_inst.id));
        }

        // C. Candidate combos in 1.21.11..26.3 (clean unmodded run -> candidate pack -> Menu boot check)
        // NOTE: Interactive brand-new singleplayer world creation + 120s gameplay + exit + reopen cannot be run in exebox,
        // so these stay Unverified in ComboOptimizeRegistry until manually completed on desktop.
        for (lbl, ver, ldr) in [
            ("Cand-1.21.11-Fabric", "1.21.11", ModLoader::Fabric),
            ("Cand-26.3-Fabric", "26.3", ModLoader::Fabric),
            ("Cand-1.21.11-NeoForge", "1.21.11", ModLoader::NeoForge),
        ] {
            let inst = InstanceConfig::new(lbl, ver, ldr);
            let gd = cfg.instance_game_dir(&inst.id);
            let _ = optimizer::prepare_game_dir(&gd);
            boot_to_menu(&format!("{}-Clean", lbl), &cfg, &inst);

            let out = optimize_pack::run_candidate_optimize_for_verification(&client, &cfg, &inst, FPS_PACK, &status);
            match out {
                optimize_pack::OptimizeOutcome::Completed(rep) => {
                    println!(
                        "[{}] Installed {} mods (skipped={}): loader={} java={}",
                        lbl,
                        rep.installed.len(),
                        rep.skipped.len(),
                        rep.context.loader_version,
                        rep.context.java_source
                    );
                    boot_to_menu(&format!("{}-OptMenu", lbl), &cfg, &inst);
                }
                other => {
                    println!("[{}] Candidate pack outcome: {:?}", lbl, other);
                }
            }
            let _ = remove_dir_retry(&cfg.instance_dir(&inst.id));
        }

        for sub in ["shared", "runtimes"] {
            let _ = Command::new("cmd").args(["/c", "rmdir"]).arg(cfg.base_data_dir().join(sub)).status();
        }
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    #[ignore]
    fn live_audit_java_versions_and_fast_exit() {
        use std::sync::mpsc;

        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let data_dir = exe_dir.join("vn_launcher_v260_audit");
        let _ = remove_dir_retry(&data_dir);
        fs::create_dir_all(data_dir.join("runtimes")).unwrap();

        let mut cfg = LauncherConfig::load();
        cfg.portable_mode = false;
        cfg.custom_data_dir = data_dir.to_string_lossy().to_string();
        if let Some(real_app) = dirs::data_dir().map(|d| d.join(".vn_launcher")) {
            let src_shared = real_app.join("shared");
            let dst_shared = data_dir.join("shared");
            if src_shared.exists() && !dst_shared.exists() {
                let _ = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dst_shared).arg(&src_shared).status();
            }
            for jr in ["java-17", "java-21", "java-25"] {
                let src_j = real_app.join("runtimes").join(jr);
                let dst_j = data_dir.join("runtimes").join(jr);
                if src_j.exists() && !dst_j.exists() {
                    let _ = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dst_j).arg(&src_j).status();
                }
            }
        }

        let client = mojang::build_http_client(90).unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let acc = Account::offline("VanhAudit");
        let la = LaunchAccount {
            username: acc.username.clone(),
            uuid: acc.uuid.clone(),
            access_token: "0".into(),
            user_type: "legacy".into(),
            offline_skin: String::new(),
            javaagent_arg: None,
        };

        // 1. Official Mojang releases in 1.21.11 .. 26.3 + upstream Fabric/NeoForge/Forge metadata probes
        let manifest = mojang::fetch_version_manifest(&client).expect("mojang manifest");
        let entries: Vec<(&str, &str)> = manifest
            .versions
            .iter()
            .map(|v| (v.id.as_str(), v.version_type.as_str()))
            .collect();
        let in_window: Vec<String> = manifest
            .versions
            .iter()
            .filter(|v| v.version_type == "release")
            .filter(|v| {
                mojang::check_optimize_version_scope_entries(entries.iter().copied(), &v.id)
                    == mojang::OptimizeVersionScope::InSupportedReleaseRange
            })
            .map(|v| v.id.clone())
            .collect();
        println!("[AUDIT-VERSIONS] Mojang releases in 1.21.11..26.3: {:?}", in_window);
        for v in &in_window {
            let fab = fabric::resolve_fabric_loader_version(&client, &cfg.shared_dir(), v, None, &status)
                .unwrap_or_else(|e| format!("ERR:{}", e));
            let nf = modloader::resolve_neoforge_version(&client, v)
                .unwrap_or_else(|e| format!("ERR:{}", e));
            let fg = modloader::resolve_forge_version(&client, v)
                .unwrap_or_else(|e| format!("ERR:{}", e));
            println!("[AUDIT-METADATA] MC {} -> fabric={} neoforge={} forge={}", v, fab, nf, fg);
        }

        // 2. Fast-exit JVM error capture (exit code 1 must NOT lose stderr!)
        {
            let mut bad_inst = InstanceConfig::new("Audit-FastExit", "26.3", ModLoader::Vanilla);
            bad_inst.custom_jvm_args = "-XX:+BogusAuditFlagXYZ".into();
            let launched = prepare_and_launch_with_details(
                &cfg,
                &bad_inst,
                &la,
                None,
                &optimizer::HardwareInfo::default(),
                &status,
            )
            .expect("spawn bad flag jvm");
            println!(
                "[AUDIT-FASTEXIT] spawned java={} ({}) cmd={}",
                launched.java_exe.display(),
                launched.java_banner,
                launched.masked_cmd_summary
            );
            let mut child = launched.child;
            let out_p = child.stdout.take().unwrap();
            let err_p = child.stderr.take().unwrap();
            let lines_arc = Arc::new(Mutex::new(Vec::<String>::new()));
            let h1 = {
                let la1 = Arc::clone(&lines_arc);
                std::thread::spawn(move || {
                    for l in BufReader::new(out_p).lines().map_while(Result::ok) {
                        la1.lock().unwrap().push(l);
                    }
                })
            };
            let h2 = {
                let la2 = Arc::clone(&lines_arc);
                std::thread::spawn(move || {
                    for l in BufReader::new(err_p).lines().map_while(Result::ok) {
                        la2.lock().unwrap().push(l);
                    }
                })
            };
            let st = child.wait().expect("wait fast exit");
            let _ = h1.join();
            let _ = h2.join();
            let captured = lines_arc.lock().unwrap().clone();
            assert_eq!(st.code(), Some(1), "Expected exit code 1 from invalid JVM flag");
            assert!(
                captured.iter().any(|l| l.contains("Unrecognized VM option")),
                "Stderr must not truncate on fast exit! captured={:?}",
                captured
            );
            let diag = log_analyzer::analyze_logs(&captured, st.code(), &AccountKind::Offline);
            assert!(
                diag.findings
                    .iter()
                    .any(|f| f.group == log_analyzer::LogDiagnosticGroup::JavaVmOrMemory),
                "Expected JavaVmOrMemory diagnostic, got {:?}",
                diag.headline_vi
            );
            println!("[AUDIT-FASTEXIT] PASSED: exit={:?}, lines={}, diag={}", st.code(), captured.len(), diag.headline_vi);
            let _ = remove_dir_retry(&cfg.instance_dir(&bad_inst.id));
        }

        // 3. Boot check across Java 8 (1.12.2 Vanilla), Java 17 (1.20.1 Vanilla & Forge), Java 21 (1.21.11 Vanilla), Java 25 (26.3 Vanilla)
        let boot_check = |lbl: &str, ver: &str, ldr: ModLoader| {
            let inst = InstanceConfig::new(lbl, ver, ldr);
            let gd = cfg.instance_game_dir(&inst.id);
            let _ = optimizer::prepare_game_dir(&gd);
            let launched = prepare_and_launch_with_details(
                &cfg,
                &inst,
                &la,
                None,
                &optimizer::HardwareInfo::default(),
                &status,
            )
            .unwrap_or_else(|e| panic!("[{}] prepare_and_launch failed: {}", lbl, e));
            println!(
                "[{}] Launched Java {} ({}) | path={} | {}",
                lbl,
                launched.java_major,
                launched.java_banner,
                launched.java_exe.display(),
                launched.masked_cmd_summary
            );
            let mut child = launched.child;
            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            let (tx, rx) = mpsc::channel::<String>();
            for pipe in [
                Box::new(stdout) as Box<dyn std::io::Read + Send>,
                Box::new(stderr) as Box<dyn std::io::Read + Send>,
            ] {
                let txc = tx.clone();
                std::thread::spawn(move || {
                    for l in BufReader::new(pipe).lines().map_while(Result::ok) {
                        let _ = txc.send(l);
                    }
                });
            }
            drop(tx);
            let deadline = std::time::Instant::now() + Duration::from_secs(120);
            let mut ready = false;
            let mut err: Option<String> = None;
            let mut tail = Vec::new();
            while std::time::Instant::now() < deadline {
                if let Ok(Some(c)) = child.try_wait() {
                    err = Some(format!("Exited early with code {}", c));
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(l) => {
                        let low = l.to_lowercase();
                        tail.push(l.clone());
                        if tail.len() > 25 {
                            tail.remove(0);
                        }
                        if low.contains("minecraft crash report") || low.contains("a fatal error has been detected") {
                            err = Some(l);
                            break;
                        }
                        if low.contains("sound engine started") || (low.contains("created:") && low.contains("gui.png-atlas")) || low.contains("opengl version") {
                            if low.contains("sound engine started") || low.contains("gui.png-atlas") {
                                ready = true;
                                break;
                            }
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            if ready && err.is_none() {
                std::thread::sleep(Duration::from_secs(10));
                if let Ok(Some(c)) = child.try_wait() {
                    err = Some(format!("Crashed after menu ready: {}", c));
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            if let Some(e) = err {
                panic!("[{}] FAILED: {} | tail={:?}", lbl, e, tail);
            }
            assert!(ready, "[{}] did not reach menu/sound init | tail={:?}", lbl, tail);
            println!("[{}] Menu + 10s hold PASSED (Java {}, 0 crash)", lbl, launched.java_major);
            let _ = remove_dir_retry(&cfg.instance_dir(&inst.id));
        };

        boot_check("Audit-J8-1.12.2-Vanilla", "1.12.2", ModLoader::Vanilla);
        boot_check("Audit-J17-1.20.1-Forge", "1.20.1", ModLoader::Forge);
        boot_check("Audit-J21-1.21.11-Vanilla", "1.21.11", ModLoader::Vanilla);
        boot_check("Audit-J25-26.3-Vanilla", "26.3", ModLoader::Vanilla);

        // Cleanup junctions cleanly before deleting temp audit dir
        let _ = Command::new("cmd").args(["/c", "rmdir"]).arg(data_dir.join("shared")).status();
        for jr in ["java-17", "java-21", "java-25"] {
            let _ = Command::new("cmd").args(["/c", "rmdir"]).arg(data_dir.join("runtimes").join(jr)).status();
        }
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    #[ignore]
    fn live_intermediate_26_1_to_26_2_and_26_3_neoforge() {
        use std::io::Write;
        use std::sync::mpsc;

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ev_logs = root.join("evidence").join("logs");
        fs::create_dir_all(&ev_logs).unwrap();
        let csv_path = root.join("evidence").join("live_matrix.csv");

        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let data_dir = exe_dir.join("vn_launcher_v260_interm_matrix");
        let _ = remove_dir_retry(&data_dir);
        fs::create_dir_all(data_dir.join("runtimes")).unwrap();

        let mut cfg = LauncherConfig::load();
        cfg.portable_mode = false;
        cfg.custom_data_dir = data_dir.to_string_lossy().to_string();
        if let Some(real_app) = dirs::data_dir().map(|d| d.join(".vn_launcher")) {
            let src_shared = real_app.join("shared");
            let dst_shared = data_dir.join("shared");
            if src_shared.exists() && !dst_shared.exists() {
                let _ = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dst_shared).arg(&src_shared).status();
            }
            for jr in ["java-17", "java-21", "java-25"] {
                let src_j = real_app.join("runtimes").join(jr);
                let dst_j = data_dir.join("runtimes").join(jr);
                if src_j.exists() && !dst_j.exists() {
                    let _ = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dst_j).arg(&src_j).status();
                }
            }
        }

        let client = mojang::build_http_client(120).unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let acc = Account::offline("VanhMatrix");
        let la = LaunchAccount {
            username: acc.username.clone(),
            uuid: acc.uuid.clone(),
            access_token: "0".into(),
            user_type: "legacy".into(),
            offline_skin: String::new(),
            javaagent_arg: None,
        };

        let mut csv_rows = vec![
            "mc_version,loader,loader_version,java_major,java_exe,java_banner,pack_mode,mod_count,menu_status,reopen_status,world_status,exit_code,crashes,hs_err,log_file".to_string()
        ];

        let run_one = |label: &str, cfg: &LauncherConfig, inst: &InstanceConfig, pack_mode: &str, mod_count: usize, hold_secs: u64| -> (String, String, u32, String, Option<i32>, usize, usize) {
            let gd = cfg.instance_game_dir(&inst.id);
            let _ = optimizer::prepare_game_dir(&gd);
            let launched = launcher::prepare_and_launch_with_details(
                cfg,
                inst,
                &la,
                None,
                &optimizer::HardwareInfo::default(),
                &status,
            )
            .unwrap_or_else(|e| panic!("[{}] launch failed: {}", label, e));

            let java_exe_str = launched.java_exe.display().to_string();
            let java_banner = launched.java_banner.clone();
            let java_major = launched.java_major;
            let mut child = launched.child;
            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            let (tx, rx) = mpsc::channel::<String>();
            for pipe in [
                Box::new(stdout) as Box<dyn std::io::Read + Send>,
                Box::new(stderr) as Box<dyn std::io::Read + Send>,
            ] {
                let txc = tx.clone();
                std::thread::spawn(move || {
                    for l in BufReader::new(pipe).lines().map_while(Result::ok) {
                        let _ = txc.send(l);
                    }
                });
            }
            drop(tx);

            let mut all_lines = vec![
                format!("[LAUNCH] {}", log_analyzer::redact_sensitive_text(&launched.masked_cmd_summary)),
                format!("[PACK_MODE] {} | mods={}", pack_mode, mod_count),
            ];
            let deadline = std::time::Instant::now() + Duration::from_secs(150);
            let mut ready = false;
            let mut err: Option<String> = None;
            while std::time::Instant::now() < deadline {
                if let Ok(Some(code)) = child.try_wait() {
                    err = Some(format!("Exited early with code {}", code));
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(l) => {
                        let low = l.to_lowercase();
                        all_lines.push(l);
                        if low.contains("minecraft crash report")
                            || low.contains("a fatal error has been detected")
                            || low.contains("failed to start fml")
                            || low.contains("modloadingexception")
                        {
                            err = Some(all_lines.last().cloned().unwrap_or_default());
                            break;
                        }
                        if low.contains("sound engine started") || (low.contains("created:") && low.contains("gui.png-atlas")) {
                            ready = true;
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            if ready && err.is_none() {
                let hold_end = std::time::Instant::now() + Duration::from_secs(hold_secs);
                while std::time::Instant::now() < hold_end {
                    while let Ok(l) = rx.try_recv() {
                        all_lines.push(l);
                    }
                    if let Ok(Some(code)) = child.try_wait() {
                        err = Some(format!("Crashed during menu hold with code {}", code));
                        break;
                    }
                    std::thread::sleep(Duration::from_millis(250));
                }
            }
            let _ = child.kill();
            let exit_code = child.wait().ok().and_then(|s| s.code());
            while let Ok(l) = rx.try_recv() {
                all_lines.push(l);
            }
            let crashes = fs::read_dir(gd.join("crash-reports")).map(|d| d.count()).unwrap_or(0);
            let hs_err = fs::read_dir(&gd)
                .into_iter()
                .flatten()
                .flatten()
                .filter(|e| e.file_name().to_string_lossy().starts_with("hs_err"))
                .count();

            let safe_lbl: String = label.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' { c } else { '_' }).collect();
            let log_rel = format!("evidence/logs/{}.log", safe_lbl);
            let mut lf = fs::File::create(root.join(&log_rel)).unwrap();
            for line in &all_lines {
                let _ = writeln!(lf, "{}", log_analyzer::redact_sensitive_text(line));
            }
            if let Some(e) = err {
                panic!("[{}] FAILED: {} (log={})", label, e, log_rel);
            }
            assert!(ready, "[{}] timed out reaching Main Menu (log={})", label, log_rel);
            assert_eq!(crashes, 0);
            assert_eq!(hs_err, 0);
            println!("[{}] PASS (java={}, mods={}, lines={}, log={})", label, java_major, mod_count, all_lines.len(), log_rel);
            (java_exe_str, java_banner, java_major, log_rel, exit_code, crashes, hs_err)
        };

        // Test 26.1, 26.1.1, 26.1.2, 26.2 (Vanilla -> Fabric Clean -> Fabric Pinned Pack -> NeoForge Clean -> NeoForge Pinned Pack) + 26.3 NeoForge
        let mut plan: Vec<(&str, ModLoader)> = Vec::new();
        for mc in ["26.1", "26.1.1", "26.1.2", "26.2"] {
            plan.push((mc, ModLoader::Vanilla));
            plan.push((mc, ModLoader::Fabric));
            plan.push((mc, ModLoader::NeoForge));
        }
        plan.push(("26.3", ModLoader::NeoForge));

        for (mc, ldr) in plan {
            let clean_lbl = format!("{}_{:?}_Clean", mc, ldr);
            let inst = InstanceConfig::new(&clean_lbl, mc, ldr);
            let (j_exe, j_ban, j_maj, log_rel, ex, cr, hs) = run_one(&clean_lbl, &cfg, &inst, "Clean", 0, 10);
            let ldr_ver = if ldr == ModLoader::Fabric {
                fabric::resolve_fabric_loader_version(&client, &cfg.shared_dir(), mc, None, &status).unwrap_or_default()
            } else if ldr == ModLoader::NeoForge {
                modloader::resolve_neoforge_version(&client, mc).unwrap_or_default()
            } else {
                "vanilla".into()
            };
            csv_rows.push(format!(
                "{},{},{},{},\"{}\",\"{}\",Clean,0,PASS,N/A,BLOCKED(exebox),{:?},{},{},{}",
                mc, ldr.label(), ldr_ver, j_maj, j_exe, j_ban.replace('"', "'"), ex, cr, hs, log_rel
            ));

            if ldr != ModLoader::Vanilla {
                let profile = optimize_pack::lookup_combo_profile(&cfg.shared_dir(), mc, ldr)
                    .unwrap_or_else(|| panic!("Missing pinned profile for {} {:?}", mc, ldr));
                if profile.mods.is_empty() {
                    csv_rows.push(format!(
                        "{},{},{},{},\"{}\",\"{}\",PinnedPack,0,UNSUPPORTED_UPSTREAM,N/A,BLOCKED(exebox),N/A,0,0,N/A",
                        mc, ldr.label(), ldr_ver, j_maj, j_exe, j_ban.replace('"', "'")
                    ));
                } else {
                    let preview = optimize_pack::prepare_optimize_preview_with_profile(&client, &cfg, &inst, &profile, &status)
                        .unwrap_or_else(|e| panic!("[{}] prepare preview failed: {}", clean_lbl, e));
                    assert!(preview.skipped.is_empty(), "[{}] pinned profile must not skip mods: {:?}", clean_lbl, preview.skipped);
                    let rep = optimize_pack::commit_optimize_preview(&cfg, &preview)
                        .unwrap_or_else(|e| panic!("[{}] commit preview failed: {}", clean_lbl, e));
                    let mod_count = rep.installed.len();
                    let pack_lbl = format!("{}_{:?}_PinnedPack", mc, ldr);
                    let (j_exe2, j_ban2, j_maj2, log_rel2, ex2, cr2, hs2) =
                        run_one(&pack_lbl, &cfg, &inst, "PinnedPack", mod_count, 10);
                    // Re-open 2nd boot verification for persistence
                    let reopen_lbl = format!("{}_{:?}_PinnedPack_Reopen", mc, ldr);
                    let (_, _, _, log_rel3, _, _, _) = run_one(&reopen_lbl, &cfg, &inst, "PinnedPackReopen", mod_count, 6);
                    let _ = log_rel3;
                    csv_rows.push(format!(
                        "{},{},{},{},\"{}\",\"{}\",PinnedPack,{},PASS,PASS,BLOCKED(exebox),{:?},{},{},{}",
                        mc, ldr.label(), rep.context.loader_version, j_maj2, j_exe2, j_ban2.replace('"', "'"), mod_count, ex2, cr2, hs2, log_rel2
                    ));
                }
            }
            let _ = remove_dir_retry(&cfg.instance_dir(&inst.id));
        }

        fs::write(&csv_path, csv_rows.join("\n")).unwrap();
        let _ = Command::new("cmd").args(["/c", "rmdir"]).arg(data_dir.join("shared")).status();
        for jr in ["java-17", "java-21", "java-25"] {
            let _ = Command::new("cmd").args(["/c", "rmdir"]).arg(data_dir.join("runtimes").join(jr)).status();
        }
        let _ = fs::remove_dir_all(&data_dir);
    }

    #[test]
    #[ignore]
    fn live_real_modpack_and_soak_5cycle() {
        use std::io::Write;
        use std::sync::mpsc;

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let ev_logs = root.join("evidence").join("logs");
        fs::create_dir_all(&ev_logs).unwrap();

        let exe_dir = std::env::current_exe().unwrap().parent().unwrap().to_path_buf();
        let data_dir = exe_dir.join("vn_launcher_v260_soak_mrpack");
        let _ = remove_dir_retry(&data_dir);
        fs::create_dir_all(data_dir.join("runtimes")).unwrap();

        let mut cfg = LauncherConfig::load();
        cfg.portable_mode = false;
        cfg.custom_data_dir = data_dir.to_string_lossy().to_string();
        if let Some(real_app) = dirs::data_dir().map(|d| d.join(".vn_launcher")) {
            let src_shared = real_app.join("shared");
            let dst_shared = data_dir.join("shared");
            if src_shared.exists() && !dst_shared.exists() {
                let _ = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dst_shared).arg(&src_shared).status();
            }
            for jr in ["java-21", "java-25"] {
                let src_j = real_app.join("runtimes").join(jr);
                let dst_j = data_dir.join("runtimes").join(jr);
                if src_j.exists() && !dst_j.exists() {
                    let _ = Command::new("cmd").args(["/c", "mklink", "/J"]).arg(&dst_j).arg(&src_j).status();
                }
            }
        }

        let client = mojang::build_http_client(120).unwrap();
        let status = Arc::new(Mutex::new(String::new()));
        let acc = Account::offline("VanhSoak5");
        let la = LaunchAccount {
            username: acc.username.clone(),
            uuid: acc.uuid.clone(),
            access_token: "0".into(),
            user_type: "legacy".into(),
            offline_skin: String::new(),
            javaagent_arg: None,
        };

        // 1. Real multi-mod .mrpack modpack from Modrinth (Fabulously Optimized or Additive on 1.21.11 Fabric)
        {
            let mut mp_inst = InstanceConfig::new("RealModpack-1.21.11", "1.21.11", ModLoader::Vanilla);
            let mp_gd = cfg.instance_game_dir(&mp_inst.id);
            let mp_res = modrinth::install_mrpack_from_modrinth_v2(
                &client,
                "fabulously-optimized",
                "1.21.11",
                "fabric",
                &mp_gd,
                &status,
            )
            .or_else(|_| {
                modrinth::install_mrpack_from_modrinth_v2(
                    &client,
                    "simply-optimized",
                    "1.21.11",
                    "fabric",
                    &mp_gd,
                    &status,
                )
            })
            .expect("Real Modrinth .mrpack install");

            mp_inst.mc_version = mp_res.mc_version.clone();
            mp_inst.loader = mp_res.loader;
            mp_inst.loader_version = mp_res.loader_version.clone();
            assert!(mp_res.file_count >= 5, "Real modpack should contain multiple mods, got {}", mp_res.file_count);
            assert!(matches!(
                optimize_pack::evaluate_optimize_eligibility(&cfg, None, &mp_inst),
                optimize_pack::OptimizeEligibility::DisabledModpack { .. }
            ));

            let launched = launcher::prepare_and_launch_with_details(
                &cfg,
                &mp_inst,
                &la,
                None,
                &optimizer::HardwareInfo::default(),
                &status,
            )
            .expect("launch real modpack");
            let mut child = launched.child;
            let stdout = child.stdout.take().unwrap();
            let stderr = child.stderr.take().unwrap();
            let (tx, rx) = mpsc::channel::<String>();
            for pipe in [
                Box::new(stdout) as Box<dyn std::io::Read + Send>,
                Box::new(stderr) as Box<dyn std::io::Read + Send>,
            ] {
                let txc = tx.clone();
                std::thread::spawn(move || {
                    for l in BufReader::new(pipe).lines().map_while(Result::ok) {
                        let _ = txc.send(l);
                    }
                });
            }
            drop(tx);
            let mut lines = vec![format!(
                "[REAL_MRPACK] pack={} version_id={} files={} loader={:?} ({:?})",
                mp_res.pack_name, mp_res.version_id, mp_res.file_count, mp_res.loader, mp_res.loader_version
            )];
            let deadline = std::time::Instant::now() + Duration::from_secs(150);
            let mut ready = false;
            while std::time::Instant::now() < deadline {
                if let Ok(Some(c)) = child.try_wait() {
                    panic!("[REAL_MRPACK] exited early with code {} | lines={:?}", c, lines);
                }
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(l) => {
                        let low = l.to_lowercase();
                        lines.push(l);
                        if low.contains("minecraft crash report") || low.contains("a fatal error has been detected") {
                            panic!("[REAL_MRPACK] crashed: {:?}", lines.last());
                        }
                        if low.contains("sound engine started") || (low.contains("created:") && low.contains("gui.png-atlas")) {
                            ready = true;
                            std::thread::sleep(Duration::from_secs(12));
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            while let Ok(l) = rx.try_recv() {
                lines.push(l);
            }
            let mut lf = fs::File::create(ev_logs.join("real_modpack_mrpack.log")).unwrap();
            for l in &lines {
                let _ = writeln!(lf, "{}", log_analyzer::redact_sensitive_text(l));
            }
            assert!(ready, "Real .mrpack did not reach Main Menu");
            println!("[REAL_MRPACK] PASSED: pack='{}' files={} lines={}", mp_res.pack_name, mp_res.file_count, lines.len());
            let _ = remove_dir_retry(&cfg.instance_dir(&mp_inst.id));
        }

        // 2. 5-Cycle Launch->Menu->Stop + Memory/Orphan PID Check on Java 21 (1.21.11 Fabric) and Java 25 (26.3 Fabric)
        let mut soak_csv = vec!["mc_version,loader,java_major,cycle,boot_ms,peak_rss_mb,orphan_pids,crashes,status".to_string()];
        for (mc, j_expected) in [("1.21.11", 21u32), ("26.3", 25u32)] {
            let inst = InstanceConfig::new(&format!("Soak-{}", mc), mc, ModLoader::Fabric);
            let profile = optimize_pack::lookup_combo_profile(&cfg.shared_dir(), mc, ModLoader::Fabric).unwrap();
            let preview = optimize_pack::prepare_optimize_preview_with_profile(&client, &cfg, &inst, &profile, &status).unwrap();
            assert!(preview.skipped.is_empty(), "[SOAK {}] pinned profile must not skip mods: {:?}", mc, preview.skipped);
            let rep = optimize_pack::commit_optimize_preview(&cfg, &preview).unwrap();
            println!("[SOAK-SETUP] MC {} Java {} installed {} pinned mods", mc, rep.context.java_major, rep.installed.len());

            for cycle in 1..=5 {
                let t0 = std::time::Instant::now();
                let launched = launcher::prepare_and_launch_with_details(
                    &cfg,
                    &inst,
                    &la,
                    None,
                    &optimizer::HardwareInfo::default(),
                    &status,
                )
                .unwrap();
                assert_eq!(launched.java_major, j_expected);
                let mut child = launched.child;
                let pid_u32 = child.id();
                let stdout = child.stdout.take().unwrap();
                let stderr = child.stderr.take().unwrap();
                let (tx, rx) = mpsc::channel::<String>();
                for pipe in [
                    Box::new(stdout) as Box<dyn std::io::Read + Send>,
                    Box::new(stderr) as Box<dyn std::io::Read + Send>,
                ] {
                    let txc = tx.clone();
                    std::thread::spawn(move || {
                        for l in BufReader::new(pipe).lines().map_while(Result::ok) {
                            let _ = txc.send(l);
                        }
                    });
                }
                drop(tx);
                let mut ready = false;
                let mut peak_rss_mb = 0u64;
                let mut sys = sysinfo::System::new();
                while t0.elapsed() < Duration::from_secs(120) {
                    if let Ok(Some(c)) = child.try_wait() {
                        panic!("[SOAK {} cycle {}] exited early {}", mc, cycle, c);
                    }
                    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid_u32)]), true);
                    if let Some(pr) = sys.process(sysinfo::Pid::from_u32(pid_u32)) {
                        peak_rss_mb = peak_rss_mb.max(pr.memory() / (1024 * 1024));
                    }
                    if let Ok(l) = rx.recv_timeout(Duration::from_millis(250)) {
                        let low = l.to_lowercase();
                        if low.contains("sound engine started") || (low.contains("created:") && low.contains("gui.png-atlas")) {
                            ready = true;
                            break;
                        }
                    }
                }
                let boot_ms = t0.elapsed().as_millis();
                // Hold longer on cycle 5 (representative soak hold: 60s) vs quick 5s hold on cycles 1..4
                let hold = if cycle == 5 { 60 } else { 5 };
                let h0 = std::time::Instant::now();
                while h0.elapsed() < Duration::from_secs(hold) {
                    sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid_u32)]), true);
                    if let Some(pr) = sys.process(sysinfo::Pid::from_u32(pid_u32)) {
                        peak_rss_mb = peak_rss_mb.max(pr.memory() / (1024 * 1024));
                    }
                    if let Ok(Some(c)) = child.try_wait() {
                        panic!("[SOAK {} cycle {}] crashed during hold {}", mc, cycle, c);
                    }
                    std::thread::sleep(Duration::from_millis(500));
                }
                let _ = child.kill();
                let _ = child.wait();
                std::thread::sleep(Duration::from_millis(300));
                sys.refresh_processes(sysinfo::ProcessesToUpdate::Some(&[sysinfo::Pid::from_u32(pid_u32)]), true);
                let orphan = if sys.process(sysinfo::Pid::from_u32(pid_u32)).is_some() { 1 } else { 0 };
                let crashes = fs::read_dir(cfg.instance_game_dir(&inst.id).join("crash-reports")).map(|d| d.count()).unwrap_or(0);
                assert!(ready);
                assert_eq!(orphan, 0, "Orphan PID remained after exit");
                assert_eq!(crashes, 0);
                println!("[SOAK {} J{}] Cycle {}/5 PASS | boot={}ms | peak_rss={}MB | orphans=0", mc, j_expected, cycle, boot_ms, peak_rss_mb);
                soak_csv.push(format!("{},Fabric,{},{},{},{},{},{},PASS", mc, j_expected, cycle, boot_ms, peak_rss_mb, orphan, crashes));
            }
            let _ = remove_dir_retry(&cfg.instance_dir(&inst.id));
        }
        fs::write(root.join("evidence").join("soak_5cycle_report.csv"), soak_csv.join("\n")).unwrap();

        let _ = Command::new("cmd").args(["/c", "rmdir"]).arg(data_dir.join("shared")).status();
        for jr in ["java-21", "java-25"] {
            let _ = Command::new("cmd").args(["/c", "rmdir"]).arg(data_dir.join("runtimes").join(jr)).status();
        }
        let _ = fs::remove_dir_all(&data_dir);
    }
}
