#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auth;
mod config;
mod diagnostics;
mod fabric;
mod java;
mod launcher;
mod modloader;
mod modrinth;
mod mojang;
mod optimize_pack;
mod optimizer;
mod ui;
mod updater;
mod windows_app;

use auth::{Account, AccountKind, AccountStore, PollResult};
use config::{InstanceConfig, LauncherConfig, ModLoader, ServerEntry};
use eframe::egui::{
    self, Align, Color32, Layout, RichText, Rounding, Stroke, Vec2,
};
use java::ensure_java_runtime;
use launcher::{prepare_and_launch, LaunchAccount};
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
    "https://discord.gg/gmRfdF342s".into()
}
fn default_srv_name() -> String {
    "NGV SMP".into()
}
fn default_srv_ip() -> String {
    "ngvsmp.asia:25616".into()
}

impl Default for NewsInfo {
    fn default() -> Self {
        Self {
            title: "Chào mừng đến với VN Launcher 2.1!".into(),
            message: "Tham gia cộng đồng Discord & chiến cùng anh em tại server NGV SMP (ngvsmp.asia:25616) — hỗ trợ cả Offline & Bản quyền!".into(),
            discord_url: default_discord_url(),
            featured_server_name: default_srv_name(),
            featured_server_ip: default_srv_ip(),
        }
    }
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
}

impl App {
    fn new(cc: &eframe::CreationContext<'_>) -> Self {
        setup_fonts(&cc.egui_ctx);
        setup_theme(&cc.egui_ctx);

        let config = {
            let mut c = LauncherConfig::load();
            if c.instances.iter().all(|i| i.id != c.selected_instance_id) {
                c.selected_instance_id = c.instances.first().map(|i| i.id.clone()).unwrap_or_default();
            }
            if c.saved_servers.iter().all(|s| !s.address.eq_ignore_ascii_case("ngvsmp.asia:25616")) {
                c.saved_servers.insert(
                    0,
                    ServerEntry {
                        name: "NGV SMP".into(),
                        address: "ngvsmp.asia:25616".into(),
                    },
                );
                let _ = c.save();
            }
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
            thread::spawn(move || {
                if let Ok(client) = mojang::build_http_client(15) {
                    if let Ok(m) = mojang::fetch_version_manifest(&client) {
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
                        .get("https://raw.githubusercontent.com/vietanh-1208/vn-launcher/main/news.json")
                        .header("User-Agent", "VN-Launcher/2.1")
                        .send()
                    {
                        if resp.status().is_success() {
                            if let Ok(n) = resp.json::<NewsInfo>() {
                                if let Ok(mut g) = news_arc.lock() {
                                    *g = n;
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
            pending_accounts: Arc::new(Mutex::new(Vec::new())),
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
            versions: Arc::new(Mutex::new(vec![("1.21.1".into(), "release".into()), ("1.21.11".into(), "release".into())])),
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
        }
    }

    // ---------- helpers ----------
    pub(crate) fn selected(&self) -> Option<InstanceConfig> {
        self.config.instances.iter().find(|i| i.id == self.config.selected_instance_id).cloned()
    }

    pub(crate) fn set_status(&self, msg: impl Into<String>) {
        if let Ok(mut s) = self.status.lock() {
            *s = msg.into();
        }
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
        let child_slot = Arc::clone(&self.game_child);
        let stop_req = Arc::clone(&self.stop_requested);
        stop_req.store(false, Ordering::SeqCst);
        let running = Arc::clone(&self.game_running);
        let logs = Arc::clone(&self.game_logs);
        let pending = Arc::clone(&self.pending_accounts);
        let ctx = ctx.clone();
        busy.store(true, Ordering::SeqCst);
        if let Ok(mut l) = logs.lock() {
            l.clear();
        }

        thread::spawn(move || {
            let result = (|| -> Result<Child, String> {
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
                    ely_agent = Some(format!("-javaagent:{}=ely.by", jar.display()));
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
                        offline_skin: String::new(),
                        javaagent_arg: ely_agent,
                    },
                };
                prepare_and_launch(&cfg, &instance, &la, server, &hw, &status)
            })();

            match result {
                Ok(mut child) => {
                    let java_major = java::recommended_java_major(
                        &instance.mc_version,
                        java::cached_mc_json_java_major(&cfg.shared_dir(), &instance.mc_version),
                    );
                    let runtimes_dir = cfg.runtimes_dir();
                    let corrupted_java = Arc::new(AtomicBool::new(false));
                    for pipe in [
                        child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
                        child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        let logs = Arc::clone(&logs);
                        let status_log = Arc::clone(&status);
                        let corrupted_flag = Arc::clone(&corrupted_java);
                        let rdir = runtimes_dir.clone();
                        let ctx_log = ctx.clone();
                        thread::spawn(move || {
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
                                        let _ = java::cleanup_corrupted_java_runtime(&rdir, java_major);
                                        let notice = format!(
                                            "⚠ Phát hiện Java {} bị hỏng ({}). Đã tự động dọn dẹp runtime lỗi và sẽ tự tải lại bộ Java sạch ở lần nhấn Chơi tiếp theo.",
                                            java_major, sig
                                        );
                                        if let Ok(mut l) = logs.lock() {
                                            l.push_back(notice.clone());
                                        }
                                        if let Ok(mut s) = status_log.lock() {
                                            *s = notice;
                                        }
                                        ctx_log.request_repaint();
                                    }
                                }
                            }
                        });
                    }
                    if let Ok(mut slot) = child_slot.lock() {
                        *slot = Some(child);
                    }
                    running.store(true, Ordering::SeqCst);
                    busy.store(false, Ordering::SeqCst);
                    if !corrupted_java.load(Ordering::SeqCst) {
                        if let Ok(mut s) = status.lock() {
                            *s = format!("Đang chơi Minecraft {}", instance.mc_version);
                        }
                    }
                    ctx.request_repaint();

                    loop {
                        thread::sleep(Duration::from_millis(700));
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
                            running.store(false, Ordering::SeqCst);
                            if let Ok(mut s) = status.lock() {
                                let by_user = stop_req.swap(false, Ordering::SeqCst);
                                if corrupted_java.load(Ordering::SeqCst) {
                                    *s = format!(
                                        "⚠ Đã dọn dẹp Java {} bị hỏng. Bấm Chơi ngay để hệ thống tự tải lại bộ Java sạch.",
                                        java_major
                                    );
                                } else {
                                    *s = match code {
                                        _ if by_user => "Đã dừng game theo yêu cầu.".into(),
                                        Some(0) | None => "Game đã đóng.".into(),
                                        Some(c) => format!("Game bị lỗi và đã thoát (mã {}). Xem tab Nhật ký để biết chi tiết.", c),
                                    };
                                }
                            }
                            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                            ctx.request_repaint();
                            break;
                        }
                    }
                }
                Err(e) => {
                    busy.store(false, Ordering::SeqCst);
                    if let Ok(mut s) = status.lock() {
                        *s = format!("Lỗi: {}", e);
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

    pub(crate) fn search(&mut self) {
        let Some(inst) = self.selected() else { return };
        let kind = self.content_kind;
        let query = self.search_query.trim().to_string();
        let loader_slug = inst.loader.modrinth_slug().to_string();
        let results = Arc::clone(&self.search_results);
        let searching = Arc::clone(&self.searching);
        let status = Arc::clone(&self.status);
        searching.store(true, Ordering::SeqCst);
        thread::spawn(move || {
            if let Ok(client) = mojang::build_http_client(20) {
                match modrinth::search(&client, kind, &query, &inst.mc_version, &loader_slug) {
                    Ok(hits) => {
                        if let Ok(mut r) = results.lock() {
                            *r = hits;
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
        busy.store(true, Ordering::SeqCst);
        thread::spawn(move || {
            if let Ok(client) = mojang::build_http_client(120) {
                let msg = if kind == ContentKind::Modpack {
                    match modrinth::install_mrpack_from_modrinth(&client, &slug, &inst.mc_version, &loader_slug, &game_dir, &status) {
                        Ok((pack_name, _mc, _loader, count)) => {
                            optimizer::ensure_modernfix_compat(&game_dir);
                            format!("Đã cài Modpack {} ({} file).", pack_name, count)
                        }
                        Err(e) => format!("Không cài được Modpack {}: {}", title, e),
                    }
                } else {
                    match modrinth::install_project_for_loader(&client, kind, &slug, &inst.mc_version, &loader_slug, &game_dir, &status) {
                        Ok(_) => {
                            if slug == "modernfix" {
                                optimizer::ensure_modernfix_compat(&game_dir);
                            } else if slug == "bobby" {
                                optimizer::patch_bobby(&game_dir, 1024);
                            }
                            format!("Đã cài {}.", title)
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
        busy.store(true, Ordering::SeqCst);
        thread::spawn(move || {
            if let Ok(client) = mojang::build_http_client(120) {
                let msg = match modrinth::install_mrpack_file(&client, &mrpack_path, &game_dir, &status) {
                    Ok((pack_name, mc, _loader, count)) => {
                        optimizer::ensure_modernfix_compat(&game_dir);
                        format!("Đã cài xong Modpack {} (MC {}, {} file).", pack_name, mc, count)
                    }
                    Err(e) => format!("Lỗi cài Modpack: {}", e),
                };
                if let Ok(mut s) = status.lock() {
                    *s = msg;
                }
            }
            busy.store(false, Ordering::SeqCst);
        });
        self.needs_refresh = true;
    }

    pub(crate) fn install_pack(&mut self, slugs: &'static [(&'static str, &'static str)], _name: &'static str) {
        if self.busy.load(Ordering::SeqCst) {
            return;
        }
        let Some(inst) = self.selected() else { return };
        if inst.loader == ModLoader::Vanilla {
            self.optimize_loader_prompt_inst = Some(inst.id.clone());
            self.scroll_to_optimize_feedback = true;
            self.set_status("Phiên bản đang là Vanilla — hãy chọn bộ nạp mod trước khi cài mod tối ưu.");
            return;
        }
        self.optimize_loader_prompt_inst = None;
        self.scroll_to_optimize_feedback = true;
        if let Ok(mut rep) = self.optimize_report.lock() {
            *rep = None;
        }
        let cfg = self.config.clone();
        let game_dir = self.game_dir(&inst.id);
        let busy = Arc::clone(&self.busy);
        let status = Arc::clone(&self.status);
        let report_slot = Arc::clone(&self.optimize_report);
        busy.store(true, Ordering::SeqCst);
        thread::spawn(move || {
            match mojang::build_http_client(90) {
                Ok(client) => {
                    match optimize_pack::run_auto_optimize(&client, &cfg, &inst, slugs, &status) {
                        optimize_pack::OptimizeOutcome::Completed(rep) => {
                            optimizer::ensure_modernfix_compat(&game_dir);
                            let msg = rep.summary_message.clone();
                            if let Ok(mut g) = report_slot.lock() {
                                *g = Some(rep);
                            }
                            if let Ok(mut s) = status.lock() {
                                *s = msg;
                            }
                        }
                        optimize_pack::OptimizeOutcome::ExternalConflict(rep) => {
                            let msg = rep.summary_message.clone();
                            if let Ok(mut g) = report_slot.lock() {
                                *g = Some(rep);
                            }
                            if let Ok(mut s) = status.lock() {
                                *s = msg;
                            }
                        }
                        optimize_pack::OptimizeOutcome::Failed(err) => {
                            if let Ok(mut s) = status.lock() {
                                *s = format!("Lỗi tối ưu mod: {}", err);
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
        if self.optimize_loader_prompt_inst.as_deref() == Some(&inst.id) && inst.loader == ModLoader::Vanilla {
            let mut switch_loader: Option<ModLoader> = None;
            let mut dismiss = false;
            let resp = egui::Frame::none()
                .fill(Color32::from_rgb(255, 248, 225))
                .stroke(Stroke::new(1.5_f32, Color32::from_rgb(230, 165, 30)))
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
                        .color(Color32::from_rgb(138, 86, 0)),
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

        let rep_opt = self
            .optimize_report
            .lock()
            .ok()
            .and_then(|g| g.clone())
            .filter(|r| r.instance_id == inst.id);
        if let Some(rep) = rep_opt {
            let mut clear_rep = false;
            let mut open_mods = false;
            let has_conflicts = !rep.conflicts.is_empty();
            let (bg, border_c) = if has_conflicts {
                (Color32::from_rgb(255, 243, 240), Color32::from_rgb(217, 83, 79))
            } else {
                (GREEN_MIST, GREEN)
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
                            .color(TEXT),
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
                    ui.label(RichText::new(&rep.summary_message).size(12.5).color(TEXT));

                    if has_conflicts {
                        ui.add_space(6.0);
                        ui.label(
                            RichText::new("Mod người dùng tự cài bị xung đột (không tự xóa — chưa thay đổi mods/):")
                                .size(12.5)
                                .strong()
                                .color(Color32::from_rgb(170, 45, 45)),
                        );
                        for c in &rep.conflicts {
                            let id_txt = c.mod_id.as_deref().unwrap_or("unknown");
                            ui.label(RichText::new(format!("• {} ({}) — {}", c.filename, id_txt, c.reason)).size(12.0).color(TEXT));
                            ui.label(RichText::new(format!("  Cách xử lý: {}", c.suggestion)).size(11.5).color(MUTED));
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
                                .color(GREEN_DARK),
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
                                ui.label(RichText::new(line).size(11.8).color(TEXT))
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
                                .color(Color32::from_rgb(160, 100, 15)),
                        )
                        .id_salt(format!("opt_skip_{}", rep.instance_id))
                        .default_open(true)
                        .show(ui, |ui| {
                            for s in &rep.skipped {
                                ui.label(
                                    RichText::new(format!("• {} [{}] — {}", s.display_name, s.slug, s.reason))
                                        .size(11.8)
                                        .color(MUTED),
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
                    let exe = match std::env::current_exe() {
                        Ok(p) => p,
                        Err(e) => return set(LoginState::Error(format!("Không tìm thấy file chạy: {}", e))),
                    };
                    let out = match std::process::Command::new(exe).arg("--ms-login").output() {
                        Ok(o) => o,
                        Err(e) => return set(LoginState::Error(format!("Không mở được cửa sổ đăng nhập: {}", e))),
                    };
                    let stdout = String::from_utf8_lossy(&out.stdout);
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
                self.accounts.upsert(acc, true);
            }
            let _ = self.accounts.save();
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

        // Drag & drop files into the current content folder
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            if let Some(inst) = self.selected() {
                let gd = self.game_dir(&inst.id);
                let mut n = 0;
                for p in dropped {
                    let name = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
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
                if n > 0 {
                    self.needs_refresh = true;
                    self.set_status(format!("Đã thêm {} file vào {}.", n, inst.name));
                }
            }
        }

        if self.needs_refresh {
            self.installed = match self.selected() {
                Some(inst) => modrinth::list_installed(self.content_kind, &self.game_dir(&inst.id)),
                None => Vec::new(),
            };
            self.cached_mods_flags = None;
            self.needs_refresh = false;
        }

        self.bottom_bar(ctx, busy, running);
        self.sidebar(ctx);

        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(BG).inner_margin(egui::Margin::symmetric(24.0, 20.0)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match self.tab {
                    Tab::Home => self.home_tab(ui, ctx),
                    Tab::Content => self.content_tab(ui),
                    Tab::Worlds => self.worlds_tab(ui),
                    Tab::Servers => self.servers_tab(ui, ctx),
                    Tab::Accounts => self.accounts_tab(ui, ctx),
                    Tab::Logs => self.logs_tab(ui, ctx),
                    Tab::Settings => self.settings_tab(ui),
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
        egui::TopBottomPanel::bottom("bottom")
            .min_height(82.0)
            .frame(
                egui::Frame::none()
                    .fill(WHITE)
                    .inner_margin(egui::Margin::symmetric(20.0, 12.0))
                    .stroke(Stroke::new(1.0_f32, BORDER)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    // Account switcher
                    ui.vertical(|ui| {
                        ui.label(RichText::new("Tài khoản").size(11.5).color(MUTED));
                        let active_label = self
                            .accounts
                            .active()
                            .map(|a| format!("{}  ·  {}", a.username, a.kind_label()))
                            .unwrap_or_else(|| "Chưa có tài khoản".into());
                        let mut chosen: Option<String> = None;
                        egui::ComboBox::from_id_salt("acc_switch")
                            .selected_text(RichText::new(active_label).strong().color(TEXT))
                            .width(210.0)
                            .show_ui(ui, |ui| {
                                for a in &self.accounts.accounts {
                                    let sel = self.accounts.active_id.as_deref() == Some(a.id.as_str());
                                    if ui.selectable_label(sel, format!("{}  ·  {}", a.username, a.kind_label())).clicked() {
                                        chosen = Some(a.id.clone());
                                    }
                                }
                                ui.separator();
                                if ui.button("Quản lý tài khoản...").clicked() {
                                    self.tab = Tab::Accounts;
                                }
                            });
                        if let Some(id) = chosen {
                            self.accounts.active_id = Some(id);
                            let _ = self.accounts.save();
                        }
                    });

                    ui.add_space(16.0);

                    // Status (strictly bounded width so it wraps cleanly and never gets covered by the Play/Stop button)
                    let reserve_right = if running { 265.0 } else { 210.0 };
                    let status_w = (ui.available_width() - reserve_right).max(160.0);
                    ui.allocate_ui_with_layout(Vec2::new(status_w, 58.0), Layout::top_down(Align::LEFT), |ui| {
                        ui.set_max_width(status_w);
                        let inst_line = self
                            .selected()
                            .map(|i| format!("{}  ·  Minecraft {}  ·  {}", i.name, i.mc_version, i.loader.label()))
                            .unwrap_or_else(|| "Chưa chọn phiên bản".into());
                        ui.add(egui::Label::new(RichText::new(inst_line).size(13.0).strong().color(TEXT)).wrap());
                        ui.horizontal(|ui| {
                            if busy {
                                ui.spinner();
                            }
                            let msg = self.status.lock().map(|s| s.clone()).unwrap_or_default();
                            let color = if msg.starts_with("Lỗi") || msg.contains("bị lỗi") { RED } else { MUTED };
                            ui.add(egui::Label::new(RichText::new(msg).size(12.5).color(color)).wrap());
                        });
                    });

                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        if running {
                            let stop = egui::Button::new(RichText::new("DỪNG GAME").size(15.0).strong().color(WHITE))
                                .fill(RED)
                                .rounding(Rounding::same(10.0))
                                .min_size(Vec2::new(150.0, 46.0));
                            if ui.add(stop).clicked() {
                                self.stop_game();
                            }
                            ui.add_space(6.0);
                            pill(ui, "Đang chơi");
                        } else {
                            let text = if busy { "ĐANG CHUẨN BỊ..." } else { "CHƠI NGAY" };
                            let play = egui::Button::new(RichText::new(text).size(16.0).strong().color(WHITE))
                                .fill(if busy { Color32::from_rgb(134, 179, 151) } else { GREEN })
                                .rounding(Rounding::same(10.0))
                                .min_size(Vec2::new(190.0, 48.0));
                            if ui.add_enabled(!busy && self.selected().is_some(), play).clicked() {
                                self.launch(ctx, None);
                            }
                        }
                    });
                });
            });
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        egui::SidePanel::left("side")
            .resizable(true)
            .default_width(268.0)
            .width_range(240.0..=360.0)
            .frame(
                egui::Frame::none()
                    .fill(WHITE)
                    .inner_margin(egui::Margin::symmetric(12.0, 12.0))
                    .stroke(Stroke::new(1.0_f32, BORDER)),
            )
            .show(ctx, |ui| {
                // 1. Compact header + 2-column menu at the top of the sidebar
                egui::TopBottomPanel::top("side_top")
                    .frame(egui::Frame::none())
                    .show_separator_line(false)
                    .show_inside(ui, |ui| {
                        ui.horizontal(|ui| {
                            draw_logo(ui, 36.0);
                            ui.add_space(4.0);
                            ui.vertical(|ui| {
                                ui.add_space(1.0);
                                ui.horizontal(|ui| {
                                    ui.spacing_mut().item_spacing.x = 4.0;
                                    ui.label(RichText::new("VN").size(19.0).strong().color(GREEN_DEEP));
                                    ui.label(RichText::new("Launcher").size(19.0).strong().color(GREEN));
                                });
                                ui.label(RichText::new("Minecraft Java Edition").size(10.5).color(MUTED));
                            });
                        });
                        ui.add_space(10.0);

                        let nav_pairs = [
                            [(Tab::Home, "Trang chủ"), (Tab::Content, "Mod & Gói")],
                            [(Tab::Worlds, "Thế giới"), (Tab::Servers, "Máy chủ")],
                            [(Tab::Accounts, "Tài khoản"), (Tab::Logs, "Nhật ký")],
                        ];
                        let gap = 6.0;
                        let col_w = ((ui.available_width() - gap) * 0.5).max(80.0);
                        let mut nav_clicked: Option<Tab> = None;
                        for row in nav_pairs {
                            ui.horizontal(|ui| {
                                ui.spacing_mut().item_spacing.x = gap;
                                for (tab, label) in row {
                                    let sel = self.tab == tab;
                                    let b = egui::Button::new(
                                        RichText::new(label)
                                            .size(12.5)
                                            .color(if sel { GREEN_DARK } else { TEXT })
                                            .strong(),
                                    )
                                    .fill(if sel { GREEN_SOFT } else { Color32::TRANSPARENT })
                                    .stroke(Stroke::new(
                                        1.0_f32,
                                        if sel { GREEN } else { Color32::TRANSPARENT },
                                    ))
                                    .rounding(Rounding::same(8.0))
                                    .min_size(Vec2::new(col_w, 30.0));
                                    if ui.add_sized([col_w, 30.0], b).clicked() {
                                        nav_clicked = Some(tab);
                                    }
                                }
                            });
                            ui.add_space(4.0);
                        }
                        {
                            let sel = self.tab == Tab::Settings;
                            let b = egui::Button::new(
                                RichText::new("Cài đặt")
                                    .size(12.5)
                                    .color(if sel { GREEN_DARK } else { TEXT })
                                    .strong(),
                            )
                            .fill(if sel { GREEN_SOFT } else { Color32::TRANSPARENT })
                            .stroke(Stroke::new(
                                1.0_f32,
                                if sel { GREEN } else { Color32::TRANSPARENT },
                            ))
                            .rounding(Rounding::same(8.0))
                            .min_size(Vec2::new(ui.available_width(), 28.0));
                            if ui.add_sized([ui.available_width(), 28.0], b).clicked() {
                                nav_clicked = Some(Tab::Settings);
                            }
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

                        ui.add_space(8.0);
                        ui.separator();
                        ui.add_space(6.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("PHIÊN BẢN GAME").size(11.0).strong().color(MUTED));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(btn_soft("+ Thêm")).clicked() {
                                    self.new_name.clear();
                                    self.new_install_fps = false;
                                    self.show_create = true;
                                }
                            });
                        });
                        ui.add_space(6.0);
                    });

                // 2. Reserve fixed footer FIRST so it is never clipped or overlapped at any height/DPI
                egui::TopBottomPanel::bottom("side_footer")
                    .frame(egui::Frame::none().inner_margin(egui::Margin {
                        left: 0.0,
                        right: 0.0,
                        top: 6.0,
                        bottom: 2.0,
                    }))
                    .show_separator_line(true)
                    .show_inside(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(
                                RichText::new(format!("VN Launcher {}", APP_VERSION))
                                    .size(11.5)
                                    .strong()
                                    .color(GREEN_DARK),
                            );
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                ui.hyperlink_to(
                                    RichText::new("💬 Discord").size(11.5).strong(),
                                    "https://discord.gg/gmRfdF342s",
                                );
                            });
                        });
                        ui.add_space(2.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new("© 2026").size(11.0).color(MUTED));
                            ui.hyperlink_to(
                                RichText::new("Việt Anh (Vanh)").size(11.0).strong(),
                                "https://github.com/vietanh-1208",
                            );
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
                                            .fill(if sel { GREEN_MIST } else { WHITE })
                                            .rounding(Rounding::same(10.0))
                                            .inner_margin(egui::Margin::symmetric(10.0, 8.0))
                                            .stroke(Stroke::new(
                                                if sel { 1.5_f32 } else { 1.0_f32 },
                                                if sel { GREEN } else { BORDER },
                                            ))
                                            .show(ui, |ui| {
                                                ui.set_width(card_w);
                                                ui.set_max_width(card_w);
                                                ui.add(
                                                    egui::Label::new(
                                                        RichText::new(&inst.name).size(13.0).strong().color(TEXT),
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
                                                        .color(if sel { GREEN_DARK } else { MUTED }),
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
                            self.config.selected_instance_id = id;
                            self.needs_refresh = true;
                            self.optimize_loader_prompt_inst = None;
                            self.search_results.lock().map(|mut r| r.clear()).ok();
                            self.save();
                        }
                    });
            });
    }

    // ---------------- HOME ----------------
    fn home_tab(&mut self, ui: &mut egui::Ui, _ctx: &egui::Context) {
        let Some(inst_snapshot) = self.selected() else {
            card(ui, |ui| {
                title(ui, "Chào mừng đến với VN Launcher!");
                hint(ui, "Bạn chưa có phiên bản game nào. Tạo một phiên bản để bắt đầu chơi.");
                ui.add_space(8.0);
                if ui.add(btn_primary("+ Tạo phiên bản mới")).clicked() {
                    self.show_create = true;
                }
            });
            return;
        };
        let id = inst_snapshot.id.clone();
        let gd = self.game_dir(&id);
        let (has_dh, has_bobby, has_sodium) = match &self.cached_mods_flags {
            Some((cid, dh, bo, so)) if cid == &id => (*dh, *bo, *so),
            _ => {
                let dh = modrinth::has_mod(&gd, "distanthorizons");
                let bo = modrinth::has_mod(&gd, "bobby");
                let so = modrinth::has_mod(&gd, "sodium");
                self.cached_mods_flags = Some((id.clone(), dh, bo, so));
                (dh, bo, so)
            }
        };
        let versions = self.version_list();
        let busy = self.busy.load(Ordering::SeqCst);
        let mut save = false;
        let mut open: Option<PathBuf> = None;
        let mut install_dh = false;
        let mut install_bobby = false;
        let mut remove_1024 = false;
        let mut install_fps = false;
        let mut optimize_gfx = false;
        let mut ask_delete = false;
        let mut quick_join_srv: Option<String> = None;
        let hw = self.hardware.lock().map(|h| h.clone()).unwrap_or_default();
        let show_snap_before = self.config.show_snapshots;
        let mut show_snap = show_snap_before;

        // Live download / installation banner on Home tab
        if busy {
            let msg = self.status.lock().map(|s| s.clone()).unwrap_or_default();
            egui::Frame::none()
                .fill(GREEN_SOFT)
                .stroke(Stroke::new(1.5_f32, GREEN))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::symmetric(16.0, 12.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new(format!("Đang tải / cài đặt: {}", msg)).size(14.0).strong().color(GREEN_DEEP));
                    });
                });
            ui.add_space(12.0);
        }

        self.render_optimize_feedback_ui(ui, &inst_snapshot, busy);

        // Update available banner
        let upd_snap = self.update_state.lock().map(|u| u.clone()).unwrap_or(UpdateState::Idle);
        if let UpdateState::Available { version, download_url } = upd_snap {
            egui::Frame::none()
                .fill(GREEN_SOFT)
                .stroke(Stroke::new(1.5_f32, GREEN))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("🎉 Có bản cập nhật mới v{} trên GitHub!", version)).size(14.0).strong().color(GREEN_DEEP));
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_primary(&format!("⬇ Cập nhật ngay (v{})", version))).clicked() {
                                start_self_update(download_url, Arc::clone(&self.update_state), Arc::clone(&self.status));
                            }
                        });
                    });
                });
            ui.add_space(12.0);
        } else if matches!(upd_snap, UpdateState::Downloading) {
            egui::Frame::none()
                .fill(GREEN_SOFT)
                .stroke(Stroke::new(1.5_f32, GREEN))
                .rounding(Rounding::same(12.0))
                .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                .show(ui, |ui| {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(RichText::new("Đang tải bản cập nhật mới nhất và khởi động lại...").size(14.0).strong().color(GREEN_DEEP));
                    });
                });
            ui.add_space(12.0);
        }

        let news_snap = self.news.lock().map(|n| n.clone()).unwrap_or_default();
        card(ui, |ui| {
            ui.label(RichText::new(format!("📢 {}", news_snap.title)).size(15.0).strong().color(GREEN_DEEP));
            ui.add_space(2.0);
            ui.add(egui::Label::new(RichText::new(&news_snap.message).size(12.5).color(TEXT)).wrap());
            ui.add_space(8.0);
            ui.horizontal(|ui| {
                if !news_snap.featured_server_ip.trim().is_empty()
                    && ui
                        .add_enabled(!busy, btn_primary(&format!("🎮 Vào {}", news_snap.featured_server_name)))
                        .clicked()
                {
                    quick_join_srv = Some(news_snap.featured_server_ip.clone());
                }
                ui.add_space(6.0);
                ui.hyperlink_to(RichText::new("💬 Tham gia Discord").size(13.0).strong(), &news_snap.discord_url);
            });
        });
        ui.add_space(12.0);
        // Header
        card(ui, |ui| {
            ui.horizontal(|ui| {
                draw_logo(ui, 56.0);
                ui.add_space(8.0);
                ui.vertical(|ui| {
                    ui.label(RichText::new(&inst_snapshot.name).size(22.0).strong().color(TEXT));
                    ui.horizontal(|ui| {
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
            ui.add_space(12.0);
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
        ui.add_space(14.0);

        let Some(inst) = self.config.instances.iter_mut().find(|i| i.id == id) else { return };

        // General
        card(ui, |ui| {
            title(ui, "Thông tin phiên bản");
            ui.add_space(8.0);
            egui::Grid::new("general").num_columns(2).spacing([18.0, 12.0]).show(ui, |ui| {
                ui.label(RichText::new("Tên hiển thị").color(MUTED));
                if ui.add(egui::TextEdit::singleline(&mut inst.name).desired_width(280.0)).changed() {
                    save = true;
                }
                ui.end_row();

                ui.label(RichText::new("Phiên bản Minecraft").color(MUTED));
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

                ui.label(RichText::new("Bộ nạp mod").color(MUTED));
                ui.horizontal(|ui| {
                    for (ldr, lbl) in [
                        (ModLoader::Fabric, "Fabric (Nhanh nhất)"),
                        (ModLoader::NeoForge, "NeoForge"),
                        (ModLoader::Forge, "Forge"),
                        (ModLoader::Vanilla, "Vanilla (bản gốc)"),
                    ] {
                        if ui.selectable_value(&mut inst.loader, ldr, lbl).changed() {
                            save = true;
                        }
                    }
                });
                ui.end_row();
            });
            if inst.mc_version != inst_snapshot.mc_version && inst.loader == ModLoader::Fabric {
                let installed_mods = modrinth::list_installed(ContentKind::Mod, &gd);
                if !installed_mods.is_empty() {
                    let backup_dir = gd.join(format!("mods_backup_{}", inst_snapshot.mc_version));
                    let _ = fs::create_dir_all(&backup_dir);
                    for m in installed_mods {
                        if !m.is_dir {
                            let _ = fs::rename(&m.path, backup_dir.join(&m.name));
                        }
                    }
                    install_fps = true;
                }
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
        ui.add_space(14.0);

        // View distance / Bobby & DH (NOT auto-installed; shown with Download button)
        card(ui, |ui| {
            title(ui, "Mở khoá thanh Kết xuất & Tầm nhìn xa (tới 1024 đoạn)");
            if has_bobby || has_dh {
                if has_bobby {
                    hint(
                        ui,
                        "Đã tải Mod Bobby: Thanh \"Kh.cách kết xuất\" trong Cài đặt video của game đã được mở khoá vượt mốc 32 đoạn lên tới mức bạn chọn bên dưới.",
                    );
                } else {
                    hint(ui, "Đã tải Distant Horizons: Vẽ phần xa bằng mô hình giản lược (LOD). Giá trị càng lớn càng tốn CPU/RAM.");
                }
                ui.add_space(8.0);
                let mut dist_changed = false;
                ui.horizontal(|ui| {
                    for v in [64u32, 128, 256, 512, 1024] {
                        let sel = inst.lod_render_distance == v;
                        let b = egui::Button::new(RichText::new(format!("{} đoạn", v)).color(if sel { WHITE } else { GREEN_DARK }))
                            .fill(if sel { GREEN } else { GREEN_SOFT })
                            .stroke(Stroke::NONE)
                            .rounding(Rounding::same(8.0));
                        if ui.add(b).clicked() {
                            inst.lod_render_distance = v;
                            save = true;
                            dist_changed = true;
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
                    dist_changed = true;
                }
                if dist_changed && has_bobby {
                    optimizer::patch_bobby(&gd, inst.lod_render_distance);
                }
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
            egui::CollapsingHeader::new(RichText::new("Nâng cao").size(16.0).strong().color(TEXT))
                .id_salt("adv")
                .show(ui, |ui| {
                    egui::Grid::new("adv_grid").num_columns(2).spacing([18.0, 10.0]).show(ui, |ui| {
                        ui.label(RichText::new("Java riêng (tuỳ chọn)").color(MUTED));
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
                        ui.label(RichText::new("Tham số JVM thêm").color(MUTED));
                        if ui.add(egui::TextEdit::singleline(&mut inst.custom_jvm_args).desired_width(380.0)).changed() {
                            save = true;
                        }
                        ui.end_row();
                        ui.label(RichText::new("Tự vào server khi mở").color(MUTED));
                        if ui
                            .add(egui::TextEdit::singleline(&mut inst.quick_join_server).desired_width(260.0).hint_text("vd: play.server.vn"))
                            .changed()
                        {
                            save = true;
                        }
                        ui.end_row();
                        ui.label(RichText::new("Bộ dọn bộ nhớ").color(MUTED));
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
            ui.horizontal(|ui| {
                ui.vertical(|ui| {
                    ui.label(RichText::new("Xoá phiên bản này").size(15.0).strong().color(RED));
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
            self.launch(_ctx, Some(addr));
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

    let event_loop = EventLoopBuilder::<String>::with_user_event().build();
    let proxy = event_loop.create_proxy();
    let window = match WindowBuilder::new()
        .with_title("Đăng nhập Microsoft - VN Launcher")
        .with_inner_size(LogicalSize::new(500.0, 680.0))
        .build(&event_loop)
    {
        Ok(w) => w,
        Err(_) => std::process::exit(1),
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
        Err(_) => std::process::exit(1),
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
        setup_theme(&ctx);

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
                app.bottom_bar(c, app.busy.load(Ordering::SeqCst), false);
                app.sidebar(c);
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(BG).inner_margin(egui::Margin::symmetric(24.0, 20.0)))
                    .show(c, |ui| {
                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| match app.tab {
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
                app.bottom_bar(c, false, false);
                app.sidebar(c);
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().fill(BG).inner_margin(egui::Margin::symmetric(24.0, 20.0)))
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

        // Case A: Empty list across 960x600, 1120x720, 1920x1080 and DPI 100%, 125%, 150%
        {
            let ctx = egui::Context::default();
            setup_theme(&ctx);
            let mut app = make_app(Vec::new(), String::new());
            for &(w, h) in &[(960.0, 600.0), (1120.0, 720.0), (1920.0, 1080.0)] {
                for &ppp in &[1.0_f32, 1.25_f32, 1.5_f32] {
                    let mut texts = Vec::new();
                    for _ in 0..3 {
                        texts = run_at(&ctx, &mut app, w, h, ppp, vec![]);
                    }
                    assert_footer_unclipped(&texts, w, h, ppp, "empty");
                    assert!(texts.iter().any(|(t, _, _)| t.contains("Chưa có phiên bản nào")));
                }
            }
        }

        // Case B: Few instances (2 cards) — BOTH must be visible at 960x600 and 1120x720
        {
            let ctx = egui::Context::default();
            setup_theme(&ctx);
            let i1 = InstanceConfig::new("Minecraft 1.21.11", "1.21.11", ModLoader::Fabric);
            let i2 = InstanceConfig::new("Minecraft 26.3", "26.3", ModLoader::Fabric);
            let sel = i1.id.clone();
            let mut app = make_app(vec![i1, i2], sel);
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
            setup_theme(&ctx);
            let mut list = Vec::new();
            let long_name = "Siêu Phiên Bản Sinh Tồn Kỹ Thuật Rất Dài 1.21.1 Fabric Extreme Edition";
            list.push(InstanceConfig::new(long_name, "1.21.1", ModLoader::Fabric));
            for idx in 2..=15 {
                list.push(InstanceConfig::new(&format!("Instance {}", idx), "1.21.11", ModLoader::Fabric));
            }
            let sel = list[0].id.clone();
            let last_id = list[14].id.clone();
            let mut app = make_app(list, sel);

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
        }

        let _ = fs::remove_dir_all(&base);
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
}
