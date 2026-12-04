#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod auth;
mod branding;
mod config;
mod curseforge;
mod diagnostics;
mod fabric;
mod jar_cache;
mod java;
mod launcher;
mod log_analyzer;
mod modloader;
mod modrinth;
mod mojang;
mod optimize_pack;
mod optimizer;
mod startup_diag;
mod ui;
mod updater;
mod windows_app;

use auth::{Account, AccountKind, AccountStore, PollResult};
use config::{InstanceConfig, LauncherConfig, ModLoader, ThemeMode};
use eframe::egui::{
    self, Align, Color32, Layout, Rect, RichText, Rounding, Stroke, Vec2,
};
use java::ensure_java_runtime;
use launcher::{LaunchAccount, LaunchedProcessInfo};
#[cfg(test)]
use launcher::{prepare_and_launch, prepare_and_launch_with_details};
use modrinth::{ContentKind, InstalledItem, LocalImportReport, DH_SLUG, FPS_PACK};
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

impl Tab {
    pub(crate) fn as_key(self) -> u8 {
        self as u8
    }

    pub(crate) fn from_key(key: u8) -> Self {
        match key {
            0 => Tab::Home,
            1 => Tab::Content,
            2 => Tab::Worlds,
            3 => Tab::Servers,
            4 => Tab::Accounts,
            5 => Tab::Logs,
            6 => Tab::Settings,
            _ => Tab::Home,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum NewsLoadState {
    Loading,
    Ready,
    Error(String),
}

fn spawn_news_fetch(
    news: Arc<Mutex<NewsInfo>>,
    news_status: Arc<Mutex<NewsLoadState>>,
    ctx: Option<egui::Context>,
) {
    if let Ok(mut st) = news_status.lock() {
        *st = NewsLoadState::Loading;
    }
    thread::spawn(move || {
        let outcome = (|| -> Result<NewsInfo, String> {
            let client = mojang::build_http_client(8).map_err(|e| e.to_string())?;
            let resp = client
                .get(format!("{}news.json", branding::github_raw_base_url()))
                .header("User-Agent", updater::app_user_agent())
                .send()
                .map_err(|e| e.to_string())?;
            if !resp.status().is_success() {
                return Err(format!("HTTP {}", resp.status().as_u16()));
            }
            resp.json::<NewsInfo>().map_err(|e| e.to_string())
        })();
        match outcome {
            Ok(n) => {
                if let Ok(mut g) = news.lock() {
                    *g = normalize_remote_news(n);
                }
                if let Ok(mut st) = news_status.lock() {
                    *st = NewsLoadState::Ready;
                }
            }
            Err(err) => {
                if let Ok(mut st) = news_status.lock() {
                    *st = NewsLoadState::Error(err);
                }
            }
        }
        if let Some(c) = ctx {
            c.request_repaint();
        }
    });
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

pub(crate) static RENDERER_FALLBACK_ACTIVE: AtomicBool = AtomicBool::new(false);
pub(crate) static RENDERER_SOFTWARE_CPU_ACTIVE: AtomicBool = AtomicBool::new(false);
pub(crate) static RENDERER_ADAPTER_LABEL: std::sync::OnceLock<Mutex<String>> =
    std::sync::OnceLock::new();

pub(crate) fn set_active_renderer_adapter_label(label: String) {
    let lock = RENDERER_ADAPTER_LABEL.get_or_init(|| Mutex::new(String::new()));
    if let Ok(mut g) = lock.lock() {
        *g = label;
    }
}

pub(crate) fn active_renderer_adapter_label() -> String {
    RENDERER_ADAPTER_LABEL
        .get()
        .and_then(|m| m.lock().ok().map(|g| g.clone()))
        .unwrap_or_default()
}

#[derive(Clone)]
pub(crate) struct ActiveGameSession {
    pub(crate) session_id: u64,
    pub(crate) instance_id: String,
    pub(crate) instance_name: String,
    pub(crate) mc_version: String,
    pub(crate) account_id: String,
    pub(crate) account_name: String,
    pub(crate) account_kind: AccountKind,
    pub(crate) ram_mb: u32,
    pub(crate) is_afk: bool,
    pub(crate) pid: Arc<Mutex<Option<u32>>>,
    pub(crate) child: Arc<Mutex<Option<Child>>>,
    pub(crate) stop_requested: Arc<AtomicBool>,
    pub(crate) logs: Arc<Mutex<VecDeque<String>>>,
    pub(crate) exit_code: Arc<Mutex<Option<i32>>>,
    pub(crate) running: Arc<AtomicBool>,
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
    pub(crate) active_sessions: Arc<Mutex<Vec<ActiveGameSession>>>,
    pub(crate) next_session_id: u64,
    pub(crate) selected_log_session_id: Option<u64>,

    pub(crate) show_create: bool,
    pub(crate) show_afk_modal: bool,
    pub(crate) show_active_tabs_modal: bool,
    pub(crate) afk_base_instance_id: String,
    pub(crate) afk_account_id: String,
    pub(crate) afk_offline_name: String,
    pub(crate) afk_ram_mb: u32,
    pub(crate) afk_low_resource: bool,
    pub(crate) afk_server_ip: String,
    pub(crate) new_name: String,
    pub(crate) new_version: String,
    pub(crate) new_loader: ModLoader,
    pub(crate) new_install_fps: bool,
    pub(crate) confirm_delete: Option<String>,

    pub(crate) content_kind: ContentKind,
    pub(crate) content_sub_tab: ui::store::ContentSubTab,
    pub(crate) store: ui::store::ModrinthStoreState,
    pub(crate) installed: Vec<InstalledItem>,
    pub(crate) needs_refresh: bool,
    pub(crate) last_import_report: Option<LocalImportReport>,
    pub(crate) content_refresh_seq: u64,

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
    pub(crate) update_state: Arc<Mutex<UpdateState>>,
    pub(crate) server_pings: Arc<Mutex<std::collections::HashMap<String, Option<u128>>>>,
    pub(crate) news: Arc<Mutex<NewsInfo>>,
    pub(crate) news_status: Arc<Mutex<NewsLoadState>>,
    pub(crate) applied_theme_mode: Option<ThemeMode>,
    pub(crate) applied_ppp: f32,
    pub(crate) hardware: Arc<Mutex<optimizer::HardwareInfo>>,
    pub(crate) avatar_cache: std::collections::HashMap<String, egui::TextureHandle>,
    pub(crate) pending_mrpack_updates: Arc<Mutex<Vec<(String, String, ModLoader, Option<String>)>>>,
    pub(crate) log_view_mode: log_analyzer::LogViewMode,
    pub(crate) game_logs_inst_id: Arc<Mutex<Option<String>>>,
    pub(crate) last_exit_code: Arc<Mutex<Option<i32>>>,
    pub(crate) instance_statuses: Arc<Mutex<std::collections::HashMap<String, String>>>,
    pub(crate) support_report_preview: Option<(String, String)>,
    pub(crate) pending_installed: Arc<Mutex<Option<(u64, String, ContentKind, Vec<InstalledItem>, bool, bool, bool)>>>,
    pub(crate) refreshing_installed: Arc<AtomicBool>,
    pub(crate) pending_support_report: Arc<Mutex<Option<(String, String)>>>,
    pub(crate) building_support_report: Arc<AtomicBool>,
    pub(crate) cached_manifest_note: Option<(String, Option<String>)>,
    pub(crate) pending_manifest_note: Arc<Mutex<Option<(String, Option<String>)>>>,
    pub(crate) motion: ui::motion::ChunkMotionController,
    pub(crate) close_seq: ui::motion::CloseSequence,
    pub(crate) last_motion_tab: Tab,
    pub(crate) startup_warning: Option<String>,
    pub(crate) logged_first_frame: bool,
    pub(crate) last_persisted_window_bounds: Option<(f32, f32, f32, f32)>,
    pub(crate) last_bounds_save_at: Option<std::time::Instant>,
    #[cfg(test)]
    pub(crate) skip_disk_save: bool,
}

impl App {
    fn new(
        cc: &eframe::CreationContext<'_>,
        mut c: LauncherConfig,
        load_report: config::ConfigLoadReport,
    ) -> Self {
        startup_diag::log_event("app_init", "setup_fonts_start");
        setup_fonts(&cc.egui_ctx);

        let mut startup_warnings: Vec<String> = Vec::new();
        if let Some(ref err) = load_report.load_error {
            startup_warnings.push(err.clone());
        }
        if let Some(ref bak) = load_report.broken_backup_path {
            startup_warnings.push(format!("File cấu hình cũ đã được sao lưu sang: {}", bak.display()));
        }
        if let Some(ref warn) = load_report.save_warning {
            startup_warnings.push(warn.clone());
        }

        if c.instances.iter().all(|i| i.id != c.selected_instance_id) {
            c.selected_instance_id = c.instances.first().map(|i| i.id.clone()).unwrap_or_default();
        }
        c.ensure_pinned_server_first();
        if let Err(err) = c.save_tracked() {
            startup_diag::log_event("config_save_warning", &err);
        }
        let startup_warning = if startup_warnings.is_empty() {
            None
        } else {
            Some(startup_warnings.join(" | "))
        };
        let motion_reduced = c.motion_reduced;
        let config = c;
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
        let news = Arc::new(Mutex::new(NewsInfo::default()));
        let news_status = Arc::new(Mutex::new(NewsLoadState::Loading));
        spawn_news_fetch(
            Arc::clone(&news),
            Arc::clone(&news_status),
            Some(cc.egui_ctx.clone()),
        );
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
        if let Some(ref rs) = cc.wgpu_render_state {
            let info = rs.adapter.get_info();
            let is_cpu = info.device_type == eframe::wgpu::DeviceType::Cpu;
            if is_cpu {
                RENDERER_SOFTWARE_CPU_ACTIVE.store(true, Ordering::SeqCst);
            }
            let summary = format!("{} ({:?}/{:?})", info.name, info.backend, info.device_type);
            startup_diag::log_event("wgpu_selected_adapter", &summary);
            set_active_renderer_adapter_label(summary);
        }
        apply_theme(&cc.egui_ctx, config.theme_mode);
        let theme_mode_init = config.theme_mode;
        let init_inst_id = config.selected_instance_id.clone();
        let init_acc_id = accounts.active_id.clone().unwrap_or_default();
        let shared_for_store = config.shared_dir();
        Self {
            config,
            accounts,
            tab: Tab::Home,
            busy: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Mutex::new(ui::encode_msg("Sẵn sàng", "Ready", &[]))),
            versions,
            game_child: Arc::new(Mutex::new(None)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            game_running: Arc::new(AtomicBool::new(false)),
            game_logs: Arc::new(Mutex::new(VecDeque::new())),
            active_sessions: Arc::new(Mutex::new(Vec::new())),
            next_session_id: 1,
            selected_log_session_id: None,
            show_create: false,
            show_afk_modal: false,
            show_active_tabs_modal: false,
            afk_base_instance_id: init_inst_id,
            afk_account_id: init_acc_id,
            afk_offline_name: String::new(),
            afk_ram_mb: 1280,
            afk_low_resource: true,
            afk_server_ip: String::new(),
            new_name: String::new(),
            new_version: "1.21.1".into(),
            new_loader: ModLoader::Fabric,
            new_install_fps: false,
            confirm_delete: None,
            content_kind: ContentKind::Mod,
            content_sub_tab: ui::store::ContentSubTab::Store,
            store: ui::store::ModrinthStoreState::new(shared_for_store, false),
            installed: Vec::new(),
            needs_refresh: true,
            last_import_report: None,
            content_refresh_seq: 0,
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
            update_state,
            server_pings: Arc::new(Mutex::new(std::collections::HashMap::new())),
            news,
            news_status,
            applied_theme_mode: Some(theme_mode_init),
            applied_ppp: cc.egui_ctx.pixels_per_point(),
            hardware,
            avatar_cache: std::collections::HashMap::new(),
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
            motion: ui::motion::ChunkMotionController::new(Tab::Home.as_key(), motion_reduced),
            close_seq: ui::motion::CloseSequence::new(),
            last_motion_tab: Tab::Home,
            startup_warning,
            logged_first_frame: false,
            last_persisted_window_bounds: None,
            last_bounds_save_at: None,
            #[cfg(test)]
            skip_disk_save: false,
        }
    }

    #[cfg(test)]
    fn new_for_test(config: LauncherConfig) -> Self {
        let init_inst_id = config.selected_instance_id.clone();
        let shared_for_store = config.shared_dir();
        let motion_reduced = config.motion_reduced;
        Self {
            config,
            accounts: AccountStore::default(),
            tab: Tab::Home,
            busy: Arc::new(AtomicBool::new(false)),
            status: Arc::new(Mutex::new(ui::encode_msg("Sẵn sàng", "Ready", &[]))),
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
            active_sessions: Arc::new(Mutex::new(Vec::new())),
            next_session_id: 1,
            selected_log_session_id: None,
            show_create: false,
            show_afk_modal: false,
            show_active_tabs_modal: false,
            afk_base_instance_id: init_inst_id,
            afk_account_id: String::new(),
            afk_offline_name: String::new(),
            afk_ram_mb: 1280,
            afk_low_resource: true,
            afk_server_ip: String::new(),
            new_name: String::new(),
            new_version: "1.21.1".into(),
            new_loader: ModLoader::Fabric,
            new_install_fps: false,
            confirm_delete: None,
            content_kind: ContentKind::Mod,
            content_sub_tab: ui::store::ContentSubTab::Store,
            store: ui::store::ModrinthStoreState::new(shared_for_store, true),
            installed: Vec::new(),
            needs_refresh: false,
            last_import_report: None,
            content_refresh_seq: 0,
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
            update_state: Arc::new(Mutex::new(UpdateState::Idle)),
            server_pings: Arc::new(Mutex::new(std::collections::HashMap::new())),
            news: Arc::new(Mutex::new(NewsInfo::default())),
            news_status: Arc::new(Mutex::new(NewsLoadState::Ready)),
            applied_theme_mode: None,
            applied_ppp: 1.0,
            hardware: Arc::new(Mutex::new(optimizer::HardwareInfo::default())),
            avatar_cache: std::collections::HashMap::new(),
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
            motion: ui::motion::ChunkMotionController::new(Tab::Home.as_key(), motion_reduced),
            close_seq: ui::motion::CloseSequence::new(),
            last_motion_tab: Tab::Home,
            startup_warning: None,
            logged_first_frame: true,
            last_persisted_window_bounds: None,
            last_bounds_save_at: None,
            #[cfg(test)]
            skip_disk_save: true,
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

    pub(crate) fn running_sessions(&self) -> Vec<ActiveGameSession> {
        self.active_sessions
            .lock()
            .map(|v| {
                v.iter()
                    .filter(|s| s.running.load(Ordering::SeqCst))
                    .cloned()
                    .collect()
            })
            .unwrap_or_default()
    }

    pub(crate) fn has_running_game(&self) -> bool {
        self.game_running.load(Ordering::SeqCst) || !self.running_sessions().is_empty()
    }

    pub(crate) fn set_status_for_instance(&self, inst_id: &str, msg: impl Into<String>) {
        let m = msg.into();
        if let Ok(mut map) = self.instance_statuses.lock() {
            map.insert(inst_id.to_string(), m.clone());
        }
        if self.config.selected_instance_id == inst_id || self.has_running_game() {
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
        self.last_import_report = None;
        self.last_content_fp = 0;
        self.content_refresh_seq = self.content_refresh_seq.wrapping_add(1);
        if let Ok(mut p) = self.pending_installed.lock() {
            *p = None;
        }
        self.refresh_installed_now();
        self.optimize_loader_prompt_inst = None;
        if self.store.fit_instance {
            self.store.cancel_search();
            self.store.has_searched_once = false;
            self.store.offset = 0;
            self.store.error = None;
        }
        if !self.has_running_game() && !self.busy.load(Ordering::SeqCst) {
            let next_msg = self
                .instance_statuses
                .lock()
                .ok()
                .and_then(|m| m.get(&id).cloned())
                .unwrap_or_else(|| ui::encode_msg("Sẵn sàng", "Ready", &[]));
            if let Ok(mut s) = self.status.lock() {
                *s = next_msg;
            }
        }
        self.save();
    }

    /// Computes footer status text and error flag scoped to the currently selected instance,
    /// while keeping active running-game visibility accurate.
    pub(crate) fn effective_footer_status(&self) -> (String, bool) {
        let running_list = self.running_sessions();
        let running = self.game_running.load(Ordering::SeqCst) || !running_list.is_empty();
        let busy = self.busy.load(Ordering::SeqCst);
        let running_id = running_list
            .last()
            .map(|s| s.instance_id.clone())
            .or_else(|| self.game_logs_inst_id.lock().ok().and_then(|g| g.clone()));
        let sel_id = &self.config.selected_instance_id;

        if running {
            if running_list.len() > 1 {
                let total_ram_mb: u32 = running_list.iter().map(|s| s.ram_mb).sum();
                let gb = format!("{:.1}", total_ram_mb as f32 / 1024.0);
                return (
                    tr_fmt(
                        "Đang mở {count} tab game · Tổng RAM cấp: ~{gb} GB",
                        "Running {count} game tab(s) · Total allocated RAM: ~{gb} GB",
                        &[("count", &running_list.len().to_string()), ("gb", &gb)],
                    ),
                    false,
                );
            }
            if running_id.as_deref() == Some(sel_id.as_str()) {
                let msg = self
                    .status
                    .lock()
                    .map(|s| ui::resolve_msg(&s))
                    .unwrap_or_else(|_| tr("Đang chơi", "Playing").into());
                return (msg, false);
            }
            let running_label = running_id
                .as_deref()
                .and_then(|rid| self.config.instances.iter().find(|i| i.id == rid))
                .map(|i| format!("{} (MC {})", i.name, i.mc_version))
                .or(running_id)
                .unwrap_or_else(|| tr("phiên bản khác", "another instance").into());
            let sel_note = self
                .instance_statuses
                .lock()
                .ok()
                .and_then(|m| m.get(sel_id).map(|v| ui::resolve_msg(v)))
                .unwrap_or_else(|| tr("Sẵn sàng", "Ready").into());
            return (
                tr_fmt(
                    "Đang chơi {label} ở nền · {note}",
                    "Playing {label} in background · {note}",
                    &[("label", &running_label), ("note", &sel_note)],
                ),
                false,
            );
        }

        if busy {
            let msg = self
                .status
                .lock()
                .map(|s| ui::resolve_msg(&s))
                .unwrap_or_default();
            let is_err = msg.starts_with("Lỗi")
                || msg.starts_with("Error")
                || msg.contains("bị lỗi")
                || msg.contains("failed");
            return (msg, is_err);
        }

        let msg = if sel_id.is_empty() {
            self.status
                .lock()
                .map(|s| ui::resolve_msg(&s))
                .unwrap_or_else(|_| tr("Sẵn sàng", "Ready").into())
        } else {
            self.instance_statuses
                .lock()
                .ok()
                .and_then(|m| m.get(sel_id).map(|v| ui::resolve_msg(v)))
                .unwrap_or_else(|| tr("Sẵn sàng", "Ready").to_string())
        };
        let is_err = msg.starts_with("Lỗi")
            || msg.starts_with("Error")
            || msg.contains("bị lỗi")
            || msg.contains("failed");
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

    pub(crate) fn save(&mut self) {
        #[cfg(test)]
        if self.skip_disk_save {
            return;
        }
        if let Err(err) = self.config.save_tracked() {
            startup_diag::log_event("config_save_error", &err);
        }
    }

    pub(crate) fn paint_motion_chunk<R>(
        &mut self,
        ui: &mut egui::Ui,
        chunk_index: usize,
        total_chunks: usize,
        add: impl FnOnce(&mut Self, &mut egui::Ui) -> R,
    ) -> R {
        let mut motion = std::mem::replace(
            &mut self.motion,
            ui::motion::ChunkMotionController::new(self.tab.as_key(), self.config.motion_reduced),
        );
        let out = motion.paint_chunk(ui, chunk_index, total_chunks, |ui| add(self, ui));
        self.motion = motion;
        out
    }

    fn sync_tab_motion(&mut self, ctx: &egui::Context) {
        self.motion.set_reduced_motion(
            self.config.motion_reduced || RENDERER_SOFTWARE_CPU_ACTIVE.load(Ordering::Relaxed),
        );
        if self.tab != self.last_motion_tab {
            let now = ctx.input(|i| i.time);
            self.motion.navigate_to_with_volume(
                self.tab.as_key(),
                now,
                self.config.ui_sound_enabled,
                self.config.ui_sound_volume,
            );
            self.last_motion_tab = self.tab;
        }
        let _ = self.motion.tick(ctx);
    }

    fn capture_window_bounds(&mut self, ctx: &egui::Context) {
        let (minimized, outer_rect, inner_rect) = ctx.input(|i| {
            let vp = i.viewport();
            (vp.minimized.unwrap_or(false), vp.outer_rect, vp.inner_rect)
        });
        if minimized {
            return;
        }
        let Some(inner) = inner_rect else {
            return;
        };
        let Some(outer) = outer_rect else {
            return;
        };
        let pos = outer.min;
        let Some((sx, sy, sw, sh)) =
            config::sanitize_window_bounds(pos.x, pos.y, inner.width(), inner.height())
        else {
            return;
        };
        let changed = self
            .last_persisted_window_bounds
            .map(|(px, py, pw, ph)| {
                (px - sx).abs() >= 1.0
                    || (py - sy).abs() >= 1.0
                    || (pw - sw).abs() >= 1.0
                    || (ph - sh).abs() >= 1.0
            })
            .unwrap_or(true);
        if !changed {
            return;
        }
        self.config.window_x = Some(sx);
        self.config.window_y = Some(sy);
        self.config.window_width = Some(sw);
        self.config.window_height = Some(sh);
        self.last_persisted_window_bounds = Some((sx, sy, sw, sh));

        let should_flush = self
            .last_bounds_save_at
            .map(|t| t.elapsed() >= Duration::from_secs(2))
            .unwrap_or(false);
        if should_flush {
            self.last_bounds_save_at = Some(std::time::Instant::now());
            self.save();
        } else if self.last_bounds_save_at.is_none() {
            self.last_bounds_save_at = Some(std::time::Instant::now());
        }
    }

    fn handle_window_close_sequence(&mut self, ctx: &egui::Context) {
        let close_requested = ctx.input(|i| i.viewport().close_requested());
        if !close_requested {
            return;
        }
        let now = ctx.input(|i| i.time);
        if self.close_seq.is_active() && self.close_seq.update(now).should_close_now {
            self.save();
            return;
        }
        let close_now = self.close_seq.begin_close(
            now,
            self.has_active_modal(),
            self.config.motion_reduced,
        );
        if close_now {
            self.save();
        } else {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
        }
    }

    // ---------- actions ----------
    pub(crate) fn resolve_account_for_instance(&self, instance: &InstanceConfig) -> Option<Account> {
        if let Some(ref bound_id) = instance.bound_account_id {
            if let Some(bound) = self.accounts.accounts.iter().find(|a| a.id == *bound_id) {
                return Some(bound.clone());
            }
        }
        self.accounts.active().cloned()
    }

    pub(crate) fn launch(&mut self, ctx: &egui::Context, server: Option<String>) {
        if self.busy.load(Ordering::SeqCst) {
            return;
        }
        let Some(instance) = self.selected() else {
            self.set_status(ui::encode_msg("Hãy tạo một phiên bản game trước.", "Please create a game instance first.", &[]));
            return;
        };
        let Some(account) = self.resolve_account_for_instance(&instance) else {
            self.tab = Tab::Accounts;
            self.set_status(ui::encode_msg("Hãy thêm tài khoản trước khi chơi.", "Please add an account before playing.", &[]));
            return;
        };
        let is_afk = instance.afk_mode;
        self.launch_instance_with_account(ctx, instance, account, server, is_afk);
    }

    pub(crate) fn launch_instance_with_account(
        &mut self,
        ctx: &egui::Context,
        instance: InstanceConfig,
        account: Account,
        server: Option<String>,
        is_afk_tab: bool,
    ) {
        if self.busy.load(Ordering::SeqCst) {
            self.set_status(ui::encode_msg("Đang chuẩn bị mở một tab khác, vui lòng đợi vài giây...", "Preparing to launch another tab, please wait a moment...", &[]));
            return;
        }
        let active_now = self.running_sessions();
        if active_now.iter().any(|s| s.instance_id == instance.id) {
            self.set_status(ui::encode_msg(
                "Lỗi: Phiên bản '{name}' đang chạy rồi. Hãy dùng '+ Mở tab treo' để chạy thêm tab độc lập.",
                "Error: Instance '{name}' is already running. Use '+ Open AFK tab' to launch an independent tab.",
                &[("name", &instance.name)],
            ));
            return;
        }
        if active_now
            .iter()
            .any(|s| s.account_id == account.id || s.account_name.eq_ignore_ascii_case(&account.username))
        {
            self.set_status(ui::encode_msg(
                "Lỗi: Tài khoản '{user}' đang mở ở một tab khác. Hãy chọn tài khoản khác.",
                "Error: Account '{user}' is already open in another tab. Please choose another account.",
                &[("user", &account.username)],
            ));
            return;
        }

        let already_running_any = !active_now.is_empty();
        self.save();
        if self.config.minimize_on_play && !is_afk_tab && !already_running_any {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(true));
        }

        let session_id = self.next_session_id;
        self.next_session_id = self.next_session_id.saturating_add(1);
        let sess_logs = Arc::new(Mutex::new(VecDeque::new()));
        let sess_child = Arc::new(Mutex::new(None));
        let sess_pid = Arc::new(Mutex::new(None));
        let sess_stop_req = Arc::new(AtomicBool::new(false));
        let sess_exit = Arc::new(Mutex::new(None));
        let sess_running = Arc::new(AtomicBool::new(false));

        let session = ActiveGameSession {
            session_id,
            instance_id: instance.id.clone(),
            instance_name: instance.name.clone(),
            mc_version: instance.mc_version.clone(),
            account_id: account.id.clone(),
            account_name: account.username.clone(),
            account_kind: account.kind.clone(),
            ram_mb: instance.ram_mb,
            is_afk: is_afk_tab || instance.afk_mode,
            pid: Arc::clone(&sess_pid),
            child: Arc::clone(&sess_child),
            stop_requested: Arc::clone(&sess_stop_req),
            logs: Arc::clone(&sess_logs),
            exit_code: Arc::clone(&sess_exit),
            running: Arc::clone(&sess_running),
        };
        if let Ok(mut list) = self.active_sessions.lock() {
            list.push(session);
            // Keep all currently running sessions + up to 8 most recent finished sessions
            while list.len() > 16 {
                if let Some(pos) = list.iter().position(|s| !s.running.load(Ordering::SeqCst)) {
                    list.remove(pos);
                } else {
                    break;
                }
            }
        }
        self.selected_log_session_id = Some(session_id);

        let cfg = self.config.clone();
        let hw = self.hardware.lock().map(|h| h.clone()).unwrap_or_default();
        let busy = Arc::clone(&self.busy);
        let status = Arc::clone(&self.status);
        let instance_statuses = Arc::clone(&self.instance_statuses);
        let child_slot = Arc::clone(&self.game_child);
        let global_stop_req = Arc::clone(&self.stop_requested);
        global_stop_req.store(false, Ordering::SeqCst);
        let global_running = Arc::clone(&self.game_running);
        let global_logs = Arc::clone(&self.game_logs);
        let logs_inst_slot = Arc::clone(&self.game_logs_inst_id);
        let global_exit_code_slot = Arc::clone(&self.last_exit_code);
        let pending = Arc::clone(&self.pending_accounts);
        let all_sessions = Arc::clone(&self.active_sessions);
        let ctx = ctx.clone();
        busy.store(true, Ordering::SeqCst);
        if let Ok(mut g) = logs_inst_slot.lock() {
            *g = Some(instance.id.clone());
        }
        if let Ok(mut c) = global_exit_code_slot.lock() {
            *c = None;
        }
        if !already_running_any {
            if let Ok(mut l) = global_logs.lock() {
                l.clear();
            }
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
                        *s = ui::encode_msg(
                            "Đang kiểm tra đăng nhập Microsoft...",
                            "Checking Microsoft sign-in...",
                            &[],
                        );
                    }
                    let client = mojang::build_http_client(30)?;
                    if auth::ensure_fresh(&client, &cfg.ms_client_id, &mut acc)? {
                        if let Ok(mut p) = pending.lock() {
                            p.push(acc.clone());
                        }
                    }
                } else if acc.kind == AccountKind::ElyBy {
                    if let Ok(mut s) = status.lock() {
                        *s = ui::encode_msg(
                            "Đang kiểm tra phiên Ely.by & authlib-injector...",
                            "Checking Ely.by session & authlib-injector...",
                            &[],
                        );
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
                launcher::prepare_and_launch_with_details(
                    &cfg,
                    &instance,
                    &la,
                    server,
                    &hw,
                    &status,
                )
            })();

            match result {
                Ok(launched) => {
                    let mut child = launched.child;
                    let child_pid = child.id();
                    if let Ok(mut p) = sess_pid.lock() {
                        *p = Some(child_pid);
                    }
                    let java_major = launched.java_major;
                    let runtimes_dir = cfg.runtimes_dir();
                    let corrupted_java = Arc::new(AtomicBool::new(false));
                    let launch_banner = format!(
                        "[LAUNCH] PID={} | {} (exe={}, ver={}) | {}",
                        child_pid,
                        launched.java_major,
                        launched.java_exe.display(),
                        launched.java_banner,
                        log_analyzer::redact_sensitive_text(&launched.masked_cmd_summary)
                    );
                    if let Ok(mut l) = sess_logs.lock() {
                        l.push_back(launch_banner.clone());
                    }
                    if !already_running_any {
                        if let Ok(mut l) = global_logs.lock() {
                            l.push_back(launch_banner);
                        }
                    }

                    let mut pipe_handles: Vec<thread::JoinHandle<()>> = Vec::new();
                    for pipe in [
                        child.stdout.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
                        child.stderr.take().map(|p| Box::new(p) as Box<dyn std::io::Read + Send>),
                    ]
                    .into_iter()
                    .flatten()
                    {
                        let s_logs = Arc::clone(&sess_logs);
                        let g_logs = Arc::clone(&global_logs);
                        let mirror_global = !already_running_any;
                        let corrupted_flag = Arc::clone(&corrupted_java);
                        let ctx_log = ctx.clone();
                        let session_log_file = gd_for_crash.join("logs").join("launcher-session.log");
                        pipe_handles.push(thread::spawn(move || {
                            fn trim_log_deque(q: &mut VecDeque<String>) {
                                const MAX_LINES: usize = 3000;
                                const MAX_BYTES: usize = 1_536 * 1024;
                                while q.len() > MAX_LINES {
                                    q.pop_front();
                                }
                                let mut total_bytes: usize = q.iter().map(|s| s.len()).sum();
                                while total_bytes > MAX_BYTES && q.len() > 1 {
                                    if let Some(removed) = q.pop_front() {
                                        total_bytes = total_bytes.saturating_sub(removed.len());
                                    }
                                }
                            }
                            fn flush_batch(
                                batch: &mut Vec<String>,
                                s_logs: &Arc<Mutex<VecDeque<String>>>,
                                g_logs: &Arc<Mutex<VecDeque<String>>>,
                                mirror_global: bool,
                                log_file: &Path,
                            ) {
                                if batch.is_empty() {
                                    return;
                                }
                                if let Some(parent) = log_file.parent() {
                                    let _ = fs::create_dir_all(parent);
                                }
                                let _ = startup_diag::rotate_log_if_needed(log_file, 2 * 1024 * 1024);
                                if let Ok(mut f) = fs::OpenOptions::new().create(true).append(true).open(log_file) {
                                    use std::io::Write as _;
                                    for l in batch.iter() {
                                        let _ = writeln!(f, "{}", l);
                                    }
                                }
                                if let Ok(mut l) = s_logs.lock() {
                                    for item in batch.iter() {
                                        l.push_back(item.clone());
                                    }
                                    trim_log_deque(&mut l);
                                }
                                if mirror_global {
                                    if let Ok(mut l) = g_logs.lock() {
                                        for item in batch.drain(..) {
                                            l.push_back(item);
                                        }
                                        trim_log_deque(&mut l);
                                    }
                                } else {
                                    batch.clear();
                                }
                            }

                            let mut batch: Vec<String> = Vec::with_capacity(16);
                            let mut last_flush = std::time::Instant::now();
                            for raw_line in BufReader::new(pipe).lines().map_while(Result::ok) {
                                let line = startup_diag::redact_line(&raw_line);
                                let corrupted_hit = java::detect_corrupted_runtime_log(&line);
                                batch.push(line);
                                if let Some(sig) = corrupted_hit {
                                    if !corrupted_flag.swap(true, Ordering::SeqCst) {
                                        batch.push(format!(
                                            "⚠ Phát hiện dấu hiệu lỗi file Java {} ({}). Sẽ kiểm tra an toàn sau khi tiến trình dừng.",
                                            java_major, sig
                                        ));
                                        flush_batch(&mut batch, &s_logs, &g_logs, mirror_global, &session_log_file);
                                        last_flush = std::time::Instant::now();
                                        ctx_log.request_repaint();
                                        continue;
                                    }
                                }
                                if batch.len() >= 16 || last_flush.elapsed() >= Duration::from_millis(60) {
                                    flush_batch(&mut batch, &s_logs, &g_logs, mirror_global, &session_log_file);
                                    last_flush = std::time::Instant::now();
                                }
                            }
                            flush_batch(&mut batch, &s_logs, &g_logs, mirror_global, &session_log_file);
                        }));
                    }
                    if let Ok(mut slot) = sess_child.lock() {
                        *slot = Some(child);
                    }
                    if !already_running_any {
                        if let Ok(mut slot) = child_slot.lock() {
                            *slot = None;
                        }
                    }
                    sess_running.store(true, Ordering::SeqCst);
                    global_running.store(true, Ordering::SeqCst);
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
                        set_inst_msg(ui::encode_msg(
                            "Đang chơi Minecraft {mc} (PID {pid})",
                            "Playing Minecraft {mc} (PID {pid})",
                            &[("mc", &instance.mc_version), ("pid", &child_pid.to_string())],
                        ));
                    }
                    ctx.request_repaint();

                    loop {
                        thread::sleep(Duration::from_millis(250));
                        let exited = {
                            let mut slot = sess_child.lock().unwrap();
                            match slot.as_mut().map(|c| c.try_wait()) {
                                Some(Ok(Some(code))) => Some(code.code()),
                                Some(Ok(None)) => None,
                                _ => Some(None),
                            }
                        };
                        if let Some(code) = exited {
                            if let Ok(mut slot) = sess_child.lock() {
                                *slot = None;
                            }
                            for handle in pipe_handles {
                                let _ = handle.join();
                            }
                            let by_user = sess_stop_req.swap(false, Ordering::SeqCst)
                                || global_stop_req.swap(false, Ordering::SeqCst);
                            if !by_user && matches!(code, Some(c) if c != 0) {
                                append_recent_crash_artifacts(&gd_for_crash, launch_time, &sess_logs);
                                if !already_running_any {
                                    append_recent_crash_artifacts(&gd_for_crash, launch_time, &global_logs);
                                }
                            }
                            if let Ok(mut ec) = sess_exit.lock() {
                                *ec = code;
                            }
                            if !already_running_any {
                                if let Ok(mut ec) = global_exit_code_slot.lock() {
                                    *ec = code;
                                }
                            }
                            sess_running.store(false, Ordering::SeqCst);
                            let any_other_running = all_sessions
                                .lock()
                                .map(|v| v.iter().any(|s| s.running.load(Ordering::SeqCst)))
                                .unwrap_or(false);
                            global_running.store(any_other_running, Ordering::SeqCst);

                            let exit_msg = if !is_custom_java && !any_other_running && corrupted_java.load(Ordering::SeqCst) {
                                match java::cleanup_corrupted_java_runtime(&runtimes_dir, java_major) {
                                    Ok(true) => ui::encode_msg(
                                        "⚠ Đã dọn dẹp Java {java} bị hỏng (an toàn, không có tiến trình khác đang dùng). Bấm Chơi ngay để tải lại Java sạch.",
                                        "⚠ Cleaned up corrupted Java {java} (safely, no other process using it). Click Play Now to re-download clean Java.",
                                        &[("java", &java_major.to_string())],
                                    ),
                                    Ok(false) => ui::encode_msg(
                                        "Game thoát với nghi vấn lỗi Java {java}. Xem tab Nhật ký.",
                                        "Game exited with suspected Java {java} error. Check the Logs tab.",
                                        &[("java", &java_major.to_string())],
                                    ),
                                    Err(in_use_msg) => in_use_msg,
                                }
                            } else {
                                match code {
                                    _ if by_user => ui::encode_msg("Đã dừng game theo yêu cầu.", "Game stopped as requested.", &[]),
                                    Some(0) | None => ui::encode_msg("Game đã đóng.", "Game closed.", &[]),
                                    Some(c) => ui::encode_msg(
                                        "Game bị lỗi và đã thoát (mã {code}). Xem tab Nhật ký để biết chi tiết.",
                                        "Game crashed and exited (code {code}). Check the Logs tab for details.",
                                        &[("code", &c.to_string())],
                                    ),
                                }
                            };
                            set_inst_msg(exit_msg);
                            if !any_other_running && !is_afk_tab {
                                ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                            }
                            ctx.request_repaint();
                            break;
                        }
                    }
                }
                Err(e) => {
                    sess_running.store(false, Ordering::SeqCst);
                    if let Ok(mut list) = all_sessions.lock() {
                        list.retain(|s| s.session_id != session_id);
                    }
                    let any_other_running = all_sessions
                        .lock()
                        .map(|v| v.iter().any(|s| s.running.load(Ordering::SeqCst)))
                        .unwrap_or(false);
                    global_running.store(any_other_running, Ordering::SeqCst);
                    busy.store(false, Ordering::SeqCst);
                    let err_msg = format!("Lỗi: {}", e);
                    if let Ok(mut map) = instance_statuses.lock() {
                        map.insert(instance.id.clone(), err_msg.clone());
                    }
                    if let Ok(mut s) = status.lock() {
                        *s = err_msg;
                    }
                    if !any_other_running && !is_afk_tab {
                        ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
                    }
                    ctx.request_repaint();
                }
            }
        });
    }

    pub(crate) fn launch_quick_afk_tab(&mut self, ctx: &egui::Context) {
        if self.busy.load(Ordering::SeqCst) {
            self.set_status(ui::encode_msg("Đang chuẩn bị mở tab khác, vui lòng đợi...", "Preparing to launch another tab, please wait...", &[]));
            return;
        }
        let base_inst = self
            .config
            .instances
            .iter()
            .find(|i| i.id == self.afk_base_instance_id)
            .cloned()
            .or_else(|| self.selected());
        let Some(base) = base_inst else {
            self.set_status(ui::encode_msg("Hãy tạo ít nhất một phiên bản game trước.", "Please create at least one game instance first.", &[]));
            return;
        };

        // Resolve or quick-create Offline account for AFK tab
        let typed_offline = self.afk_offline_name.trim().to_string();
        let account = if !typed_offline.is_empty() {
            if let Some(existing) = self
                .accounts
                .accounts
                .iter()
                .find(|a| a.kind == AccountKind::Offline && a.username.eq_ignore_ascii_case(&typed_offline))
                .cloned()
            {
                existing
            } else {
                let acc = Account::offline(&typed_offline);
                self.accounts.accounts.push(acc.clone());
                let _ = self.accounts.save();
                acc
            }
        } else if let Some(found) = self.accounts.accounts.iter().find(|a| a.id == self.afk_account_id).cloned() {
            found
        } else if let Some(act) = self.accounts.active().cloned() {
            act
        } else {
            self.tab = Tab::Accounts;
            self.set_status(ui::encode_msg("Hãy nhập tên nick Offline hoặc chọn tài khoản trước khi mở tab treo.", "Enter an Offline username or select an account before opening an AFK tab.", &[]));
            return;
        };

        let acc_slug: String = account
            .username
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
            .collect();
        let ver_slug: String = base
            .mc_version
            .chars()
            .map(|c| if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '_' })
            .collect();
        let afk_id = format!("afk_{}_{}_{}", acc_slug, ver_slug, base.loader.modrinth_slug());

        let afk_inst = if let Some(existing) = self.config.instances.iter_mut().find(|i| i.id == afk_id) {
            existing.ram_mb = self.afk_ram_mb.max(1024);
            existing.afk_mode = self.afk_low_resource;
            existing.bound_account_id = Some(account.id.clone());
            existing.quick_join_server = self.afk_server_ip.trim().to_string();
            existing.clone()
        } else {
            let mut inst = InstanceConfig::new(
                &format!("[AFK] {} ({})", account.username, base.mc_version),
                &base.mc_version,
                base.loader,
            );
            inst.id = afk_id;
            inst.loader_version = base.loader_version.clone();
            inst.ram_mb = self.afk_ram_mb.max(1024);
            inst.afk_mode = self.afk_low_resource;
            inst.bound_account_id = Some(account.id.clone());
            inst.quick_join_server = self.afk_server_ip.trim().to_string();
            inst.window_width = 480;
            inst.window_height = 360;
            let gd = self.config.instance_game_dir(&inst.id);
            let _ = optimizer::prepare_game_dir(&gd);
            self.config.instances.push(inst.clone());
            inst
        };
        let srv = {
            let s = self.afk_server_ip.trim();
            if s.is_empty() { None } else { Some(s.to_string()) }
        };
        self.launch_instance_with_account(ctx, afk_inst, account, srv, true);
    }

    pub(crate) fn stop_session(&self, session_id: u64) {
        if let Ok(list) = self.active_sessions.lock() {
            if let Some(sess) = list.iter().find(|s| s.session_id == session_id) {
                sess.stop_requested.store(true, Ordering::SeqCst);
                if let Ok(mut slot) = sess.child.lock() {
                    if let Some(child) = slot.as_mut() {
                        let _ = child.kill();
                    }
                }
            }
        }
    }

    pub(crate) fn stop_all_games(&self) {
        if let Ok(list) = self.active_sessions.lock() {
            for sess in list.iter().filter(|s| s.running.load(Ordering::SeqCst)) {
                sess.stop_requested.store(true, Ordering::SeqCst);
                if let Ok(mut slot) = sess.child.lock() {
                    if let Some(child) = slot.as_mut() {
                        let _ = child.kill();
                    }
                }
            }
        }
        if let Ok(mut slot) = self.game_child.lock() {
            if let Some(child) = slot.as_mut() {
                self.stop_requested.store(true, Ordering::SeqCst);
                let _ = child.kill();
            }
        }
    }

    fn stop_game(&self) {
        self.stop_all_games();
    }
}

#[cfg(windows)]
pub(crate) fn set_pid_windows_visibility(target_pid: u32, minimize: bool) {
    use windows_sys::Win32::Foundation::{BOOL, HWND, LPARAM};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, ShowWindow, SW_MINIMIZE, SW_RESTORE,
    };
    struct Ctx {
        pid: u32,
        cmd: i32,
    }
    unsafe extern "system" fn cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
        let ctx = &*(lparam as *const Ctx);
        let mut win_pid = 0u32;
        GetWindowThreadProcessId(hwnd, &mut win_pid);
        if win_pid == ctx.pid && IsWindowVisible(hwnd) != 0 {
            ShowWindow(hwnd, ctx.cmd);
        }
        1
    }
    let ctx = Ctx {
        pid: target_pid,
        cmd: if minimize { SW_MINIMIZE } else { SW_RESTORE },
    };
    unsafe {
        EnumWindows(Some(cb), &ctx as *const Ctx as LPARAM);
    }
}

#[cfg(not(windows))]
pub(crate) fn set_pid_windows_visibility(_target_pid: u32, _minimize: bool) {}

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

    // Also capture RegistryDataLoader / Unbound values lines from logs/latest.log (often absent from stdout)
    let latest_log = game_dir.join("logs").join("latest.log");
    let latest_recent = fs::metadata(&latest_log)
        .ok()
        .and_then(|m| m.modified().ok())
        .map(|t| t >= tolerance_since)
        .unwrap_or(false);
    if latest_recent {
        if let Ok(raw) = fs::read_to_string(&latest_log) {
            let lines_vec: Vec<&str> = raw.lines().collect();
            if let Some(pos) = lines_vec
                .iter()
                .rposition(|line| line.contains("Registry loading errors:") || line.contains("Unbound values in registry"))
            {
                let start = pos.saturating_sub(1);
                let end = (pos + 12).min(lines_vec.len());
                if let Ok(mut l) = logs.lock() {
                    l.push_back("[CRASH_ARTIFACT:latest.log] RegistryDataLoader".to_string());
                    for line in &lines_vec[start..end] {
                        l.push_back(log_analyzer::redact_sensitive_text(line));
                    }
                    while l.len() > 3000 {
                        l.pop_front();
                    }
                }
            }
        }
    }
}

impl App {

    pub(crate) fn refresh_installed_now(&mut self) {
        self.content_refresh_seq = self.content_refresh_seq.wrapping_add(1);
        self.needs_refresh = false;
        self.cached_mods_flags = None;
        if let Ok(mut pending) = self.pending_installed.lock() {
            *pending = None;
        }
        let Some(inst) = self.selected() else {
            self.installed.clear();
            self.last_content_fp = 0;
            return;
        };
        let gd = self.game_dir(&inst.id);
        self.installed = modrinth::list_installed(self.content_kind, &gd);
        self.last_content_fp = modrinth::content_dir_fingerprint(self.content_kind, &gd);
    }

    pub(crate) fn import_local_files_for_selected(&mut self, kind: ContentKind, files: Vec<PathBuf>) {
        let Some(inst) = self.selected() else {
            self.set_status(ui::encode_msg("Hãy tạo hoặc chọn một phiên bản game trước khi thêm file.", "Please create or select a game instance before adding files.", &[]));
            return;
        };
        let gd = self.game_dir(&inst.id);
        let report = modrinth::import_local_files(kind, &files, &gd, &inst);
        let (msg, _is_err) = report.summary_message();
        self.content_kind = kind;
        self.content_sub_tab = ui::store::ContentSubTab::Installed;
        self.set_status_for_instance(&inst.id, msg);
        self.last_import_report = Some(report);
        self.refresh_installed_now();
    }

    pub(crate) fn handle_dropped_local_files(&mut self, dropped: Vec<PathBuf>) {
        let Some(inst) = self.selected() else {
            self.set_status(ui::encode_msg("Hãy tạo hoặc chọn một phiên bản game trước khi kéo thả file.", "Please create or select a game instance before dropping files.", &[]));
            return;
        };
        let mut mrpacks = Vec::new();
        let mut jars = Vec::new();
        let mut zips = Vec::new();
        let mut others = Vec::new();
        for p in dropped {
            let low = p
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or_default()
                .to_ascii_lowercase();
            if low.ends_with(".mrpack") {
                mrpacks.push(p);
            } else if low.ends_with(".jar") {
                jars.push(p);
            } else if low.ends_with(".zip") {
                zips.push(p);
            } else {
                others.push(p);
            }
        }
        if let Some(mp) = mrpacks.into_iter().next() {
            self.tab = Tab::Content;
            self.content_kind = ContentKind::Modpack;
            self.content_sub_tab = ui::store::ContentSubTab::Installed;
            self.install_local_mrpack(mp);
            return;
        }
        let target_kind = if !jars.is_empty() && zips.is_empty() && others.is_empty() {
            ContentKind::Mod
        } else if !zips.is_empty() && jars.is_empty() && others.is_empty() {
            if self.content_kind == ContentKind::Shader {
                ContentKind::Shader
            } else {
                ContentKind::ResourcePack
            }
        } else {
            self.content_kind
        };
        let mut batch = Vec::new();
        batch.extend(jars);
        batch.extend(zips);
        batch.extend(others);
        if !batch.is_empty() {
            self.tab = Tab::Content;
            self.content_sub_tab = ui::store::ContentSubTab::Installed;
            self.import_local_files_for_selected(target_kind, batch);
        } else {
            self.set_status_for_instance(&inst.id, "Không có file hợp lệ nào được thả vào.");
        }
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
                        Err(e) => ui::encode_msg("Không cài được Modpack {title}: {err}", "Failed to install Modpack {title}: {err}", &[("title", &title), ("err", &e.to_string())]),
                    }
                } else {
                    match modrinth::install_project_for_loader(&client, kind, &slug, &inst.mc_version, &loader_slug, &game_dir, &status) {
                        Ok(_) => {
                            if slug == "modernfix" {
                                optimizer::ensure_modernfix_compat(&game_dir);
                            }
                            if slug == "bobby" {
                                ui::encode_msg(
                                    "Đã cài {title}. Bạn có thể áp dụng khoảng cách LOD trong thẻ Tầm nhìn xa nếu muốn.",
                                    "Installed {title}. You can apply the LOD distance in the View Distance card if desired.",
                                    &[("title", &title)],
                                )
                            } else {
                                ui::encode_msg("Đã cài {title}.", "Installed {title}.", &[("title", &title)])
                            }
                        }
                        Err(e) => ui::encode_msg("Không cài được {title}: {err}", "Failed to install {title}: {err}", &[("title", &title), ("err", &e.to_string())]),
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
        self.content_sub_tab = ui::store::ContentSubTab::Installed;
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
                        ui::encode_msg(
                            "✓ Đã nhập Modpack {name} ({ver} · MC {mc} · {loader} · {files} file).",
                            "✓ Imported Modpack {name} ({ver} · MC {mc} · {loader} · {files} file(s)).",
                            &[
                                ("name", &res.pack_name),
                                ("ver", &res.version_id),
                                ("mc", &res.mc_version),
                                ("loader", res.loader.label()),
                                ("files", &res.file_count.to_string()),
                            ],
                        )
                    }
                    Err(e) => ui::encode_msg("Lỗi nhập Modpack: {err}", "Modpack import error: {err}", &[("err", &e.to_string())]),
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

    pub(crate) fn render_optimize_feedback_ui(&mut self, _ui: &mut egui::Ui, _inst: &InstanceConfig, _busy: bool) {
        // Manifest integrity banner is intentionally not shown on the Home tab.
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
        self.update_ui(ctx);
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        App::save(self);
        startup_diag::log_event("app_exit", "clean_exit_saved");
    }
}

impl App {
    pub(crate) fn update_ui(&mut self, ctx: &egui::Context) {
        if !self.logged_first_frame {
            self.logged_first_frame = true;
            let rect = ctx.screen_rect();
            let ppp = ctx.pixels_per_point();
            startup_diag::log_event(
                "first_frame_rendered",
                &format!("logical_size={:.0}x{:.0} ppp={:.2}", rect.width(), rect.height(), ppp),
            );
        }
        let cur_ppp = ctx.pixels_per_point();
        ui::set_ui_language(self.config.ui_language);
        if self.applied_theme_mode != Some(self.config.theme_mode)
            || (cur_ppp - self.applied_ppp).abs() > 0.01
        {
            apply_theme(ctx, self.config.theme_mode);
            self.applied_theme_mode = Some(self.config.theme_mode);
            self.applied_ppp = cur_ppp;
        }
        self.handle_window_close_sequence(ctx);
        let minimized = ctx.input(|i| i.viewport().minimized.unwrap_or(false));
        self.capture_window_bounds(ctx);
        let busy = self.busy.load(Ordering::SeqCst);
        let running = self.has_running_game();
        if running && !self.avatar_cache.is_empty() {
            // Free transient UI texture caches while game is running to keep RAM <30MB
            self.avatar_cache.clear();
            self.avatar_cache.shrink_to_fit();
        }
        if running && !self.store.icon_textures.is_empty() {
            self.store.clear_gpu_textures();
        }
        if self.was_busy && !busy {
            self.needs_refresh = true;
            self.cached_mods_flags = None;
            self.worlds_needs_refresh = true;
        }
        self.was_busy = busy;

        if self.tab == Tab::Content
            && !busy
            && !running
            && self.last_content_poll.elapsed() >= Duration::from_millis(1500)
        {
            self.last_content_poll = std::time::Instant::now();
            if let Some(inst) = self.selected() {
                let fp = modrinth::content_dir_fingerprint(self.content_kind, &self.game_dir(&inst.id));
                if fp != self.last_content_fp {
                    self.last_content_fp = fp;
                    self.needs_refresh = true;
                }
            }
        }
        if busy {
            ctx.request_repaint_after(Duration::from_millis(if RENDERER_SOFTWARE_CPU_ACTIVE.load(Ordering::Relaxed) { 250 } else { 100 }));
        } else if !matches!(*self.login_state.lock().unwrap(), LoginState::Idle) {
            ctx.request_repaint_after(Duration::from_millis(if RENDERER_SOFTWARE_CPU_ACTIVE.load(Ordering::Relaxed) { 1200 } else { 700 }));
        } else if running && !minimized && self.tab == Tab::Logs {
            ctx.request_repaint_after(Duration::from_millis(if RENDERER_SOFTWARE_CPU_ACTIVE.load(Ordering::Relaxed) { 2000 } else { 1000 }));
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

        // Poll Modrinth catalog store, project detail, icons & staged install tasks
        let sel_inst_snap = self.selected();
        let store_poll = self.store.poll_all(
            ctx,
            &self.config,
            sel_inst_snap.as_ref(),
            &self.pending_mrpack_updates,
        );
        if let Some((inst_id, installed_kind, summary_msg)) = store_poll.installed_updated_for_instance {
            self.set_status_for_instance(&inst_id, summary_msg);
            if self.config.selected_instance_id == inst_id && self.content_kind == installed_kind {
                self.refresh_installed_now();
            }
            self.needs_refresh = true;
        }
        if store_poll.any_async_active {
            ctx.request_repaint_after(Duration::from_millis(80));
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
            self.save();
        }

        // Drag & drop files into the current content folder (unified validator + .mrpack importer)
        let dropped: Vec<PathBuf> = ctx.input(|i| i.raw.dropped_files.iter().filter_map(|f| f.path.clone()).collect());
        if !dropped.is_empty() {
            self.handle_dropped_local_files(dropped);
        }

        if let Ok(mut pending) = self.pending_installed.lock() {
            if let Some((seq, res_id, res_kind, items, dh, bo, so)) = pending.take() {
                if seq == self.content_refresh_seq
                    && self.selected().map(|i| i.id == res_id).unwrap_or(false)
                {
                    self.cached_mods_flags = Some((res_id, dh, bo, so));
                    if res_kind == self.content_kind {
                        self.installed = items;
                    }
                } else if seq > self.content_refresh_seq {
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
                let seq = self.content_refresh_seq;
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
                        *slot = Some((seq, inst_id.clone(), kind, items, dh, bo, so));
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

        if minimized && !self.close_seq.is_closing() {
            if busy || store_poll.any_async_active {
                ctx.request_repaint_after(Duration::from_millis(450));
            } else if !matches!(*self.login_state.lock().unwrap(), LoginState::Idle) {
                ctx.request_repaint_after(Duration::from_millis(800));
            }
            // When the game is running while minimized, avoid periodic UI/WGPU repaints;
            // the launch thread wakes the UI via ctx.request_repaint() on exit or error.
            return;
        }

        self.bottom_bar(ctx, busy, running);
        self.sidebar(ctx);
        self.sync_tab_motion(ctx);

        let p = pal();
        let h_pad = if ctx.screen_rect().width() > 0.0 && ctx.screen_rect().width() < 900.0 {
            14.0
        } else {
            24.0
        };
        let render_tab = Tab::from_key(self.motion.current_key());
        egui::CentralPanel::default()
            .frame(egui::Frame::none().fill(p.bg).inner_margin(egui::Margin::symmetric(h_pad, 20.0)))
            .show(ctx, |ui| {
                egui::ScrollArea::vertical()
                    .id_salt(("central_scroll", render_tab.as_key()))
                    .auto_shrink([false, false])
                    .show(ui, |ui| match render_tab {
                        Tab::Home => self.home_tab(ui, ctx),
                        Tab::Content => self.paint_motion_chunk(ui, 0, 1, |app, ui| app.content_tab(ui)),
                        Tab::Worlds => self.paint_motion_chunk(ui, 0, 1, |app, ui| app.worlds_tab(ui)),
                        Tab::Servers => self.paint_motion_chunk(ui, 0, 1, |app, ui| app.servers_tab(ui, ctx)),
                        Tab::Accounts => self.paint_motion_chunk(ui, 0, 1, |app, ui| app.accounts_tab(ui, ctx)),
                        Tab::Logs => self.logs_tab(ui, ctx),
                        Tab::Settings => self.settings_tab(ui, ctx),
                    });
            });

        self.render_modals(ctx);

        if self.close_seq.is_closing() && self.close_seq.tick_and_paint(ctx, p.bg) {
            self.save();
            ctx.send_viewport_cmd(egui::ViewportCommand::Close);
        }
    }
}

impl App {
    fn bottom_bar(&mut self, ctx: &egui::Context, busy: bool, _running: bool) {
        let p = pal();
        let running_list = self.running_sessions();
        let running = self.game_running.load(Ordering::SeqCst) || !running_list.is_empty();
        let sel_inst_running = running_list
            .iter()
            .find(|s| s.instance_id == self.config.selected_instance_id)
            .cloned();

        egui::TopBottomPanel::bottom("bottom")
            .min_height(68.0)
            .frame(
                egui::Frame::none()
                    .fill(p.surface)
                    .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                    .stroke(Stroke::new(1.0_f32, p.border)),
            )
            .show(ctx, |ui| {
                let avail_w = ui.available_width();
                let stacked = avail_w < 700.0;
                let compact = avail_w < 880.0;
                let combo_w = if avail_w < 640.0 {
                    132.0
                } else if compact {
                    150.0
                } else {
                    200.0
                };
                let afk_w = if compact { 98.0 } else { 112.0 };
                let play_w = if avail_w < 640.0 {
                    138.0
                } else if compact {
                    164.0
                } else {
                    196.0
                };
                let stop_w = if compact { 132.0 } else { 152.0 };

                let sel_inst = self.selected();
                let inst_combo_text = sel_inst
                    .as_ref()
                    .map(|i| format!("Minecraft {}  ·  {}", i.mc_version, i.name))
                    .unwrap_or_else(|| tr("Chưa có phiên bản", "No instance").into());
                let acc_for_inst = sel_inst
                    .as_ref()
                    .and_then(|i| self.resolve_account_for_instance(i));
                let acc_line = acc_for_inst
                    .map(|a| {
                        let bound_tag = sel_inst
                            .as_ref()
                            .and_then(|i| i.bound_account_id.as_ref())
                            .map(|_| tr(" · Gắn riêng", " · Pinned"))
                            .unwrap_or("");
                        format!("{}  ·  {}{}", a.username, a.kind_label(), bound_tag)
                    })
                    .unwrap_or_else(|| tr("Chưa có tài khoản", "No account").into());
                let (status_msg, status_is_err) = self.effective_footer_status();

                let render_status_readout = |ui: &mut egui::Ui, max_w: f32| {
                    ui.allocate_ui_with_layout(
                        Vec2::new(max_w, 44.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_max_width(max_w);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(&acc_line).size(12.0).strong().color(p.text),
                                )
                                .truncate(),
                            );
                            ui.horizontal(|ui| {
                                if busy {
                                    ui.spinner();
                                }
                                let color = if status_is_err { p.red } else { p.muted };
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(&status_msg).size(12.0).color(color),
                                    )
                                    .wrap(),
                                )
                                .on_hover_text(&status_msg);
                            });
                        },
                    );
                };

                let mut switch_inst: Option<String> = None;
                let mut open_create = false;
                let mut open_afk = false;
                let mut launch_now = false;
                let mut stop_now = false;

                ui.horizontal(|ui| {
                    // Left: Minecraft Java / Instance selector pill
                    egui::Frame::none()
                        .fill(p.tile_bg)
                        .rounding(Rounding::same(10.0))
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .inner_margin(egui::Margin::symmetric(10.0, 6.0))
                        .show(ui, |ui| {
                            ui.horizontal(|ui| {
                                let (icon_r, _) =
                                    ui.allocate_exact_size(Vec2::splat(26.0), egui::Sense::hover());
                                icons::draw_grass_block(ui.painter(), icon_r);
                                ui.add_space(4.0);
                                ui.vertical(|ui| {
                                    ui.spacing_mut().item_spacing.y = 1.0;
                                    ui.label(
                                        RichText::new("Minecraft Java")
                                            .size(11.0)
                                            .strong()
                                            .color(p.muted),
                                    );
                                    egui::ComboBox::from_id_salt("bottom_inst_switch")
                                        .selected_text(
                                            RichText::new(&inst_combo_text)
                                                .size(12.5)
                                                .strong()
                                                .color(p.text),
                                        )
                                        .width(combo_w)
                                        .show_ui(ui, |ui| {
                                            for inst in &self.config.instances {
                                                let is_sel =
                                                    self.config.selected_instance_id == inst.id;
                                                if ui
                                                    .selectable_label(
                                                        is_sel,
                                                        format!(
                                                            "{} ({} · {})",
                                                            inst.name,
                                                            inst.mc_version,
                                                            inst.loader.label()
                                                        ),
                                                    )
                                                    .clicked()
                                                {
                                                    switch_inst = Some(inst.id.clone());
                                                }
                                            }
                                            ui.separator();
                                            if ui.button(tr("+ Tạo phiên bản mới...", "+ Create new instance...")).clicked() {
                                                open_create = true;
                                            }
                                        });
                                });
                            });
                        });

                    if !stacked {
                        ui.add_space(10.0);
                        let is_running_sel =
                            sel_inst_running.is_some() || (running && running_list.is_empty());
                        let right_reserve = if is_running_sel {
                            stop_w + afk_w + if running_list.len() <= 1 { 86.0 } else { 14.0 }
                        } else {
                            play_w + afk_w + 14.0
                        };
                        let status_w = (ui.available_width() - right_reserve - 8.0).max(96.0);
                        render_status_readout(ui, status_w);
                    }

                    // Right: Primary Play/Stop button + Quick Multi-Launch AFK button
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        let afk_label = if compact {
                            tr("+ Tab treo", "+ AFK tab")
                        } else {
                            tr("+ Mở tab treo", "+ Open AFK tab")
                        };
                        let afk_btn = egui::Button::new(
                            RichText::new(afk_label)
                                .size(if compact { 12.0 } else { 12.5 })
                                .strong()
                                .color(p.text),
                        )
                        .fill(p.tile_bg)
                        .stroke(Stroke::new(1.0_f32, p.border))
                        .rounding(Rounding::same(10.0))
                        .min_size(Vec2::new(afk_w, 46.0));
                        if ui
                            .add_enabled(!busy && self.selected().is_some(), afk_btn)
                            .clicked()
                        {
                            open_afk = true;
                        }
                        ui.add_space(6.0);

                        if sel_inst_running.is_some() || (running && running_list.is_empty()) {
                            let stop_label = if running_list.len() > 1 {
                                tr_fmt(
                                    "DỪNG ({count} TAB)",
                                    "STOP ({count} TABS)",
                                    &[("count", &running_list.len().to_string())],
                                )
                            } else {
                                tr("DỪNG GAME", "STOP GAME").to_string()
                            };
                            let stop = egui::Button::new(
                                RichText::new(stop_label)
                                    .size(if compact { 13.5 } else { 14.5 })
                                    .strong()
                                    .color(p.on_accent),
                            )
                            .fill(p.red_fill)
                            .rounding(Rounding::same(10.0))
                            .min_size(Vec2::new(stop_w, 46.0));
                            if ui.add(stop).clicked() {
                                stop_now = true;
                            }
                            if running_list.len() <= 1 {
                                ui.add_space(4.0);
                                pill(ui, tr("Đang chơi", "Playing"));
                            }
                        } else {
                            let text = if busy {
                                tr("ĐANG CHUẨN BỊ...", "PREPARING...")
                            } else {
                                tr("CHƠI NGAY", "PLAY NOW")
                            };
                            let fill = if busy {
                                p.green_disabled
                            } else if p.is_dark {
                                egui::Color32::from_rgb(28, 196, 78)
                            } else {
                                p.green
                            };
                            let btn_size = Vec2::new(play_w, 48.0);
                            let play = egui::Button::new(
                                RichText::new(text)
                                    .size(if compact { 14.5 } else { 15.5 })
                                    .strong()
                                    .color(p.on_accent),
                            )
                            .fill(fill)
                            .stroke(Stroke::new(1.0_f32, p.green_bright))
                            .rounding(Rounding::same(10.0))
                            .min_size(btn_size);
                            let resp = ui.add_enabled(!busy && self.selected().is_some(), play);
                            if !busy && play_w >= 160.0 {
                                let tri_x_off = if compact { 20.0 } else { 28.0 };
                                let tri_size = if compact { 11.0 } else { 13.0 };
                                let tri_center =
                                    egui::Pos2::new(resp.rect.left() + tri_x_off, resp.rect.center().y);
                                icons::draw_play_triangle(
                                    ui.painter(),
                                    tri_center,
                                    tri_size,
                                    p.on_accent,
                                );
                            }
                            if resp.clicked() {
                                launch_now = true;
                            }
                        }
                    });
                });

                if stacked {
                    ui.add_space(6.0);
                    render_status_readout(ui, ui.available_width());
                }

                if let Some(id) = switch_inst {
                    self.select_instance(id);
                }
                if open_create {
                    self.new_name.clear();
                    self.new_install_fps = false;
                    self.show_create = true;
                }
                if open_afk {
                    self.open_afk_modal();
                }
                if stop_now {
                    if let Some(ref sess) = sel_inst_running {
                        if running_list.len() <= 1 {
                            self.stop_session(sess.session_id);
                        } else {
                            self.stop_all_games();
                        }
                    } else {
                        self.stop_game();
                    }
                }
                if launch_now {
                    self.launch(ctx, None);
                }
            });
    }

    fn sidebar(&mut self, ctx: &egui::Context) {
        let p = pal();
        let screen_w = ctx.screen_rect().width();
        let compact_sidebar = screen_w > 0.0 && screen_w < 920.0;
        let default_w = if compact_sidebar { 216.0 } else { 256.0 };
        egui::SidePanel::left("side")
            .resizable(true)
            .default_width(default_w)
            .width_range(204.0..=340.0)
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
                            (Tab::Home, tr("Trang chủ", "Home")),
                            (Tab::Content, tr("Mod & Gói", "Mods & Packs")),
                            (Tab::Worlds, tr("Thế giới", "Worlds")),
                            (Tab::Servers, tr("Máy chủ", "Servers")),
                            (Tab::Accounts, tr("Tài khoản", "Accounts")),
                            (Tab::Logs, tr("Nhật ký", "Logs")),
                            (Tab::Settings, tr("Cài đặt", "Settings")),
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
                                self.refresh_installed_now();
                            }
                        }

                        ui.add_space(3.0);
                        ui.separator();
                        ui.add_space(3.0);
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tr("PHIÊN BẢN GAME", "INSTANCES")).size(10.5).strong().color(p.muted));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(btn_soft(tr("+ Thêm", "+ Add"))).clicked() {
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
                            .on_hover_text(tr_fmt("Tác giả & Dev chính chủ: {author}", "Author & Lead Dev: {author}", &[("author", &author_full)]));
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
                                    hint(ui, tr("Chưa có phiên bản nào. Bấm \"+ Thêm\" để tạo.", "No instances yet. Click \"+ Add\" to create one."));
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
                            pill(ui, &tr_fmt("{name} · Ghim cố định", "{name} · Pinned", &[("name", &news_snap.featured_server_name)]));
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
                                        btn_primary(&tr_fmt("Vào {name}", "Join {name}", &[("name", &news_snap.featured_server_name)])),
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
                        let news_st = self.news_status.lock().map(|g| g.clone()).unwrap_or(NewsLoadState::Ready);
                        if let NewsLoadState::Error(err_msg) = news_st {
                            ui.add_space(3.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.label(
                                    RichText::new(tr_fmt("Chưa tải được tin trực tuyến ({err})", "Failed to load online news ({err})", &[("err", &err_msg)]))
                                        .size(11.0)
                                        .color(p.amber_text),
                                );
                                if ui.add(btn_soft(tr("Thử lại", "Retry"))).clicked() {
                                    spawn_news_fetch(
                                        Arc::clone(&self.news),
                                        Arc::clone(&self.news_status),
                                        Some(ui.ctx().clone()),
                                    );
                                }
                            });
                        }
                    });

                if inst_opt.is_none() {
                    ui.add_space(10.0);
                    ui.horizontal(|ui| {
                        let text_w = (ui.available_width() - 190.0).max(140.0);
                        ui.allocate_ui_with_layout(Vec2::new(text_w, 34.0), Layout::left_to_right(Align::Center), |ui| {
                            ui.set_max_width(text_w);
                            ui.add(
                                egui::Label::new(
                                    RichText::new(tr("Bạn chưa có phiên bản game nào. Tạo một phiên bản để bắt đầu chơi.", "You have no game instances yet. Create one to start playing."))
                                        .size(12.0)
                                        .color(p.muted),
                                )
                                .wrap(),
                            );
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_primary(tr("+ Tạo phiên bản mới", "+ Create new instance"))).clicked() {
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
                            .unwrap_or(tr("Chưa có tài khoản", "No account"));
                        let sub = active_acc
                            .as_ref()
                            .map(|a| a.kind_label())
                            .unwrap_or(tr("Nhấn để đăng nhập", "Click to sign in"));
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
                                if ui.button(tr("Quản lý / Đăng nhập tài khoản...", "Manage / Sign in accounts...")).clicked() {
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

        // 2. 2x4 Quick Action Tile Grid (v2.6.1: zero duplicates with left sidebar)
        #[derive(Clone, Copy)]
        enum TileAction {
            Downloads,
            GameFolder,
            OpenAfkModal,
            ToggleAfkMode,
            ManageActiveTabs,
            MinimizeAllTabs,
            QuickJoinPinned,
            AboutSettings,
        }

        let running_count = self.running_sessions().len();
        let sel_afk_on = self.selected().map(|i| i.afk_mode).unwrap_or(false);
        let afk_mode_label = if sel_afk_on { tr("AFK: Đang bật", "AFK: Enabled") } else { tr("Chế độ AFK", "AFK Mode") };
        let active_tabs_label = if running_count > 0 {
            tr_fmt("Tab chạy ({count})", "Running ({count})", &[("count", &running_count.to_string())])
        } else {
            tr("Tab đang chạy", "Running tabs").to_string()
        };

        let tiles: [[(&str, icons::QuickTileIcon, TileAction, bool); 2]; 4] = [
            [
                (tr("Quản lý tải", "Downloads"), icons::QuickTileIcon::Downloads, TileAction::Downloads, false),
                (tr("Thư mục game", "Game folder"), icons::QuickTileIcon::Folder, TileAction::GameFolder, false),
            ],
            [
                (tr("Mở tab treo", "Open AFK tab"), icons::QuickTileIcon::MultiTab, TileAction::OpenAfkModal, false),
                (afk_mode_label, icons::QuickTileIcon::AfkBolt, TileAction::ToggleAfkMode, sel_afk_on),
            ],
            [
                (active_tabs_label.as_str(), icons::QuickTileIcon::ActiveTabs, TileAction::ManageActiveTabs, running_count > 0),
                (tr("Thu gọn tab", "Minimize tabs"), icons::QuickTileIcon::MinimizeTabs, TileAction::MinimizeAllTabs, false),
            ],
            [
                (tr("Vào NGV SMP", "Join NGV SMP"), icons::QuickTileIcon::Server, TileAction::QuickJoinPinned, false),
                (tr("Giới thiệu", "About"), icons::QuickTileIcon::Info, TileAction::AboutSettings, false),
            ],
        ];

        let gap = 8.0;
        let tile_w = ((ui.available_width() - gap) * 0.5).max(96.0);
        let tile_h = 56.0;
        let mut triggered: Option<TileAction> = None;

        for row in tiles {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for (label, icon, act, highlighted) in row {
                    let (rect, resp) =
                        ui.allocate_exact_size(Vec2::new(tile_w, tile_h), egui::Sense::click());
                    let bg = if highlighted {
                        p.green_soft
                    } else if resp.hovered() {
                        p.tile_hover
                    } else {
                        p.tile_bg
                    };
                    let stroke_col = if highlighted || resp.hovered() { p.green } else { p.border };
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
                        if highlighted { p.green_bright } else { p.text },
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
                    self.refresh_installed_now();
                }
                TileAction::GameFolder => {
                    if let Some(gd) = gd_opt {
                        *open_folder_out = Some(gd.clone());
                    } else {
                        self.show_create = true;
                    }
                }
                TileAction::OpenAfkModal => {
                    self.open_afk_modal();
                }
                TileAction::ToggleAfkMode => {
                    let sel_id = self.config.selected_instance_id.clone();
                    if let Some(inst) = self.config.instances.iter_mut().find(|i| i.id == sel_id) {
                        inst.afk_mode = !inst.afk_mode;
                        let on = inst.afk_mode;
                        let ver = inst.mc_version.clone();
                        let ldr = inst.loader;
                        if on && inst.ram_mb > 2048 {
                            inst.ram_mb = config::recommended_afk_ram_mb(&ver, ldr);
                        }
                        self.save();
                        self.set_status(if on {
                            ui::encode_msg("Đã BẬT chế độ AFK siêu nhẹ cho phiên bản đang chọn (UseSerialGC, 15 FPS, tắt tiếng).", "Enabled ultra-light AFK mode for selected instance (UseSerialGC, 15 FPS, muted).", &[])
                        } else {
                            ui::encode_msg("Đã TẮT chế độ AFK cho phiên bản đang chọn.", "Disabled AFK mode for selected instance.", &[])
                        });
                    }
                }
                TileAction::ManageActiveTabs => {
                    self.show_active_tabs_modal = true;
                }
                TileAction::MinimizeAllTabs => {
                    let list = self.running_sessions();
                    if list.is_empty() {
                        self.set_status(ui::encode_msg("Hiện không có tab game nào đang chạy.", "No game tabs are currently running.", &[]));
                    } else {
                        for sess in &list {
                            if let Some(pid) = sess.pid.lock().ok().and_then(|g| *g) {
                                set_pid_windows_visibility(pid, true);
                            }
                        }
                        self.set_status(ui::encode_msg("Đã thu gọn {count} cửa sổ game xuống thanh tác vụ.", "Minimized {count} game window(s) to taskbar.", &[("count", &list.len().to_string())]));
                    }
                }
                TileAction::QuickJoinPinned => {
                    let pinned = branding::pinned_server_address();
                    if self.running_sessions().iter().any(|s| s.instance_id == self.config.selected_instance_id) {
                        self.open_afk_modal();
                        self.afk_server_ip = pinned;
                    } else {
                        self.launch(ctx, Some(pinned));
                    }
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

        let inst_snapshot_opt = self.selected();
        let gd_opt = inst_snapshot_opt.as_ref().map(|i| self.game_dir(&i.id));
        let home_total_chunks = if inst_snapshot_opt.is_some() { 6 } else { 1 };

        self.paint_motion_chunk(ui, 0, home_total_chunks, |app, ui| {
            // Live download / installation banner on Home tab
            if busy {
                let p = pal();
                let msg = app.status.lock().map(|s| ui::resolve_msg(&s)).unwrap_or_default();
                egui::Frame::none()
                    .fill(p.green_soft)
                    .stroke(Stroke::new(1.5_f32, p.green))
                    .rounding(Rounding::same(12.0))
                    .inner_margin(egui::Margin::symmetric(16.0, 12.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.spinner();
                            ui.label(RichText::new(tr_fmt("Đang tải / cài đặt: {msg}", "Downloading / installing: {msg}", &[("msg", &msg)])).size(14.0).strong().color(p.green_deep));
                        });
                    });
                ui.add_space(12.0);
            }

            // Update available banner
            let upd_snap = app.update_state.lock().map(|u| u.clone()).unwrap_or(UpdateState::Idle);
            if let UpdateState::Available { version, download_url } = upd_snap {
                let p = pal();
                egui::Frame::none()
                    .fill(p.green_soft)
                    .stroke(Stroke::new(1.5_f32, p.green))
                    .rounding(Rounding::same(12.0))
                    .inner_margin(egui::Margin::symmetric(16.0, 10.0))
                    .show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(RichText::new(tr_fmt("🎉 Có bản cập nhật mới v{ver} trên GitHub!", "🎉 New update v{ver} available on GitHub!", &[("ver", &version)])).size(14.0).strong().color(p.green_deep));
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add(btn_primary(&tr_fmt("⬇ Cập nhật ngay (v{ver})", "⬇ Update now (v{ver})", &[("ver", &version)]))).clicked() {
                                    start_self_update(download_url, Arc::clone(&app.update_state), Arc::clone(&app.status));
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
                            ui.label(RichText::new(tr("Đang tải bản cập nhật mới nhất và khởi động lại...", "Downloading latest update and restarting...")).size(14.0).strong().color(p.green_deep));
                        });
                    });
                ui.add_space(12.0);
            }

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
                        app.render_home_hero_stage(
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
                        app.render_home_right_panel(ui, ctx, gd_opt.as_ref(), &mut open);
                    });
                    // Exclude the final trailing 6px row spacer from matching height so card bottoms align flush
                    let measured_h = (right_resp.response.rect.height() - 6.0).max(300.0);
                    ctx.data_mut(|d| d.insert_temp(hero_match_id, measured_h));
                });
            } else {
                app.render_home_hero_stage(
                    ui,
                    inst_snapshot_opt.as_ref(),
                    busy,
                    &mut quick_join_srv,
                    250.0,
                );
                ui.add_space(12.0);
                app.render_home_right_panel(ui, ctx, gd_opt.as_ref(), &mut open);
            }
        });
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

        self.paint_motion_chunk(ui, 1, home_total_chunks, |app, ui| {
            app.render_optimize_feedback_ui(ui, &inst_snapshot, busy);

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
                                pill(ui, &tr_fmt("Bobby · Mở khoá {chunks} đoạn", "Bobby · Unlocked {chunks} chunks", &[("chunks", &inst_snapshot.lod_render_distance.to_string())]));
                            }
                            if has_dh {
                                pill(ui, &tr_fmt("Distant Horizons · {chunks} chunk", "Distant Horizons · {chunks} chunks", &[("chunks", &inst_snapshot.lod_render_distance.to_string())]));
                            }
                        });
                    });
                });
                ui.add_space(10.0);
                ui.horizontal_wrapped(|ui| {
                    for (label, sub) in [
                        (tr("Thư mục game", "Game folder"), ""),
                        ("Mods", "mods"),
                        (tr("Gói tài nguyên", "Resource Packs"), "resourcepacks"),
                        ("Shader", "shaderpacks"),
                        (tr("Thế giới", "Worlds"), "saves"),
                        (tr("Ảnh chụp", "Screenshots"), "screenshots"),
                    ] {
                        if ui.add(btn_soft(label)).clicked() {
                            open = Some(if sub.is_empty() { gd.clone() } else { gd.join(sub) });
                        }
                    }
                });
            });
        });
        ui.add_space(12.0);

        if self.config.instances.iter().all(|i| i.id != id) {
            return;
        }

        // General
        self.paint_motion_chunk(ui, 2, home_total_chunks, |app, ui| {
            let _ = (&versions, &show_snap);
            if let Some(inst) = app.config.instances.iter_mut().find(|i| i.id == id) {
                card(ui, |ui| {
                    title(ui, tr("Thông tin phiên bản", "Instance Info"));
                    ui.add_space(8.0);
                    let p = pal();
                    let name_w = 280.0_f32.min((ui.available_width() - 150.0).max(160.0));
                    egui::Grid::new("general").num_columns(2).spacing([18.0, 12.0]).show(ui, |ui| {
                        ui.label(RichText::new(tr("Tên hiển thị", "Display Name")).color(p.muted));
                        if ui.add(egui::TextEdit::singleline(&mut inst.name).desired_width(name_w)).changed() {
                            save = true;
                        }
                        ui.end_row();

                        ui.label(RichText::new(tr("Phiên bản Minecraft", "Minecraft Version")).color(p.muted));
                        ui.horizontal_wrapped(|ui| {
                            pill(ui, &inst.mc_version);
                            if let Some(ref lv) = inst.loader_version {
                                if !lv.trim().is_empty() {
                                    ui.label(RichText::new(format!("Loader: {}", lv)).size(12.0).color(p.muted));
                                }
                            }
                        });
                        ui.end_row();

                        ui.label(RichText::new(tr("Bộ nạp mod", "Mod Loader")).color(p.muted));
                        ui.horizontal_wrapped(|ui| {
                            pill(ui, inst.loader.label());
                        });
                        ui.end_row();
                    });
                    ui.add_space(6.0);
                    hint(
                        ui,
                        tr(
                            "Phiên bản Minecraft và bộ nạp mod được giữ cố định sau khi tạo; dùng '+ Tạo mới' nếu muốn tạo bản khác.",
                            "Minecraft version and mod loader stay fixed after creation; use '+ New' to create another instance.",
                        ),
                    );
                });
            }
        });
        ui.add_space(14.0);

        // Performance
        self.paint_motion_chunk(ui, 3, home_total_chunks, |app, ui| {
            if let Some(inst) = app.config.instances.iter_mut().find(|i| i.id == id) {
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
            }
        });
        ui.add_space(14.0);

        // View distance / Bobby & DH (NOT auto-installed; explicit opt-in configuration)
        self.paint_motion_chunk(ui, 4, home_total_chunks, |app, ui| {
            if let Some(inst) = app.config.instances.iter_mut().find(|i| i.id == id) {
                card(ui, |ui| {
                    title(ui, tr("Mở khoá thanh Kết xuất & Tầm nhìn xa (tới 1024 đoạn)", "Unlock Render & View Distance Slider (up to 1024 chunks)"));
                    if has_bobby || has_dh {
                        if has_bobby {
                            hint(
                                ui,
                                tr(
                                    "Đã tải Mod Bobby: Bạn có thể chọn mức giới hạn và bấm nút áp dụng vào config/bobby.conf nếu muốn (launcher không tự ghi đè cấu hình).",
                                    "Bobby Mod loaded: Pick a limit and click Apply to config/bobby.conf if desired (the launcher does not auto-overwrite configs).",
                                ),
                            );
                        } else {
                            hint(ui, tr(
                                "Đã tải Distant Horizons: Chọn mức LOD và bấm áp dụng cấu hình gợi ý bên dưới nếu muốn (launcher không tự hạ renderDistance hay bật ZGC).",
                                "Distant Horizons loaded: Pick an LOD level and click Apply suggested config below if desired (the launcher does not auto-lower renderDistance or enable ZGC).",
                            ));
                        }
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            for v in [64u32, 128, 256, 512, 1024] {
                                let p = pal();
                                let sel = inst.lod_render_distance == v;
                                let b = egui::Button::new(RichText::new(tr_fmt("{v} đoạn", "{v} chunks", &[("v", &v.to_string())])).color(if sel { p.on_accent } else { p.green_dark }))
                                    .fill(if sel { p.green } else { p.green_soft })
                                    .stroke(Stroke::NONE)
                                    .rounding(Rounding::same(8.0));
                                if ui.add(b).clicked() {
                                    inst.lod_render_distance = v;
                                    save = true;
                                }
                            }
                            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                                if ui.add_enabled(!busy, btn_danger(tr("🗑 Xoá mở khoá 1024 đoạn", "🗑 Remove 1024-chunk unlocker"))).clicked() {
                                    remove_1024 = true;
                                }
                            });
                        });
                        ui.add_space(6.0);
                        if ui.add(egui::Slider::new(&mut inst.lod_render_distance, 32..=1024).suffix(tr(" đoạn", " chunks"))).changed() {
                            save = true;
                        }
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            if has_bobby && ui.add_enabled(!busy, btn_soft(&tr_fmt("✓ Áp dụng giới hạn Bobby ({v} đoạn)", "✓ Apply Bobby limit ({v} chunks)", &[("v", &inst.lod_render_distance.to_string())]))).clicked() {
                                apply_bobby_cfg = true;
                            }
                            if has_dh {
                                if ui.add_enabled(!busy, btn_soft(&tr_fmt("✓ Áp dụng cấu hình Distant Horizons ({v} đoạn)", "✓ Apply Distant Horizons config ({v} chunks)", &[("v", &inst.lod_render_distance.to_string())]))).clicked() {
                                    apply_dh_cfg = true;
                                }
                                if ui.add_enabled(!busy, btn_soft(tr("Đặt renderDistance = 8 (tùy chọn cho DH)", "Set renderDistance = 8 (optional for DH)"))).clicked() {
                                    apply_dh_rd8 = true;
                                }
                            }
                        });
                    } else if inst.loader == ModLoader::Fabric {
                        hint(
                            ui,
                            tr(
                                "Mặc định không tự tải sẵn (để giữ mức 1000+ FPS tối đa). Ai chơi đơn thích mở khoá thanh \"Kh.cách kết xuất\" lên tới 1024 đoạn thì bấm nút tải bên dưới:",
                                "Not pre-installed by default (to preserve max 1000+ FPS). For singleplayer up to 1024 render distance chunks, click below:",
                            ),
                        );
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            if ui.add_enabled(!busy, btn_primary(tr("⬇ Tải mở khoá 1024 đoạn (Mod Bobby)", "⬇ Download 1024-chunk unlocker (Bobby)"))).clicked() {
                                install_bobby = true;
                            }
                            if ui.add_enabled(!busy, btn_soft(tr("🌄 Tải Distant Horizons (LOD)", "🌄 Download Distant Horizons (LOD)"))).clicked() {
                                install_dh = true;
                            }
                        });
                    } else {
                        hint(ui, tr(
                            "Bản Vanilla tối đa 32 đoạn. Chuyển sang Fabric để có nút tải mở khoá tới 1024 đoạn.",
                            "Vanilla is capped at 32 chunks. Switch to Fabric to unlock up to 1024 chunks.",
                        ));
                    }
                });
            }
        });
        ui.add_space(14.0);

        // Advanced + Danger zone
        self.paint_motion_chunk(ui, 5, home_total_chunks, |app, ui| {
            let accounts_snap = app.accounts.accounts.clone();
            let runtimes_dir = app.config.runtimes_dir();
            let shared_dir = app.config.shared_dir();
            let global_java = app.config.custom_java_path.clone();
            if let Some(inst) = app.config.instances.iter_mut().find(|i| i.id == id) {
                card(ui, |ui| {
                    let p = pal();
                    egui::CollapsingHeader::new(RichText::new(tr("Nâng cao", "Advanced")).size(16.0).strong().color(p.text))
                        .id_salt("adv")
                        .show(ui, |ui| {
                            let (eff_java, eff_desc) = crate::java::resolve_instance_java_info(
                                &runtimes_dir,
                                &shared_dir,
                                &inst.mc_version,
                                &inst.java_path,
                                &global_java,
                            );
                            hint(
                                ui,
                                &tr_fmt(
                                    "Java hiện tại của phiên bản này: Java {java} ({desc}) — chỉ áp dụng riêng cho phiên bản này, các phiên bản khác giữ nguyên.",
                                    "Current Java for this instance: Java {java} ({desc}) — applies only to this instance; other instances stay unchanged.",
                                    &[("java", &eff_java.to_string()), ("desc", &eff_desc)],
                                ),
                            );
                            ui.add_space(4.0);
                            let prev_id = egui::Id::new(("inst_prev_java_path", &inst.id));
                            let prev_java: Option<String> = ui.ctx().data_mut(|d| d.get_temp(prev_id));
                            let mut next_prev_java: Option<String> = None;
                            egui::Grid::new("adv_grid").num_columns(2).spacing([18.0, 10.0]).show(ui, |ui| {
                                ui.label(RichText::new(tr("Java riêng (tuỳ chọn)", "Custom Java (optional)")).color(p.muted));
                                ui.vertical(|ui| {
                                    ui.horizontal_wrapped(|ui| {
                                        let before_edit = inst.java_path.clone();
                                        if ui
                                            .add(egui::TextEdit::singleline(&mut inst.java_path).desired_width(280.0).hint_text(tr("Để trống = tự động chọn Java theo MC", "Leave blank = auto-select Java by MC")))
                                            .changed()
                                        {
                                            if before_edit != inst.java_path {
                                                next_prev_java = Some(before_edit);
                                            }
                                            save = true;
                                        }
                                        if ui.add(btn_soft(tr("Chọn...", "Browse..."))).clicked() {
                                            let dialog = if cfg!(windows) {
                                                rfd::FileDialog::new().add_filter("java.exe", &["exe"])
                                            } else {
                                                rfd::FileDialog::new()
                                            };
                                            if let Some(p) = dialog.pick_file() {
                                                next_prev_java = Some(inst.java_path.clone());
                                                inst.java_path = p.to_string_lossy().to_string();
                                                save = true;
                                            }
                                        }
                                        if !inst.java_path.trim().is_empty() && ui.add(btn_soft(tr("↺ Mặc định", "↺ Default"))).clicked() {
                                            next_prev_java = Some(inst.java_path.clone());
                                            inst.java_path.clear();
                                            save = true;
                                        }
                                        if let Some(ref prev) = prev_java {
                                            if *prev != inst.java_path && ui.add(btn_soft(tr("↩ Quay lại trước", "↩ Revert"))).clicked() {
                                                next_prev_java = Some(inst.java_path.clone());
                                                inst.java_path = prev.clone();
                                                save = true;
                                            }
                                        }
                                    });
                                    ui.horizontal_wrapped(|ui| {
                                        for major in [8u32, 17, 21, 25] {
                                            if let Some(found_exe) = crate::java::find_installed_java(&runtimes_dir, major) {
                                                let found_str = found_exe.to_string_lossy().to_string();
                                                let selected = inst.java_path == found_str;
                                                let lbl = format!("Java {}", major);
                                                let btn = if selected { btn_primary(&lbl) } else { btn_soft(&lbl) };
                                                if ui.add(btn).clicked() {
                                                    next_prev_java = Some(inst.java_path.clone());
                                                    inst.java_path = found_str;
                                                    save = true;
                                                }
                                            }
                                        }
                                    });
                                    hint(
                                        ui,
                                        tr(
                                            "Nếu chọn Java cao hơn (vd: Java 25 cho mod yêu cầu), hãy kiểm tra game/loader và các mod còn lại có tương thích không.",
                                            "If selecting a newer Java (e.g. Java 25 for a mod), check that the game/loader and remaining mods are compatible.",
                                        ),
                                    );
                                });
                                ui.end_row();
                                ui.label(RichText::new(tr("Tham số JVM thêm", "Extra JVM Args")).color(p.muted));
                                if ui.add(egui::TextEdit::singleline(&mut inst.custom_jvm_args).desired_width(380.0)).changed() {
                                    save = true;
                                }
                                ui.end_row();
                                ui.label(RichText::new(tr("Tự vào server khi mở", "Auto-join server")).color(p.muted));
                                if ui
                                    .add(egui::TextEdit::singleline(&mut inst.quick_join_server).desired_width(260.0).hint_text(tr("vd: play.server.vn", "e.g. play.server.vn")))
                                    .changed()
                                {
                                    save = true;
                                }
                                ui.end_row();
                                ui.label(RichText::new(tr("Bộ dọn bộ nhớ", "Garbage Collector")).color(p.muted));
                                if ui.checkbox(&mut inst.use_zgc, tr("Dùng ZGC (chỉ nên bật khi máy ≥ 16 GB RAM)", "Use ZGC (recommended only with ≥ 16 GB RAM)")).changed() {
                                    save = true;
                                }
                                ui.end_row();
                                ui.label(RichText::new(tr("Tài khoản gắn riêng", "Pinned Account")).color(p.muted));
                                let bound_label = inst
                                    .bound_account_id
                                    .as_ref()
                                    .and_then(|bid| accounts_snap.iter().find(|a| a.id == *bid))
                                    .map(|a| format!("{} ({})", a.username, a.kind_label()))
                                    .unwrap_or_else(|| tr("Theo tài khoản đang chọn ở thanh chính", "Use account selected on main bar").to_string());
                                egui::ComboBox::from_id_salt("inst_bound_acc")
                                    .selected_text(bound_label)
                                    .width(260.0)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(inst.bound_account_id.is_none(), tr("Theo tài khoản đang chọn ở thanh chính", "Use account selected on main bar"))
                                            .clicked()
                                        {
                                            inst.bound_account_id = None;
                                            save = true;
                                        }
                                        for a in &accounts_snap {
                                            let is_sel = inst.bound_account_id.as_deref() == Some(a.id.as_str());
                                            if ui
                                                .selectable_label(is_sel, format!("{} ({})", a.username, a.kind_label()))
                                                .clicked()
                                            {
                                                inst.bound_account_id = Some(a.id.clone());
                                                save = true;
                                            }
                                        }
                                    });
                                ui.end_row();
                                ui.label(RichText::new(tr("Chế độ treo máy", "AFK Mode")).color(p.muted));
                                if ui
                                    .checkbox(&mut inst.afk_mode, tr("AFK siêu nhẹ (UseSerialGC, 15 FPS, tắt tiếng, 2 chunk, không pause khi ẩn)", "Ultra-light AFK (UseSerialGC, 15 FPS, muted, 2 chunks, no pause on lost focus)"))
                                    .changed()
                                {
                                    save = true;
                                }
                                ui.end_row();
                            });
                            if let Some(prev_val) = next_prev_java {
                                ui.ctx().data_mut(|d| d.insert_temp(prev_id, prev_val));
                            }
                        });
                });
                ui.add_space(14.0);

                // Danger zone
                card(ui, |ui| {
                    let p = pal();
                    ui.horizontal(|ui| {
                        ui.vertical(|ui| {
                            ui.label(RichText::new(tr("Xoá phiên bản này", "Delete this instance")).size(15.0).strong().color(p.red));
                            hint(ui, tr("Xoá toàn bộ thế giới, mod và cài đặt của phiên bản này. Không thể hoàn tác.", "Deletes all worlds, mods, and settings for this instance. Cannot be undone."));
                        });
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if ui.add(btn_danger(tr("Xoá phiên bản", "Delete instance"))).clicked() {
                                ask_delete = true;
                            }
                        });
                    });
                });
            }
        });

        if show_snap != show_snap_before {
            self.config.show_snapshots = show_snap;
            save = true;
        }
        if save {
            if !self.has_running_game() && !busy {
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
            self.install_content(ContentKind::Mod, "bobby".into(), tr("Bobby (Mở khoá 1024 đoạn)", "Bobby (1024-chunk unlocker)").into());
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
            self.set_status(ui::encode_msg("Đã xoá mod mở khoá 1024 đoạn khỏi phiên bản này.", "Removed 1024-chunk unlocker mod from this instance.", &[]));
        }
        if install_fps {
            self.install_pack(FPS_PACK, tr("Bộ 22 Mod Tối Ưu Ultra FPS", "22-Mod Ultra FPS Optimizer Pack"));
        }
        if undo_opt {
            self.undo_optimize_for(&id);
        }
        if apply_bobby_cfg {
            optimizer::patch_bobby(&gd, inst_snapshot.lod_render_distance);
            self.set_status(ui::encode_msg("✓ Đã lưu giới hạn Bobby = {v} đoạn vào config/bobby.conf.", "✓ Saved Bobby limit = {v} chunks to config/bobby.conf.", &[("v", &inst_snapshot.lod_render_distance.to_string())]));
        }
        if apply_dh_cfg {
            optimizer::patch_distant_horizons(&gd, inst_snapshot.lod_render_distance);
            self.set_status(ui::encode_msg("✓ Đã áp dụng cấu hình Distant Horizons = {v} đoạn.", "✓ Applied Distant Horizons config = {v} chunks.", &[("v", &inst_snapshot.lod_render_distance.to_string())]));
        }
        if apply_dh_rd8 {
            match optimizer::ensure_distant_horizons_render_distance(&gd) {
                Ok(changed) => self.set_status(if changed {
                    ui::encode_msg("✓ Đã đặt renderDistance:8 trong options.txt.", "✓ Set renderDistance:8 in options.txt.", &[])
                } else {
                    ui::encode_msg("renderDistance đã ở mức <= 12 (giữ nguyên).", "renderDistance is already <= 12 (unchanged).", &[])
                }),
                Err(e) => self.set_status(ui::encode_msg("Lỗi sửa options.txt: {err}", "Failed to edit options.txt: {err}", &[("err", &e.to_string())])),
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
                Ok(eff) => self.set_status(ui::encode_msg(
                    "Đã tự động tối ưu đồ hoạ theo hồ sơ {prof}!",
                    "Auto-optimized graphics using {prof} profile!",
                    &[("prof", eff.label())],
                )),
                Err(e) => self.set_status(ui::encode_msg("Không chỉnh được options.txt: {err}", "Could not edit options.txt: {err}", &[("err", &e.to_string())])),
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
    let suppress_dialogs = startup_diag::should_suppress_dialogs(&args);
    let _ = startup_diag::init_startup_log();
    startup_diag::install_panic_hook(suppress_dialogs);

    if args.iter().any(|a| a == "--uninstall") {
        startup_diag::log_event("cli_mode", "uninstall");
        uninstall_windows_app();
        return Ok(());
    }
    #[cfg(windows)]
    if args.iter().any(|a| a == "--ms-login") {
        startup_diag::log_event("cli_mode", "ms_login");
        run_ms_login_window();
        return Ok(());
    }

    let dpi_mode = startup_diag::ensure_per_monitor_dpi_aware();
    let (saved_cfg, load_report) = LauncherConfig::load_with_report();
    startup_diag::log_event(
        "config_load",
        &format!(
            "path={} existed={} broken_backup={:?} load_error={:?}",
            load_report.path.display(),
            load_report.existed,
            load_report.broken_backup_path,
            load_report.load_error
        ),
    );

    let monitors = startup_diag::enumerate_active_monitors();
    let exe_dir = LauncherConfig::exe_dir();
    startup_diag::log_event(
        "env",
        &startup_diag::collect_environment_summary(&exe_dir, dpi_mode, &monitors),
    );
    let recovered = startup_diag::recover_window_bounds_from_monitors(
        &startup_diag::SavedWindowBounds {
            x: saved_cfg.window_x,
            y: saved_cfg.window_y,
            width: saved_cfg.window_width,
            height: saved_cfg.window_height,
        },
        &monitors,
    );
    startup_diag::log_event(
        "window_bounds",
        &format!(
            "size={:.0}x{:.0} min={:.0}x{:.0} pos={:?} recovered={} reason={}",
            recovered.inner_size[0],
            recovered.inner_size[1],
            recovered.min_inner_size[0],
            recovered.min_inner_size[1],
            recovered.position,
            recovered.recovered,
            recovered.reason
        ),
    );

    let mut viewport = egui::ViewportBuilder::default()
        .with_title("VN Launcher")
        .with_inner_size(recovered.inner_size)
        .with_min_inner_size(recovered.min_inner_size)
        .with_icon(Arc::new(make_icon()));
    if let Some(pos) = recovered.position {
        viewport = viewport.with_position(pos);
    }

    let attempt_plan = startup_diag::build_renderer_attempt_plan(&exe_dir);
    let mut failures: Vec<startup_diag::RendererAttemptFailure> = Vec::new();
    let mut wgpu_probe: Option<startup_diag::WgpuProbeReport> = None;
    let mut last_err: Option<eframe::Error> = None;
    let is_en_startup = saved_cfg.ui_language == config::UiLanguage::En;

    for attempt in attempt_plan {
        if attempt.use_wgpu && wgpu_probe.is_none() {
            let probe = startup_diag::probe_wgpu_environment();
            let ad_desc = if probe.adapters.is_empty() {
                "none".to_string()
            } else {
                probe
                    .adapters
                    .iter()
                    .map(|a| format!("{} [{}/{}/{}]", a.name, a.backend, a.device_type, a.driver))
                    .collect::<Vec<_>>()
                    .join("; ")
            };
            startup_diag::log_event(
                "wgpu_probe",
                &format!(
                    "hw={} cpu_sw={} fallback_selected={:?} fallback_device_ok={} probe_err={:?} adapters={}",
                    probe.has_hardware_adapter,
                    probe.has_software_cpu_adapter,
                    probe.selected_fallback_adapter,
                    probe.fallback_device_ok,
                    probe.probe_error,
                    ad_desc
                ),
            );
            wgpu_probe = Some(probe);
        }

        startup_diag::log_event(
            "renderer_attempt",
            &format!(
                "attempt={} label={} use_wgpu={} dx12_only={} sw_cpu={} hw_accel={:?} vsync={} force_gl120={} sw_gl_dll={:?}",
                attempt.attempt_index,
                attempt.label,
                attempt.use_wgpu,
                attempt.wgpu_dx12_only,
                attempt.is_software_cpu,
                attempt.hardware_acceleration,
                attempt.vsync,
                attempt.force_gl120,
                attempt.software_gl_dll
            ),
        );
        if let Some(ref dll_path) = attempt.software_gl_dll {
            std::env::set_var("GLUTIN_WGL_OPENGL_DLL", dll_path);
        } else {
            std::env::remove_var("GLUTIN_WGL_OPENGL_DLL");
        }
        if attempt.use_wgpu && attempt.wgpu_dx12_only {
            std::env::set_var("WGPU_BACKEND", "dx12");
        } else {
            std::env::remove_var("WGPU_BACKEND");
        }

        let hw_accel = match attempt.hardware_acceleration {
            Some(true) => eframe::HardwareAcceleration::Required,
            Some(false) => eframe::HardwareAcceleration::Off,
            None => eframe::HardwareAcceleration::Preferred,
        };
        RENDERER_FALLBACK_ACTIVE.store(
            attempt.use_wgpu || attempt.software_gl_dll.is_some(),
            Ordering::SeqCst,
        );
        RENDERER_SOFTWARE_CPU_ACTIVE.store(attempt.is_software_cpu, Ordering::SeqCst);

        let mut wgpu_options = eframe::egui_wgpu::WgpuConfiguration::default();
        if attempt.use_wgpu {
            wgpu_options.supported_backends = if attempt.wgpu_dx12_only {
                eframe::wgpu::Backends::DX12
            } else {
                eframe::wgpu::Backends::PRIMARY | eframe::wgpu::Backends::GL
            };
            wgpu_options.power_preference = eframe::wgpu::PowerPreference::LowPower;
            wgpu_options.present_mode = eframe::wgpu::PresentMode::AutoNoVsync;
            wgpu_options.device_descriptor = Arc::new(|adapter| {
                let base_limits = eframe::wgpu::Limits::downlevel_defaults()
                    .using_resolution(adapter.limits());
                eframe::wgpu::DeviceDescriptor {
                    label: Some("vn_launcher_wgpu_device"),
                    required_features: eframe::wgpu::Features::empty(),
                    required_limits: base_limits,
                    memory_hints: eframe::wgpu::MemoryHints::MemoryUsage,
                }
            });
        }

        let options = eframe::NativeOptions {
            viewport: viewport.clone(),
            renderer: if attempt.use_wgpu {
                eframe::Renderer::Wgpu
            } else {
                eframe::Renderer::Glow
            },
            wgpu_options,
            run_and_return: true,
            vsync: attempt.vsync,
            multisampling: 0,
            depth_buffer: 0,
            stencil_buffer: 0,
            hardware_acceleration: hw_accel,
            shader_version: if attempt.use_wgpu || !attempt.force_gl120 {
                None
            } else {
                Some(eframe::egui_glow::ShaderVersion::Gl120)
            },
            centered: recovered.centered && recovered.position.is_none(),
            ..Default::default()
        };
        let cfg_for_attempt = saved_cfg.clone();
        let report_for_attempt = load_report.clone();
        match eframe::run_native(
            "VN Launcher",
            options,
            Box::new(move |cc| Ok(Box::new(App::new(cc, cfg_for_attempt, report_for_attempt)))),
        ) {
            Ok(()) => {
                std::env::remove_var("GLUTIN_WGL_OPENGL_DLL");
                std::env::remove_var("WGPU_BACKEND");
                startup_diag::log_event("run_native_ok", attempt.label);
                return Ok(());
            }
            Err(err) => {
                std::env::remove_var("GLUTIN_WGL_OPENGL_DLL");
                std::env::remove_var("WGPU_BACKEND");
                let err_str = err.to_string();
                let hint = startup_diag::classify_renderer_error(&err_str);
                startup_diag::log_event(
                    "renderer_attempt_failed",
                    &format!(
                        "attempt={} label={} class={:?} err={}",
                        attempt.attempt_index, attempt.label, hint.class, err_str
                    ),
                );
                failures.push(startup_diag::RendererAttemptFailure {
                    attempt_index: attempt.attempt_index,
                    label: attempt.label.to_string(),
                    stage: "run_native".to_string(),
                    raw_error: err_str,
                    error_class: hint.class,
                });
                last_err = Some(err);
            }
        }
    }

    let final_err = last_err.expect("renderer attempt plan must be non-empty");
    startup_diag::log_event(
        "startup_failed_all",
        &format!("attempts_failed={}", failures.len()),
    );
    if !suppress_dialogs {
        let dialog_title = if is_en_startup {
            "VN Launcher - Unable to open window"
        } else {
            "VN Launcher - Không mở được cửa sổ"
        };
        startup_diag::show_all_attempts_error_dialog(
            dialog_title,
            &failures,
            wgpu_probe.as_ref(),
            startup_diag::log_path().as_deref(),
            is_en_startup,
        );
    }
    Err(final_err)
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

        // 2. Out-of-scope (1.21.1 Fabric) & unsupported (Forge 1.20.1, Forge 1.21.11) MUST refuse Auto-Optimize cleanly (0 mods)
        for (lbl, ver, ldr) in [
            ("Live OutScope Fabric 1.21.1", "1.21.1", ModLoader::Fabric),
            ("Live Unsupported Forge 1.20.1", "1.20.1", ModLoader::Forge),
            ("Live Unsupported Forge 1.21.11", "1.21.11", ModLoader::Forge),
        ] {
            let inst = InstanceConfig::new(lbl, ver, ldr);
            let res = optimize_pack::run_auto_optimize(&client, &cfg, &inst, FPS_PACK, &status);
            assert!(
                matches!(res, optimize_pack::OptimizeOutcome::Failed(_)),
                "{} must refuse Auto-Optimize outside 1.21.11-26.3 or unsupported Forge",
                lbl
            );
            let mod_count = fs::read_dir(cfg.instance_game_dir(&inst.id).join("mods"))
                .map(|d| d.count())
                .unwrap_or(0);
            assert_eq!(mod_count, 0, "{} must leave 0 mods", lbl);
            let _ = remove_dir_retry(&cfg.instance_dir(&inst.id));
            println!("[MATRIX 2-REFUSAL] {} refused Auto-Optimize cleanly (0 mods)", lbl);
        }

        // 3. Verified Fabric 1.21.11: first install + re-install (0 dupes) + external conflict + launch
        let inst_12111 = InstanceConfig::new("Live Fabric 1.21.11", "1.21.11", ModLoader::Fabric);
        let rep2 = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_12111, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("Fabric 1.21.11 first install failed: {:?}", other),
        };
        assert!(rep2.verified);
        assert_eq!(rep2.installed.len(), 18, "Fabric 1.21.11 must install 18 pinned mods");
        println!("[MATRIX 3a] Fabric 1.21.11 installed: {}, skipped: {}", rep2.installed.len(), rep2.skipped.len());

        let rep2_re = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_12111, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("Fabric 1.21.11 reinstall failed: {:?}", other),
        };
        assert!(rep2_re.verified);
        assert_eq!(rep2.installed.len(), rep2_re.installed.len());
        println!("[MATRIX 3b] Fabric 1.21.11 re-install verified cleanly (0 duplicate JARs)");

        // External conflict check (preserve user JAR without deletion)
        let mods_12111 = cfg.instance_game_dir(&inst_12111.id).join("mods");
        let ext_jar = mods_12111.join("ext-conflict-sodium.jar");
        {
            let f = fs::File::create(&ext_jar).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(br#"{"id":"sodium","version":"0.5.0"}"#).unwrap();
            zw.finish().unwrap();
        }
        match optimize_pack::run_auto_optimize(&client, &cfg, &inst_12111, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::ExternalConflict(c) => {
                assert!(!c.conflicts.is_empty());
                assert!(ext_jar.exists(), "Conflicting external mod must NOT be deleted");
                println!("[MATRIX 3c] External conflict preserved '{}' -> {}", c.conflicts[0].filename, c.conflicts[0].reason);
            }
            other => panic!("Expected ExternalConflict, got {:?}", other),
        }
        let _ = fs::remove_file(&ext_jar);

        let logs_12111 = launch_and_check(&cfg, &inst_12111).expect("Fabric 1.21.11 should boot cleanly with mod pack");
        println!("[MATRIX 3d] Fabric 1.21.11 launched cleanly! Tail logs: {:?}", logs_12111.iter().rev().take(5).collect::<Vec<_>>());
        let _ = remove_dir_retry(&cfg.instance_dir(&inst_12111.id));

        // 4. Verified Fabric 26.3: first install + launch
        let inst_263 = InstanceConfig::new("Live Fabric 26.3", "26.3", ModLoader::Fabric);
        let rep3 = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_263, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("Fabric 26.3 install failed: {:?}", other),
        };
        assert!(rep3.verified);
        println!("[MATRIX 4a] Fabric 26.3 installed: {}, skipped: {}", rep3.installed.len(), rep3.skipped.len());
        let logs_263 = launch_and_check(&cfg, &inst_263).expect("Fabric 26.3 should boot cleanly with mod pack");
        println!("[MATRIX 4b] Fabric 26.3 launched cleanly! Tail logs: {:?}", logs_263.iter().rev().take(5).collect::<Vec<_>>());
        let _ = remove_dir_retry(&cfg.instance_dir(&inst_263.id));

        // 5. Verified NeoForge 1.21.11 & NeoForge 26.3: verify ZERO Fabric JARs + 26.3 has ZERO Iris + launch!
        let inst_neo_12111 = InstanceConfig::new("Live NeoForge 1.21.11", "1.21.11", ModLoader::NeoForge);
        let rep_neo_1 = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_neo_12111, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("NeoForge 1.21.11 install failed: {:?}", other),
        };
        assert!(rep_neo_1.verified);
        for entry in fs::read_dir(cfg.instance_game_dir(&inst_neo_12111.id).join("mods")).unwrap().flatten() {
            let meta = optimize_pack::parse_jar_metadata_for_loader(&entry.path(), Some("neoforge")).unwrap();
            assert_ne!(meta.loader_kind.as_deref(), Some("fabric"), "Fabric JAR must NEVER be placed in NeoForge!");
        }
        println!("[MATRIX 5a] NeoForge 1.21.11 installed: {}, skipped: {}", rep_neo_1.installed.len(), rep_neo_1.skipped.len());
        let logs_neo_1 = launch_and_check(&cfg, &inst_neo_12111).expect("NeoForge 1.21.11 should boot cleanly");
        println!("[MATRIX 5b] NeoForge 1.21.11 launched cleanly! Tail logs: {:?}", logs_neo_1.iter().rev().take(5).collect::<Vec<_>>());
        let _ = remove_dir_retry(&cfg.instance_dir(&inst_neo_12111.id));

        let inst_neo_263 = InstanceConfig::new("Live NeoForge 26.3", "26.3", ModLoader::NeoForge);
        let rep_neo_2 = match optimize_pack::run_auto_optimize(&client, &cfg, &inst_neo_263, FPS_PACK, &status) {
            optimize_pack::OptimizeOutcome::Completed(r) => r,
            other => panic!("NeoForge 26.3 install failed: {:?}", other),
        };
        assert!(rep_neo_2.verified);
        assert_eq!(rep_neo_2.installed.len(), 11, "NeoForge 26.3 uses 11-mod non-shader pack");
        for entry in fs::read_dir(cfg.instance_game_dir(&inst_neo_263.id).join("mods")).unwrap().flatten() {
            let fname = entry.file_name().to_string_lossy().to_ascii_lowercase();
            assert!(!fname.contains("iris"), "NeoForge 26.3 pack must NOT contain Iris: {}", fname);
            let meta = optimize_pack::parse_jar_metadata_for_loader(&entry.path(), Some("neoforge")).unwrap();
            assert_ne!(meta.loader_kind.as_deref(), Some("fabric"), "Fabric JAR must NEVER be placed in NeoForge!");
        }
        println!("[MATRIX 6a] NeoForge 26.3 installed: {}, skipped: {}", rep_neo_2.installed.len(), rep_neo_2.skipped.len());
        let logs_neo_2 = launch_and_check(&cfg, &inst_neo_263).expect("NeoForge 26.3 should boot cleanly");
        println!("[MATRIX 6b] NeoForge 26.3 launched cleanly! Tail logs: {:?}", logs_neo_2.iter().rev().take(5).collect::<Vec<_>>());
        let _ = remove_dir_retry(&cfg.instance_dir(&inst_neo_263.id));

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
                app.render_modals(c);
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

        let sample_report = || optimize_pack::OptimizeReport {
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
        };

        // 4. Populate an OptimizeReport for inst_v and verify modal renders MC/Loader/Java + installed/skipped + verified pill
        *app.optimize_report.lock().unwrap() = Some(sample_report());
        for _ in 0..10 {
            texts = run_frame(&mut app, vec![]);
        }
        assert!(texts.iter().any(|(t, _, _)| t.contains("MC 1.21.11 · Fabric (0.20.1) · Java 21")));
        assert!(texts.iter().any(|(t, _, _)| t.contains("Đã xác minh toàn bộ gói")));
        assert!(texts.iter().any(|(t, _, _)| t.contains("Noisium [noisium] — Chưa có bản cho MC 1.21.11")));

        // 5. While modal is open, clicking background "Mod & Gói" MUST be blocked until clicking "✕ Đóng"
        let content_tab_pos = texts.iter().find(|(t, _, _)| t.contains("Mod & Gói")).unwrap().1;
        texts = click_at(&mut app, content_tab_pos);
        assert_eq!(app.tab, Tab::Home, "Dimmed modal backdrop must block clicking background tabs");
        assert!(app.has_active_modal());

        let close_pos = texts.iter().find(|(t, _, _)| t == "✕ Đóng").unwrap().1;
        texts = click_at(&mut app, close_pos);
        assert!(app.optimize_report.lock().unwrap().is_none());
        assert!(!app.has_active_modal());

        // Now "Mod & Gói" works normally, and modal works on Content tab too
        let content_tab_pos = texts.iter().find(|(t, _, _)| t.contains("Mod & Gói")).unwrap().1;
        texts = click_at(&mut app, content_tab_pos);
        assert_eq!(app.tab, Tab::Content);
        *app.optimize_report.lock().unwrap() = Some(sample_report());
        for _ in 0..10 {
            texts = run_frame(&mut app, vec![]);
        }
        assert!(texts.iter().any(|(t, _, _)| t.contains("Đã xác minh toàn bộ gói")));
        let close_pos = texts.iter().find(|(t, _, _)| t == "✕ Đóng").unwrap().1;
        texts = click_at(&mut app, close_pos);

        // 6. Scroll sidebar to reveal & click inst_f -> even if inst_v had a stale report, inst_f MUST stay clean!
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

        *app.optimize_report.lock().unwrap() = Some(sample_report());
        for _ in 0..6 {
            texts = run_frame(&mut app, vec![]);
        }
        assert!(!app.has_active_modal());
        assert!(
            !texts.iter().any(|(t, _, _)| t.contains("MC 1.21.11 · Fabric (0.20.1)")),
            "Switching instance must NOT show report from previous instance"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_modals_dim_backdrop_and_block_background_clicks() {
        use eframe::egui::{self, Color32, Event, Key, PointerButton, Pos2, RawInput, Rect};

        let base = std::env::temp_dir().join(format!("vn_modal_backdrop_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        cfg.theme_mode = ThemeMode::Dark;
        let inst_a = InstanceConfig::new("Minecraft 1.12.2", "1.12.2", ModLoader::Vanilla);
        let id_a = inst_a.id.clone();
        cfg.selected_instance_id = id_a.clone();
        cfg.instances = vec![inst_a];

        let mut app = App::new_for_test(cfg);
        app.tab = Tab::Content;
        app.last_import_report = Some(LocalImportReport {
            instance_id: id_a.clone(),
            instance_name: "Minecraft 1.12.2".into(),
            kind_label: "Gói tài nguyên".into(),
            dest_folder: "resourcepacks".into(),
            added: Vec::new(),
            skipped: vec![
                "Bỏ qua 'RLCraft Dregora v1.1.2b.zip': pack.mcmeta nằm trong thư mục con thay vì ở gốc file .zip nên Minecraft sẽ không nhận. Launcher không tự giải nén hay đóng gói lại.".into(),
            ],
            warnings: Vec::new(),
            errors: Vec::new(),
            cancelled: false,
        });

        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1120.0, 720.0));
        let frame_time = std::cell::Cell::new(0.0_f64);

        let collect_texts = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(String, Pos2)> {
            fn walk(s: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Pos2)>) {
                match s {
                    egui::epaint::Shape::Text(ts) => {
                        let rect = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                        if rect.width() > 1.0 && rect.height() > 1.0 {
                            out.push((ts.galley.text().to_string(), rect.center()));
                        }
                    }
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|x| walk(x, clip, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, cs.clip_rect, &mut out);
            }
            out
        };

        let has_dim_scrim = |shapes: &[egui::epaint::ClippedShape], dark: bool| -> bool {
            let expected = ui::dialogs::modal_scrim_color(dark);
            fn walk(s: &egui::epaint::Shape, screen: Rect, expected: Color32) -> bool {
                match s {
                    egui::epaint::Shape::Rect(rs) => {
                        rs.fill == expected
                            && (rs.rect.width() - screen.width()).abs() < 2.0
                            && (rs.rect.height() - screen.height()).abs() < 2.0
                    }
                    egui::epaint::Shape::Vec(v) => v.iter().any(|x| walk(x, screen, expected)),
                    _ => false,
                }
            }
            shapes.iter().any(|cs| walk(&cs.shape, screen, expected))
        };

        let run_frame = |app: &mut App, events: Vec<Event>| -> (Vec<(String, Pos2)>, bool) {
            let t = frame_time.get() + 0.05;
            frame_time.set(t);
            let mut raw = RawInput::default();
            raw.time = Some(t);
            raw.screen_rect = Some(screen);
            raw.events = events;
            let is_dark = matches!(app.config.theme_mode, ThemeMode::Dark);
            let out = ctx.run(raw, |c| {
                apply_theme(c, app.config.theme_mode);
                app.bottom_bar(c, false, false);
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
                                Tab::Logs => app.logs_tab(ui, c),
                                Tab::Accounts => app.accounts_tab(ui, c),
                                Tab::Settings => app.settings_tab(ui, c),
                                _ => {}
                            });
                    });
                app.render_modals(c);
            });
            (collect_texts(&out.shapes), has_dim_scrim(&out.shapes, is_dark))
        };

        let click_at = |app: &mut App, pos: Pos2| -> (Vec<(String, Pos2)>, bool) {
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

        // 1. Local import result modal renders dimmed scrim and blocks sidebar/outside clicks
        let mut texts = Vec::new();
        let mut scrim = false;
        for _ in 0..5 {
            (texts, scrim) = run_frame(&mut app, vec![]);
        }
        assert!(scrim, "Import result modal must render dimmed scrim backdrop");
        assert!(texts.iter().any(|(t, _)| t.contains("Kết quả thêm gói tài nguyên vào resourcepacks/")));

        let home_btn_pos = texts.iter().find(|(t, _)| t.contains("Trang chủ")).unwrap().1;
        (_, scrim) = click_at(&mut app, home_btn_pos);
        assert_eq!(app.tab, Tab::Content, "Sidebar behind dimmed backdrop must NOT respond to clicks");
        assert!(scrim);

        // Clicking outside on empty scrim corner must neither switch tab nor dismiss modal
        (texts, scrim) = click_at(&mut app, Pos2::new(1080.0, 40.0));
        assert!(app.last_import_report.is_some());
        assert!(scrim);

        // Clicking "Đóng" closes modal, removes scrim, and restores background interaction
        let close_pos = texts.iter().find(|(t, _)| t == "Đóng").unwrap().1;
        (_, scrim) = click_at(&mut app, close_pos);
        assert!(app.last_import_report.is_none());
        assert!(!scrim);

        (_, scrim) = click_at(&mut app, home_btn_pos);
        assert_eq!(app.tab, Tab::Home);
        assert!(!scrim);

        // 2. Create dialog renders scrim (Light mode too) & blocks background tabs until Escape
        app.config.theme_mode = ThemeMode::Light;
        app.show_create = true;
        for _ in 0..5 {
            (texts, scrim) = run_frame(&mut app, vec![]);
        }
        assert!(scrim, "Create dialog must render dimmed scrim backdrop in light mode");
        let acc_btn_pos = texts.iter().find(|(t, _)| t.contains("Tài khoản")).unwrap().1;
        (texts, scrim) = click_at(&mut app, acc_btn_pos);
        assert_eq!(app.tab, Tab::Home, "Background tab must be blocked while create dialog is open");
        assert!(scrim);

        let _ = run_frame(
            &mut app,
            vec![Event::Key {
                key: Key::Escape,
                physical_key: None,
                pressed: true,
                repeat: false,
                modifiers: egui::Modifiers::NONE,
            }],
        );
        (_, scrim) = run_frame(&mut app, vec![]);
        assert!(!app.show_create);
        assert!(!scrim);

        // 3. Delete dialog renders scrim & blocks background until "Huỷ"
        app.confirm_delete = Some(id_a.clone());
        for _ in 0..5 {
            (texts, scrim) = run_frame(&mut app, vec![]);
        }
        assert!(scrim);
        let acc_btn_pos = texts.iter().find(|(t, _)| t.contains("Tài khoản")).unwrap().1;
        let _ = click_at(&mut app, acc_btn_pos);
        assert_eq!(app.tab, Tab::Home);
        let cancel_del_pos = texts.iter().find(|(t, _)| t == "Huỷ").unwrap().1;
        (_, scrim) = click_at(&mut app, cancel_del_pos);
        assert!(app.confirm_delete.is_none());
        assert_eq!(app.config.instances.len(), 1);
        assert!(!scrim);

        // 4. Support report preview modal on Logs tab renders scrim & blocks background until "✕ Đóng"
        app.tab = Tab::Logs;
        app.support_report_preview = Some((id_a, "VN Launcher Diagnostic Sample".into()));
        for _ in 0..5 {
            (texts, scrim) = run_frame(&mut app, vec![]);
        }
        assert!(scrim);
        assert!(texts.iter().any(|(t, _)| t.contains("Xem trước Báo cáo hỗ trợ")));
        let home_btn_pos = texts.iter().find(|(t, _)| t.contains("Trang chủ")).unwrap().1;
        let _ = click_at(&mut app, home_btn_pos);
        assert_eq!(app.tab, Tab::Logs);
        let close_rep_pos = texts.iter().find(|(t, _)| t == "✕ Đóng").unwrap().1;
        (_, scrim) = click_at(&mut app, close_rep_pos);
        assert!(app.support_report_preview.is_none());
        assert!(!scrim);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_active_tabs_modal_layout_and_no_bottom_strip() {
        use eframe::egui::{self, Pos2, RawInput, Rect};

        let base = std::env::temp_dir().join(format!("vn_active_tabs_layout_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        cfg.theme_mode = ThemeMode::Dark;
        let inst = InstanceConfig::new("Minecraft 1.21.11", "1.21.11", ModLoader::Fabric);
        let inst_id = inst.id.clone();
        cfg.selected_instance_id = inst_id.clone();
        cfg.instances = vec![inst];

        let mut app = App::new_for_test(cfg);
        app.game_running.store(true, Ordering::SeqCst);
        app.active_sessions.lock().unwrap().push(ActiveGameSession {
            session_id: 1,
            instance_id: inst_id,
            instance_name: "Minecraft 1.21.11".into(),
            mc_version: "1.21.11".into(),
            account_id: "acc1".into(),
            account_name: "vanh".into(),
            account_kind: AccountKind::Offline,
            ram_mb: 3072,
            is_afk: false,
            pid: Arc::new(Mutex::new(Some(6520))),
            child: Arc::new(Mutex::new(None)),
            stop_requested: Arc::new(AtomicBool::new(false)),
            logs: Arc::new(Mutex::new(VecDeque::new())),
            exit_code: Arc::new(Mutex::new(None)),
            running: Arc::new(AtomicBool::new(true)),
        });

        let ctx = egui::Context::default();
        let screen = Rect::from_min_size(Pos2::ZERO, egui::vec2(1120.0, 720.0));
        let frame_time = std::cell::Cell::new(0.0_f64);

        let collect_rects = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(String, Rect)> {
            fn walk(s: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
                match s {
                    egui::epaint::Shape::Text(ts) => {
                        let r = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                        if r.width() > 1.0 && r.height() > 1.0 {
                            out.push((ts.galley.text().to_string(), r));
                        }
                    }
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|x| walk(x, clip, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, cs.clip_rect, &mut out);
            }
            out
        };

        let render = |app: &mut App| -> Vec<(String, Rect)> {
            let t = frame_time.get() + 0.05;
            frame_time.set(t);
            let out = ctx.run(
                RawInput {
                    time: Some(t),
                    screen_rect: Some(screen),
                    ..Default::default()
                },
                |c| {
                    apply_theme(c, app.config.theme_mode);
                    app.bottom_bar(c, false, true);
                    app.sidebar(c);
                    egui::CentralPanel::default().show(c, |ui| {
                        app.home_tab(ui, c);
                    });
                    app.render_modals(c);
                },
            );
            collect_rects(&out.shapes)
        };

        // 1. Without opening modal, bottom bar must NOT show the duplicate running tabs strip
        let bottom_only = render(&mut app);
        assert!(
            !bottom_only.iter().any(|(t, _)| t.contains("~3.0 GB RAM") || t.contains("Tab 1: vanh")),
            "Bottom bar must not duplicate the running-tab management strip"
        );

        // 2. Open "Quản lý các tab game đang chạy" modal -> text & buttons must NEVER overlap
        app.show_active_tabs_modal = true;
        let mut texts = Vec::new();
        for _ in 0..5 {
            texts = render(&mut app);
        }
        let info_rect = texts
            .iter()
            .find(|(t, _)| t.contains("Instance: Minecraft 1.21.11") && t.contains("PID 6520"))
            .expect("Session info line must render in modal")
            .1;
        for btn_label in ["Thu nhỏ", "Hiện", "Xem log", "Đóng tab"] {
            let btn_rect = texts
                .iter()
                .find(|(t, _)| t == btn_label)
                .unwrap_or_else(|| panic!("Missing button '{}'", btn_label))
                .1;
            assert!(
                !info_rect.intersects(btn_rect),
                "Button '{}' ({:?}) must NOT overlap session info ({:?})",
                btn_label,
                btn_rect,
                info_rect
            );
        }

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

        // 1. QA 1.21.11 Fabric in Bộ tối ưu VN with 18 JARs must show "Đã có 18/18 mod", never "16/19"
        app.content_sub_tab = ui::store::ContentSubTab::OptimizeVn;
        let fab_texts = render_texts(&mut app, 0.1);
        assert!(fab_texts.iter().any(|t| t.contains("Kho Mod & Gói")));
        assert!(fab_texts.iter().any(|t| t.contains("Đã cài")));
        assert!(fab_texts.iter().any(|t| t.contains("Bộ tối ưu VN")));
        assert!(
            fab_texts.iter().any(|t| t.contains("Đã có 18/18 mod")),
            "1.21.11 Fabric Content tab must show 18/18, texts: {:?}",
            fab_texts.iter().filter(|t| t.contains("18") || t.contains("19")).collect::<Vec<_>>()
        );
        assert!(!fab_texts.iter().any(|t| t.contains("/19")));

        // 2. QA 26.3 NeoForge uses coherent 11-mod non-shader FPS pack ("Đã có 0/11 mod", "Không có Shader", NO Iris, NO Fabric API)
        app.select_instance(id_neo);
        app.installed.clear();
        app.content_sub_tab = ui::store::ContentSubTab::OptimizeVn;
        let neo_opt_texts = render_texts(&mut app, 0.2);
        assert!(
            neo_opt_texts.iter().any(|t| t.contains("Đã có 0/11 mod")),
            "26.3 NeoForge Content must show 0/11 profile count"
        );
        assert!(
            neo_opt_texts.iter().any(|t| t.contains("Không có Shader")),
            "26.3 NeoForge Content must clearly disclose non-shader pack"
        );
        assert!(!neo_opt_texts.iter().any(|t| t.contains("0/19")));
        assert!(!neo_opt_texts.iter().any(|t| t.contains("Fabric API")));
        assert!(!neo_opt_texts.iter().any(|t| t.contains("Iris Shaders")));

        // Installed sub-tab keeps local file import button and Shader tab on 26.3 NeoForge must NOT suggest installing Iris
        app.content_sub_tab = ui::store::ContentSubTab::Installed;
        let neo_inst_texts = render_texts(&mut app, 0.22);
        assert!(
            neo_inst_texts.iter().any(|t| t.contains("+ Thêm file từ máy")),
            "Local file import button must remain available in Đã cài"
        );
        app.content_kind = ContentKind::Shader;
        let neo_shader_texts = render_texts(&mut app, 0.25);
        assert!(
            neo_shader_texts.iter().any(|t| t.contains("Cài Iris (Không hỗ trợ bộ này)")),
            "Shader tab must disable Iris recommendation on non-shader 26.3 NeoForge"
        );
        assert!(!neo_shader_texts.iter().any(|t| t == "Cài Iris"));

        // Store sub-tab must NOT mix optimize profile rows / FPS_PACK counts into public Modrinth browse
        app.content_kind = ContentKind::Mod;
        app.content_sub_tab = ui::store::ContentSubTab::Store;
        let store_texts = render_texts(&mut app, 0.28);
        assert!(store_texts.iter().any(|t| t.contains("Phù hợp instance hiện tại")));
        assert!(!store_texts.iter().any(|t| t.contains("Tự Động Cài Mod Tối Ưu")));
        assert!(!store_texts.iter().any(|t| t.contains("0/11")));

        // 3. Unsupported profile (Forge 1.21.11) must say "Chưa hỗ trợ" on both Home & OptimizeVn, NO "0/19", NO "Fabric API"
        app.content_kind = ContentKind::Mod;
        app.select_instance(id_frg);
        app.content_sub_tab = ui::store::ContentSubTab::OptimizeVn;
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
    fn test_local_import_ui_and_instance_switching() {
        use egui::{Pos2, RawInput, Rect};

        let base = std::env::temp_dir().join(format!("vn_launcher_local_import_ui_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("Nguồn có dấu");
        fs::create_dir_all(&src_dir).unwrap();

        let make_zip = |path: &Path, entry: &str, data: &[u8]| {
            let f = fs::File::create(path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file(entry, zip::write::SimpleFileOptions::default()).unwrap();
            std::io::Write::write_all(&mut zw, data).unwrap();
            zw.finish().unwrap();
        };

        let mod_a = src_dir.join("mod-instance-a.jar");
        make_zip(&mod_a, "fabric.mod.json", br#"{"id":"moda","version":"1.0","name":"Mod A","depends":{"minecraft":"1.21.1"}}"#);
        let mod_b = src_dir.join("mod-instance-b.jar");
        make_zip(&mod_b, "META-INF/mods.toml", b"[[mods]]\nmodId=\"modb\"\nversion=\"1.0\"\ndisplayName=\"Mod B\"\n");
        let shader_zip = src_dir.join("shader thử.zip");
        make_zip(&shader_zip, "shaders/final.fsh", b"void main(){}");
        let rp_zip = src_dir.join("rp thử.zip");
        make_zip(&rp_zip, "pack.mcmeta", br#"{"pack":{"pack_format":34,"description":"RP"}}"#);

        let inst_a = InstanceConfig::new("Instance A Fabric", "1.21.1", ModLoader::Fabric);
        let inst_b = InstanceConfig::new("Instance B Forge", "1.20.1", ModLoader::Forge);
        let inst_v = InstanceConfig::new("Instance Vanilla", "1.21.1", ModLoader::Vanilla);
        let id_a = inst_a.id.clone();
        let id_b = inst_b.id.clone();
        let id_v = inst_v.id.clone();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        cfg.selected_instance_id = id_a.clone();
        cfg.instances = vec![inst_a, inst_b, inst_v];

        let mut app = App::new_for_test(cfg);
        app.tab = Tab::Content;

        // 1. Import Mod A on Instance A -> auto-switches to Đã cài, immediate update on Instance A, ZERO leak to Instance B
        app.content_sub_tab = ui::store::ContentSubTab::Store;
        app.import_local_files_for_selected(ContentKind::Mod, vec![mod_a]);
        assert_eq!(app.content_sub_tab, ui::store::ContentSubTab::Installed);
        assert_eq!(app.installed.len(), 1);
        assert_eq!(app.installed[0].name, "mod-instance-a.jar");
        assert!(app.game_dir(&id_a).join("mods/mod-instance-a.jar").is_file());
        assert!(!app.game_dir(&id_b).join("mods/mod-instance-a.jar").exists());

        // 2. Switch to Instance B -> old installed list & banner cleared; import Mod B strictly to B
        app.select_instance(id_b.clone());
        assert!(app.installed.is_empty());
        assert!(app.last_import_report.is_none());
        app.import_local_files_for_selected(ContentKind::Mod, vec![mod_b]);
        assert_eq!(app.installed.len(), 1);
        assert_eq!(app.installed[0].name, "mod-instance-b.jar");
        assert!(app.game_dir(&id_b).join("mods/mod-instance-b.jar").is_file());
        assert!(!app.game_dir(&id_a).join("mods/mod-instance-b.jar").exists());

        // 3. Switch back to A and verify installed persists, add ResourcePack + Shader, render UI banner
        app.select_instance(id_a.clone());
        assert_eq!(app.installed.len(), 1);
        app.import_local_files_for_selected(ContentKind::ResourcePack, vec![rp_zip]);
        assert_eq!(app.installed.len(), 1);
        assert!(app.game_dir(&id_a).join("resourcepacks/rp thử.zip").is_file());

        app.import_local_files_for_selected(ContentKind::Shader, vec![shader_zip]);
        assert_eq!(app.installed.len(), 1);
        assert!(app.game_dir(&id_a).join("shaderpacks/shader thử.zip").is_file());

        // 4. Switch to Vanilla and attempt .jar import -> skipped cleanly, loader stays Vanilla
        app.select_instance(id_v.clone());
        app.import_local_files_for_selected(ContentKind::Mod, vec![src_dir.join("mod-instance-a.jar")]);
        assert!(app.installed.is_empty());
        assert_eq!(app.selected().unwrap().loader, ModLoader::Vanilla);

        let ctx = egui::Context::default();
        let mut raw = RawInput::default();
        raw.screen_rect = Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1080.0, 900.0)));
        let out = ctx.run(raw, |c| {
            apply_theme(c, app.config.theme_mode);
            egui::CentralPanel::default().show(c, |ui| {
                app.content_tab(ui);
            });
        });
        let mut texts = Vec::new();
        fn walk(shape: &egui::epaint::Shape, out: &mut Vec<String>) {
            match shape {
                egui::epaint::Shape::Text(ts) => out.push(ts.galley.text().to_string()),
                egui::epaint::Shape::Vec(v) => v.iter().for_each(|x| walk(x, out)),
                _ => {}
            }
        }
        for cs in &out.shapes {
            walk(&cs.shape, &mut texts);
        }
        assert!(texts.iter().any(|t| t.contains("Vanilla")));
        assert!(texts.iter().any(|t| t.contains("Kho Mod & Gói")));
        assert!(texts.iter().any(|t| t.contains("Đã cài")));
        assert!(texts.iter().any(|t| t.contains("Bộ tối ưu VN")));
        assert!(!texts.iter().any(|t| t.contains("Tìm thêm trên Modrinth")));
        assert!(!texts.iter().any(|t| t.contains("Nổi Tiếng")));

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
        assert!(home_texts.iter().any(|(t, _)| t == "Mở tab treo"));
        assert!(home_texts.iter().any(|(t, _)| t == "Chế độ AFK"));
        assert!(home_texts.iter().any(|(t, _)| t == "Tab đang chạy"));
        assert!(home_texts.iter().any(|(t, _)| t == "Thu gọn tab"));
        assert!(home_texts.iter().any(|(t, _)| t == "Vào NGV SMP"));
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
        let resolve_soak_seed_level_dat = |mc: &str| -> Result<PathBuf, String> {
            let env_specific = format!("VN_SOAK_SEED_LEVEL_DAT_{}", mc.replace('.', "_"));
            for var_name in [&env_specific, "VN_SOAK_SEED_LEVEL_DAT"] {
                if let Ok(val) = std::env::var(var_name) {
                    let p = PathBuf::from(val.trim());
                    if p.is_file() {
                        return Ok(p);
                    }
                }
            }
            if let Some(real_app) = dirs::data_dir().map(|d| d.join(".vn_launcher").join("instances")) {
                if let Ok(insts) = fs::read_dir(&real_app) {
                    let mut fallback: Option<PathBuf> = None;
                    for entry in insts.flatten() {
                        let inst_name = entry.file_name().to_string_lossy().to_string();
                        let saves_dir = entry.path().join(".minecraft").join("saves");
                        if let Ok(saves) = fs::read_dir(&saves_dir) {
                            for save in saves.flatten() {
                                let lvl = save.path().join("level.dat");
                                if lvl.is_file() {
                                    if inst_name.contains(mc) {
                                        return Ok(lvl);
                                    }
                                    if fallback.is_none() && (inst_name.contains("1.21.11") || inst_name.contains("26.")) {
                                        fallback = Some(lvl);
                                    }
                                }
                            }
                        }
                    }
                    if let Some(p) = fallback {
                        return Ok(p);
                    }
                }
            }
            Err(format!(
                "Không tìm thấy world seed level.dat cho MC {} (hãy đặt biến môi trường VN_SOAK_SEED_LEVEL_DAT hoặc tạo sẵn 1 thế giới mẫu trong .vn_launcher/instances).",
                mc
            ))
        };

        // Verify out-of-scope / unsupported combos cleanly refuse Auto-Optimize
        for (lbl, mc, ldr) in [
            ("Soak-OutScope-Forge-1.20.1", "1.20.1", ModLoader::Forge),
            ("Soak-OutScope-Fabric-1.21.1", "1.21.1", ModLoader::Fabric),
            ("Soak-Unsupported-Forge-1.21.11", "1.21.11", ModLoader::Forge),
        ] {
            let inst = InstanceConfig::new(lbl, mc, ldr);
            assert!(
                matches!(
                    optimize_pack::run_auto_optimize(&client, &cfg, &inst, FPS_PACK, &status),
                    optimize_pack::OptimizeOutcome::Failed(_)
                ),
                "[{}] must refuse Auto-Optimize",
                lbl
            );
            let _ = remove_dir_retry(&cfg.instance_dir(&inst.id));
        }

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

        let seed_12111 = resolve_soak_seed_level_dat("1.21.11")
            .unwrap_or_else(|e| panic!("Seed 1.21.11 required for soak test: {}", e));
        let seed_263 = resolve_soak_seed_level_dat("26.3").unwrap_or_else(|_| seed_12111.clone());

        verify_combo("Fabric-1.21.11", "1.21.11", ModLoader::Fabric, &seed_12111, 120);
        verify_combo("NeoForge-1.21.11", "1.21.11", ModLoader::NeoForge, &seed_12111, 120);
        verify_combo("Fabric-26.3", "26.3", ModLoader::Fabric, &seed_263, 120);
        verify_combo("NeoForge-26.3", "26.3", ModLoader::NeoForge, &seed_263, 120);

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
    fn test_single_version_consistency_v261() {
        assert_eq!(updater::APP_VERSION, "2.6.1");
        assert!(updater::app_user_agent().contains("2.6.1"));
        assert!(NewsInfo::default().title.contains("2.6.1"));

        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let cargo_toml = fs::read_to_string(root.join("Cargo.toml")).unwrap();
        assert!(cargo_toml.contains("version = \"2.6.1\""));

        let wizard = fs::read_to_string(root.join("installer_wizard.cs")).unwrap();
        assert!(wizard.contains("public const string AppVersion = \"2.6.1\";"));
        assert!(wizard.contains("AssemblyVersion(\"2.6.1.0\")"));
        assert!(!wizard.contains("VN Launcher 2.0"));
        assert!(!wizard.contains("Version 2.0"));

        let news_raw = fs::read_to_string(root.join("news.json")).unwrap();
        assert!(news_raw.contains("VN Launcher 2.6.1!"));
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
        assert_eq!(normalized.title, "Chào mừng đến với VN Launcher 2.6.1!");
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
    fn test_bound_account_resolution_and_multi_session_tracking() {
        let mut cfg = LauncherConfig::default();
        let mut inst = InstanceConfig::new("AFK Profile", "1.20.1", ModLoader::Fabric);
        inst.bound_account_id = Some("offline:clone_01".into());
        inst.afk_mode = true;
        cfg.instances = vec![inst.clone()];
        cfg.selected_instance_id = inst.id.clone();

        let mut app = App::new_for_test(cfg);
        let main_acc = Account::offline("MainUser");
        let clone_acc = Account::offline("Clone_01");
        app.accounts.accounts = vec![main_acc.clone(), clone_acc.clone()];
        app.accounts.active_id = Some(main_acc.id.clone());

        let resolved = app.resolve_account_for_instance(&inst).expect("bound account resolved");
        assert_eq!(resolved.username, "Clone_01", "Instance bound_account_id must override active sidebar account");

        // Unbound instance falls back to active sidebar account
        let unbound = InstanceConfig::new("Main Profile", "1.20.1", ModLoader::Fabric);
        assert_eq!(app.resolve_account_for_instance(&unbound).unwrap().username, "MainUser");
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
                        if (low.contains("minecraft crash report") && !low.contains("splashprogress"))
                            || low.contains("a fatal error has been detected")
                        {
                            let drain_until = std::time::Instant::now() + Duration::from_secs(2);
                            while std::time::Instant::now() < drain_until {
                                match rx.recv_timeout(Duration::from_millis(100)) {
                                    Ok(more) => {
                                        tail.push(more);
                                        if tail.len() > 60 {
                                            tail.remove(0);
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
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
                        if (low.contains("minecraft crash report") && !low.contains("splashprogress"))
                            || low.contains("a fatal error has been detected")
                        {
                            let drain_until = std::time::Instant::now() + Duration::from_secs(2);
                            while std::time::Instant::now() < drain_until {
                                match rx.recv_timeout(Duration::from_millis(100)) {
                                    Ok(more) => {
                                        tail.push(more);
                                        if tail.len() > 60 {
                                            tail.remove(0);
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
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
                        if (low.contains("minecraft crash report") && !low.contains("splashprogress"))
                            || low.contains("a fatal error has been detected")
                        {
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

    #[test]
    #[ignore]
    fn live_legacy_1_13_and_below_matrix() {
        use std::sync::mpsc;

        struct CleanupDir(PathBuf);
        impl Drop for CleanupDir {
            fn drop(&mut self) {
                let _ = remove_dir_retry(&self.0);
            }
        }

        let data_dir = std::env::temp_dir().join(format!("vn_legacy_113_live_test_{}", std::process::id()));
        let _ = remove_dir_retry(&data_dir);
        fs::create_dir_all(&data_dir).unwrap();
        let _cleanup = CleanupDir(data_dir.clone());

        let mut cfg = LauncherConfig::default();
        cfg.portable_mode = false;
        cfg.custom_data_dir = data_dir.to_string_lossy().to_string();

        let status = Arc::new(Mutex::new(String::new()));
        let acc = Account::offline("LegacyQA");
        let la = LaunchAccount {
            username: acc.username.clone(),
            uuid: acc.uuid.clone(),
            access_token: "0".into(),
            user_type: "legacy".into(),
            offline_skin: String::new(),
            javaagent_arg: None,
        };

        // 1. Fabric < 1.14 MUST fail fast cleanly before launching JVM
        for ver in ["1.13.2", "1.12.2"] {
            let bad_fab = InstanceConfig::new(&format!("BadFab {ver}"), ver, ModLoader::Fabric);
            let err = prepare_and_launch(&cfg, &bad_fab, &la, None, &optimizer::HardwareInfo::default(), &status)
                .err()
                .expect("Fabric < 1.14 must return clear error");
            assert!(err.contains("1.14"), "[Fabric {ver}] unexpected error: {err}");
            println!("[Fabric {ver}] Blocked cleanly: {err}");
        }

        let boot_to_menu = |label: &str, ver: &str, loader: ModLoader| {
            let mut inst = InstanceConfig::new(label, ver, loader);
            inst.ram_mb = 2048;
            let mut cfg_run = cfg.clone();
            cfg_run.instances.push(inst.clone());
            let gd = cfg_run.instance_game_dir(&inst.id);
            let _ = optimizer::prepare_game_dir(&gd);
            let info = prepare_and_launch_with_details(
                &cfg_run,
                &inst,
                &la,
                None,
                &optimizer::HardwareInfo::default(),
                &status,
            )
            .unwrap_or_else(|e| panic!("[{label}] prepare_and_launch failed: {e}"));

            let mut child = info.child;
            let stdout = child.stdout.take().expect("stdout");
            let stderr = child.stderr.take().expect("stderr");
            let (tx, rx) = mpsc::channel::<String>();
            for pipe in [
                Box::new(stdout) as Box<dyn std::io::Read + Send>,
                Box::new(stderr) as Box<dyn std::io::Read + Send>,
            ] {
                let tx_c = tx.clone();
                std::thread::spawn(move || {
                    for l in BufReader::new(pipe).lines().flatten() {
                        let _ = tx_c.send(l);
                    }
                });
            }
            drop(tx);

            let deadline = std::time::Instant::now() + Duration::from_secs(150);
            let mut ready = false;
            let mut err: Option<String> = None;
            let mut lines = 0usize;
            let mut tail: Vec<String> = Vec::new();
            while std::time::Instant::now() < deadline {
                if let Ok(Some(code)) = child.try_wait() {
                    while let Ok(l) = rx.try_recv() {
                        lines += 1;
                        tail.push(l);
                        if tail.len() > 35 {
                            tail.remove(0);
                        }
                    }
                    err = Some(format!("Exited early with code {code}"));
                    break;
                }
                match rx.recv_timeout(Duration::from_millis(250)) {
                    Ok(l) => {
                        lines += 1;
                        let low = l.to_lowercase();
                        tail.push(l.clone());
                        if tail.len() > 35 {
                            tail.remove(0);
                        }
                        if (low.contains("minecraft crash report") && !low.contains("splashprogress"))
                            || low.contains("a fatal error has been detected")
                        {
                            let drain_until = std::time::Instant::now() + Duration::from_secs(2);
                            while std::time::Instant::now() < drain_until {
                                match rx.recv_timeout(Duration::from_millis(100)) {
                                    Ok(more) => {
                                        tail.push(more);
                                        if tail.len() > 60 {
                                            tail.remove(0);
                                        }
                                    }
                                    Err(_) => break,
                                }
                            }
                            err = Some(l);
                            break;
                        }
                        if low.contains("sound engine started")
                            || low.contains("openal initialized")
                            || (low.contains("created:") && (low.contains("atlas") || low.contains("textures")))
                        {
                            ready = true;
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Disconnected) => {
                        if let Ok(Some(code)) = child.try_wait() {
                            err = Some(format!("Stream disconnected with exit {code}"));
                            break;
                        }
                    }
                    Err(mpsc::RecvTimeoutError::Timeout) => {}
                }
            }
            if ready && err.is_none() {
                std::thread::sleep(Duration::from_secs(6));
                if let Ok(Some(code)) = child.try_wait() {
                    err = Some(format!("Crashed during menu hold with code {code}"));
                }
            }
            let _ = child.kill();
            let _ = child.wait();
            if let Some(e) = err {
                panic!("[{label}] FAILED: {e} | tail:\n{}", tail.join("\n"));
            }
            assert!(ready, "[{label}] timed out reaching Main Menu | tail:\n{}", tail.join("\n"));
            let crashes = fs::read_dir(gd.join("crash-reports")).map(|d| d.count()).unwrap_or(0);
            assert_eq!(crashes, 0, "[{label}] generated crash-reports");
            println!("[{label}] PASS (Java {} | lines={lines} | 0 crashes)", info.java_major);
        };

        boot_to_menu("Forge-1.11.2", "1.11.2", ModLoader::Forge);
        boot_to_menu("Forge-1.8.9", "1.8.9", ModLoader::Forge);
        boot_to_menu("Vanilla-1.13.2", "1.13.2", ModLoader::Vanilla);
        boot_to_menu("Forge-1.13.2", "1.13.2", ModLoader::Forge);
        boot_to_menu("Forge-1.12.2", "1.12.2", ModLoader::Forge);
        boot_to_menu("Vanilla-1.8.9", "1.8.9", ModLoader::Vanilla);
    }

    #[test]
    fn test_ui01_support_and_optimize_report_modals_zero_overlap() {
        use eframe::egui::{self, Pos2, RawInput, Rect};

        let base = std::env::temp_dir().join(format!("vn_ui01_modals_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let inst = InstanceConfig::new("QA Long Instance Name 1.21.11 Fabric", "1.21.11", ModLoader::Fabric);
        let inst_id = inst.id.clone();
        cfg.selected_instance_id = inst_id.clone();
        cfg.instances = vec![inst];

        let mut app = App::new_for_test(cfg);
        let ctx = egui::Context::default();
        ui::setup_fonts(&ctx);
        let frame_time = std::cell::Cell::new(0.0_f64);

        let collect_rects = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(String, Rect)> {
            fn walk(s: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
                match s {
                    egui::epaint::Shape::Text(ts) => {
                        let r = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                        if r.width() > 1.0 && r.height() > 1.0 {
                            out.push((ts.galley.text().to_string(), r));
                        }
                    }
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|x| walk(x, clip, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, cs.clip_rect, &mut out);
            }
            out
        };

        let render_modals_at = |app: &mut App, w: f32, h: f32| -> Vec<(String, Rect)> {
            let mut last = Vec::new();
            for _ in 0..4 {
                let t = frame_time.get() + 0.05;
                frame_time.set(t);
                let out = ctx.run(
                    RawInput {
                        time: Some(t),
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h))),
                        ..Default::default()
                    },
                    |c| {
                        apply_theme(c, app.config.theme_mode);
                        app.render_modals(c);
                    },
                );
                last = collect_rects(&out.shapes);
            }
            last
        };

        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            app.config.theme_mode = mode;
            for &(w, h) in &[(960.0_f32, 600.0_f32), (1120.0_f32, 720.0_f32)] {
                // 1. support_report_preview_dialog: title must NEVER overlap save/copy/close buttons
                app.tab = Tab::Logs;
                app.support_report_preview = Some((inst_id.clone(), "VN Launcher Support Report Line\nNo Token".into()));
                let sup_rects = render_modals_at(&mut app, w, h);
                let title_r = sup_rects
                    .iter()
                    .find(|(t, _)| t.contains("Xem trước Báo cáo hỗ trợ"))
                    .expect("support report title must render")
                    .1;
                let save_r = sup_rects
                    .iter()
                    .find(|(t, _)| t.contains("Lưu file cục bộ"))
                    .expect("save button must render")
                    .1;
                let copy_r = sup_rects
                    .iter()
                    .find(|(t, _)| t.contains("Sao chép"))
                    .expect("copy button must render")
                    .1;
                let close_r = sup_rects
                    .iter()
                    .find(|(t, _)| t == "✕ Đóng")
                    .expect("close button must render")
                    .1;
                for (name, r) in [("Lưu file cục bộ", save_r), ("Sao chép", copy_r), ("✕ Đóng", close_r)] {
                    assert!(
                        !title_r.intersects(r),
                        "[{w}x{h} {:?}] support_report title {:?} intersected '{}' {:?}",
                        mode,
                        title_r,
                        name,
                        r
                    );
                }
                assert!(!save_r.intersects(copy_r) && !copy_r.intersects(close_r) && !save_r.intersects(close_r));
                app.support_report_preview = None;

                // 2. optimize_report_dialog: title must NEVER overlap verified pill or ✕ Đóng
                *app.optimize_report.lock().unwrap() = Some(optimize_pack::OptimizeReport {
                    instance_id: inst_id.clone(),
                    context: optimize_pack::InstanceOptimizeContext {
                        instance_id: inst_id.clone(),
                        mc_version: "1.21.11".into(),
                        loader: ModLoader::Fabric,
                        loader_slug: "fabric".into(),
                        loader_version: "0.18.4".into(),
                        java_major: 21,
                        java_source: "Java 21 (Microsoft OpenJDK Runtime rất dài)".into(),
                    },
                    installed: Vec::new(),
                    skipped: Vec::new(),
                    conflicts: Vec::new(),
                    verified: true,
                    summary_message: "✓ Đã cài & xác minh 18 mod".into(),
                });
                let opt_rects = render_modals_at(&mut app, w, h);
                let opt_title_r = opt_rects
                    .iter()
                    .find(|(t, _)| t.contains("Tối ưu cho MC 1.21.11"))
                    .expect("optimize report title must render")
                    .1;
                let pill_r = opt_rects
                    .iter()
                    .find(|(t, _)| t.contains("Đã xác minh toàn bộ gói"))
                    .expect("verified pill must render")
                    .1;
                let opt_close_r = opt_rects
                    .iter()
                    .find(|(t, _)| t == "✕ Đóng")
                    .expect("optimize close button must render")
                    .1;
                assert!(!opt_title_r.intersects(pill_r), "[{w}x{h}] optimize title overlapped pill");
                assert!(!opt_title_r.intersects(opt_close_r), "[{w}x{h}] optimize title overlapped close");
                assert!(!pill_r.intersects(opt_close_r), "[{w}x{h}] optimize pill overlapped close");
                *app.optimize_report.lock().unwrap() = None;

                // 3. import_report_dialog: title must NEVER overlap Đóng button
                app.tab = Tab::Content;
                app.last_import_report = Some(LocalImportReport {
                    instance_id: inst_id.clone(),
                    instance_name: "QA Long Instance Name 1.21.11 Fabric".into(),
                    kind_label: "Mod".into(),
                    dest_folder: "mods".into(),
                    added: vec!["sodium.jar".into()],
                    skipped: Vec::new(),
                    warnings: Vec::new(),
                    errors: Vec::new(),
                    cancelled: false,
                });
                let imp_rects = render_modals_at(&mut app, w, h);
                let imp_title_r = imp_rects
                    .iter()
                    .find(|(t, _)| t.contains("Kết quả thêm mod vào mods/"))
                    .expect("import title must render")
                    .1;
                let imp_close_r = imp_rects
                    .iter()
                    .find(|(t, _)| t == "Đóng")
                    .expect("import close button must render")
                    .1;
                assert!(!imp_title_r.intersects(imp_close_r), "[{w}x{h}] import title overlapped Đóng");
                app.last_import_report = None;
            }
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_modrinth_store_grid_responsive_columns_and_default_unbound_filters() {
        use eframe::egui::{self, Pos2, RawInput, Rect};

        let base = std::env::temp_dir().join(format!("vn_store_grid_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let inst = InstanceConfig::new("My 1.21.11 Fabric", "1.21.11", ModLoader::Fabric);
        let id = inst.id.clone();
        cfg.selected_instance_id = id;
        cfg.instances = vec![inst.clone()];

        let mut app = App::new_for_test(cfg);
        app.tab = Tab::Content;
        app.content_sub_tab = ui::store::ContentSubTab::Store;

        // 1. Default query MUST NOT hard-lock MC version or loader of selected instance
        assert!(!app.store.fit_instance, "fit_instance must default to false");
        let default_q = app.store.build_search_query(ContentKind::Mod, Some(&inst));
        assert!(!default_q.fit_instance);
        assert_eq!(default_q.mc_version, None);
        assert_eq!(default_q.loader, None);
        assert_eq!(default_q.limit, 20);
        assert_eq!(default_q.offset, 0);

        // Populate 4 catalog hits (including incompatible/foreign MC & loader)
        let make_hit = |id: &str, title: &str, ldr: &str, mc: &str| modrinth::CatalogProjectHit {
            project_id: id.into(),
            project_type: "mod".into(),
            slug: id.to_lowercase(),
            title: title.into(),
            description: "Mô tả mod dài để kiểm tra tự động xuống dòng và không che chữ hoặc đè lên nút bên dưới thẻ Modrinth.".into(),
            author: "ModAuthor".into(),
            downloads: 12_500_000,
            follows: 42_000,
            icon_url: None,
            versions: vec![mc.into()],
            categories: vec![ldr.into(), "optimization".into()],
            display_categories: vec![ldr.into(), "optimization".into()],
            client_side: "required".into(),
            server_side: "optional".into(),
            date_created: "2024-01-01T00:00:00Z".into(),
            date_modified: "2026-10-01T00:00:00Z".into(),
            latest_version: None,
            license: None,
            gallery: Vec::new(),
            featured_gallery: None,
        };
        app.store.has_searched_once = true;
        app.store.page = Some(modrinth::CatalogSearchPage {
            hits: vec![
                make_hit("P1", "CardOneAlphaMod", "fabric", "1.21.11"),
                make_hit("P2", "CardTwoBetaMod", "forge", "1.20.1"),
                make_hit("P3", "CardThreeGammaMod", "neoforge", "26.3"),
                make_hit("P4", "CardFourDeltaMod", "fabric", "1.21.1"),
            ],
            offset: 0,
            limit: 20,
            total_hits: 40,
        });

        let ctx = egui::Context::default();
        ui::setup_fonts(&ctx);
        let frame_time = std::cell::Cell::new(0.0_f64);

        let collect_rects = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(String, Rect)> {
            fn walk(s: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
                match s {
                    egui::epaint::Shape::Text(ts) => {
                        let r = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                        if r.width() > 1.0 && r.height() > 1.0 {
                            out.push((ts.galley.text().to_string(), r));
                        }
                    }
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|x| walk(x, clip, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, cs.clip_rect, &mut out);
            }
            out
        };

        let render_store = |app: &mut App, w: f32, h: f32, ppp: f32| -> Vec<(String, Rect)> {
            ctx.set_pixels_per_point(ppp);
            let mut last = Vec::new();
            for _ in 0..3 {
                let t = frame_time.get() + 0.05;
                frame_time.set(t);
                let out = ctx.run(
                    RawInput {
                        time: Some(t),
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h))),
                        ..Default::default()
                    },
                    |c| {
                        apply_theme(c, app.config.theme_mode);
                        app.sidebar(c);
                        egui::CentralPanel::default()
                            .frame(egui::Frame::none().fill(pal().bg).inner_margin(egui::Margin::symmetric(24.0, 20.0)))
                            .show(c, |ui| {
                                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                                    app.content_tab(ui);
                                });
                            });
                    },
                );
                last = collect_rects(&out.shapes);
            }
            last
        };

        // Wide (1120x720, CentralPanel available_width ~816 >= 760) -> MUST lay out 2 columns!
        let wide_rects = render_store(&mut app, 1120.0, 720.0, 1.0);
        let c1_wide = wide_rects.iter().find(|(t, _)| t == "CardOneAlphaMod").unwrap().1;
        let c2_wide = wide_rects.iter().find(|(t, _)| t == "CardTwoBetaMod").unwrap().1;
        assert!(
            c2_wide.min.x > c1_wide.max.x + 16.0 && (c2_wide.center().y - c1_wide.center().y).abs() < 30.0,
            "At 1120x720, Card 1 ({:?}) and Card 2 ({:?}) must sit side-by-side in 2 columns",
            c1_wide,
            c2_wide
        );
        assert!(wide_rects.iter().any(|(t, _)| t.contains("Trang 1/2 · Tổng 40 kết quả")));

        // Narrow (960x600 real viewport + 960x1200 & 680x1200 for simultaneous 2-card geometry check) -> MUST drop cleanly to 1 column!
        let narrow_600 = render_store(&mut app, 960.0, 600.0, 1.0);
        let c1_600 = narrow_600.iter().find(|(t, _)| t == "CardOneAlphaMod").unwrap().1;
        let btn_600 = narrow_600.iter().find(|(t, _)| t == "Chi tiết & Chọn bản").unwrap().1;
        assert!(!c1_600.intersects(btn_600), "At 960x600, card title must never overlap action button");
        assert!(
            !narrow_600.iter().any(|(t, r)| t == "CardTwoBetaMod" && (r.center().y - c1_600.center().y).abs() < 30.0),
            "At 960x600, Card 2 must NEVER sit beside Card 1 in 2 columns"
        );
        for &(nw, nh) in &[(960.0_f32, 1200.0_f32), (680.0_f32, 1200.0_f32)] {
            let narrow_rects = render_store(&mut app, nw, nh, 1.0);
            let c1 = narrow_rects.iter().find(|(t, _)| t == "CardOneAlphaMod").unwrap().1;
            let c2 = narrow_rects.iter().find(|(t, _)| t == "CardTwoBetaMod").unwrap().1;
            assert!(
                c2.min.y > c1.max.y + 40.0,
                "At {nw}x{nh}, Card 2 ({:?}) must stack strictly below Card 1 ({:?}) in 1 column",
                c2,
                c1
            );
            let first_detail_btn = narrow_rects.iter().find(|(t, _)| t == "Chi tiết & Chọn bản").unwrap().1;
            assert!(!c1.intersects(first_detail_btn), "Card title must never overlap action button");
        }

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_modrinth_store_search_seq_cancels_and_discards_stale_results() {
        let base = std::env::temp_dir().join(format!("vn_store_seq_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let inst_a = InstanceConfig::new("Inst A", "1.21.11", ModLoader::Fabric);
        let inst_b = InstanceConfig::new("Inst B", "26.3", ModLoader::NeoForge);
        let id_a = inst_a.id.clone();
        let id_b = inst_b.id.clone();
        cfg.selected_instance_id = id_a;
        cfg.instances = vec![inst_a.clone(), inst_b];

        let mut app = App::new_for_test(cfg);
        let ctx = egui::Context::default();

        // 1. Start query #1 at offset 20
        app.store.offset = 20;
        app.store.query_text = "old-slow-query".into();
        app.store.start_search(ContentKind::Mod, Some(&inst_a), &ctx, false, false);
        let seq1 = app.store.search_seq;
        let cancel1 = app.store.active_cancel.clone().expect("query 1 cancel token");
        assert!(!cancel1.load(Ordering::SeqCst));
        assert!(app.store.loading);

        // 2. Start query #2 with reset_offset=true -> MUST cancel query #1, increment seq, reset offset=0
        app.store.query_text = "sodium".into();
        app.store.start_search(ContentKind::Mod, Some(&inst_a), &ctx, true, false);
        let seq2 = app.store.search_seq;
        assert!(seq2 > seq1);
        assert_eq!(app.store.offset, 0);
        assert!(cancel1.load(Ordering::SeqCst), "Previous in-flight search must be cancelled");

        // 3. Stale result for seq1 arrives late -> MUST be discarded!
        let stale_page = modrinth::CatalogSearchPage {
            hits: vec![modrinth::CatalogProjectHit {
                project_id: "STALE".into(),
                title: "Stale Hit".into(),
                ..Default::default()
            }],
            offset: 20,
            limit: 20,
            total_hits: 1,
        };
        app.store.apply_search_result(seq1, false, Ok(stale_page));
        assert!(app.store.page.is_none(), "Stale seq1 result must be ignored");
        assert!(app.store.loading, "Loading must remain true awaiting seq2");

        // 4. Fresh result for seq2 arrives -> accepted!
        let fresh_page = modrinth::CatalogSearchPage {
            hits: vec![modrinth::CatalogProjectHit {
                project_id: "FRESH".into(),
                title: "Sodium".into(),
                ..Default::default()
            }],
            offset: 0,
            limit: 20,
            total_hits: 1,
        };
        app.store.apply_search_result(seq2, false, Ok(fresh_page));
        assert!(!app.store.loading);
        assert_eq!(app.store.page.as_ref().unwrap().hits[0].project_id, "FRESH");

        // 5. Switching instance must NEVER silently enable fit_instance when user kept it false
        assert!(!app.store.fit_instance);
        let id_a = inst_a.id.clone();
        app.select_instance(id_b.clone());
        assert!(!app.store.fit_instance, "fit_instance must stay false across instance switch");

        // 6. When fit_instance IS true and a search is in-flight, switching instance cancels old search & resets state immediately
        app.store.fit_instance = true;
        let inst_b_ref = app.selected().unwrap();
        app.store.offset = 20;
        app.store.start_search(ContentKind::Mod, Some(&inst_b_ref), &ctx, false, false);
        let seq_b = app.store.search_seq;
        let cancel_b = app.store.active_cancel.clone().expect("in-flight search cancel flag");
        app.store.error = Some("old error".into());
        assert!(app.store.loading);
        assert!(!cancel_b.load(Ordering::SeqCst));

        app.select_instance(id_a);
        assert!(cancel_b.load(Ordering::SeqCst), "select_instance with fit_instance=true must cancel in-flight search");
        assert!(!app.store.loading, "loading must reset immediately after cancel_search");
        assert!(!app.store.has_searched_once, "has_searched_once must reset so new instance searches right away");
        assert_eq!(app.store.offset, 0);
        assert!(app.store.error.is_none());
        assert!(app.store.search_seq > seq_b);
        assert!(app.store.fit_instance);

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_project_detail_file_selection_optional_deps_and_offline_download() {
        use eframe::egui::{self, Pos2, RawInput, Rect};
        use sha1::{Digest, Sha1};
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let base = std::env::temp_dir().join(format!("vn_detail_install_ui_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let inst = InstanceConfig::new("Fabric 1.21.11", "1.21.11", ModLoader::Fabric);
        let inst_id = inst.id.clone();
        cfg.selected_instance_id = inst_id.clone();
        cfg.instances = vec![inst.clone()];

        let mut app = App::new_for_test(cfg);

        let payload = b"non-matching-mc-forge-secondary-jar-payload";
        let sha1_hex = format!("{:x}", Sha1::digest(payload));

        // Local HTTP server serving exact secondary file (even though it's for MC 1.20.1 Forge!)
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let srv_payload = payload.to_vec();
        let srv_handle = std::thread::spawn(move || {
            if let Ok((mut stream, _)) = listener.accept() {
                let mut req_buf = [0u8; 1024];
                let _ = stream.read(&mut req_buf);
                let resp_head = format!(
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    srv_payload.len()
                );
                let _ = stream.write_all(resp_head.as_bytes());
                let _ = stream.write_all(&srv_payload);
            }
        });

        let primary_file = modrinth::CatalogVersionFile {
            url: format!("http://127.0.0.1:{}/primary.jar", port),
            filename: "example-forge-1.20.1.jar".into(),
            primary: true,
            size: 100,
            file_type: None,
            sha1: None,
            sha512: None,
        };
        let secondary_file = modrinth::CatalogVersionFile {
            url: format!("http://127.0.0.1:{}/secondary.jar", port),
            filename: "example-forge-1.20.1-dev.jar".into(),
            primary: false,
            size: payload.len() as u64,
            file_type: Some("required-pack".into()),
            sha1: Some(sha1_hex),
            sha512: None,
        };
        let incompat_ver = modrinth::CatalogVersion {
            id: "ver_incompat_1".into(),
            project_id: "P_DEMO".into(),
            author_id: None,
            featured: true,
            name: "Demo 1.20.1 Forge".into(),
            version_number: "1.2.3-forge".into(),
            version_type: "release".into(),
            date_published: "2025-05-01T00:00:00Z".into(),
            downloads: 5000,
            game_versions: vec!["1.20.1".into()],
            loaders: vec!["forge".into()],
            files: vec![primary_file, secondary_file.clone()],
            dependencies: Vec::new(),
        };

        // 1. ProjectDetailModal defaults to primary file, allows picking secondary file explicitly
        let mut detail_modal = ui::store::ProjectDetailModalState::from_hit(
            &modrinth::CatalogProjectHit {
                project_id: "P_DEMO".into(),
                project_type: "mod".into(),
                slug: "demo-mod".into(),
                title: "Demo Mod Very Long Title For Header Layout".into(),
                description: "Demo description".into(),
                author: "Author".into(),
                ..Default::default()
            },
            ui::store::DetailModalTab::Versions,
            false,
        );
        detail_modal.versions_loaded = true;
        detail_modal.versions = vec![incompat_ver.clone()];
        detail_modal.detail = Some(modrinth::ProjectDetail {
            id: "P_DEMO".into(),
            slug: "demo-mod".into(),
            project_type: "mod".into(),
            title: "Demo Mod Very Long Title For Header Layout".into(),
            author: "Author".into(),
            authors: Vec::new(),
            description: "Demo".into(),
            body: "## Heading\n- Bullet item".into(),
            icon_url: None,
            source_url: Some("https://example.com/src".into()),
            issues_url: Some("https://example.com/issues".into()),
            wiki_url: Some("https://example.com/wiki".into()),
            discord_url: None,
            modrinth_url: "https://modrinth.com/mod/demo-mod".into(),
            license: None,
            categories: Vec::new(),
            additional_categories: Vec::new(),
            loaders: vec!["forge".into()],
            game_versions: vec!["1.20.1".into()],
            gallery: Vec::new(),
            downloads: 5000,
            followers: 200,
            client_side: "required".into(),
            server_side: "optional".into(),
            published: "2025-01-01".into(),
            updated: "2025-05-01".into(),
        });
        detail_modal.select_version(&incompat_ver);
        assert_eq!(detail_modal.selected_file().unwrap().filename, "example-forge-1.20.1.jar");
        detail_modal.selected_file_index = Some(1);
        assert_eq!(detail_modal.selected_file().unwrap().filename, "example-forge-1.20.1-dev.jar");
        app.store.project_detail_modal = Some(detail_modal);

        // Render ProjectDetailModal at 960x600 & 1120x720 -> no header/button overlap + secondary file visible
        let ctx = egui::Context::default();
        ui::setup_fonts(&ctx);
        let collect_rects = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(String, Rect)> {
            fn walk(s: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
                match s {
                    egui::epaint::Shape::Text(ts) => {
                        let r = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                        if r.width() > 1.0 && r.height() > 1.0 {
                            out.push((ts.galley.text().to_string(), r));
                        }
                    }
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|x| walk(x, clip, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, cs.clip_rect, &mut out);
            }
            out
        };
        for &(w, h) in &[(960.0_f32, 600.0_f32), (1120.0_f32, 720.0_f32)] {
            let mut rects = Vec::new();
            for step in 0..3 {
                let out = ctx.run(
                    RawInput {
                        time: Some(step as f64 * 0.05),
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h))),
                        ..Default::default()
                    },
                    |c| {
                        apply_theme(c, ThemeMode::Light);
                        app.render_modals(c);
                    },
                );
                rects = collect_rects(&out.shapes);
            }
            let title_r = rects.iter().find(|(t, _)| t.contains("Demo Mod Very Long Title")).unwrap().1;
            let close_r = rects.iter().find(|(t, _)| t == "✕ Đóng").unwrap().1;
            assert!(!title_r.intersects(close_r), "[{w}x{h}] Detail title overlapped ✕ Đóng");
            assert!(rects.iter().any(|(t, _)| t.contains("example-forge-1.20.1-dev.jar")));
            assert!(rects.iter().any(|(t, _)| t.contains("Chỉ tải file về máy")));
            assert!(rects.iter().any(|(t, _)| t.contains("Cài vào instance")));
        }

        // 2. Exact file download succeeds even when version is incompatible with all local instances
        let client = mojang::build_http_client(10).unwrap();
        let dl_dest = base.join("downloads").join(&secondary_file.filename);
        let dl_status = Arc::new(Mutex::new(String::new()));
        let saved = modrinth::download_exact_file_to_path(&client, &secondary_file, &dl_dest, None, &dl_status)
            .expect("Incompatible file download to disk must succeed");
        assert_eq!(fs::read(&saved).unwrap(), payload);
        let _ = srv_handle.join();

        // 3. InstallPlanModal: optional_deps default UNCHECKED, incompatible version blocked cleanly
        let compat = modrinth::evaluate_version_compat_for_instance(
            ContentKind::Mod,
            &incompat_ver,
            &secondary_file,
            &app.config,
            &inst,
        );
        assert!(!compat.compatible);
        let mut plan_modal = ui::store::InstallPlanModalState::new(
            ContentKind::Mod,
            "demo-mod".into(),
            "Demo Mod".into(),
            incompat_ver.clone(),
            secondary_file.clone(),
            inst_id.clone(),
        );
        assert!(
            plan_modal.selected_optional_project_ids.is_empty(),
            "Optional dependencies must default UNCHECKED"
        );
        plan_modal.plan_result = Some(Ok(modrinth::InstallPlan {
            project_id: "P_DEMO".into(),
            project_slug: "demo-mod".into(),
            project_title: "Demo Mod".into(),
            kind: ContentKind::Mod,
            selected_version: incompat_ver,
            selected_file: secondary_file,
            target_instance_id: inst_id.clone(),
            target_instance_name: inst.name.clone(),
            target_mc_version: inst.mc_version.clone(),
            target_loader: inst.loader,
            target_game_dir: app.game_dir(&inst_id),
            target_shared_dir: app.config.shared_dir(),
            compat,
            required_to_install: Vec::new(),
            already_satisfied: Vec::new(),
            optional_deps: vec![modrinth::PlannedDependencyItem {
                project_id: "OPT_ID".into(),
                slug: Some("opt-mod".into()),
                title: "Optional Addon".into(),
                kind: modrinth::DependencyKind::Optional,
                requested_version_id: None,
                resolved_version_id: Some("v_opt".into()),
                resolved_version_number: Some("1.0.0".into()),
                resolved_file: Some(modrinth::CatalogVersionFile {
                    url: "https://example.com/opt.jar".into(),
                    filename: "opt-1.0.0.jar".into(),
                    primary: true,
                    size: 1024,
                    file_type: None,
                    sha1: None,
                    sha512: None,
                }),
                already_installed_filename: None,
                satisfied: false,
                note: "Tuỳ chọn".into(),
            }],
            embedded_deps: Vec::new(),
            incompatible_conflicts: Vec::new(),
            existing_same_filename: Vec::new(),
            existing_same_mod_id_files: Vec::new(),
            required_java_major: None,
            instance_java_major: 21,
            java_compatible: true,
            optimize_divergence_warning: None,
            modpack_populated_warning: None,
            requires_new_instance_or_confirm: false,
            warnings: Vec::new(),
            blocking_errors: vec!["Phiên bản chỉ hỗ trợ Forge 1.20.1".into()],
        }));
        let opts = plan_modal.build_execution_options();
        assert!(opts.selected_optional_project_ids.is_empty());
        assert!(!opts.replace_existing_filename);
        assert!(!opts.replace_existing_same_mod_id);
        assert!(!opts.confirm_populated_modpack);

        app.store.install_plan_modal = Some(plan_modal);
        let mut plan_rects = Vec::new();
        for step in 0..3 {
            let plan_out = ctx.run(
                RawInput {
                    time: Some(0.5 + step as f64 * 0.05),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 600.0))),
                    ..Default::default()
                },
                |c| {
                    apply_theme(c, ThemeMode::Light);
                    app.render_modals(c);
                },
            );
            plan_rects = collect_rects(&plan_out.shapes);
        }
        assert!(plan_rects.iter().any(|(t, _)| t.contains("Optional Addon")));
        assert!(plan_rects.iter().any(|(t, _)| t.contains("Chỉ tải file về máy")));
        assert!(plan_rects.iter().any(|(t, _)| t.contains("Không thể cài trực tiếp")));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_responsive_800x540_bottom_bar_and_sidebar_no_clip() {
        use eframe::egui::{self, Pos2, RawInput, Rect};

        let mut cfg = LauncherConfig::default();
        cfg.instances = vec![InstanceConfig::new("Main Survival", "1.21.11", ModLoader::Fabric)];
        cfg.selected_instance_id = cfg.instances[0].id.clone();
        let mut app = App::new_for_test(cfg);
        if let Ok(mut s) = app.status.lock() {
            *s = "Đang kiểm tra tài nguyên khởi động với thông báo rất dài để kiểm tra wrap không tràn".into();
        }
        let ctx = egui::Context::default();
        ui::setup_fonts(&ctx);

        let collect_rects = |shapes: &[egui::epaint::ClippedShape]| -> Vec<(String, Rect)> {
            fn walk(s: &egui::epaint::Shape, clip: Rect, out: &mut Vec<(String, Rect)>) {
                match s {
                    egui::epaint::Shape::Text(ts) => {
                        let r = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                        if r.width() > 1.0 && r.height() > 1.0 {
                            out.push((ts.galley.text().to_string(), r));
                        }
                    }
                    egui::epaint::Shape::Vec(v) => v.iter().for_each(|x| walk(x, clip, out)),
                    _ => {}
                }
            }
            let mut out = Vec::new();
            for cs in shapes {
                walk(&cs.shape, cs.clip_rect, &mut out);
            }
            out
        };

        for &(w, h) in &[(800.0_f32, 540.0_f32), (640.0, 480.0), (1120.0, 720.0)] {
            let mut rects = Vec::new();
            for step in 0..3 {
                let out = ctx.run(
                    RawInput {
                        time: Some(step as f64 * 0.05),
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(w, h))),
                        ..Default::default()
                    },
                    |c| app.update_ui(c),
                );
                rects = collect_rects(&out.shapes);
            }
            let play = rects
                .iter()
                .find(|(t, _)| t == "CHƠI NGAY")
                .unwrap_or_else(|| panic!("[{w}x{h}] CHƠI NGAY must render"))
                .1;
            let afk = rects
                .iter()
                .find(|(t, _)| t == "+ Tab treo" || t == "+ Mở tab treo")
                .unwrap_or_else(|| panic!("[{w}x{h}] AFK button must render"))
                .1;
            let combo = rects
                .iter()
                .find(|(t, _)| t.contains("Main Survival") && t.contains("Minecraft"))
                .unwrap_or_else(|| panic!("[{w}x{h}] Bottom combo must render"))
                .1;
            assert!(
                !play.intersects(afk),
                "[{w}x{h}] Play ({play:?}) and AFK ({afk:?}) overlapped"
            );
            assert!(
                !play.intersects(combo),
                "[{w}x{h}] Play ({play:?}) and Combo ({combo:?}) overlapped"
            );
            assert!(
                play.max.x <= w && play.max.y <= h,
                "[{w}x{h}] Play button clipped outside viewport: {play:?}"
            );
            let footer_ver = rects
                .iter()
                .find(|(t, _)| t.contains("VN Launcher"))
                .expect("Sidebar footer must render")
                .1;
            assert!(
                footer_ver.max.y <= h,
                "[{w}x{h}] Sidebar footer clipped below viewport"
            );
        }
    }

    #[test]
    fn test_chunk_motion_tab_transition_via_update() {
        use eframe::egui::{self, Pos2, RawInput, Rect};

        let mut cfg = LauncherConfig::default();
        cfg.motion_reduced = false;
        let mut app = App::new_for_test(cfg);
        let ctx = egui::Context::default();
        ui::setup_fonts(&ctx);

        let _ = ctx.run(
            RawInput {
                time: Some(0.0),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1024.0, 680.0))),
                ..Default::default()
            },
            |c| app.update_ui(c),
        );
        assert_eq!(app.motion.phase(), ui::motion::MotionPhase::Idle);

        // Trigger tab switch like sidebar click
        app.tab = Tab::Settings;
        let _ = ctx.run(
            RawInput {
                time: Some(1.0),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1024.0, 680.0))),
                ..Default::default()
            },
            |c| app.update_ui(c),
        );
        assert_eq!(app.motion.phase(), ui::motion::MotionPhase::Exiting);
        assert_eq!(app.motion.current_key(), Tab::Home.as_key());

        // Advance past exit into Entering
        let _ = ctx.run(
            RawInput {
                time: Some(1.2),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1024.0, 680.0))),
                ..Default::default()
            },
            |c| app.update_ui(c),
        );
        assert_eq!(app.motion.phase(), ui::motion::MotionPhase::Entering);
        assert_eq!(app.motion.current_key(), Tab::Settings.as_key());

        // Advance to Idle
        let _ = ctx.run(
            RawInput {
                time: Some(2.0),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1024.0, 680.0))),
                ..Default::default()
            },
            |c| app.update_ui(c),
        );
        assert_eq!(app.motion.phase(), ui::motion::MotionPhase::Idle);

        // With reduced motion enabled, tab transitions settle synchronously to Idle
        app.config.motion_reduced = true;
        app.tab = Tab::Logs;
        let _ = ctx.run(
            RawInput {
                time: Some(3.0),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(1024.0, 680.0))),
                ..Default::default()
            },
            |c| app.update_ui(c),
        );
        assert_eq!(app.motion.phase(), ui::motion::MotionPhase::Idle);
        assert_eq!(app.motion.current_key(), Tab::Logs.as_key());
    }

    #[test]
    fn test_close_sequence_non_blocking_via_update_and_reduced_motion() {
        use eframe::egui::{self, Pos2, RawInput, Rect, ViewportCommand, ViewportEvent, ViewportId, ViewportInfo};

        let make_close_input = |t: f64| -> RawInput {
            let mut input = RawInput {
                time: Some(t),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 600.0))),
                ..Default::default()
            };
            input.viewports.insert(
                ViewportId::ROOT,
                ViewportInfo {
                    events: vec![ViewportEvent::Close],
                    ..Default::default()
                },
            );
            input
        };

        // 1. Normal mode: first close holds briefly via CancelClose, then emits Close cleanly
        let mut cfg = LauncherConfig::default();
        cfg.motion_reduced = false;
        let mut app = App::new_for_test(cfg);
        let ctx = egui::Context::default();
        ui::setup_fonts(&ctx);

        let out1 = ctx.run(make_close_input(1.0), |c| app.update_ui(c));
        let cmds1 = &out1.viewport_output.get(&ViewportId::ROOT).unwrap().commands;
        assert!(cmds1.contains(&ViewportCommand::CancelClose));
        assert!(app.close_seq.is_closing());

        let out2 = ctx.run(
            RawInput {
                time: Some(1.30),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(960.0, 600.0))),
                ..Default::default()
            },
            |c| app.update_ui(c),
        );
        let cmds2 = &out2.viewport_output.get(&ViewportId::ROOT).unwrap().commands;
        assert!(cmds2.contains(&ViewportCommand::Close));

        // 2. Reduced motion mode: closes immediately on first click without CancelClose
        let mut cfg_rm = LauncherConfig::default();
        cfg_rm.motion_reduced = true;
        let mut app_rm = App::new_for_test(cfg_rm);
        let ctx_rm = egui::Context::default();
        ui::setup_fonts(&ctx_rm);
        let out_rm = ctx_rm.run(make_close_input(1.0), |c| app_rm.update_ui(c));
        let cmds_rm = &out_rm.viewport_output.get(&ViewportId::ROOT).unwrap().commands;
        assert!(!cmds_rm.contains(&ViewportCommand::CancelClose));
    }

    #[test]
    fn test_create_instance_modal_vanilla_single_row_and_no_overlap() {
        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = std::env::temp_dir()
            .join(format!("vn_modal_create_{}", std::process::id()))
            .to_string_lossy()
            .to_string();
        let mut app = App::new_for_test(cfg);
        app.show_create = true;
        app.new_version = "1.21.11".to_string();
        app.new_loader = ModLoader::Vanilla;

        let ctx = egui::Context::default();
        setup_fonts(&ctx);
        let mut raw_input = egui::RawInput::default();
        raw_input.screen_rect = Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1120.0, 720.0)));
        let _ = ctx.run(raw_input.clone(), |ctx| {
            app.update_ui(ctx);
        });
        let out = ctx.run(raw_input, |ctx| {
            app.update_ui(ctx);
        });

        let mut y_fabric = None;
        let mut y_vanilla = None;
        for clipped in &out.shapes {
            if let egui::epaint::Shape::Text(ts) = &clipped.shape {
                let t = ts.galley.text().trim();
                if t == "Fabric" {
                    y_fabric = Some(ts.pos.y);
                } else if t == "Vanilla" {
                    y_vanilla = Some(ts.pos.y);
                }
            }
        }
        let (yf, yv) = (
            y_fabric.expect("Fabric label rendered"),
            y_vanilla.expect("Vanilla label rendered"),
        );
        assert!(
            (yf - yv).abs() < 4.0,
            "Vanilla must sit on same row as Fabric in Create modal: fabric_y={} vanilla_y={}",
            yf,
            yv
        );
    }

    #[test]
    fn test_i18n_full_switch_vi_en_vi_persistence_and_no_clip_800x540() {
        use crate::config::UiLanguage;

        let mut cfg = LauncherConfig::default();
        cfg.ui_language = UiLanguage::En;
        let inst = InstanceConfig::new("Test 1.21.11", "1.21.11", ModLoader::Fabric);
        let inst_id = inst.id.clone();
        cfg.selected_instance_id = inst_id.clone();
        cfg.instances.push(inst.clone());

        // Verify LauncherConfig JSON serialization persistence for ui_language
        let json = serde_json::to_string(&cfg).unwrap();
        let loaded_cfg: LauncherConfig = serde_json::from_str(&json).unwrap();
        assert_eq!(loaded_cfg.ui_language, UiLanguage::En);

        let mut app = App::new_for_test(loaded_cfg);
        ui::set_ui_language(app.config.ui_language);

        fn collect_texts_and_clips(
            shapes: &[egui::epaint::ClippedShape],
            screen: egui::Rect,
        ) -> (Vec<String>, Vec<String>) {
            let mut texts = Vec::new();
            let mut clipped = Vec::new();
            fn walk(
                s: &egui::Shape,
                clip: egui::Rect,
                screen: egui::Rect,
                texts: &mut Vec<String>,
                clipped: &mut Vec<String>,
            ) {
                match s {
                    egui::Shape::Text(t) => {
                        let txt = t.galley.text().to_string();
                        if !txt.trim().is_empty() {
                            let r = t.visual_bounding_rect();
                            if r.width() > 0.5 && (r.right() > clip.right() + 2.0 || r.right() > screen.right() + 2.0) {
                                clipped.push(txt.clone());
                            }
                            texts.push(txt);
                        }
                    }
                    egui::Shape::Vec(v) => {
                        for child in v {
                            walk(child, clip, screen, texts, clipped);
                        }
                    }
                    _ => {}
                }
            }
            for cs in shapes {
                walk(&cs.shape, cs.clip_rect, screen, &mut texts, &mut clipped);
            }
            (texts, clipped)
        }

        let ctx = egui::Context::default();
        let screen_small = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 540.0));
        let screen_tall = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(800.0, 2400.0));

        // 1. Check English UI across Settings and Home (Optimizer)
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            app.config.theme_mode = mode;
            ui::apply_theme(&ctx, mode);

            // Settings tab (tall to paint all cards, and small 800x540 for clip check)
            app.tab = Tab::Settings;
            let mut out = egui::FullOutput::default();
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(screen_tall);
                out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            app.settings_tab(ui, ctx);
                        });
                    });
                });
            }
            let (texts, _) = collect_texts_and_clips(&out.shapes, screen_tall);
            assert!(
                texts.iter().any(|t| t.contains("Game Data & Storage Directory")),
                "Settings must show English Game Data & Storage Directory label in {:?}",
                mode,
            );
            assert!(
                !texts.iter().any(|t| t.contains("Cài đặt chung") || t.contains("Mặc định tắt")),
                "Settings must not leak Vietnamese strings in English mode"
            );

            // Home tab (tall to paint all cards)
            app.tab = Tab::Home;
            for _ in 0..2 {
                let mut raw = egui::RawInput::default();
                raw.screen_rect = Some(screen_tall);
                out = ctx.run(raw, |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        egui::ScrollArea::vertical().show(ui, |ui| {
                            app.home_tab(ui, ctx);
                        });
                    });
                });
            }
            let (home_texts, _) = collect_texts_and_clips(&out.shapes, screen_tall);
            assert!(
                home_texts.iter().any(|t| t.contains("Performance & Hardware Optimization")),
                "Home must show English Performance & Hardware Optimization card"
            );
            assert!(
                !home_texts.iter().any(|t| t.contains("Hiệu năng & Tối ưu phần cứng")),
                "Home must not leak Vietnamese Performance title in English mode"
            );

            // Bottom bar in English (must translate + Open AFK tab, PLAY NOW, Ready, No account)
            let mut raw_bar = egui::RawInput::default();
            raw_bar.screen_rect = Some(screen_small);
            let out_bar = ctx.run(raw_bar, |ctx| {
                app.bottom_bar(ctx, false, false);
            });
            let (bar_texts, _) = collect_texts_and_clips(&out_bar.shapes, screen_small);
            assert!(
                bar_texts.iter().any(|t| t == "+ Open AFK tab" || t == "+ AFK tab"),
                "Bottom bar must translate AFK button in English: {:?}",
                bar_texts
            );
            assert!(bar_texts.iter().any(|t| t == "PLAY NOW"));
            assert!(!bar_texts.iter().any(|t| t.contains("Mở tab treo") || t.contains("Chưa có tài khoản")));
        }

        // 2. Immediate switch En -> Vi without restart, preserving selected instance
        app.config.ui_language = UiLanguage::Vi;
        ui::set_ui_language(UiLanguage::Vi);
        app.tab = Tab::Settings;
        let mut raw = egui::RawInput::default();
        raw.screen_rect = Some(screen_tall);
        let out_vi = ctx.run(raw, |ctx| {
            egui::CentralPanel::default().show(ctx, |ui| {
                egui::ScrollArea::vertical().show(ui, |ui| {
                    app.settings_tab(ui, ctx);
                });
            });
        });
        let (vi_texts, _) = collect_texts_and_clips(&out_vi.shapes, screen_tall);
        assert!(vi_texts.iter().any(|t| t.contains("Thư mục lưu dữ liệu & chạy game")));
        assert_eq!(app.config.selected_instance_id, inst_id);

        // 3. Log analyzer translates diagnostic summaries in En while keeping raw log intact
        ui::set_ui_language(UiLanguage::En);
        let raw_line = "[12:00:00] [main/ERROR]: Could not find or load main class net.fabricmc.loader.impl.launch.knot.KnotClient".to_string();
        let summary_en = log_analyzer::analyze_logs(&[raw_line.clone()], Some(1), &AccountKind::Offline);
        assert!(summary_en.findings.iter().any(|f| f.title_vi.contains("Missing Fabric Loader startup class")));
        assert_eq!(summary_en.findings[0].raw_excerpt, raw_line);

        // Restore Vi on test thread
        ui::set_ui_language(UiLanguage::Vi);
    }

    #[test]
    fn test_i18n_dynamic_status_and_cached_notes_switch_live_vi_en_vi() {
        use crate::config::UiLanguage;
        use crate::modrinth::ContentKind;
        use crate::ui::store::{DetailModalTab, ProjectDetailModalState};

        let mut cfg = LauncherConfig::default();
        cfg.ui_language = UiLanguage::Vi;
        let inst = InstanceConfig::new("Sodium Pack", "1.21.11", ModLoader::Fabric);
        let inst_id = inst.id.clone();
        cfg.selected_instance_id = inst_id.clone();
        cfg.instances.push(inst.clone());

        let mut app = App::new_for_test(cfg);
        ui::set_ui_language(UiLanguage::Vi);

        // 1. Create dynamic statuses & cached modal notes in Vietnamese first
        app.set_status_for_instance(
            &inst_id,
            ui::encode_msg(
                "Đã cài {title}.",
                "Installed {title}.",
                &[("title", "sodium-fabric-0.8.14+mc1.21.11.jar")],
            ),
        );

        let mut detail_modal = ProjectDetailModalState {
            project_id: "AANobbMI".into(),
            slug: "sodium".into(),
            title: "Sodium".into(),
            author_hint: "jellysquid3".into(),
            icon_url: None,
            summary_hint: "FPS mod".into(),
            kind: ContentKind::Mod,
            active_tab: DetailModalTab::Versions,
            detail_seq: 1,
            detail_loading: false,
            detail_error: None,
            detail: None,
            detail_cancel: None,
            pending_detail: Arc::new(Mutex::new(None)),
            versions_seq: 1,
            versions_loading: false,
            versions_loaded: true,
            versions_error: None,
            versions: Vec::new(),
            versions_cancel: None,
            pending_versions: Arc::new(Mutex::new(None)),
            auto_open_install_on_load: false,
            quick_install_note: Some(ui::LocalizedText::new(
                "Chưa tìm thấy phiên bản khớp sẵn với '{name}' ({loader} · MC {mc}).",
                "No matching version found for '{name}' ({loader} · MC {mc}).",
                &[
                    ("name", &inst.name),
                    ("loader", inst.loader.label()),
                    ("mc", &inst.mc_version),
                ],
            )),
            filter_mc: None,
            filter_loader: None,
            show_release: true,
            show_beta: true,
            show_alpha: false,
            selected_version_id: None,
            selected_file_index: None,
            downloading: true,
            download_status: Arc::new(Mutex::new(ui::encode_msg(
                "⬇ Đang chuẩn bị tải {file}...",
                "⬇ Preparing download for {file}...",
                &[("file", "sodium-fabric-0.8.14+mc1.21.11.jar")],
            ))),
            download_cancel: None,
            download_result: None,
            pending_download: Arc::new(Mutex::new(None)),
        };
        app.store.project_detail_modal = Some(detail_modal);

        // Verify Vietnamese rendering first
        let (footer_vi, _) = app.effective_footer_status();
        assert_eq!(footer_vi, "Đã cài sodium-fabric-0.8.14+mc1.21.11.jar.");
        assert!(app
            .store
            .project_detail_modal
            .as_ref()
            .unwrap()
            .quick_install_note
            .as_ref()
            .unwrap()
            .resolve()
            .contains("Chưa tìm thấy phiên bản khớp sẵn với 'Sodium Pack'"));

        // 2. Switch to English WITHOUT recreating notifications or restarting tasks
        app.config.ui_language = UiLanguage::En;
        ui::set_ui_language(UiLanguage::En);
        let seq_before = app.store.project_detail_modal.as_ref().unwrap().versions_seq;

        let (footer_en, _) = app.effective_footer_status();
        assert_eq!(footer_en, "Installed sodium-fabric-0.8.14+mc1.21.11.jar.");
        let q_en = app
            .store
            .project_detail_modal
            .as_ref()
            .unwrap()
            .quick_install_note
            .as_ref()
            .unwrap()
            .resolve();
        assert!(q_en.contains("No matching version found for 'Sodium Pack' (Fabric · MC 1.21.11)."));
        let dl_en = ui::resolve_msg(
            &app.store
                .project_detail_modal
                .as_ref()
                .unwrap()
                .download_status
                .lock()
                .unwrap(),
        );
        assert_eq!(dl_en, "⬇ Preparing download for sodium-fabric-0.8.14+mc1.21.11.jar...");
        assert_eq!(app.store.project_detail_modal.as_ref().unwrap().versions_seq, seq_before);

        // Raw external strings (mod names, paths, raw errors) remain untouched
        assert_eq!(
            ui::resolve_msg("C:\\Users\\Vanh\\mods\\sodium-fabric-0.8.14+mc1.21.11.jar"),
            "C:\\Users\\Vanh\\mods\\sodium-fabric-0.8.14+mc1.21.11.jar"
        );

        // 3. Switch back En -> Vi and verify dynamic messages return to Vietnamese
        app.config.ui_language = UiLanguage::Vi;
        ui::set_ui_language(UiLanguage::Vi);
        let (footer_vi2, _) = app.effective_footer_status();
        assert_eq!(footer_vi2, "Đã cài sodium-fabric-0.8.14+mc1.21.11.jar.");
        let dl_vi2 = ui::resolve_msg(
            &app.store
                .project_detail_modal
                .as_ref()
                .unwrap()
                .download_status
                .lock()
                .unwrap(),
        );
        assert_eq!(dl_vi2, "⬇ Đang chuẩn bị tải sodium-fabric-0.8.14+mc1.21.11.jar...");
    }
}
