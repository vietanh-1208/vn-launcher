use super::*;
use crate::config::{InstanceConfig, LauncherConfig, ModLoader};
use crate::modrinth::{
    self, CatalogIconCache, CatalogProjectHit, CatalogSearchPage, CatalogSort, CatalogVersion,
    CatalogVersionFile, ContentKind, InstallExecutionOptions, InstallOutcome, InstallPlan,
    ModrinthTagsCatalog, ProjectDetail, ReleaseChannel, SearchCatalogQuery,
};
use eframe::egui::{self, Align, Color32, Layout, RichText, Rounding, Stroke, Vec2};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::thread;

const MAX_ICON_TEXTURES: usize = 96;
const MAX_CONCURRENT_ICON_FETCHES: usize = 4;
const MAX_LOADED_HITS_IN_RAM: usize = 100;
pub const STORE_SCROLLBAR_RESERVE: f32 = 16.0;
pub const STORE_GRID_GAP: f32 = 12.0;
pub const STORE_MIN_TWO_COL_CARD_WIDTH: f32 = 368.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ContentSubTab {
    #[default]
    Store,
    Installed,
    OptimizeVn,
}

impl ContentSubTab {
    pub fn label(&self) -> &'static str {
        match self {
            ContentSubTab::Store => tr("🔍 Kho Mod & Gói", "🔍 Mod & Pack Store"),
            ContentSubTab::Installed => tr("📦 Đã cài", "📦 Installed"),
            ContentSubTab::OptimizeVn => tr("⚡ Bộ tối ưu VN", "⚡ VN Optimizer"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum DetailModalTab {
    #[default]
    Overview,
    Versions,
}

pub struct ProjectDetailModalState {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub author_hint: String,
    pub icon_url: Option<String>,
    pub summary_hint: String,
    pub kind: ContentKind,
    pub active_tab: DetailModalTab,

    pub detail_seq: u64,
    pub detail_loading: bool,
    pub detail_error: Option<String>,
    pub detail: Option<ProjectDetail>,
    pub detail_cancel: Option<Arc<AtomicBool>>,
    pub pending_detail: Arc<Mutex<Option<(u64, Result<ProjectDetail, String>)>>>,

    pub versions_seq: u64,
    pub versions_loading: bool,
    pub versions_loaded: bool,
    pub versions_error: Option<String>,
    pub versions: Vec<CatalogVersion>,
    pub versions_cancel: Option<Arc<AtomicBool>>,
    pub pending_versions: Arc<Mutex<Option<(u64, Result<Vec<CatalogVersion>, String>)>>>,
    pub auto_open_install_on_load: bool,
    pub quick_install_note: Option<LocalizedText>,

    pub filter_mc: Option<String>,
    pub filter_loader: Option<String>,
    pub show_release: bool,
    pub show_beta: bool,
    pub show_alpha: bool,

    pub selected_version_id: Option<String>,
    pub selected_file_index: Option<usize>,

    pub downloading: bool,
    pub download_status: Arc<Mutex<String>>,
    pub download_cancel: Option<Arc<AtomicBool>>,
    pub download_result: Option<Result<PathBuf, String>>,
    pub pending_download: Arc<Mutex<Option<Result<PathBuf, String>>>>,
}

impl ProjectDetailModalState {
    pub fn from_hit(hit: &CatalogProjectHit, active_tab: DetailModalTab, auto_install: bool) -> Self {
        Self {
            project_id: hit.project_id.clone(),
            slug: hit.slug.clone(),
            title: if hit.title.is_empty() {
                hit.slug.clone()
            } else {
                hit.title.clone()
            },
            author_hint: hit.author.clone(),
            icon_url: hit.clean_icon_url().map(String::from),
            summary_hint: hit.description.clone(),
            kind: hit.content_kind(),
            active_tab,
            detail_seq: 0,
            detail_loading: false,
            detail_error: None,
            detail: None,
            detail_cancel: None,
            pending_detail: Arc::new(Mutex::new(None)),
            versions_seq: 0,
            versions_loading: false,
            versions_loaded: false,
            versions_error: None,
            versions: Vec::new(),
            versions_cancel: None,
            pending_versions: Arc::new(Mutex::new(None)),
            auto_open_install_on_load: auto_install,
            quick_install_note: None,
            filter_mc: None,
            filter_loader: None,
            show_release: true,
            show_beta: true,
            show_alpha: true,
            selected_version_id: None,
            selected_file_index: None,
            downloading: false,
            download_status: Arc::new(Mutex::new(String::new())),
            download_cancel: None,
            download_result: None,
            pending_download: Arc::new(Mutex::new(None)),
        }
    }

    pub fn id_or_slug(&self) -> &str {
        if !self.project_id.trim().is_empty() {
            &self.project_id
        } else {
            &self.slug
        }
    }

    pub fn selected_channels(&self) -> Vec<ReleaseChannel> {
        let mut out = Vec::new();
        if self.show_release {
            out.push(ReleaseChannel::Release);
        }
        if self.show_beta {
            out.push(ReleaseChannel::Beta);
        }
        if self.show_alpha {
            out.push(ReleaseChannel::Alpha);
        }
        out
    }

    pub fn selected_version(&self) -> Option<&CatalogVersion> {
        let vid = self.selected_version_id.as_deref()?;
        self.versions.iter().find(|v| v.id == vid)
    }

    #[cfg(test)]
    pub fn selected_file(&self) -> Option<&CatalogVersionFile> {
        self.selected_version()
            .and_then(|v| v.file_or_primary(self.selected_file_index))
    }

    pub fn select_version(&mut self, ver: &CatalogVersion) {
        self.selected_version_id = Some(ver.id.clone());
        let primary_idx = ver.files.iter().position(|f| f.primary).or_else(|| {
            if ver.files.is_empty() {
                None
            } else {
                Some(0)
            }
        });
        self.selected_file_index = primary_idx;
        self.download_result = None;
    }

    pub fn cancel_all(&mut self) {
        if let Some(ref c) = self.detail_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(ref c) = self.versions_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(ref c) = self.download_cancel {
            c.store(true, Ordering::SeqCst);
        }
    }
}

pub struct InstallPlanModalState {
    pub kind: ContentKind,
    pub project_slug: String,
    pub project_title: String,
    pub selected_version: CatalogVersion,
    pub selected_file: CatalogVersionFile,
    pub target_instance_id: String,

    pub plan_seq: u64,
    pub plan_loading: bool,
    pub plan_cancel: Option<Arc<AtomicBool>>,
    pub plan_result: Option<Result<InstallPlan, String>>,
    pub pending_plan: Arc<Mutex<Option<(u64, Result<InstallPlan, String>)>>>,

    pub selected_optional_project_ids: HashSet<String>,
    pub replace_existing_same_mod_id: bool,
    pub replace_existing_filename: bool,
    pub confirm_populated_modpack: bool,

    pub executing: bool,
    pub exec_cancel: Option<Arc<AtomicBool>>,
    pub exec_status: Arc<Mutex<String>>,
    pub exec_outcome: Option<Result<InstallOutcome, String>>,
    pub pending_exec: Arc<Mutex<Option<Result<InstallOutcome, String>>>>,

    pub downloading_local: bool,
    pub download_cancel: Option<Arc<AtomicBool>>,
    pub download_status: Arc<Mutex<String>>,
    pub download_result: Option<Result<PathBuf, String>>,
    pub pending_download: Arc<Mutex<Option<Result<PathBuf, String>>>>,
}

impl InstallPlanModalState {
    pub fn new(
        kind: ContentKind,
        project_slug: String,
        project_title: String,
        selected_version: CatalogVersion,
        selected_file: CatalogVersionFile,
        target_instance_id: String,
    ) -> Self {
        Self {
            kind,
            project_slug,
            project_title,
            selected_version,
            selected_file,
            target_instance_id,
            plan_seq: 0,
            plan_loading: false,
            plan_cancel: None,
            plan_result: None,
            pending_plan: Arc::new(Mutex::new(None)),
            selected_optional_project_ids: HashSet::new(),
            replace_existing_same_mod_id: false,
            replace_existing_filename: false,
            confirm_populated_modpack: false,
            executing: false,
            exec_cancel: None,
            exec_status: Arc::new(Mutex::new(String::new())),
            exec_outcome: None,
            pending_exec: Arc::new(Mutex::new(None)),
            downloading_local: false,
            download_cancel: None,
            download_status: Arc::new(Mutex::new(String::new())),
            download_result: None,
            pending_download: Arc::new(Mutex::new(None)),
        }
    }

    pub fn build_execution_options(&self) -> InstallExecutionOptions {
        let mut opts: Vec<String> = self.selected_optional_project_ids.iter().cloned().collect();
        opts.sort();
        InstallExecutionOptions {
            selected_optional_project_ids: opts,
            replace_existing_same_mod_id: self.replace_existing_same_mod_id,
            replace_existing_filename: self.replace_existing_filename,
            confirm_populated_modpack: self.confirm_populated_modpack,
        }
    }

    pub fn cancel_all(&mut self) {
        if let Some(ref c) = self.plan_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(ref c) = self.exec_cancel {
            c.store(true, Ordering::SeqCst);
        }
        if let Some(ref c) = self.download_cancel {
            c.store(true, Ordering::SeqCst);
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum CatalogSource {
    #[default]
    Modrinth,
    CurseForge,
}

impl CatalogSource {
    pub fn label(self) -> &'static str {
        match self {
            CatalogSource::Modrinth => "Modrinth",
            CatalogSource::CurseForge => "CurseForge",
        }
    }
}

#[derive(Default)]
pub struct StorePollResult {
    pub installed_updated_for_instance: Option<(String, ContentKind, String)>,
    pub any_async_active: bool,
}

pub struct ModrinthStoreState {
    pub source: CatalogSource,
    pub query_text: String,
    pub mc_version: Option<String>,
    pub loader: Option<String>,
    pub category: Option<String>,
    pub sort: CatalogSort,
    pub fit_instance: bool,
    pub offset: u32,
    pub limit: u32,

    pub search_seq: u64,
    pub pending_query_debounce_at: Option<std::time::Instant>,
    pub last_debounced_query: String,
    pub last_content_kind: ContentKind,
    pub active_cancel: Option<Arc<AtomicBool>>,
    pub loading: bool,
    pub has_searched_once: bool,
    pub disable_network_fetch: bool,
    pub error: Option<String>,
    pub page: Option<CatalogSearchPage>,
    pub pending_search: Arc<Mutex<Option<(u64, bool, Result<CatalogSearchPage, String>)>>>,

    pub tags: ModrinthTagsCatalog,
    pub tags_loading: bool,
    pub tags_loaded: bool,
    pub pending_tags: Arc<Mutex<Option<ModrinthTagsCatalog>>>,

    pub icon_cache: Arc<CatalogIconCache>,
    pub icon_textures: HashMap<String, egui::TextureHandle>,
    pub icon_lru_order: VecDeque<String>,
    pub in_flight_icons: HashSet<String>,
    pub active_icon_fetches: Arc<AtomicUsize>,
    pub pending_icon_rgba: Arc<Mutex<Vec<(String, modrinth::CachedIconRgba)>>>,

    pub project_detail_modal: Option<ProjectDetailModalState>,
    pub install_plan_modal: Option<InstallPlanModalState>,

    shared_client: Arc<OnceLock<reqwest::blocking::Client>>,
}

impl ModrinthStoreState {
    pub fn new(shared_dir: PathBuf, disable_network_fetch: bool) -> Self {
        let icon_dir = CatalogIconCache::shared_icon_cache_dir(&shared_dir);
        Self {
            source: CatalogSource::Modrinth,
            query_text: String::new(),
            mc_version: None,
            loader: None,
            category: None,
            sort: CatalogSort::Downloads,
            fit_instance: false,
            offset: 0,
            limit: 20,
            search_seq: 0,
            pending_query_debounce_at: None,
            last_debounced_query: String::new(),
            last_content_kind: ContentKind::Mod,
            active_cancel: None,
            loading: false,
            has_searched_once: false,
            disable_network_fetch,
            error: None,
            page: None,
            pending_search: Arc::new(Mutex::new(None)),
            tags: modrinth::default_modrinth_tags_fallback(),
            tags_loading: false,
            tags_loaded: false,
            pending_tags: Arc::new(Mutex::new(None)),
            icon_cache: Arc::new(CatalogIconCache::new(Some(icon_dir), MAX_ICON_TEXTURES)),
            icon_textures: HashMap::new(),
            icon_lru_order: VecDeque::new(),
            in_flight_icons: HashSet::new(),
            active_icon_fetches: Arc::new(AtomicUsize::new(0)),
            pending_icon_rgba: Arc::new(Mutex::new(Vec::new())),
            project_detail_modal: None,
            install_plan_modal: None,
            shared_client: Arc::new(OnceLock::new()),
        }
    }

    fn client(&self) -> Result<reqwest::blocking::Client, String> {
        if let Some(c) = self.shared_client.get() {
            return Ok(c.clone());
        }
        let built = crate::mojang::build_http_client(30)?;
        let _ = self.shared_client.set(built.clone());
        Ok(self.shared_client.get().cloned().unwrap_or(built))
    }

    /// Usable width inside the store scroll region after reserving scrollbar width.
    pub fn catalog_usable_width(available_width: f32, scroll_reserve: f32) -> f32 {
        let reserve = if available_width > 120.0 {
            scroll_reserve.max(0.0)
        } else {
            0.0
        };
        (available_width - reserve).max(0.0)
    }

    /// Calculates grid columns from usable content width after scrollbar & gap reserve.
    /// Switches cleanly to 1 column immediately whenever 2 comfortable cards (`>= 368px` each) cannot fit.
    pub fn catalog_grid_columns_for(available_width: f32, scroll_reserve: f32) -> usize {
        let usable = Self::catalog_usable_width(available_width, scroll_reserve);
        let per_col = (usable - STORE_GRID_GAP) * 0.5;
        if per_col >= STORE_MIN_TWO_COL_CARD_WIDTH {
            2
        } else {
            1
        }
    }

    /// Returns 2 columns on wide panels (after 16px scrollbar & 12px gap reserve) and 1 column when narrower.
    #[allow(dead_code)]
    pub fn catalog_grid_columns(available_width: f32) -> usize {
        Self::catalog_grid_columns_for(available_width, STORE_SCROLLBAR_RESERVE)
    }

    /// Builds a `SearchCatalogQuery` that NEVER forces instance MC/loader unless `fit_instance == true`.
    pub fn build_search_query(
        &self,
        kind: ContentKind,
        inst: Option<&InstanceConfig>,
    ) -> SearchCatalogQuery {
        SearchCatalogQuery {
            query: self.query_text.clone(),
            kind: Some(kind),
            mc_version: if self.fit_instance { None } else { self.mc_version.clone() },
            loader: if self.fit_instance { None } else { self.loader.clone() },
            categories: self.category.iter().cloned().collect(),
            sort: self.sort,
            limit: if self.limit == 0 { 20 } else { self.limit },
            offset: self.offset,
            fit_instance: self.fit_instance,
            instance_mc_version: inst.map(|i| i.mc_version.clone()),
            instance_loader: inst.map(|i| i.loader.modrinth_slug().to_string()),
        }
    }

    pub fn clear_gpu_textures(&mut self) {
        self.icon_textures.clear();
        self.icon_textures.shrink_to_fit();
        self.icon_lru_order.clear();
    }

    pub fn cancel_search(&mut self) {
        if let Some(ref c) = self.active_cancel {
            c.store(true, Ordering::SeqCst);
        }
        self.active_cancel = None;
        self.loading = false;
        self.search_seq = self.search_seq.wrapping_add(1);
    }

    pub fn start_search(
        &mut self,
        kind: ContentKind,
        inst: Option<&InstanceConfig>,
        ctx: &egui::Context,
        reset_offset: bool,
        append_mode: bool,
    ) {
        if let Some(ref prev) = self.active_cancel {
            prev.store(true, Ordering::SeqCst);
        }
        if reset_offset {
            self.offset = 0;
        }
        self.search_seq = self.search_seq.wrapping_add(1);
        let seq = self.search_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        self.active_cancel = Some(Arc::clone(&cancel));
        self.has_searched_once = true;
        self.error = None;

        let mut query = self.build_search_query(kind, inst);
        if append_mode {
            if let Some(ref cur) = self.page {
                query.offset = cur.offset.saturating_add(cur.hits.len() as u32);
            }
        }
        self.loading = true;

        if self.disable_network_fetch {
            return;
        }

        let pending = Arc::clone(&self.pending_search);
        let ctx_c = ctx.clone();
        let client_res = self.client();
        let src = self.source;
        thread::spawn(move || {
            let res = match client_res {
                Ok(c) => match src {
                    CatalogSource::Modrinth => modrinth::fetch_catalog_page(&c, &query, Some(&cancel)),
                    CatalogSource::CurseForge => {
                        crate::curseforge::search_curseforge_mods(&c, &query, Some(&cancel))
                    }
                },
                Err(e) => Err(e),
            };
            if !cancel.load(Ordering::SeqCst) {
                if let Ok(mut slot) = pending.lock() {
                    *slot = Some((seq, append_mode, res));
                }
            }
            ctx_c.request_repaint();
        });
    }

    pub fn apply_search_result(
        &mut self,
        seq: u64,
        append_mode: bool,
        res: Result<CatalogSearchPage, String>,
    ) {
        if seq != self.search_seq {
            return;
        }
        self.loading = false;
        match res {
            Ok(mut new_page) => {
                self.error = None;
                if append_mode {
                    if let Some(ref mut cur) = self.page {
                        let existing_ids: HashSet<String> =
                            cur.hits.iter().map(|h| h.project_id.clone()).collect();
                        for hit in new_page.hits {
                            if cur.hits.len() >= MAX_LOADED_HITS_IN_RAM {
                                break;
                            }
                            if !existing_ids.contains(&hit.project_id) {
                                cur.hits.push(hit);
                            }
                        }
                        cur.total_hits = new_page.total_hits;
                        return;
                    }
                }
                if new_page.hits.len() > MAX_LOADED_HITS_IN_RAM {
                    new_page.hits.truncate(MAX_LOADED_HITS_IN_RAM);
                }
                self.offset = new_page.offset;
                self.page = Some(new_page);
            }
            Err(e) => {
                self.error = Some(e);
            }
        }
    }

    pub fn start_tags_fetch(&mut self, shared_dir: PathBuf, ctx: &egui::Context) {
        if self.tags_loaded || self.tags_loading || self.disable_network_fetch {
            return;
        }
        self.tags_loading = true;
        let pending = Arc::clone(&self.pending_tags);
        let ctx_c = ctx.clone();
        let client_res = self.client();
        thread::spawn(move || {
            if let Ok(c) = client_res {
                let fetched = modrinth::fetch_modrinth_tags(&c, Some(&shared_dir), None);
                if let Ok(mut slot) = pending.lock() {
                    *slot = Some(fetched);
                }
            }
            ctx_c.request_repaint();
        });
    }

    pub fn open_project_detail(
        &mut self,
        hit: &CatalogProjectHit,
        active_tab: DetailModalTab,
        auto_install_on_load: bool,
        ctx: &egui::Context,
    ) {
        if let Some(mut old) = self.project_detail_modal.take() {
            old.cancel_all();
        }
        let mut modal = ProjectDetailModalState::from_hit(hit, active_tab, auto_install_on_load);
        self.start_project_detail_fetch(&mut modal, ctx);
        if active_tab == DetailModalTab::Versions || auto_install_on_load {
            self.start_project_versions_fetch(&mut modal, ctx);
        }
        self.project_detail_modal = Some(modal);
    }

    pub fn start_project_detail_fetch(
        &self,
        modal: &mut ProjectDetailModalState,
        ctx: &egui::Context,
    ) {
        if let Some(ref c) = modal.detail_cancel {
            c.store(true, Ordering::SeqCst);
        }
        modal.detail_seq = modal.detail_seq.wrapping_add(1);
        let seq = modal.detail_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        modal.detail_cancel = Some(Arc::clone(&cancel));
        modal.detail_loading = true;
        modal.detail_error = None;
        if self.disable_network_fetch {
            return;
        }
        let id_or_slug = modal.id_or_slug().to_string();
        let pending = Arc::clone(&modal.pending_detail);
        let ctx_c = ctx.clone();
        let client_res = self.client();
        let src = self.source;
        thread::spawn(move || {
            let res = match client_res {
                Ok(c) => match src {
                    CatalogSource::Modrinth => {
                        modrinth::fetch_project_detail(&c, &id_or_slug, Some(&cancel))
                    }
                    CatalogSource::CurseForge => {
                        crate::curseforge::fetch_curseforge_mod_detail(&c, &id_or_slug, Some(&cancel))
                    }
                },
                Err(e) => Err(e),
            };
            if !cancel.load(Ordering::SeqCst) {
                if let Ok(mut g) = pending.lock() {
                    *g = Some((seq, res));
                }
            }
            ctx_c.request_repaint();
        });
    }

    pub fn start_project_versions_fetch(
        &self,
        modal: &mut ProjectDetailModalState,
        ctx: &egui::Context,
    ) {
        if let Some(ref c) = modal.versions_cancel {
            c.store(true, Ordering::SeqCst);
        }
        modal.versions_seq = modal.versions_seq.wrapping_add(1);
        let seq = modal.versions_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        modal.versions_cancel = Some(Arc::clone(&cancel));
        modal.versions_loading = true;
        modal.versions_error = None;
        if self.disable_network_fetch {
            return;
        }
        let id_or_slug = modal.id_or_slug().to_string();
        let pending = Arc::clone(&modal.pending_versions);
        let ctx_c = ctx.clone();
        let client_res = self.client();
        let src = self.source;
        thread::spawn(move || {
            let res = match client_res {
                Ok(c) => match src {
                    CatalogSource::Modrinth => modrinth::fetch_project_versions_detailed(
                        &c,
                        &id_or_slug,
                        None,
                        None,
                        Some(&cancel),
                    ),
                    CatalogSource::CurseForge => {
                        crate::curseforge::fetch_curseforge_mod_files(&c, &id_or_slug, Some(&cancel))
                    }
                },
                Err(e) => Err(e),
            };
            if !cancel.load(Ordering::SeqCst) {
                if let Ok(mut g) = pending.lock() {
                    *g = Some((seq, res));
                }
            }
            ctx_c.request_repaint();
        });
    }

    pub fn start_exact_file_download_modal(
        &self,
        file: CatalogVersionFile,
        dest_path: PathBuf,
        cancel_slot: &mut Option<Arc<AtomicBool>>,
        status_arc: &Arc<Mutex<String>>,
        pending_slot: &Arc<Mutex<Option<Result<PathBuf, String>>>>,
        downloading_flag: &mut bool,
        result_slot: &mut Option<Result<PathBuf, String>>,
        ctx: &egui::Context,
    ) {
        if let Some(ref prev) = cancel_slot {
            prev.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        *cancel_slot = Some(Arc::clone(&cancel));
        *downloading_flag = true;
        *result_slot = None;
        if let Ok(mut s) = status_arc.lock() {
            *s = encode_msg(
                "⬇ Đang chuẩn bị tải {file}...",
                "⬇ Preparing download for {file}...",
                &[("file", &file.filename)],
            );
        }
        if self.disable_network_fetch {
            return;
        }
        let st = Arc::clone(status_arc);
        let pend = Arc::clone(pending_slot);
        let ctx_c = ctx.clone();
        let client_res = self.client();
        thread::spawn(move || {
            let res = match client_res {
                Ok(c) => {
                    modrinth::download_exact_file_to_path(&c, &file, &dest_path, Some(&cancel), &st)
                }
                Err(e) => Err(e),
            };
            if let Ok(mut g) = pend.lock() {
                *g = Some(res);
            }
            ctx_c.request_repaint();
        });
    }

    pub fn open_install_plan_modal(
        &mut self,
        kind: ContentKind,
        project_slug: String,
        project_title: String,
        version: CatalogVersion,
        file: CatalogVersionFile,
        config: &LauncherConfig,
        target_instance_id: String,
        ctx: &egui::Context,
    ) {
        if let Some(mut old) = self.install_plan_modal.take() {
            old.cancel_all();
        }
        let mut plan_modal = InstallPlanModalState::new(
            kind,
            project_slug,
            project_title,
            version,
            file,
            target_instance_id,
        );
        self.trigger_build_install_plan(&mut plan_modal, config, ctx);
        self.install_plan_modal = Some(plan_modal);
    }

    pub fn trigger_build_install_plan(
        &self,
        modal: &mut InstallPlanModalState,
        config: &LauncherConfig,
        ctx: &egui::Context,
    ) {
        if let Some(ref c) = modal.plan_cancel {
            c.store(true, Ordering::SeqCst);
        }
        modal.plan_seq = modal.plan_seq.wrapping_add(1);
        let seq = modal.plan_seq;
        let cancel = Arc::new(AtomicBool::new(false));
        modal.plan_cancel = Some(Arc::clone(&cancel));
        modal.plan_loading = true;
        modal.plan_result = None;
        modal.selected_optional_project_ids.clear();
        modal.replace_existing_same_mod_id = false;
        modal.replace_existing_filename = false;
        modal.confirm_populated_modpack = false;
        modal.exec_outcome = None;

        let Some(target_inst) = config
            .instances
            .iter()
            .find(|i| i.id == modal.target_instance_id)
            .cloned()
        else {
            modal.plan_loading = false;
            modal.plan_result = Some(Err(tr(
                "Chưa có instance đích hợp lệ — hãy bấm '+ Tạo instance mới' hoặc 'Chỉ tải file về máy...'.",
                "No valid target instance — click '+ Create new instance' or 'Download file only...'.",
            )
            .to_string()));
            return;
        };

        if self.disable_network_fetch {
            return;
        }

        let cfg = config.clone();
        let kind = modal.kind;
        let slug = modal.project_slug.clone();
        let title = modal.project_title.clone();
        let ver = modal.selected_version.clone();
        let file = modal.selected_file.clone();
        let pending = Arc::clone(&modal.pending_plan);
        let ctx_c = ctx.clone();
        let client_res = self.client();
        let src = self.source;
        thread::spawn(move || {
            let res = match client_res {
                Ok(c) => match src {
                    CatalogSource::Modrinth => modrinth::build_install_plan_for_version(
                        &c,
                        kind,
                        &slug,
                        &title,
                        &ver,
                        &file,
                        &cfg,
                        &target_inst,
                        Some(&cancel),
                    ),
                    CatalogSource::CurseForge => crate::curseforge::build_curseforge_install_plan(
                        &c,
                        kind,
                        &slug,
                        &title,
                        &ver,
                        &file,
                        &cfg,
                        &target_inst,
                        Some(&cancel),
                    ),
                },
                Err(e) => Err(e),
            };
            if !cancel.load(Ordering::SeqCst) {
                if let Ok(mut g) = pending.lock() {
                    *g = Some((seq, res));
                }
            }
            ctx_c.request_repaint();
        });
    }

    pub fn trigger_execute_install_plan(
        &self,
        modal: &mut InstallPlanModalState,
        plan: InstallPlan,
        ctx: &egui::Context,
    ) {
        if modal.executing {
            return;
        }
        if let Some(ref c) = modal.exec_cancel {
            c.store(true, Ordering::SeqCst);
        }
        let cancel = Arc::new(AtomicBool::new(false));
        modal.exec_cancel = Some(Arc::clone(&cancel));
        modal.executing = true;
        modal.exec_outcome = None;
        if let Ok(mut s) = modal.exec_status.lock() {
            *s = encode_msg(
                "⬇ Đang kiểm tra & cài {title}...",
                "⬇ Checking & installing {title}...",
                &[("title", &plan.project_title)],
            );
        }
        if self.disable_network_fetch {
            return;
        }
        let opts = modal.build_execution_options();
        let status = Arc::clone(&modal.exec_status);
        let pending = Arc::clone(&modal.pending_exec);
        let ctx_c = ctx.clone();
        let client_res = self.client();
        thread::spawn(move || {
            let res = match client_res {
                Ok(c) => modrinth::execute_staged_install_plan(
                    &c,
                    &plan,
                    &opts,
                    Some(&cancel),
                    &status,
                ),
                Err(e) => Err(e),
            };
            if let Ok(mut g) = pending.lock() {
                *g = Some(res);
            }
            ctx_c.request_repaint();
        });
    }

    fn upload_icon_texture(
        &mut self,
        ctx: &egui::Context,
        url: String,
        rgba: modrinth::CachedIconRgba,
    ) {
        let color_img = egui::ColorImage::from_rgba_unmultiplied(
            [rgba.width as usize, rgba.height as usize],
            &rgba.rgba,
        );
        let tex_name = format!(
            "modrinth_icon_{}",
            crate::mojang::sha256_bytes_hex(url.as_bytes())
        );
        let handle = ctx.load_texture(tex_name, color_img, egui::TextureOptions::LINEAR);
        if self.icon_textures.contains_key(&url) {
            if let Some(pos) = self.icon_lru_order.iter().position(|u| u == &url) {
                self.icon_lru_order.remove(pos);
            }
            self.icon_lru_order.push_back(url.clone());
            self.icon_textures.insert(url, handle);
            return;
        }
        while self.icon_textures.len() >= MAX_ICON_TEXTURES {
            if let Some(old) = self.icon_lru_order.pop_front() {
                self.icon_textures.remove(&old);
            } else {
                break;
            }
        }
        self.icon_lru_order.push_back(url.clone());
        self.icon_textures.insert(url, handle);
    }

    pub fn request_icon_if_needed(&mut self, url: &str, ctx: &egui::Context) -> Option<egui::TextureId> {
        let key = url.trim();
        if key.is_empty() {
            return None;
        }
        if let Some(tex) = self.icon_textures.get(key) {
            let id = tex.id();
            if let Some(pos) = self.icon_lru_order.iter().position(|u| u == key) {
                self.icon_lru_order.remove(pos);
                self.icon_lru_order.push_back(key.to_string());
            }
            return Some(id);
        }
        if self.disable_network_fetch
            || self.in_flight_icons.contains(key)
            || self.icon_cache.is_in_negative_cache(key)
        {
            return None;
        }
        let active = self.active_icon_fetches.load(Ordering::SeqCst);
        if active >= MAX_CONCURRENT_ICON_FETCHES {
            return None;
        }
        let Ok(client) = self.client() else {
            return None;
        };
        self.in_flight_icons.insert(key.to_string());
        self.active_icon_fetches.fetch_add(1, Ordering::SeqCst);

        let url_owned = key.to_string();
        let cache = Arc::clone(&self.icon_cache);
        let pending = Arc::clone(&self.pending_icon_rgba);
        let counter = Arc::clone(&self.active_icon_fetches);
        let ctx_c = ctx.clone();
        thread::spawn(move || {
            let rgba_opt = cache.get_or_fetch_rgba(&client, &url_owned);
            if let Some(rgba) = rgba_opt {
                if let Ok(mut q) = pending.lock() {
                    q.push((url_owned, rgba));
                }
            }
            counter.fetch_sub(1, Ordering::SeqCst);
            ctx_c.request_repaint();
        });
        None
    }

    pub fn poll_all(
        &mut self,
        ctx: &egui::Context,
        config: &LauncherConfig,
        selected_inst: Option<&InstanceConfig>,
        pending_mrpack_updates: &Arc<Mutex<Vec<(String, String, ModLoader, Option<String>)>>>,
    ) -> StorePollResult {
        let mut out = StorePollResult::default();

        // 1. Poll icon uploads
        let uploaded: Vec<(String, modrinth::CachedIconRgba)> = self
            .pending_icon_rgba
            .lock()
            .map(|mut q| q.drain(..).collect())
            .unwrap_or_default();
        for (u, rgba) in uploaded {
            self.in_flight_icons.remove(&u);
            self.upload_icon_texture(ctx, u, rgba);
        }
        // Also prune `in_flight_icons` if negative-cached (failed)
        let cache_ref = &self.icon_cache;
        self.in_flight_icons
            .retain(|u| !cache_ref.is_in_negative_cache(u));

        // 2. Poll search response
        if let Some((seq, append_mode, res)) = self.pending_search.lock().ok().and_then(|mut g| g.take()) {
            self.apply_search_result(seq, append_mode, res);
        }

        // 2b. Fire debounced live search after 320ms pause in typing
        if let Some(at) = self.pending_query_debounce_at {
            if at.elapsed() >= std::time::Duration::from_millis(320) {
                self.pending_query_debounce_at = None;
                self.last_debounced_query = self.query_text.trim().to_string();
                self.start_search(self.last_content_kind, selected_inst, ctx, true, false);
            }
        }

        // 3. Poll tags catalog
        if let Some(tags) = self.pending_tags.lock().ok().and_then(|mut g| g.take()) {
            self.tags_loading = false;
            self.tags_loaded = true;
            self.tags = tags;
        }

        // 4. Poll project detail modal (detail, versions + optional quick-install trigger, exact download)
        let mut auto_install_trigger: Option<(ContentKind, String, String, CatalogVersion, CatalogVersionFile, String)> = None;
        if let Some(ref mut modal) = self.project_detail_modal {
            if let Some((seq, res)) = modal.pending_detail.lock().ok().and_then(|mut g| g.take()) {
                if seq == modal.detail_seq {
                    modal.detail_loading = false;
                    match res {
                        Ok(d) => {
                            modal.detail_error = None;
                            if !d.title.is_empty() {
                                modal.title = d.title.clone();
                            }
                            if !d.author.is_empty() {
                                modal.author_hint = d.author.clone();
                            }
                            if d.icon_url.is_some() {
                                modal.icon_url = d.icon_url.clone();
                            }
                            modal.detail = Some(d);
                        }
                        Err(e) => {
                            modal.detail_error = Some(e);
                        }
                    }
                }
            }
            if let Some((seq, res)) = modal.pending_versions.lock().ok().and_then(|mut g| g.take()) {
                if seq == modal.versions_seq {
                    modal.versions_loading = false;
                    modal.versions_loaded = true;
                    match res {
                        Ok(vers) => {
                            modal.versions_error = None;
                            modal.versions = vers;
                            if modal.auto_open_install_on_load {
                                modal.auto_open_install_on_load = false;
                                if let Some(inst) = selected_inst {
                                    let best_opt = pick_best_version_for_instance(
                                        modal.kind,
                                        &modal.versions,
                                        inst,
                                    )
                                    .cloned();
                                    if let Some(best) = best_opt {
                                        modal.select_version(&best);
                                        if let Some(file) = best.primary_file().cloned() {
                                            auto_install_trigger = Some((
                                                modal.kind,
                                                modal.slug.clone(),
                                                modal.title.clone(),
                                                best,
                                                file,
                                                inst.id.clone(),
                                            ));
                                        }
                                    } else {
                                        if let Some(first) = modal.versions.first().cloned() {
                                            modal.select_version(&first);
                                        }
                                        modal.quick_install_note = Some(LocalizedText::new(
                                            "Chưa tìm thấy phiên bản khớp sẵn với '{name}' ({loader} · MC {mc}). Bạn có thể chọn bản bên dưới để 'Chỉ tải file về máy...' hoặc bấm '📥 Cài vào instance...' để chọn instance đích khác.",
                                            "No matching version found for '{name}' ({loader} · MC {mc}). You can pick a version below to 'Download file only...' or click '📥 Install to instance...' to choose another target instance.",
                                            &[
                                                ("name", &inst.name),
                                                ("loader", inst.loader.label()),
                                                ("mc", &inst.mc_version),
                                            ],
                                        ));
                                    }
                                } else if let Some(first) = modal.versions.first().cloned() {
                                    modal.select_version(&first);
                                }
                            } else if modal.selected_version_id.is_none() {
                                if let Some(first) = modal.versions.first().cloned() {
                                    modal.select_version(&first);
                                }
                            }
                        }
                        Err(e) => {
                            modal.versions_error = Some(e);
                        }
                    }
                }
            }
            if let Some(dl_res) = modal.pending_download.lock().ok().and_then(|mut g| g.take()) {
                modal.downloading = false;
                modal.download_result = Some(dl_res);
            }
        }
        if let Some((kind, slug, title, ver, file, inst_id)) = auto_install_trigger {
            self.open_install_plan_modal(kind, slug, title, ver, file, config, inst_id, ctx);
        }

        // 5. Poll install plan modal
        if let Some(ref mut pmodal) = self.install_plan_modal {
            if let Some((seq, res)) = pmodal.pending_plan.lock().ok().and_then(|mut g| g.take()) {
                if seq == pmodal.plan_seq {
                    pmodal.plan_loading = false;
                    pmodal.plan_result = Some(res);
                }
            }
            if let Some(exec_res) = pmodal.pending_exec.lock().ok().and_then(|mut g| g.take()) {
                pmodal.executing = false;
                if let Ok(ref outcome) = exec_res {
                    if let Some(Ok(ref plan)) = pmodal.plan_result {
                        if pmodal.project_slug == "modernfix" || outcome.mrpack_result.is_some() {
                            crate::optimizer::ensure_modernfix_compat(&plan.target_game_dir);
                        }
                        if let Some(ref mp_res) = outcome.mrpack_result {
                            if let Ok(mut q) = pending_mrpack_updates.lock() {
                                q.push((
                                    plan.target_instance_id.clone(),
                                    mp_res.mc_version.clone(),
                                    mp_res.loader,
                                    mp_res.loader_version.clone(),
                                ));
                            }
                        }
                        out.installed_updated_for_instance = Some((
                            plan.target_instance_id.clone(),
                            plan.kind,
                            outcome.summary_message.clone(),
                        ));
                    }
                }
                pmodal.exec_outcome = Some(exec_res);
            }
            if let Some(dl_res) = pmodal.pending_download.lock().ok().and_then(|mut g| g.take()) {
                pmodal.downloading_local = false;
                pmodal.download_result = Some(dl_res);
            }
        }

        out.any_async_active = self.loading
            || self.tags_loading
            || self.pending_query_debounce_at.is_some()
            || !self.in_flight_icons.is_empty()
            || self.project_detail_modal.as_ref().is_some_and(|m| {
                m.detail_loading || m.versions_loading || m.downloading
            })
            || self.install_plan_modal.as_ref().is_some_and(|m| {
                m.plan_loading || m.executing || m.downloading_local
            });
        out
    }
}

pub fn pick_best_version_for_instance<'a>(
    kind: ContentKind,
    versions: &'a [CatalogVersion],
    inst: &InstanceConfig,
) -> Option<&'a CatalogVersion> {
    let ldr_slug = inst.loader.modrinth_slug();
    let matches_ver = |v: &CatalogVersion| -> bool {
        if v.primary_file().is_none() {
            return false;
        }
        let mc_ok = v.game_versions.is_empty() || v.game_versions.iter().any(|g| g == &inst.mc_version);
        match kind {
            ContentKind::ResourcePack | ContentKind::Shader => mc_ok,
            ContentKind::Mod => {
                if inst.loader == ModLoader::Vanilla || !mc_ok {
                    return false;
                }
                v.loaders.is_empty() || v.loaders.iter().any(|l| l.eq_ignore_ascii_case(ldr_slug))
            }
            ContentKind::Modpack => {
                mc_ok
                    && (inst.loader == ModLoader::Vanilla
                        || v.loaders.is_empty()
                        || v.loaders.iter().any(|l| l.eq_ignore_ascii_case(ldr_slug)))
            }
        }
    };
    for ch in [ReleaseChannel::Release, ReleaseChannel::Beta, ReleaseChannel::Alpha] {
        if let Some(found) = versions
            .iter()
            .find(|v| v.channel() == ch && matches_ver(v))
        {
            return Some(found);
        }
    }
    None
}

// ---------- Formatting Helpers ----------

pub fn format_compact_count(n: u64) -> String {
    if n >= 1_000_000_000 {
        format!("{:.1}B", n as f64 / 1_000_000_000.0)
    } else if n >= 1_000_000 {
        format!("{:.1}M", n as f64 / 1_000_000.0)
    } else if n >= 1_000 {
        format!("{:.1}K", n as f64 / 1_000.0)
    } else {
        n.to_string()
    }
}

pub fn format_int_dots(n: u64) -> String {
    let s = n.to_string();
    let mut out = String::with_capacity(s.len() + s.len() / 3);
    for (idx, ch) in s.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push('.');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}

pub fn format_file_size(bytes: u64) -> String {
    if bytes >= 1024 * 1024 {
        format!("{:.2} MB", bytes as f64 / (1024.0 * 1024.0))
    } else if bytes >= 1024 {
        format!("{:.1} KB", bytes as f64 / 1024.0)
    } else {
        format!("{} B", bytes)
    }
}

pub fn format_iso_date(raw: &str) -> &str {
    let trimmed = raw.trim();
    if trimmed.len() >= 10 {
        &trimmed[..10]
    } else {
        trimmed
    }
}

pub fn truncate_with_ellipsis(raw: &str, max_chars: usize) -> String {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut chars = collapsed.chars();
    let head: String = chars.by_ref().take(max_chars).collect();
    if chars.next().is_some() {
        if let Some(pos) = head.rfind(' ') {
            if pos >= max_chars / 2 {
                return format!("{}...", &head[..pos]);
            }
        }
        format!("{}...", head)
    } else {
        head
    }
}

pub fn project_monogram(title: &str) -> String {
    let mut letters = String::new();
    for word in title.split_whitespace() {
        if let Some(ch) = word.chars().find(|c| c.is_alphanumeric()) {
            for up in ch.to_uppercase() {
                letters.push(up);
            }
            if letters.chars().count() >= 2 {
                break;
            }
        }
    }
    if letters.is_empty() {
        "VN".to_string()
    } else {
        letters.chars().take(2).collect()
    }
}

pub fn category_label_vi(slug: &str) -> String {
    match slug.trim().to_ascii_lowercase().as_str() {
        "optimization" => tr("Tối ưu hoá", "Optimization").into(),
        "technology" => tr("Công nghệ", "Technology").into(),
        "magic" => tr("Phép thuật", "Magic").into(),
        "adventure" => tr("Phiêu lưu", "Adventure").into(),
        "utility" => tr("Tiện ích", "Utility").into(),
        "worldgen" => tr("Tạo thế giới", "World Generation").into(),
        "library" => tr("Thư viện", "Library").into(),
        "decoration" => tr("Trang trí", "Decoration").into(),
        "equipment" => tr("Trang bị", "Equipment").into(),
        "food" => tr("Đồ ăn", "Food").into(),
        "mobs" => tr("Sinh vật", "Mobs").into(),
        "storage" => tr("Lưu trữ", "Storage").into(),
        "management" => tr("Quản lý", "Management").into(),
        "game-mechanics" => tr("Cơ chế game", "Game Mechanics").into(),
        "economy" => tr("Kinh tế", "Economy").into(),
        "social" => tr("Xã hội", "Social").into(),
        "transportation" => tr("Di chuyển", "Transportation").into(),
        "minigame" => tr("Minigame", "Minigame").into(),
        "cursed" => tr("Vui nhộn", "Cursed").into(),
        "combat" => tr("Chiến đấu", "Combat").into(),
        "modded" => tr("Hỗ trợ Mod", "Modded").into(),
        "realistic" => tr("Chân thực", "Realistic").into(),
        "simplistic" => tr("Đơn giản", "Simplistic").into(),
        "themed" => tr("Chủ đề", "Themed").into(),
        "tweaks" => tr("Tinh chỉnh", "Tweaks").into(),
        "vanilla-like" => tr("Chuẩn Vanilla", "Vanilla-like").into(),
        "atmosphere" => tr("Khí quyển", "Atmosphere").into(),
        "bloom" => tr("Ánh sáng Bloom", "Bloom").into(),
        "cartoon" => tr("Hoạt hình", "Cartoon").into(),
        "fantasy" => tr("Kỳ ảo", "Fantasy").into(),
        "foliage" => tr("Cây lá", "Foliage").into(),
        "horror" => tr("Kinh dị", "Horror").into(),
        "path-tracing" => "Path Tracing".into(),
        "pbr" => "PBR".into(),
        "potato" => tr("Máy yếu", "Potato").into(),
        "semi-realistic" => tr("Bán chân thực", "Semi-realistic").into(),
        "shadows" => tr("Đổ bóng", "Shadows").into(),
        "challenging" => tr("Thử thách", "Challenging").into(),
        "kitchen-sink" => tr("Tổng hợp", "Kitchen Sink").into(),
        "lightweight" => tr("Nhẹ máy", "Lightweight").into(),
        "multiplayer" => tr("Chơi mạng", "Multiplayer").into(),
        "quests" => tr("Nhiệm vụ", "Quests").into(),
        other => other
            .split('-')
            .filter(|w| !w.is_empty())
            .map(|w| {
                let mut cs = w.chars();
                match cs.next() {
                    Some(first) => format!("{}{}", first.to_uppercase(), cs.as_str()),
                    None => String::new(),
                }
            })
            .collect::<Vec<_>>()
            .join(" "),
    }
}

pub fn loader_label_vi(slug: &str) -> String {
    match slug.trim().to_ascii_lowercase().as_str() {
        "fabric" => "Fabric".into(),
        "neoforge" => "NeoForge".into(),
        "forge" => "Forge".into(),
        "quilt" => "Quilt".into(),
        "iris" => "Iris".into(),
        "optifine" => "OptiFine".into(),
        "canvas" => "Canvas".into(),
        "vanilla" => "Vanilla".into(),
        "minecraft" => "Minecraft".into(),
        "datapack" => "Datapack".into(),
        other => category_label_vi(other),
    }
}

pub fn side_env_label_vi(raw: &str) -> &'static str {
    match raw.trim().to_ascii_lowercase().as_str() {
        "required" => tr("Bắt buộc", "Required"),
        "optional" => tr("Tuỳ chọn", "Optional"),
        "unsupported" => tr("Không hỗ trợ", "Unsupported"),
        _ => tr("Không rõ", "Unknown"),
    }
}

pub fn format_modrinth_body_readable(raw: &str) -> String {
    // Strip basic HTML tags while preserving line breaks on block elements
    let mut no_html = String::with_capacity(raw.len());
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '<' {
            let mut tag = String::new();
            let mut closed = false;
            for tc in chars.by_ref() {
                if tc == '>' {
                    closed = true;
                    break;
                }
                tag.push(tc);
                if tag.len() > 240 {
                    break;
                }
            }
            if !closed {
                no_html.push('<');
                no_html.push_str(&tag);
            } else {
                let low = tag.trim().to_ascii_lowercase();
                if low.starts_with("br")
                    || low.starts_with("/p")
                    || low.starts_with("p ")
                    || low == "p"
                    || low.starts_with("/div")
                    || low.starts_with("/h")
                    || low.starts_with("li")
                    || low.starts_with("/li")
                    || low.starts_with("hr")
                {
                    no_html.push('\n');
                }
            }
        } else {
            no_html.push(c);
        }
    }

    let decoded = no_html
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&nbsp;", " ");

    let mut out_lines: Vec<String> = Vec::new();
    let mut blank_run = 0usize;
    for line in decoded.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            blank_run += 1;
            if blank_run <= 1 && !out_lines.is_empty() {
                out_lines.push(String::new());
            }
            continue;
        }
        blank_run = 0;

        // Skip pure markdown image/badge lines like [![...](...)](...) or ![...](...)
        if (trimmed.starts_with("![") || trimmed.starts_with("[![")) && trimmed.ends_with(')') {
            continue;
        }
        if trimmed.starts_with("```") {
            continue;
        }

        let cleaned = strip_inline_markdown(trimmed);
        if cleaned.is_empty() {
            continue;
        }
        if let Some(rest) = cleaned.strip_prefix("### ") {
            out_lines.push(format!("▸ {}", rest.trim()));
        } else if let Some(rest) = cleaned.strip_prefix("## ") {
            out_lines.push(format!("◆ {}", rest.trim()));
        } else if let Some(rest) = cleaned.strip_prefix("# ") {
            out_lines.push(format!("■ {}", rest.trim()));
        } else if let Some(rest) = cleaned.strip_prefix("- ").or_else(|| cleaned.strip_prefix("* ")) {
            out_lines.push(format!("• {}", rest.trim()));
        } else {
            out_lines.push(cleaned);
        }
    }
    out_lines.join("\n").trim().to_string()
}

fn strip_inline_markdown(line: &str) -> String {
    let mut s = line.replace("**", "").replace("__", "").replace('`', "");
    // Convert [label](url) -> label (unless badge)
    while let Some(start) = s.find("![") {
        let Some(mid) = s[start + 2..].find("](").map(|i| start + 2 + i) else {
            break;
        };
        let Some(end) = s[mid + 2..].find(')').map(|i| mid + 2 + i) else {
            break;
        };
        s.replace_range(start..=end, "");
    }
    let mut guard = 0usize;
    while guard < 16 {
        guard += 1;
        let Some(open) = s.find('[') else { break };
        let Some(mid) = s[open + 1..].find("](").map(|i| open + 1 + i) else {
            break;
        };
        let Some(end) = s[mid + 2..].find(')').map(|i| mid + 2 + i) else {
            break;
        };
        let label = s[open + 1..mid].to_string();
        s.replace_range(open..=end, &label);
    }
    s.trim().to_string()
}

// ---------- Icon Rendering ----------

pub fn draw_project_icon(
    ui: &mut egui::Ui,
    store: &mut ModrinthStoreState,
    ctx: &egui::Context,
    icon_url: Option<&str>,
    title: &str,
    size: f32,
) {
    let p = pal();
    let tex_id = icon_url.and_then(|u| store.request_icon_if_needed(u, ctx));
    if let Some(tid) = tex_id {
        let resp = ui.add(
            egui::Image::new((tid, Vec2::splat(size))).rounding(Rounding::same(10.0)),
        );
        ui.painter().rect_stroke(
            resp.rect,
            Rounding::same(10.0),
            Stroke::new(1.0_f32, p.border),
        );
    } else {
        let (rect, _) = ui.allocate_exact_size(Vec2::splat(size), egui::Sense::hover());
        let mono = project_monogram(title);
        ui.painter()
            .rect_filled(rect, Rounding::same(10.0), p.green_soft);
        ui.painter().rect_stroke(
            rect,
            Rounding::same(10.0),
            Stroke::new(1.0_f32, p.border),
        );
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            mono,
            egui::FontId::proportional(size * 0.34),
            p.green_dark,
        );
    }
}

#[derive(Debug, Clone)]
pub(crate) struct AtomicChip {
    pub text: String,
    pub fill: Color32,
    pub fg: Color32,
    pub stroke: Option<Color32>,
}

struct PreparedChip {
    full_text: String,
    was_truncated: bool,
    galley: Arc<egui::Galley>,
    size: Vec2,
    fill: Color32,
    fg: Color32,
    stroke: Option<Color32>,
}

fn prepare_atomic_chip(ui: &egui::Ui, chip: &AtomicChip, max_container_w: f32) -> PreparedChip {
    const CHIP_FONT_SIZE: f32 = 11.0;
    const PAD_X: f32 = 8.0;
    const PAD_Y: f32 = 2.0;

    let font_id = egui::FontId::proportional(CHIP_FONT_SIZE);
    let full_galley = ui.fonts(|f| f.layout_no_wrap(chip.text.clone(), font_id.clone(), chip.fg));
    let full_w = (full_galley.size().x + PAD_X * 2.0).ceil();
    let full_h = (full_galley.size().y + PAD_Y * 2.0).ceil().max(18.0);
    let budget = max_container_w.max(24.0);

    if full_w <= budget {
        return PreparedChip {
            full_text: chip.text.clone(),
            was_truncated: false,
            galley: full_galley,
            size: Vec2::new(full_w, full_h),
            fill: chip.fill,
            fg: chip.fg,
            stroke: chip.stroke,
        };
    }

    let chars: Vec<char> = chip.text.chars().collect();
    let mut lo = 0usize;
    let mut hi = chars.len();
    while lo < hi {
        let mid = (lo + hi + 1) / 2;
        let cand = format!("{}…", chars[..mid].iter().collect::<String>());
        let w = ui
            .fonts(|f| f.layout_no_wrap(cand, font_id.clone(), chip.fg))
            .size()
            .x
            + PAD_X * 2.0;
        if w.ceil() <= budget {
            lo = mid;
        } else {
            hi = mid - 1;
        }
    }

    let display_text = if lo == 0 {
        "…".to_string()
    } else {
        format!("{}…", chars[..lo].iter().collect::<String>())
    };
    let galley = ui.fonts(|f| f.layout_no_wrap(display_text, font_id, chip.fg));
    let trunc_w = (galley.size().x + PAD_X * 2.0).ceil().min(budget);
    let trunc_h = (galley.size().y + PAD_Y * 2.0).ceil().max(18.0);
    PreparedChip {
        full_text: chip.text.clone(),
        was_truncated: true,
        galley,
        size: Vec2::new(trunc_w, trunc_h),
        fill: chip.fill,
        fg: chip.fg,
        stroke: chip.stroke,
    }
}

fn paint_prepared_chip(ui: &mut egui::Ui, chip: PreparedChip) -> egui::Response {
    const PAD_X: f32 = 8.0;
    let (rect, resp) = ui.allocate_exact_size(chip.size, egui::Sense::hover());
    ui.painter()
        .rect_filled(rect, Rounding::same(12.0), chip.fill);
    if let Some(stroke_col) = chip.stroke {
        ui.painter()
            .rect_stroke(rect, Rounding::same(12.0), Stroke::new(1.0_f32, stroke_col));
    }
    let galley_h = chip.galley.size().y;
    let text_pos = egui::Pos2::new(rect.left() + PAD_X, rect.center().y - galley_h * 0.5);
    ui.painter().galley(text_pos, chip.galley, chip.fg);
    if chip.was_truncated {
        resp.on_hover_text(chip.full_text)
    } else {
        resp
    }
}

/// Renders an explicit atomic pill flow: measures every pill's `no_wrap` galley + padding first,
/// wraps an entire pill to the next line before painting if remaining row width cannot fit it,
/// and truncates with `…` + hover tooltip only when a single pill exceeds the whole container width.
pub(crate) fn render_chip_flow(ui: &mut egui::Ui, chips: &[AtomicChip]) {
    if chips.is_empty() {
        return;
    }
    const GAP_X: f32 = 5.0;
    const GAP_Y: f32 = 4.0;
    let max_w = (ui.available_width() - 0.5).max(24.0);
    let prepared: Vec<PreparedChip> = chips
        .iter()
        .map(|c| prepare_atomic_chip(ui, c, max_w))
        .collect();

    let mut rows: Vec<Vec<PreparedChip>> = Vec::new();
    let mut cur_row: Vec<PreparedChip> = Vec::new();
    let mut cur_w = 0.0_f32;

    for chip in prepared {
        let needed = if cur_row.is_empty() {
            chip.size.x
        } else {
            GAP_X + chip.size.x
        };
        if !cur_row.is_empty() && cur_w + needed > max_w {
            rows.push(cur_row);
            cur_row = Vec::new();
            cur_w = 0.0;
        }
        cur_w += if cur_row.is_empty() {
            chip.size.x
        } else {
            GAP_X + chip.size.x
        };
        cur_row.push(chip);
    }
    if !cur_row.is_empty() {
        rows.push(cur_row);
    }

    ui.vertical(|ui| {
        ui.spacing_mut().item_spacing.y = GAP_Y;
        for row in rows {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP_X;
                for chip in row {
                    paint_prepared_chip(ui, chip);
                }
            });
        }
    });
}

/// Standalone atomic pill (never wraps words or characters inside the pill).
pub(crate) fn small_chip(
    ui: &mut egui::Ui,
    text: &str,
    fill: Color32,
    fg: Color32,
    stroke: Option<Color32>,
) {
    let container_w = (ui.max_rect().width() - 0.5).max(24.0);
    let chip = AtomicChip {
        text: text.to_string(),
        fill,
        fg,
        stroke,
    };
    let prepared = prepare_atomic_chip(ui, &chip, container_w);
    paint_prepared_chip(ui, prepared);
}

fn measure_button_width(ui: &egui::Ui, label: &str) -> f32 {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let text_w = ui
        .fonts(|f| f.layout_no_wrap(label.to_string(), font_id, Color32::WHITE))
        .size()
        .x;
    (text_w + ui.spacing().button_padding.x * 2.0 + 6.0).ceil()
}

fn button_wrap_mode_for_width(ui: &egui::Ui, label: &str, max_w: f32) -> egui::TextWrapMode {
    if measure_button_width(ui, label) <= max_w {
        egui::TextWrapMode::Extend
    } else {
        egui::TextWrapMode::Wrap
    }
}

fn adaptive_combo_width(ui: &egui::Ui, label: &str, min_w: f32, max_w: f32) -> f32 {
    let font_id = egui::TextStyle::Button.resolve(ui.style());
    let text_w = ui
        .fonts(|f| f.layout_no_wrap(label.to_string(), font_id, Color32::WHITE))
        .size()
        .x;
    let desired = (text_w + 42.0).ceil().max(min_w);
    desired.min(max_w.max(80.0))
}

// ---------- Store Tab UI Renderer ----------

pub fn render_store_subtab(app: &mut crate::App, ui: &mut egui::Ui, inst: &InstanceConfig) {
    let mut known_release_versions: Vec<String> = Vec::new();
    if let Ok(guard) = app.versions.lock() {
        for (v, vt) in guard.iter() {
            if vt == "release" && !known_release_versions.iter().any(|x| x == v) {
                known_release_versions.push(v.clone());
            }
        }
    }
    let shared_dir = app.config.shared_dir();
    if let Some(_new_kind) = render_store_subtab_inner(
        &mut app.store,
        &mut app.content_kind,
        &known_release_versions,
        &shared_dir,
        ui,
        inst,
    ) {
        app.last_import_report = None;
        app.refresh_installed_now();
    }
}

pub(crate) fn render_store_subtab_inner(
    store: &mut ModrinthStoreState,
    content_kind: &mut ContentKind,
    known_release_versions: &[String],
    shared_dir: &std::path::Path,
    ui: &mut egui::Ui,
    inst: &InstanceConfig,
) -> Option<ContentKind> {
    let ctx = ui.ctx().clone();
    let p = pal();
    let mut kind_changed_out: Option<ContentKind> = None;

    // Lazy initial fetch on live UI (disabled in unit tests via `disable_network_fetch`)
    if !store.has_searched_once && !store.loading && !store.disable_network_fetch {
        store.start_search(*content_kind, Some(inst), &ctx, true, false);
    }
    if !store.tags_loaded && !store.tags_loading && !store.disable_network_fetch {
        store.start_tags_fetch(shared_dir.to_path_buf(), &ctx);
    }

    let raw_avail_w = ui.available_width();
    let scroll_reserve = (ui.spacing().scroll.bar_width
        + ui.spacing().scroll.bar_inner_margin
        + ui.spacing().scroll.bar_outer_margin
        + 4.0)
        .max(STORE_SCROLLBAR_RESERVE);
    let usable_w = ModrinthStoreState::catalog_usable_width(raw_avail_w, scroll_reserve).max(1.0);

    ui.allocate_ui_with_layout(
        Vec2::new(usable_w, 0.0),
        Layout::top_down(Align::LEFT),
        |ui| {
            ui.set_width(usable_w);
            ui.set_max_width(usable_w);

    // 1. ContentKind Selector Bar + Filter Bar Card
    let mut trigger_search_reset = false;
    let mut kind_changed_to: Option<ContentKind> = None;

    egui::Frame::none()
        .fill(p.surface)
        .rounding(Rounding::same(12.0))
        .inner_margin(egui::Margin::symmetric(16.0, 12.0))
        .stroke(Stroke::new(1.0_f32, p.border))
        .show(ui, |ui| {
        let bar_w = (usable_w - 32.0).max(1.0);
        ui.set_width(bar_w);
        ui.set_max_width(bar_w);
        ui.horizontal_wrapped(|ui| {
            for kind in [
                ContentKind::Mod,
                ContentKind::ResourcePack,
                ContentKind::Shader,
                ContentKind::Modpack,
            ] {
                let sel = *content_kind == kind;
                let lbl = kind.label();
                let b = egui::Button::new(
                    RichText::new(lbl)
                        .strong()
                        .color(if sel { p.on_accent } else { p.green_dark }),
                )
                .fill(if sel { p.green } else { p.green_soft })
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(8.0))
                .wrap_mode(button_wrap_mode_for_width(ui, lbl, bar_w))
                .min_size(Vec2::new(72.0_f32.min(bar_w), 26.0));
                if ui.add(b).clicked() && !sel {
                    kind_changed_to = Some(kind);
                }
            }
            ui.add_space(4.0);
            ui.label(RichText::new("Kho:").size(12.0).color(p.muted));
            for src in [CatalogSource::Modrinth, CatalogSource::CurseForge] {
                let sel = store.source == src;
                let b = egui::Button::new(
                    RichText::new(src.label())
                        .size(12.0)
                        .strong()
                        .color(if sel { p.on_accent } else { p.green_dark }),
                )
                .fill(if sel { p.green_dark } else { p.green_soft })
                .stroke(Stroke::NONE)
                .rounding(Rounding::same(8.0))
                .min_size(Vec2::new(0.0, 26.0));
                if ui.add(b).clicked() && store.source != src {
                    store.source = src;
                    store.page = None;
                    store.offset = 0;
                    store.category = None;
                    trigger_search_reset = true;
                }
            }
        });

        ui.add_space(6.0);

        // Search box + Enter/Button
        let has_filters = !store.query_text.trim().is_empty()
            || store.mc_version.is_some()
            || store.loader.is_some()
            || store.category.is_some()
            || store.fit_instance;
        ui.horizontal_wrapped(|ui| {
            let reserve = if has_filters { 196.0 } else { 96.0 };
            let input_w = (bar_w - reserve).clamp(150.0, 480.0).min(bar_w);
            let search_hint = match store.source {
                CatalogSource::Modrinth => tr(
                    "Tìm kiếm trên toàn bộ Modrinth (vd: sodium, jei, bsl, fabulously)...",
                    "Search all of Modrinth (e.g. sodium, jei, bsl, fabulously)...",
                ),
                CatalogSource::CurseForge => tr(
                    "Tìm kiếm trên toàn bộ CurseForge (vd: jei, sodium, iris, rlcraft)...",
                    "Search all of CurseForge (e.g. jei, sodium, iris, rlcraft)...",
                ),
            };
            let te = egui::TextEdit::singleline(&mut store.query_text)
                .desired_width(input_w)
                .hint_text(search_hint);
            let resp = ui.add(te);
            if resp.changed() {
                let trimmed = store.query_text.trim().to_string();
                if trimmed != store.last_debounced_query {
                    store.pending_query_debounce_at = Some(std::time::Instant::now());
                } else {
                    store.pending_query_debounce_at = None;
                }
            }
            if resp.lost_focus() && ui.input(|i| i.key_pressed(egui::Key::Enter)) {
                store.pending_query_debounce_at = None;
                store.last_debounced_query = store.query_text.trim().to_string();
                trigger_search_reset = true;
            }
            let find_lbl = tr("🔍 Tìm", "🔍 Search");
            if ui
                .add(btn_primary(find_lbl).wrap_mode(button_wrap_mode_for_width(ui, find_lbl, bar_w)))
                .clicked()
            {
                trigger_search_reset = true;
            }
            let reset_lbl = tr("↺ Đặt lại", "↺ Reset");
            if has_filters
                && ui
                    .add(btn_soft(reset_lbl).wrap_mode(button_wrap_mode_for_width(ui, reset_lbl, bar_w)))
                    .clicked()
            {
                store.query_text.clear();
                store.mc_version = None;
                store.loader = None;
                store.category = None;
                store.fit_instance = false;
                trigger_search_reset = true;
            }
        });

        ui.add_space(6.0);

        // Active filters row
        ui.horizontal_wrapped(|ui| {
            // A. Minecraft Version ComboBox (disabled/softened if fit_instance is active)
            let mc_label = if store.fit_instance {
                tr_fmt(
                    "MC: {mc} (Theo instance)",
                    "MC: {mc} (Instance)",
                    &[("mc", &inst.mc_version)],
                )
            } else {
                store
                    .mc_version
                    .as_deref()
                    .map(|v| format!("MC: {}", v))
                    .unwrap_or_else(|| tr("MC: Tất cả", "MC: All").into())
            };
            let mc_combo_w = adaptive_combo_width(ui, &mc_label, 135.0, bar_w);
            let mut mc_choices: Vec<String> = known_release_versions.to_vec();
            for tv in store.tags.release_game_versions() {
                if !mc_choices.iter().any(|x| x == &tv) {
                    mc_choices.push(tv);
                }
                if mc_choices.len() >= 48 {
                    break;
                }
            }
            ui.add_enabled_ui(!store.fit_instance, |ui| {
                egui::ComboBox::from_id_salt("store_mc_filter")
                    .selected_text(mc_label)
                    .width(mc_combo_w)
                    .height(300.0)
                    .show_ui(ui, |ui| {
                        if ui
                            .selectable_label(store.mc_version.is_none(), tr("Tất cả phiên bản MC", "All MC versions"))
                            .clicked()
                        {
                            store.mc_version = None;
                            trigger_search_reset = true;
                        }
                        for mv in &mc_choices {
                            let is_sel = store.mc_version.as_deref() == Some(mv.as_str());
                            if ui.selectable_label(is_sel, mv).clicked() {
                                store.mc_version = Some(mv.clone());
                                trigger_search_reset = true;
                            }
                        }
                    })
                    .response
                    .on_disabled_hover_text(tr(
                        "Đang bật 'Phù hợp instance hiện tại' — tắt nút đó để chọn phiên bản MC tự do",
                        "'Match current instance' is enabled — turn it off to pick any MC version",
                    ));
            });

            // B. Loader ComboBox (hidden/soft for ResourcePack, shader-engines only for Shader)
            if *content_kind == ContentKind::ResourcePack {
                small_chip(
                    ui,
                    tr("Gói tài nguyên: mọi loader", "Resource packs: all loaders"),
                    p.tile_bg,
                    p.muted,
                    Some(p.border),
                );
            } else {
                let mut loader_choices: Vec<String> = match *content_kind {
                    ContentKind::Shader => {
                        let tags_l = store.tags.loaders_for(ContentKind::Shader);
                        if tags_l.is_empty() {
                            vec!["iris".into(), "optifine".into(), "vanilla".into()]
                        } else {
                            tags_l
                        }
                    }
                    _ => {
                        let mut base = vec![
                            "fabric".to_string(),
                            "neoforge".to_string(),
                            "forge".to_string(),
                            "quilt".to_string(),
                        ];
                        for l in store.tags.loaders_for(*content_kind) {
                            if !base.iter().any(|x| x.eq_ignore_ascii_case(&l)) {
                                base.push(l);
                            }
                        }
                        base
                    }
                };
                loader_choices.truncate(12);

                let loader_title = if *content_kind == ContentKind::Shader {
                    "Shader"
                } else {
                    "Loader"
                };
                let loader_sel_text = if store.fit_instance
                    && matches!(*content_kind, ContentKind::Mod | ContentKind::Modpack)
                {
                    format!("Loader: {}", inst.loader.label())
                } else {
                    store
                        .loader
                        .as_deref()
                        .map(|l| format!("{}: {}", loader_title, loader_label_vi(l)))
                        .unwrap_or_else(|| tr_fmt("{title}: Tất cả", "{title}: All", &[("title", loader_title)]))
                };
                let loader_combo_w = adaptive_combo_width(ui, &loader_sel_text, 140.0, bar_w);

                let disable_loader_combo = store.fit_instance
                    && matches!(*content_kind, ContentKind::Mod | ContentKind::Modpack);
                ui.add_enabled_ui(!disable_loader_combo, |ui| {
                    egui::ComboBox::from_id_salt("store_loader_filter")
                        .selected_text(loader_sel_text)
                        .width(loader_combo_w)
                        .height(280.0)
                        .show_ui(ui, |ui| {
                            if ui
                                .selectable_label(store.loader.is_none(), tr("Tất cả", "All"))
                                .clicked()
                            {
                                store.loader = None;
                                trigger_search_reset = true;
                            }
                            for l in &loader_choices {
                                let is_sel = store
                                    .loader
                                    .as_deref()
                                    .is_some_and(|x| x.eq_ignore_ascii_case(l));
                                if ui.selectable_label(is_sel, loader_label_vi(l)).clicked() {
                                    store.loader = Some(l.clone());
                                    trigger_search_reset = true;
                                }
                            }
                        })
                        .response
                        .on_disabled_hover_text(tr(
                            "Đang lọc theo loader của instance hiện tại — tắt 'Phù hợp instance hiện tại' để chọn loader khác",
                            "Filtering by current instance loader — turn off 'Match current instance' to pick another loader",
                        ));
                });
            }

            // C. Category ComboBox
            let cats = store.tags.categories_for(*content_kind);
            let cat_sel_text = store
                .category
                .as_deref()
                .map(|c| tr_fmt("Danh mục: {cat}", "Category: {cat}", &[("cat", &category_label_vi(c))]))
                .unwrap_or_else(|| tr("Danh mục: Tất cả", "Category: All").into());
            let cat_combo_w = adaptive_combo_width(ui, &cat_sel_text, 165.0, bar_w);
            egui::ComboBox::from_id_salt("store_cat_filter")
                .selected_text(cat_sel_text)
                .width(cat_combo_w)
                .height(300.0)
                .show_ui(ui, |ui| {
                    if ui
                        .selectable_label(store.category.is_none(), tr("Tất cả danh mục", "All categories"))
                        .clicked()
                    {
                        store.category = None;
                        trigger_search_reset = true;
                    }
                    for cat in &cats {
                        let is_sel = store.category.as_deref() == Some(cat.as_str());
                        if ui.selectable_label(is_sel, category_label_vi(cat)).clicked() {
                            store.category = Some(cat.clone());
                            trigger_search_reset = true;
                        }
                    }
                });

            // D. Sort ComboBox
            let sort_sel_text = tr_fmt("Sắp xếp: {sort}", "Sort: {sort}", &[("sort", store.sort.label())]);
            let sort_combo_w = adaptive_combo_width(ui, &sort_sel_text, 165.0, bar_w);
            egui::ComboBox::from_id_salt("store_sort_filter")
                .selected_text(sort_sel_text)
                .width(sort_combo_w)
                .show_ui(ui, |ui| {
                    for s in CatalogSort::all() {
                        if ui
                            .selectable_label(store.sort == *s, s.label())
                            .clicked()
                        {
                            store.sort = *s;
                            trigger_search_reset = true;
                        }
                    }
                });

            // E. Explicit Opt-In Toggle: "Phù hợp instance hiện tại" (NEVER silently re-enabled)
            let fit_on = store.fit_instance;
            let fit_label = if fit_on {
                if matches!(*content_kind, ContentKind::ResourcePack | ContentKind::Shader) {
                    tr_fmt(
                        "✓ Phù hợp instance hiện tại (MC {mc})",
                        "✓ Match current instance (MC {mc})",
                        &[("mc", &inst.mc_version)],
                    )
                } else {
                    tr_fmt(
                        "✓ Phù hợp instance hiện tại ({mc} · {loader})",
                        "✓ Match current instance ({mc} · {loader})",
                        &[("mc", &inst.mc_version), ("loader", inst.loader.label())],
                    )
                }
            } else {
                tr("Phù hợp instance hiện tại", "Match current instance").to_string()
            };
            let fit_wrap = button_wrap_mode_for_width(ui, &fit_label, bar_w);
            let fit_btn = egui::Button::new(
                RichText::new(fit_label)
                    .size(12.2)
                    .strong()
                    .color(if fit_on { p.on_accent } else { p.green_dark }),
            )
            .fill(if fit_on { p.green } else { p.green_soft })
            .stroke(Stroke::new(1.0_f32, if fit_on { p.green } else { p.border }))
            .rounding(Rounding::same(16.0))
            .wrap_mode(fit_wrap)
            .min_size(Vec2::new(0.0, 28.0));
            if ui
                .add(fit_btn)
                .on_hover_text(tr(
                    "Mặc định TẮT để duyệt toàn kho Modrinth công khai. Bật nếu bạn chỉ muốn xem dự án gắn tag khớp với instance đang chọn.",
                    "OFF by default to browse the full public store. Enable if you only want projects tagged for your selected instance.",
                ))
                .clicked()
            {
                store.fit_instance = !store.fit_instance;
                trigger_search_reset = true;
            }
        });

        if store.fit_instance
            && *content_kind == ContentKind::Mod
            && inst.loader == ModLoader::Vanilla
        {
            ui.add_space(6.0);
            notice(
                ui,
                tr(
                    "Instance đang chọn chạy Minecraft Vanilla (không hỗ trợ mod .jar). Kết quả mod trên Modrinth vẫn được hiển thị, hoặc bạn có thể tắt 'Phù hợp instance hiện tại' / chọn instance có Fabric, NeoForge hoặc Forge khi cài.",
                    "Selected instance runs Minecraft Vanilla (no .jar mod support). Mod results are still shown, or you can turn off 'Match current instance' / pick a Fabric, NeoForge, or Forge instance when installing.",
                ),
            );
        }
    });

    store.last_content_kind = *content_kind;
    if let Some(new_kind) = kind_changed_to {
        *content_kind = new_kind;
        store.last_content_kind = new_kind;
        kind_changed_out = Some(new_kind);
        store.category = None;
        if matches!(new_kind, ContentKind::ResourcePack | ContentKind::Shader) {
            store.loader = None;
        }
        store.pending_query_debounce_at = None;
        store.last_debounced_query = store.query_text.trim().to_string();
        store.start_search(*content_kind, Some(inst), &ctx, true, false);
    } else if trigger_search_reset {
        store.pending_query_debounce_at = None;
        store.last_debounced_query = store.query_text.trim().to_string();
        store.start_search(*content_kind, Some(inst), &ctx, true, false);
    }

    ui.add_space(8.0);

    // 2. Loading / Error / Empty / Card Grid
    let source_name = store.source.label();
    if store.loading && store.page.is_none() {
        card(ui, |ui| {
            ui.horizontal_wrapped(|ui| {
                ui.spinner();
                ui.label(
                    RichText::new(tr_fmt(
                        "Đang tải danh sách từ Kho {source} công khai...",
                        "Loading list from public {source} catalog...",
                        &[("source", source_name)],
                    ))
                    .size(13.5)
                    .strong()
                    .color(p.text),
                );
                if ui.add(btn_soft(tr("✕ Huỷ tìm", "✕ Cancel"))).clicked() {
                    store.cancel_search();
                }
            });
        });
        return;
    }

    if let Some(err) = store.error.clone() {
        egui::Frame::none()
            .fill(p.error_soft)
            .stroke(Stroke::new(1.2_f32, p.error_border))
            .rounding(Rounding::same(12.0))
            .inner_margin(egui::Margin::same(16.0))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                ui.add(
                    egui::Label::new(
                        RichText::new(tr_fmt(
                            "⚠ Không tải được dữ liệu từ {source}",
                            "⚠ Failed to load data from {source}",
                            &[("source", source_name)],
                        ))
                        .size(14.0)
                        .strong()
                        .color(p.error_text),
                    )
                    .wrap(),
                );
                ui.add_space(4.0);
                ui.add(egui::Label::new(RichText::new(&err).size(12.2).color(p.text)).wrap());
                ui.add_space(8.0);
                ui.horizontal_wrapped(|ui| {
                    if ui.add(btn_primary(tr("🔄 Thử lại", "🔄 Retry"))).clicked() {
                        store.start_search(*content_kind, Some(inst), &ctx, false, false);
                    }
                    if store.loading && ui.add(btn_soft(tr("✕ Huỷ", "✕ Cancel"))).clicked() {
                        store.cancel_search();
                    }
                });
            });
        if store.page.is_none() {
            return;
        }
        ui.add_space(10.0);
    }

    let Some(page_snapshot) = store.page.clone() else {
        card(ui, |ui| {
            title(
                ui,
                &tr_fmt("Kho {source} công khai", "Public {source} catalog", &[("source", source_name)]),
            );
            hint(
                ui,
                tr(
                    "Nhập từ khoá hoặc chọn bộ lọc rồi nhấn Tìm để duyệt hàng chục nghìn Mod, Gói tài nguyên, Shader & Modpack.",
                    "Enter keywords or pick filters, then click Search to browse tens of thousands of Mods, Resource Packs, Shaders & Modpacks.",
                ),
            );
            ui.add_space(6.0);
            if ui
                .add(btn_primary(&tr_fmt("🔍 Tải danh sách {source}", "🔍 Load {source} catalog", &[("source", source_name)])))
                .clicked()
            {
                store.start_search(*content_kind, Some(inst), &ctx, true, false);
            }
        });
        return;
    };

    if page_snapshot.hits.is_empty() {
        card(ui, |ui| {
            title(ui, tr("Không tìm thấy dự án phù hợp", "No matching projects found"));
            hint(
                ui,
                &tr_fmt(
                    "Thử đổi từ khoá, chuyển danh mục hoặc tắt bộ lọc phiên bản/loader để mở rộng tìm kiếm trên toàn kho {source}.",
                    "Try different keywords, another category, or clear version/loader filters to search all of {source}.",
                    &[("source", source_name)],
                ),
            );
            ui.add_space(8.0);
            if ui.add(btn_soft(tr("↺ Xoá bộ lọc & Tìm lại", "↺ Clear filters & Search again"))).clicked() {
                store.query_text.clear();
                store.mc_version = None;
                store.loader = None;
                store.category = None;
                store.fit_instance = false;
                store.start_search(*content_kind, Some(inst), &ctx, true, false);
            }
        });
        return;
    }

    // Pagination & loading indicator bar
    let total_pages = page_snapshot.total_pages();
    let cur_page = page_snapshot.current_page();
    let mut page_action: Option<PageAction> = None;

    render_pagination_bar(
        ui,
        &page_snapshot,
        cur_page,
        total_pages,
        store.loading,
        true,
        &mut page_action,
    );
    if store.loading {
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            ui.spinner();
            hint(ui, tr("Đang cập nhật kết quả...", "Updating results..."));
            if ui.add(btn_soft(tr("✕ Huỷ", "✕ Cancel"))).clicked() {
                store.cancel_search();
            }
        });
    }
    ui.add_space(8.0);

    // Responsive 2-column / 1-column card grid
    let cols = ModrinthStoreState::catalog_grid_columns_for(raw_avail_w, scroll_reserve);
    let mut open_detail_hit: Option<(CatalogProjectHit, DetailModalTab, bool)> = None;

    if cols == 2 {
        let gap = STORE_GRID_GAP;
        let col_w = ((usable_w - gap) * 0.5).floor().max(1.0);
        for row_hits in page_snapshot.hits.chunks(2) {
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = gap;
                for hit in row_hits {
                    ui.allocate_ui_with_layout(
                        Vec2::new(col_w, 0.0),
                        Layout::top_down(Align::LEFT),
                        |ui| {
                            ui.set_width(col_w);
                            ui.set_max_width(col_w);
                            render_project_card(
                                ui,
                                store,
                                &ctx,
                                hit,
                                inst,
                                col_w,
                                &mut open_detail_hit,
                            );
                        },
                    );
                }
            });
            ui.add_space(10.0);
        }
    } else {
        let col_w = usable_w.max(1.0);
        for hit in &page_snapshot.hits {
            render_project_card(
                ui,
                store,
                &ctx,
                hit,
                inst,
                col_w,
                &mut open_detail_hit,
            );
            ui.add_space(10.0);
        }
    }

    // Bottom pagination bar
    render_pagination_bar(
        ui,
        &page_snapshot,
        cur_page,
        total_pages,
        store.loading,
        false,
        &mut page_action,
    );

    if let Some(act) = page_action {
        match act {
            PageAction::Prev => {
                let lim = if store.limit == 0 { 20 } else { store.limit };
                store.offset = page_snapshot.offset.saturating_sub(lim);
                store.start_search(*content_kind, Some(inst), &ctx, false, false);
            }
            PageAction::Next => {
                store.offset = page_snapshot
                    .offset
                    .saturating_add(page_snapshot.hits.len() as u32);
                store.start_search(*content_kind, Some(inst), &ctx, false, false);
            }
            PageAction::LoadMore => {
                store.start_search(*content_kind, Some(inst), &ctx, false, true);
            }
        }
    }

    if let Some((hit, tab, auto_install)) = open_detail_hit {
        store.open_project_detail(&hit, tab, auto_install, &ctx);
    }
        },
    );
    kind_changed_out
}

enum PageAction {
    Prev,
    Next,
    LoadMore,
}

fn render_pagination_bar(
    ui: &mut egui::Ui,
    page: &CatalogSearchPage,
    cur_page: u32,
    total_pages: u32,
    loading: bool,
    is_top: bool,
    action_out: &mut Option<PageAction>,
) {
    let p = pal();
    egui::Frame::none()
        .fill(p.surface)
        .stroke(Stroke::new(1.0_f32, p.border))
        .rounding(Rounding::same(10.0))
        .inner_margin(egui::Margin::symmetric(12.0, 8.0))
        .show(ui, |ui| {
            let bar_w = ui.available_width().max(1.0);
            ui.set_width(bar_w);
            ui.set_max_width(bar_w);
            ui.horizontal_wrapped(|ui| {
                let shown_note = if page.hits.len() > 20 {
                    tr_fmt(
                        " · Đang hiện {count} mục",
                        " · Showing {count} items",
                        &[("count", &page.hits.len().to_string())],
                    )
                } else {
                    String::new()
                };
                ui.add(
                    egui::Label::new(
                        RichText::new(tr_fmt(
                            "Trang {cur}/{total} · Tổng {hits} kết quả{shown}",
                            "Page {cur}/{total} · {hits} total results{shown}",
                            &[
                                ("cur", &cur_page.to_string()),
                                ("total", &total_pages.to_string()),
                                ("hits", &format_int_dots(page.total_hits as u64)),
                                ("shown", &shown_note),
                            ],
                        ))
                        .size(12.5)
                        .strong()
                        .color(p.text),
                    )
                    .wrap(),
                );
                let prev_lbl = tr("← Trang trước", "← Previous");
                if ui
                    .add_enabled(
                        !loading && page.has_prev_page(),
                        btn_soft(prev_lbl)
                            .wrap_mode(button_wrap_mode_for_width(ui, prev_lbl, bar_w)),
                    )
                    .clicked()
                {
                    *action_out = Some(PageAction::Prev);
                }
                let next_lbl = tr("Trang sau →", "Next →");
                if ui
                    .add_enabled(
                        !loading && page.has_next_page(),
                        btn_soft(next_lbl)
                            .wrap_mode(button_wrap_mode_for_width(ui, next_lbl, bar_w)),
                    )
                    .clicked()
                {
                    *action_out = Some(PageAction::Next);
                }
                let more_lbl = tr("+ Tải thêm 20", "+ Load 20 more");
                if !is_top && page.has_next_page() && page.hits.len() < MAX_LOADED_HITS_IN_RAM {
                    if ui
                        .add_enabled(
                            !loading,
                            btn_primary(more_lbl)
                                .wrap_mode(button_wrap_mode_for_width(ui, more_lbl, bar_w)),
                        )
                        .clicked()
                    {
                        *action_out = Some(PageAction::LoadMore);
                    }
                }
            });
        });
}

fn render_project_card(
    ui: &mut egui::Ui,
    store: &mut ModrinthStoreState,
    ctx: &egui::Context,
    hit: &CatalogProjectHit,
    inst: &InstanceConfig,
    card_width: f32,
    open_out: &mut Option<(CatalogProjectHit, DetailModalTab, bool)>,
) {
    let p = pal();
    let title_str = if hit.title.trim().is_empty() {
        hit.slug.as_str()
    } else {
        hit.title.as_str()
    };

    egui::Frame::none()
        .fill(p.surface)
        .stroke(Stroke::new(1.1_f32, p.border))
        .rounding(Rounding::same(12.0))
        .inner_margin(egui::Margin::same(12.0))
        .shadow(egui::epaint::Shadow {
            offset: Vec2::new(0.0, 2.0),
            blur: 6.0,
            spread: 0.0,
            color: Color32::from_black_alpha(p.shadow_alpha),
        })
        .show(ui, |ui| {
            let actual_card_w = card_width.min(ui.available_width()).max(1.0);
            let inner_w = (actual_card_w - 24.0).max(1.0);
            ui.set_width(inner_w);
            ui.set_max_width(inner_w);

            // Top section: Left icon + Right body text
            let icon_size = if inner_w < 230.0 { 44.0 } else { 56.0 };
            let icon_gap = 10.0_f32;
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = icon_gap;
                draw_project_icon(ui, store, ctx, hit.clean_icon_url(), title_str, icon_size);
                let body_w = (inner_w - icon_size - icon_gap).max(1.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(body_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(body_w);
                        ui.set_max_width(body_w);

                        // Title + Author
                        ui.add(
                            egui::Label::new(
                                RichText::new(title_str).size(14.8).strong().color(p.text),
                            )
                            .truncate(),
                        )
                        .on_hover_text(title_str);

                        let author_line = if hit.author.trim().is_empty() {
                            format!("{} · ⬇ {}", hit.content_kind().label(), format_compact_count(hit.downloads))
                        } else {
                            tr_fmt(
                                "bởi {author} · ⬇ {dl}",
                                "by {author} · ⬇ {dl}",
                                &[
                                    ("author", hit.author.trim()),
                                    ("dl", &format_compact_count(hit.downloads)),
                                ],
                            )
                        };
                        ui.add(
                            egui::Label::new(RichText::new(author_line).size(11.8).color(p.muted))
                                .truncate(),
                        );

                        ui.add_space(3.0);
                        // Description (clamped neatly with tooltip for full description)
                        let desc_short = truncate_with_ellipsis(&hit.description, 95);
                        ui.add(
                            egui::Label::new(RichText::new(&desc_short).size(12.2).color(p.text))
                                .wrap(),
                        )
                        .on_hover_text(&hit.description);

                        ui.add_space(5.0);
                        // Chips: loaders, categories, semantic latest non-joke MC version
                        let mut chips: Vec<AtomicChip> = Vec::new();
                        for ldr in hit.loader_tags().into_iter().take(3) {
                            chips.push(AtomicChip {
                                text: loader_label_vi(&ldr),
                                fill: p.green_soft,
                                fg: p.green_dark,
                                stroke: None,
                            });
                        }
                        for cat in hit.display_category_tags().into_iter().take(2) {
                            chips.push(AtomicChip {
                                text: category_label_vi(&cat),
                                fill: p.tile_bg,
                                fg: p.muted,
                                stroke: Some(p.border),
                            });
                        }
                        if let Some(last_mc) = hit.preferred_latest_mc_version() {
                            chips.push(AtomicChip {
                                text: format!("MC {}", last_mc),
                                fill: p.green_mist,
                                fg: p.green_dark,
                                stroke: Some(p.border),
                            });
                        }
                        render_chip_flow(ui, &chips);

                        ui.add_space(4.0);
                        let loader_slug = inst.loader.modrinth_slug();
                        let compat_ok = hit.supports_instance_overview(&inst.mc_version, loader_slug);
                        let compat_hint = hit.compatibility_hint_vi(&inst.mc_version, loader_slug);
                        ui.add(
                            egui::Label::new(
                                RichText::new(compat_hint)
                                    .size(11.5)
                                    .color(if compat_ok { p.green_dark } else { p.amber_text }),
                            )
                            .wrap(),
                        );
                    },
                );
            });

            // Dedicated bottom row for action buttons (wraps cleanly onto 2 rows when narrow)
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(4.0);
            let detail_lbl = tr("Chi tiết & Chọn bản", "Details & Versions");
            let quick_lbl = tr("Cài / Tải nhanh", "Quick Install / Download");
            let b1_w = measure_button_width(ui, detail_lbl);
            let b2_w = measure_button_width(ui, quick_lbl);
            let btn_gap = ui.spacing().item_spacing.x;
            let detail_wrap = button_wrap_mode_for_width(ui, detail_lbl, inner_w);
            let quick_wrap = button_wrap_mode_for_width(ui, quick_lbl, inner_w);
            if b1_w + btn_gap + b2_w <= inner_w {
                ui.horizontal(|ui| {
                    if ui.add(btn_soft(detail_lbl).wrap_mode(detail_wrap)).clicked() {
                        *open_out = Some((hit.clone(), DetailModalTab::Overview, false));
                    }
                    if ui.add(btn_primary(quick_lbl).wrap_mode(quick_wrap)).clicked() {
                        *open_out = Some((hit.clone(), DetailModalTab::Versions, true));
                    }
                });
            } else {
                ui.vertical(|ui| {
                    ui.spacing_mut().item_spacing.y = 6.0;
                    if ui.add(btn_soft(detail_lbl).wrap_mode(detail_wrap)).clicked() {
                        *open_out = Some((hit.clone(), DetailModalTab::Overview, false));
                    }
                    if ui.add(btn_primary(quick_lbl).wrap_mode(quick_wrap)).clicked() {
                        *open_out = Some((hit.clone(), DetailModalTab::Versions, true));
                    }
                });
            }
        });
}

// ---------- Project Detail Modal Body ----------

pub fn render_project_detail_modal(
    app: &mut crate::App,
    ctx: &egui::Context,
    modal_body_max_h: f32,
) -> bool {
    let selected_id = app.selected().map(|i| i.id);
    render_project_detail_modal_with_config(
        &mut app.store,
        &app.config,
        selected_id.as_deref(),
        ctx,
        modal_body_max_h,
    )
}

pub(crate) fn render_project_detail_modal_with_config(
    store: &mut ModrinthStoreState,
    config: &LauncherConfig,
    selected_instance_id: Option<&str>,
    ctx: &egui::Context,
    modal_body_max_h: f32,
) -> bool {
    let Some(mut modal) = store.project_detail_modal.take() else {
        return false;
    };
    let p = pal();
    let mut keep_open = true;
    let mut switch_to_versions = false;
    let mut retry_detail = false;
    let mut retry_versions = false;
    let mut trigger_save_file: Option<(CatalogVersionFile, PathBuf)> = None;
    let mut trigger_open_install: Option<(ContentKind, String, String, CatalogVersion, CatalogVersionFile)> = None;
    let mut open_url: Option<String> = None;

    let screen = ctx.screen_rect();
    let max_w = 780.0_f32.min((screen.width() - 48.0).max(340.0));

    egui::Window::new(RichText::new(&modal.title).color(p.text))
        .id(egui::Id::new("vn_modal_project_detail"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .movable(false)
        .fade_in(false)
        .order(egui::Order::Middle)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .constrain_to(screen.shrink(16.0))
        .max_width(max_w)
        .default_width(max_w.min(720.0))
        .frame(
            egui::Frame::window(&ctx.style())
                .fill(p.surface)
                .stroke(Stroke::new(1.3_f32, p.green))
                .rounding(Rounding::same(14.0))
                .inner_margin(egui::Margin::same(18.0)),
        )
        .show(ctx, |ui| {
            let modal_inner_w = ui.available_width().min((max_w - 36.0).max(240.0)).max(240.0);
            // Header Row 1: Icon + Title + Author + Kind badge (strictly separated from action buttons!)
            ui.horizontal_top(|ui| {
                ui.spacing_mut().item_spacing.x = 10.0;
                let icon_u = modal.icon_url.clone();
                let title_s = modal.title.clone();
                draw_project_icon(ui, store, ctx, icon_u.as_deref(), &title_s, 48.0);
                let header_body_w = (modal_inner_w - 48.0 - 10.0).max(140.0);
                ui.allocate_ui_with_layout(
                    Vec2::new(header_body_w, 0.0),
                    Layout::top_down(Align::LEFT),
                    |ui| {
                        ui.set_width(header_body_w);
                        ui.set_max_width(header_body_w);
                        ui.add(
                            egui::Label::new(
                                RichText::new(&modal.title).size(16.5).strong().color(p.text),
                            )
                            .wrap(),
                        );
                        let author_txt = modal
                            .detail
                            .as_ref()
                            .map(|d| d.author.as_str())
                            .filter(|s| !s.is_empty())
                            .unwrap_or(&modal.author_hint);
                        ui.horizontal_wrapped(|ui| {
                            small_chip(ui, modal.kind.label(), p.green_soft, p.green_dark, None);
                            if !author_txt.is_empty() {
                                ui.label(
                                    RichText::new(tr_fmt("bởi {author}", "by {author}", &[("author", author_txt)]))
                                        .size(12.2)
                                        .color(p.muted),
                                );
                            }
                            if let Some(ref det) = modal.detail {
                                ui.label(
                                    RichText::new(tr_fmt(
                                        "⬇ {dl} lượt tải · ★ {fol} theo dõi",
                                        "⬇ {dl} downloads · ★ {fol} followers",
                                        &[
                                            ("dl", &format_compact_count(det.downloads)),
                                            ("fol", &format_compact_count(det.followers)),
                                        ],
                                    ))
                                    .size(12.0)
                                    .color(p.green_dark),
                                );
                            }
                        });
                    },
                );
            });

            ui.add_space(6.0);

            // Header Row 2: External Links + Close button (separate row -> zero overlap!)
            ui.horizontal_wrapped(|ui| {
                let is_cf = store.source == CatalogSource::CurseForge;
                let source_url = modal
                    .detail
                    .as_ref()
                    .map(|d| d.modrinth_url.clone())
                    .filter(|u| !u.trim().is_empty())
                    .unwrap_or_else(|| {
                        if is_cf {
                            format!(
                                "https://www.curseforge.com/minecraft/search?search={}",
                                modal.slug
                            )
                        } else {
                            format!(
                                "https://modrinth.com/{}/{}",
                                modal.kind.project_type(),
                                modal.slug
                            )
                        }
                    });
                let source_btn_label = if is_cf { "🌐 CurseForge" } else { "🌐 Modrinth" };
                if ui
                    .add(
                        btn_soft(source_btn_label)
                            .wrap_mode(button_wrap_mode_for_width(ui, source_btn_label, modal_inner_w)),
                    )
                    .clicked()
                {
                    open_url = Some(source_url);
                }
                if let Some(ref det) = modal.detail {
                    if let Some(ref src) = det.source_url {
                        let src_lbl = tr("Nguồn", "Source");
                        if ui
                            .add(btn_soft(src_lbl).wrap_mode(button_wrap_mode_for_width(ui, src_lbl, modal_inner_w)))
                            .clicked()
                        {
                            open_url = Some(src.clone());
                        }
                    }
                    if let Some(ref iss) = det.issues_url {
                        if ui
                            .add(btn_soft("Issues").wrap_mode(button_wrap_mode_for_width(ui, "Issues", modal_inner_w)))
                            .clicked()
                        {
                            open_url = Some(iss.clone());
                        }
                    }
                    if let Some(ref wiki) = det.wiki_url {
                        if ui
                            .add(btn_soft("Wiki").wrap_mode(button_wrap_mode_for_width(ui, "Wiki", modal_inner_w)))
                            .clicked()
                        {
                            open_url = Some(wiki.clone());
                        }
                    }
                    if let Some(ref disc) = det.discord_url {
                        if ui
                            .add(btn_soft("Discord").wrap_mode(button_wrap_mode_for_width(ui, "Discord", modal_inner_w)))
                            .clicked()
                        {
                            open_url = Some(disc.clone());
                        }
                    }
                }
                let close_lbl = tr("✕ Đóng", "✕ Close");
                if ui
                    .add(btn_soft(close_lbl).wrap_mode(button_wrap_mode_for_width(ui, close_lbl, modal_inner_w)))
                    .clicked()
                {
                    keep_open = false;
                }
            });

            ui.add_space(8.0);
            // Two Modal Tabs: Overview / Versions
            ui.horizontal_wrapped(|ui| {
                for (tab, lbl) in [
                    (DetailModalTab::Overview, tr("📖 Giới thiệu", "📖 Overview")),
                    (DetailModalTab::Versions, tr("📦 Phiên bản & Tải về", "📦 Versions & Download")),
                ] {
                    let sel = modal.active_tab == tab;
                    let b = egui::Button::new(
                        RichText::new(lbl)
                            .strong()
                            .color(if sel { p.on_accent } else { p.green_dark }),
                    )
                    .fill(if sel { p.green } else { p.green_soft })
                    .stroke(Stroke::NONE)
                    .rounding(Rounding::same(8.0))
                    .wrap_mode(button_wrap_mode_for_width(ui, lbl, modal_inner_w))
                    .min_size(Vec2::new(140.0_f32.min(modal_inner_w), 30.0));
                    if ui.add(b).clicked() && !sel {
                        modal.active_tab = tab;
                        if tab == DetailModalTab::Versions && !modal.versions_loaded && !modal.versions_loading {
                            switch_to_versions = true;
                        }
                    }
                }
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);

            match modal.active_tab {
                DetailModalTab::Overview => {
                    let overview_max_h = (screen.height() - 255.0).clamp(130.0, modal_body_max_h);
                    egui::ScrollArea::vertical()
                        .id_salt("vn_detail_overview_scroll")
                        .max_height(overview_max_h)
                        .auto_shrink([false, false])
                        .show(ui, |ui| {
                            if modal.detail_loading {
                                ui.horizontal_wrapped(|ui| {
                                    ui.spinner();
                                    hint(
                                        ui,
                                        &tr_fmt(
                                            "Đang tải chi tiết dự án từ {source}...",
                                            "Loading project details from {source}...",
                                            &[("source", store.source.label())],
                                        ),
                                    );
                                });
                                ui.add_space(6.0);
                            }
                            if let Some(ref err) = modal.detail_error {
                                egui::Frame::none()
                                    .fill(p.error_soft)
                                    .stroke(Stroke::new(1.0_f32, p.error_border))
                                    .rounding(Rounding::same(8.0))
                                    .inner_margin(egui::Margin::same(10.0))
                                    .show(ui, |ui| {
                                        ui.add(egui::Label::new(RichText::new(err).size(12.0).color(p.error_text)).wrap());
                                        if ui.add(btn_soft(tr("🔄 Thử lại", "🔄 Retry"))).clicked() {
                                            retry_detail = true;
                                        }
                                    });
                                ui.add_space(6.0);
                            }

                            let summary = modal
                                .detail
                                .as_ref()
                                .map(|d| d.description.as_str())
                                .unwrap_or(&modal.summary_hint);
                            if !summary.trim().is_empty() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(summary).size(13.2).strong().color(p.text),
                                    )
                                    .wrap(),
                                );
                                ui.add_space(6.0);
                            }

                            if let Some(ref det) = modal.detail {
                                egui::Frame::none()
                                    .fill(p.green_mist)
                                    .stroke(Stroke::new(1.0_f32, p.border))
                                    .rounding(Rounding::same(8.0))
                                    .inner_margin(egui::Margin::same(10.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        if !det.authors.is_empty() {
                                            let team: Vec<String> = det
                                                .authors
                                                .iter()
                                                .take(6)
                                                .map(|a| {
                                                    let n = a
                                                        .display_name
                                                        .as_deref()
                                                        .unwrap_or(&a.username);
                                                    if a.role.trim().is_empty() {
                                                        n.to_string()
                                                    } else {
                                                        format!("{} ({})", n, a.role)
                                                    }
                                                })
                                                .collect();
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(tr_fmt(
                                                        "Tác giả: {authors}",
                                                        "Authors: {authors}",
                                                        &[("authors", &team.join(", "))],
                                                    ))
                                                        .size(12.0)
                                                        .color(p.text),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        if let Some(lic) = det.license_label() {
                                            ui.label(
                                                RichText::new(tr_fmt("Giấy phép: {lic}", "License: {lic}", &[("lic", &lic)]))
                                                    .size(12.0)
                                                    .color(p.text),
                                            );
                                        }
                                        ui.label(
                                            RichText::new(tr_fmt(
                                                "Môi trường: Client {client} · Server {server} · Cập nhật: {updated}",
                                                "Environment: Client {client} · Server {server} · Updated: {updated}",
                                                &[
                                                    ("client", side_env_label_vi(&det.client_side)),
                                                    ("server", side_env_label_vi(&det.server_side)),
                                                    ("updated", format_iso_date(&det.updated)),
                                                ],
                                            ))
                                            .size(12.0)
                                            .color(p.muted),
                                        );
                                        if !det.loaders.is_empty() {
                                            let l_txt: Vec<String> =
                                                det.loaders.iter().map(|l| loader_label_vi(l)).collect();
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(format!("Loaders: {}", l_txt.join(", ")))
                                                        .size(12.0)
                                                        .color(p.green_dark),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        if !det.game_versions.is_empty() {
                                            let sorted_mcs =
                                                modrinth::sort_mc_versions_newest_first(&det.game_versions);
                                            let (vers_preview, total_clean): (Vec<&str>, usize) =
                                                if sorted_mcs.is_empty() {
                                                    let v: Vec<&str> = det
                                                        .game_versions
                                                        .iter()
                                                        .rev()
                                                        .take(12)
                                                        .map(String::as_str)
                                                        .collect();
                                                    (v, det.game_versions.len())
                                                } else {
                                                    let total = sorted_mcs.len();
                                                    (sorted_mcs.into_iter().take(12).collect(), total)
                                                };
                                            let old_note = if total_clean > 12 {
                                                tr_fmt(
                                                    " (+{count} bản cũ)",
                                                    " (+{count} older)",
                                                    &[("count", &(total_clean - 12).to_string())],
                                                )
                                            } else {
                                                String::new()
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(tr_fmt(
                                                        "Minecraft hỗ trợ (mới nhất): {vers}{old}",
                                                        "Supported Minecraft (latest): {vers}{old}",
                                                        &[("vers", &vers_preview.join(", ")), ("old", &old_note)],
                                                    ))
                                                    .size(11.8)
                                                    .color(p.muted),
                                                )
                                                .wrap(),
                                            );
                                        }
                                    });

                                ui.add_space(8.0);
                                let readable_body = format_modrinth_body_readable(&det.body);
                                if !readable_body.is_empty() {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(readable_body).size(12.5).color(p.text),
                                        )
                                        .wrap(),
                                    );
                                }

                                if !det.gallery.is_empty() {
                                    ui.add_space(8.0);
                                    ui.label(
                                        RichText::new(tr_fmt(
                                            "Thư viện ảnh ({count} ảnh):",
                                            "Gallery ({count} images):",
                                            &[("count", &det.gallery.len().to_string())],
                                        ))
                                            .strong()
                                            .size(12.5)
                                            .color(p.text),
                                    );
                                    for (idx, img) in det.gallery.iter().enumerate() {
                                        let label = img
                                            .title
                                            .as_deref()
                                            .filter(|t| !t.trim().is_empty())
                                            .unwrap_or(tr("Xem ảnh trên trình duyệt", "Open image in browser"));
                                        ui.horizontal_wrapped(|ui| {
                                            if ui
                                                .add(btn_soft(&tr_fmt(
                                                    "🖼 Ảnh #{idx}: {label}",
                                                    "🖼 Image #{idx}: {label}",
                                                    &[("idx", &(idx + 1).to_string()), ("label", label)],
                                                )))
                                                .clicked()
                                            {
                                                open_url = Some(img.url.clone());
                                            }
                                            if let Some(ref desc) = img.description {
                                                if !desc.trim().is_empty() {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(desc).size(11.5).color(p.muted),
                                                        )
                                                        .wrap(),
                                                    );
                                                }
                                            }
                                        });
                                    }
                                }
                            }
                        });
                }
                DetailModalTab::Versions => {
                    if let Some(ref qnote) = modal.quick_install_note {
                        notice(ui, &qnote.resolve());
                        ui.add_space(6.0);
                    }
                    if modal.versions_loading {
                        ui.horizontal_wrapped(|ui| {
                            ui.spinner();
                            hint(
                                ui,
                                &tr_fmt(
                                    "Đang tải danh sách phiên bản & file từ {source}...",
                                    "Loading versions & files from {source}...",
                                    &[("source", store.source.label())],
                                ),
                            );
                            if ui.add(btn_soft(tr("✕ Huỷ", "✕ Cancel"))).clicked() {
                                if let Some(ref c) = modal.versions_cancel {
                                    c.store(true, Ordering::SeqCst);
                                }
                                modal.versions_loading = false;
                            }
                        });
                    } else if let Some(ref err) = modal.versions_error {
                        egui::Frame::none()
                            .fill(p.error_soft)
                            .stroke(Stroke::new(1.0_f32, p.error_border))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(egui::Margin::same(10.0))
                            .show(ui, |ui| {
                                ui.add(egui::Label::new(RichText::new(err).size(12.0).color(p.error_text)).wrap());
                                if ui.add(btn_soft(tr("🔄 Thử lại", "🔄 Retry"))).clicked() {
                                    retry_versions = true;
                                }
                            });
                    } else {
                        // Version filter controls
                        let mut uniq_mcs: Vec<String> = Vec::new();
                        let mut uniq_loaders: Vec<String> = Vec::new();
                        for v in &modal.versions {
                            for mc in &v.game_versions {
                                if !uniq_mcs.iter().any(|x| x == mc) {
                                    uniq_mcs.push(mc.clone());
                                }
                            }
                            for l in &v.loaders {
                                if !uniq_loaders.iter().any(|x| x.eq_ignore_ascii_case(l)) {
                                    uniq_loaders.push(l.clone());
                                }
                            }
                        }

                        ui.horizontal_wrapped(|ui| {
                            let mc_txt = modal
                                .filter_mc
                                .as_deref()
                                .map(|m| format!("MC: {}", m))
                                .unwrap_or_else(|| tr("MC: Tất cả", "MC: All").into());
                            let mc_w = adaptive_combo_width(ui, &mc_txt, 135.0, modal_inner_w);
                            egui::ComboBox::from_id_salt("detail_ver_mc")
                                .selected_text(mc_txt)
                                .width(mc_w)
                                .height(260.0)
                                .show_ui(ui, |ui| {
                                    if ui
                                        .selectable_label(modal.filter_mc.is_none(), tr("Tất cả MC", "All MC"))
                                        .clicked()
                                    {
                                        modal.filter_mc = None;
                                    }
                                    for mc in &uniq_mcs {
                                        let sel = modal.filter_mc.as_deref() == Some(mc.as_str());
                                        if ui.selectable_label(sel, mc).clicked() {
                                            modal.filter_mc = Some(mc.clone());
                                        }
                                    }
                                });

                            if !uniq_loaders.is_empty() && modal.kind != ContentKind::ResourcePack {
                                let ldr_txt = modal
                                    .filter_loader
                                    .as_deref()
                                    .map(|l| format!("Loader: {}", loader_label_vi(l)))
                                    .unwrap_or_else(|| tr("Loader: Tất cả", "Loader: All").into());
                                let ldr_w = adaptive_combo_width(ui, &ldr_txt, 135.0, modal_inner_w);
                                egui::ComboBox::from_id_salt("detail_ver_loader")
                                    .selected_text(ldr_txt)
                                    .width(ldr_w)
                                    .show_ui(ui, |ui| {
                                        if ui
                                            .selectable_label(modal.filter_loader.is_none(), tr("Tất cả Loader", "All Loaders"))
                                            .clicked()
                                        {
                                            modal.filter_loader = None;
                                        }
                                        for l in &uniq_loaders {
                                            let sel = modal
                                                .filter_loader
                                                .as_deref()
                                                .is_some_and(|x| x.eq_ignore_ascii_case(l));
                                            if ui
                                                .selectable_label(sel, loader_label_vi(l))
                                                .clicked()
                                            {
                                                modal.filter_loader = Some(l.clone());
                                            }
                                        }
                                    });
                            }

                            ui.checkbox(&mut modal.show_release, "Release");
                            ui.checkbox(&mut modal.show_beta, "Beta");
                            ui.checkbox(&mut modal.show_alpha, "Alpha");
                        });
                        ui.add_space(6.0);

                        let channels = modal.selected_channels();
                        let filtered: Vec<CatalogVersion> = modrinth::filter_catalog_versions(
                            &modal.versions,
                            modal.filter_mc.as_deref(),
                            modal.filter_loader.as_deref(),
                            Some(&channels),
                        )
                        .into_iter()
                        .cloned()
                        .collect();

                        // If current selection fell outside filter, preserve or select first filtered
                        if !filtered.is_empty()
                            && !modal
                                .selected_version_id
                                .as_deref()
                                .is_some_and(|id| filtered.iter().any(|v| v.id == id))
                        {
                            modal.select_version(&filtered[0]);
                        }

                        let height_budget = (screen.height() - 290.0).max(120.0);
                        let ver_scroll_h = (modal_body_max_h * 0.33).min(height_budget * 0.60).clamp(72.0, 200.0);
                        let file_scroll_h = (modal_body_max_h * 0.22).min(height_budget * 0.40).clamp(56.0, 110.0);

                        egui::ScrollArea::vertical()
                            .id_salt("vn_detail_versions_scroll")
                            .max_height(ver_scroll_h)
                            .auto_shrink([false, true])
                            .show(ui, |ui| {
                                if filtered.is_empty() {
                                    hint(ui, tr("Không có phiên bản nào khớp bộ lọc đang chọn.", "No versions match the selected filters."));
                                }
                                for ver in &filtered {
                                    let is_sel = modal.selected_version_id.as_deref() == Some(ver.id.as_str());
                                    let ch = ver.channel();
                                    let (ch_bg, ch_fg) = match ch {
                                        ReleaseChannel::Release => (p.green_soft, p.green_dark),
                                        ReleaseChannel::Beta => (p.amber_soft, p.amber_text),
                                        ReleaseChannel::Alpha => (p.red_soft, p.red),
                                    };
                                    let resp = egui::Frame::none()
                                        .fill(if is_sel { p.green_mist } else { p.tile_bg })
                                        .stroke(Stroke::new(
                                            if is_sel { 1.5_f32 } else { 1.0_f32 },
                                            if is_sel { p.green } else { p.border },
                                        ))
                                        .rounding(Rounding::same(8.0))
                                        .inner_margin(egui::Margin::symmetric(10.0, 7.0))
                                        .show(ui, |ui| {
                                            ui.set_width(ui.available_width());
                                            ui.horizontal_wrapped(|ui| {
                                                let pick_lbl = if is_sel { "●" } else { "○" };
                                                let ver_btn_lbl = format!("{} {}", pick_lbl, ver.version_number);
                                                let ver_wrap = button_wrap_mode_for_width(ui, &ver_btn_lbl, modal_inner_w - 24.0);
                                                if ui
                                                    .add(btn_soft(&ver_btn_lbl).wrap_mode(ver_wrap))
                                                    .clicked()
                                                {
                                                    modal.select_version(ver);
                                                }
                                                small_chip(ui, ch.label(), ch_bg, ch_fg, None);
                                                if !ver.name.is_empty() && ver.name != ver.version_number {
                                                    ui.add(
                                                        egui::Label::new(
                                                            RichText::new(&ver.name)
                                                                .size(12.2)
                                                                .strong()
                                                                .color(p.text),
                                                        )
                                                        .wrap(),
                                                    );
                                                }
                                            });
                                            let loaders_str = if ver.loaders.is_empty() {
                                                String::new()
                                            } else {
                                                format!(
                                                    "Loaders: {} · ",
                                                    ver.loaders
                                                        .iter()
                                                        .map(|l| loader_label_vi(l))
                                                        .collect::<Vec<_>>()
                                                        .join(", ")
                                                )
                                            };
                                            let mc_str = if ver.game_versions.is_empty() {
                                                String::new()
                                            } else {
                                                let shown: Vec<&str> =
                                                    ver.game_versions.iter().take(6).map(String::as_str).collect();
                                                let more = if ver.game_versions.len() > 6 {
                                                    format!(" +{}", ver.game_versions.len() - 6)
                                                } else {
                                                    String::new()
                                                };
                                                format!("MC: {}{} · ", shown.join(", "), more)
                                            };
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(tr_fmt(
                                                        "{loaders}{mc}Ngày: {date} · ⬇ {dl} · {files} file",
                                                        "{loaders}{mc}Date: {date} · ⬇ {dl} · {files} file(s)",
                                                        &[
                                                            ("loaders", &loaders_str),
                                                            ("mc", &mc_str),
                                                            ("date", format_iso_date(&ver.date_published)),
                                                            ("dl", &format_compact_count(ver.downloads)),
                                                            ("files", &ver.files.len().to_string()),
                                                        ],
                                                    ))
                                                    .size(11.5)
                                                    .color(p.muted),
                                                )
                                                .wrap(),
                                            );
                                        });
                                    if resp.response.interact(egui::Sense::click()).clicked() {
                                        modal.select_version(ver);
                                    }
                                    ui.add_space(4.0);
                                }
                            });

                        // Selected version files & explicit action bar
                        if let Some(sel_ver) = modal.selected_version().cloned() {
                            ui.add_space(6.0);
                            egui::Frame::none()
                                .fill(p.green_mist)
                                .stroke(Stroke::new(1.0_f32, p.border))
                                .rounding(Rounding::same(10.0))
                                .inner_margin(egui::Margin::same(10.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(tr_fmt(
                                            "Chọn file trong bản {ver} ({count} file):",
                                            "Select file in {ver} ({count} file(s)):",
                                            &[
                                                ("ver", &sel_ver.version_number),
                                                ("count", &sel_ver.files.len().to_string()),
                                            ],
                                        ))
                                        .size(12.8)
                                        .strong()
                                        .color(p.text),
                                    );
                                    ui.add_space(4.0);
                                    egui::ScrollArea::vertical()
                                        .id_salt("vn_detail_files_scroll")
                                        .max_height(file_scroll_h)
                                        .auto_shrink([false, true])
                                        .show(ui, |ui| {
                                            for (idx, f) in sel_ver.files.iter().enumerate() {
                                                let active_idx = modal
                                                    .selected_file_index
                                                    .filter(|&i| i < sel_ver.files.len())
                                                    .or_else(|| sel_ver.files.iter().position(|x| x.primary))
                                                    .unwrap_or(0);
                                                let is_file_sel = active_idx == idx;
                                                ui.horizontal_wrapped(|ui| {
                                                    if ui
                                                        .selectable_label(
                                                            is_file_sel,
                                                            format!("{} ({})", f.filename, format_file_size(f.size)),
                                                        )
                                                        .clicked()
                                                    {
                                                        modal.selected_file_index = Some(idx);
                                                        modal.download_result = None;
                                                    }
                                                    if f.primary {
                                                        small_chip(
                                                            ui,
                                                            tr("Chính", "Primary"),
                                                            p.green_soft,
                                                            p.green_dark,
                                                            None,
                                                        );
                                                    }
                                                    if let Some(ref ft) = f.file_type {
                                                        small_chip(ui, ft, p.tile_bg, p.muted, Some(p.border));
                                                    }
                                                });
                                            }
                                        });

                                    if let Some(chosen_file) = sel_ver
                                        .file_or_primary(modal.selected_file_index)
                                        .cloned()
                                    {
                                        ui.add_space(8.0);
                                        ui.horizontal_wrapped(|ui| {
                                            let dl_lbl = tr("💾 Chỉ tải file về máy...", "💾 Download file only...");
                                            let inst_lbl = tr("📥 Cài vào instance...", "📥 Install to instance...");
                                            if ui
                                                .add_enabled(
                                                    !modal.downloading,
                                                    btn_soft(dl_lbl).wrap_mode(button_wrap_mode_for_width(ui, dl_lbl, modal_inner_w - 20.0)),
                                                )
                                                .clicked()
                                            {
                                                if let Some(dest) = rfd::FileDialog::new()
                                                    .set_title(tr("Lưu file từ Modrinth về máy", "Save file to computer"))
                                                    .set_file_name(&chosen_file.filename)
                                                    .save_file()
                                                {
                                                    trigger_save_file = Some((chosen_file.clone(), dest));
                                                }
                                            }
                                            if ui
                                                .add(
                                                    btn_primary(inst_lbl)
                                                        .wrap_mode(button_wrap_mode_for_width(ui, inst_lbl, modal_inner_w - 20.0)),
                                                )
                                                .clicked()
                                            {
                                                trigger_open_install = Some((
                                                    modal.kind,
                                                    modal.slug.clone(),
                                                    modal.title.clone(),
                                                    sel_ver.clone(),
                                                    chosen_file.clone(),
                                                ));
                                            }
                                        });
                                    }
                                });
                        }

                        // Exact download status / cancel / result
                        if modal.downloading {
                            ui.add_space(6.0);
                            ui.horizontal_wrapped(|ui| {
                                ui.spinner();
                                let st = modal
                                    .download_status
                                    .lock()
                                    .map(|g| resolve_msg(&g))
                                    .unwrap_or_default();
                                ui.label(RichText::new(st).size(12.2).color(p.text));
                                if ui.add(btn_soft(tr("✕ Huỷ tải", "✕ Cancel download"))).clicked() {
                                    if let Some(ref c) = modal.download_cancel {
                                        c.store(true, Ordering::SeqCst);
                                    }
                                }
                            });
                        } else if let Some(ref dl_res) = modal.download_result {
                            ui.add_space(6.0);
                            match dl_res {
                                Ok(saved_p) => {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(tr_fmt(
                                                "✓ Đã tải & xác minh hash: {path}",
                                                "✓ Downloaded & verified hash: {path}",
                                                &[("path", &saved_p.display().to_string())],
                                            ))
                                            .size(12.2)
                                            .color(p.green_dark),
                                        )
                                        .wrap(),
                                    );
                                }
                                Err(err) => {
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(tr_fmt(
                                                "✗ Lỗi tải file: {err}",
                                                "✗ Download error: {err}",
                                                &[("err", err)],
                                            ))
                                                .size(12.2)
                                                .color(p.error_text),
                                        )
                                        .wrap(),
                                    );
                                }
                            }
                        }
                    }
                }
            }
        });

    if let Some(u) = open_url {
        open_url_in_browser(&u);
    }
    if switch_to_versions || retry_versions {
        store.start_project_versions_fetch(&mut modal, ctx);
    }
    if retry_detail {
        store.start_project_detail_fetch(&mut modal, ctx);
    }
    if let Some((file, dest)) = trigger_save_file {
        let mut cancel_slot = modal.download_cancel.take();
        let status_arc = Arc::clone(&modal.download_status);
        let pend_arc = Arc::clone(&modal.pending_download);
        let mut dl_flag = modal.downloading;
        let mut res_slot = modal.download_result.take();
        store.start_exact_file_download_modal(
            file,
            dest,
            &mut cancel_slot,
            &status_arc,
            &pend_arc,
            &mut dl_flag,
            &mut res_slot,
            ctx,
        );
        modal.download_cancel = cancel_slot;
        modal.downloading = dl_flag;
        modal.download_result = res_slot;
    }

    if !keep_open || (!modal.downloading && super::dialogs::modal_escape_pressed_pub(ctx)) {
        modal.cancel_all();
    } else {
        store.project_detail_modal = Some(modal);
    }

    if let Some((kind, slug, title, ver, file)) = trigger_open_install {
        let target_id = selected_instance_id
            .map(String::from)
            .or_else(|| config.instances.first().map(|i| i.id.clone()))
            .unwrap_or_default();
        store.open_install_plan_modal(
            kind,
            slug,
            title,
            ver,
            file,
            config,
            target_id,
            ctx,
        );
    }

    true
}

// ---------- Install Plan & Dependency Preview Modal ----------

#[derive(Default)]
pub(crate) struct InstallModalFollowup {
    pub switch_to_installed: Option<(String, ContentKind)>,
    pub open_create_for_version: Option<(Option<String>, Option<ModLoader>)>,
}

pub fn render_install_plan_modal(
    app: &mut crate::App,
    ctx: &egui::Context,
    modal_body_max_h: f32,
) -> bool {
    let Some(followup) =
        render_install_plan_modal_with_config(&mut app.store, &app.config, ctx, modal_body_max_h)
    else {
        return false;
    };
    if let Some((target_id_for_switch, kind_for_switch)) = followup.switch_to_installed {
        if !target_id_for_switch.is_empty() {
            app.select_instance(target_id_for_switch);
        }
        app.content_kind = kind_for_switch;
        app.content_sub_tab = ContentSubTab::Installed;
        app.refresh_installed_now();
    }
    if let Some((pref_mc, pref_ldr)) = followup.open_create_for_version {
        app.new_name.clear();
        if let Some(mc) = pref_mc {
            app.new_version = mc;
        }
        if let Some(ldr) = pref_ldr {
            app.new_loader = ldr;
        }
        app.new_install_fps = false;
        app.show_create = true;
    }
    true
}

pub(crate) fn render_install_plan_modal_with_config(
    store: &mut ModrinthStoreState,
    config: &LauncherConfig,
    ctx: &egui::Context,
    modal_body_max_h: f32,
) -> Option<InstallModalFollowup> {
    let mut modal = store.install_plan_modal.take()?;
    let p = pal();
    let mut keep_open = true;
    let mut target_changed = false;
    let mut retry_plan = false;
    let mut trigger_exec: Option<InstallPlan> = None;
    let mut trigger_save_local: Option<(CatalogVersionFile, PathBuf)> = None;
    let mut switch_to_installed = false;
    let mut open_create_for_version: Option<(Option<String>, Option<ModLoader>)> = None;
    let mut back_to_picker = false;

    let screen = ctx.screen_rect();
    let max_w = 700.0_f32.min((screen.width() - 48.0).max(340.0));

    egui::Window::new(RichText::new(tr("Xem trước cài đặt & phụ thuộc", "Install & dependency preview")).color(p.text))
        .id(egui::Id::new("vn_modal_install_plan"))
        .title_bar(false)
        .collapsible(false)
        .resizable(false)
        .movable(false)
        .fade_in(false)
        .order(egui::Order::Middle)
        .anchor(egui::Align2::CENTER_CENTER, [0.0, 0.0])
        .constrain_to(screen.shrink(16.0))
        .max_width(max_w)
        .default_width(max_w.min(650.0))
        .frame(
            egui::Frame::window(&ctx.style())
                .fill(p.surface)
                .stroke(Stroke::new(1.3_f32, p.green))
                .rounding(Rounding::same(14.0))
                .inner_margin(egui::Margin::same(18.0)),
        )
        .show(ctx, |ui| {
            let plan_inner_w = ui.available_width().min((max_w - 36.0).max(240.0)).max(240.0);
            // Header row (wrapped, separated from buttons)
            ui.add(
                egui::Label::new(
                    RichText::new(tr_fmt(
                        "📥 Cài đặt: {title} ({ver})",
                        "📥 Install: {title} ({ver})",
                        &[
                            ("title", &modal.project_title),
                            ("ver", &modal.selected_version.version_number),
                        ],
                    ))
                    .size(15.5)
                    .strong()
                    .color(p.text),
                )
                .wrap(),
            );
            ui.add(
                egui::Label::new(
                    RichText::new(tr_fmt(
                        "File đã chọn: {file} ({size})",
                        "Selected file: {file} ({size})",
                        &[
                            ("file", &modal.selected_file.filename),
                            ("size", &format_file_size(modal.selected_file.size)),
                        ],
                    ))
                    .size(12.2)
                    .color(p.muted),
                )
                .wrap(),
            );
            ui.add_space(6.0);

            // Target instance selector (NEVER mutates instance MC version or loader!)
            ui.horizontal_wrapped(|ui| {
                ui.label(RichText::new(tr("Instance đích:", "Target instance:")).strong().color(p.text));
                let cur_label = config
                    .instances
                    .iter()
                    .find(|i| i.id == modal.target_instance_id)
                    .map(|i| format!("{} ({} · {})", i.name, i.mc_version, i.loader.label()))
                    .unwrap_or_else(|| tr("Chưa có instance", "No instance").into());
                let inst_combo_w = adaptive_combo_width(ui, &cur_label, 210.0, plan_inner_w);

                ui.add_enabled_ui(!modal.executing, |ui| {
                    egui::ComboBox::from_id_salt("install_plan_target_inst")
                        .selected_text(cur_label)
                        .width(inst_combo_w)
                        .show_ui(ui, |ui| {
                            for inst in &config.instances {
                                let sel = modal.target_instance_id == inst.id;
                                if ui
                                    .selectable_label(
                                        sel,
                                        format!("{} ({} · {})", inst.name, inst.mc_version, inst.loader.label()),
                                    )
                                    .clicked()
                                    && !sel
                                {
                                    modal.target_instance_id = inst.id.clone();
                                    target_changed = true;
                                }
                            }
                        });
                });

                let new_inst_lbl = tr("+ Tạo instance mới phù hợp", "+ Create matching instance");
                if ui
                    .add_enabled(
                        !modal.executing,
                        btn_soft(new_inst_lbl)
                            .wrap_mode(button_wrap_mode_for_width(ui, new_inst_lbl, plan_inner_w)),
                    )
                    .clicked()
                {
                    let pref_mc = modal.selected_version.game_versions.first().cloned();
                    let pref_ldr = modal
                        .selected_version
                        .loaders
                        .iter()
                        .find_map(|l| match l.to_ascii_lowercase().as_str() {
                            "fabric" => Some(ModLoader::Fabric),
                            "neoforge" => Some(ModLoader::NeoForge),
                            "forge" => Some(ModLoader::Forge),
                            _ => None,
                        });
                    open_create_for_version = Some((pref_mc, pref_ldr));
                }
            });
            ui.add_space(6.0);
            ui.separator();
            ui.add_space(6.0);

            // Scrollable plan body
            let mut can_install = false;
            let mut ready_plan: Option<InstallPlan> = None;
            let plan_scroll_max_h = if screen.height() < 600.0 {
                (screen.height() - 285.0).clamp(110.0, modal_body_max_h)
            } else {
                (modal_body_max_h - 60.0).max(130.0)
            };

            egui::ScrollArea::vertical()
                .id_salt("vn_install_plan_scroll")
                .max_height(plan_scroll_max_h)
                .auto_shrink([false, true])
                .show(ui, |ui| {
                    if modal.plan_loading {
                        ui.horizontal_wrapped(|ui| {
                            ui.spinner();
                            hint(ui, tr("Đang kiểm tra tương thích & phân giải đồ thị phụ thuộc...", "Checking compatibility & resolving dependencies..."));
                        });
                    } else if let Some(Err(ref err)) = modal.plan_result {
                        egui::Frame::none()
                            .fill(p.error_soft)
                            .stroke(Stroke::new(1.0_f32, p.error_border))
                            .rounding(Rounding::same(8.0))
                            .inner_margin(egui::Margin::same(10.0))
                            .show(ui, |ui| {
                                ui.set_width(ui.available_width());
                                ui.add(egui::Label::new(RichText::new(err).size(12.2).color(p.error_text)).wrap());
                                ui.add_space(6.0);
                                if ui.add(btn_soft(tr("🔄 Thử phân tích lại", "🔄 Re-analyze"))).clicked() {
                                    retry_plan = true;
                                }
                            });
                    } else if let Some(Ok(ref plan)) = modal.plan_result {
                        let has_blockers = !plan.compat.compatible || !plan.blocking_errors.is_empty();
                        if has_blockers {
                            egui::Frame::none()
                                .fill(p.error_soft)
                                .stroke(Stroke::new(1.1_f32, p.error_border))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(egui::Margin::same(10.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.label(
                                        RichText::new(tr("⛔ Không thể cài trực tiếp vào instance này:", "⛔ Cannot install directly into this instance:"))
                                            .size(13.0)
                                            .strong()
                                            .color(p.error_text),
                                    );
                                    for r in &plan.compat.blocking_reasons {
                                        ui.add(egui::Label::new(RichText::new(format!("• {}", r)).size(12.0).color(p.text)).wrap());
                                    }
                                    for b in &plan.blocking_errors {
                                        if !plan.compat.blocking_reasons.iter().any(|x| x == b) {
                                            ui.add(egui::Label::new(RichText::new(format!("• {}", b)).size(12.0).color(p.text)).wrap());
                                        }
                                    }
                                    ui.add_space(4.0);
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(tr(
                                                "Gợi ý: Bạn có thể chọn Instance đích khác ở trên, bấm '+ Tạo instance mới phù hợp', hoặc dùng '💾 Chỉ tải file về máy...' để lưu file về máy.",
                                                "Tip: Pick another Target instance above, click '+ Create matching instance', or use '💾 Download file only...' to save the file locally.",
                                            ))
                                                .size(11.8)
                                                .color(p.muted),
                                        )
                                        .wrap(),
                                    );
                                });
                            ui.add_space(6.0);
                        }

                        if let Some(ref mp_warn) = plan.modpack_populated_warning {
                            egui::Frame::none()
                                .fill(p.amber_soft)
                                .stroke(Stroke::new(1.1_f32, p.amber_border))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(egui::Margin::same(10.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.add(egui::Label::new(RichText::new(format!("⚠ {}", mp_warn)).size(12.2).color(p.amber_text)).wrap());
                                    ui.add_space(4.0);
                                    ui.horizontal_wrapped(|ui| {
                                        if ui.add(btn_soft(tr("+ Tạo instance mới cho Modpack", "+ Create new instance for Modpack"))).clicked() {
                                            let pref_mc = modal.selected_version.game_versions.first().cloned();
                                            open_create_for_version = Some((pref_mc, Some(ModLoader::Fabric)));
                                        }
                                        ui.checkbox(
                                            &mut modal.confirm_populated_modpack,
                                            tr("Tôi xác nhận cài đè/trộn Modpack vào instance đã có dữ liệu", "I confirm overwriting/merging Modpack into an existing instance"),
                                        );
                                    });
                                });
                            ui.add_space(6.0);
                        }

                        if let Some(ref div_warn) = plan.optimize_divergence_warning {
                            notice(ui, div_warn);
                            ui.add_space(6.0);
                        }

                        if !plan.incompatible_conflicts.is_empty() {
                            ui.label(
                                RichText::new(tr_fmt(
                                    "⚠ Xung đột không tương thích ({count}):",
                                    "⚠ Incompatible conflicts ({count}):",
                                    &[("count", &plan.incompatible_conflicts.len().to_string())],
                                ))
                                .size(12.5)
                                .strong()
                                .color(p.error_text),
                            );
                            for c in &plan.incompatible_conflicts {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("  • {}", c.reason))
                                            .size(12.0)
                                            .color(p.text),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.add_space(6.0);
                        }

                        if !plan.required_to_install.is_empty() {
                            ui.label(
                                RichText::new(tr_fmt(
                                    "📦 Phụ thuộc bắt buộc sẽ cài kèm ({count}):",
                                    "📦 Required dependencies to install ({count}):",
                                    &[("count", &plan.required_to_install.len().to_string())],
                                ))
                                .size(12.5)
                                .strong()
                                .color(p.green_dark),
                            );
                            for dep in &plan.required_to_install {
                                let vnum = dep.resolved_version_number.as_deref().unwrap_or("");
                                let fname = dep
                                    .resolved_file
                                    .as_ref()
                                    .map(|f| f.filename.as_str())
                                    .unwrap_or("");
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("  + {} ({}) -> {}", dep.title, vnum, fname))
                                            .size(12.0)
                                            .color(p.text),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.add_space(6.0);
                        }

                        if !plan.already_satisfied.is_empty() {
                            ui.label(
                                RichText::new(tr_fmt(
                                    "✓ Đã có sẵn trong instance ({count}):",
                                    "✓ Already in instance ({count}):",
                                    &[("count", &plan.already_satisfied.len().to_string())],
                                ))
                                .size(12.5)
                                .strong()
                                .color(p.green_dark),
                            );
                            for dep in &plan.already_satisfied {
                                let ex = dep.already_installed_filename.as_deref().unwrap_or(tr("đã cài", "installed"));
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("  ✓ {} ({})", dep.title, ex))
                                            .size(12.0)
                                            .color(p.muted),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.add_space(6.0);
                        }

                        if !plan.optional_deps.is_empty() {
                            ui.label(
                                RichText::new(tr_fmt(
                                    "Phụ thuộc tuỳ chọn ({count} — mặc định KHÔNG tự cài):",
                                    "Optional dependencies ({count} — NOT auto-installed by default):",
                                    &[("count", &plan.optional_deps.len().to_string())],
                                ))
                                .size(12.5)
                                .strong()
                                .color(p.text),
                            );
                            for opt in &plan.optional_deps {
                                if opt.satisfied {
                                    let ex = opt.already_installed_filename.as_deref().unwrap_or(tr("đã cài", "installed"));
                                    ui.add(
                                        egui::Label::new(
                                            RichText::new(tr_fmt(
                                                "  ✓ {title} (đã có sẵn: {ex})",
                                                "  ✓ {title} (already installed: {ex})",
                                                &[("title", &opt.title), ("ex", ex)],
                                            ))
                                                .size(12.0)
                                                .color(p.muted),
                                        )
                                        .wrap(),
                                    );
                                } else {
                                    let mut checked =
                                        modal.selected_optional_project_ids.contains(&opt.project_id);
                                    let can_pick = opt.resolved_file.is_some();
                                    let lbl = match (&opt.resolved_version_number, &opt.resolved_file) {
                                        (Some(vn), Some(rf)) => {
                                            tr_fmt(
                                                "Cài kèm {title} ({ver} · {file})",
                                                "Include {title} ({ver} · {file})",
                                                &[("title", &opt.title), ("ver", vn), ("file", &rf.filename)],
                                            )
                                        }
                                        _ => tr_fmt(
                                            "{title} (không có bản khớp instance)",
                                            "{title} (no matching version for instance)",
                                            &[("title", &opt.title)],
                                        ),
                                    };
                                    ui.add_enabled_ui(can_pick && !modal.executing, |ui| {
                                        if ui.checkbox(&mut checked, lbl).changed() {
                                            if checked {
                                                modal
                                                    .selected_optional_project_ids
                                                    .insert(opt.project_id.clone());
                                            } else {
                                                modal
                                                    .selected_optional_project_ids
                                                    .remove(&opt.project_id);
                                            }
                                        }
                                    });
                                }
                            }
                            ui.add_space(6.0);
                        }

                        if !plan.embedded_deps.is_empty() {
                            ui.label(
                                RichText::new(tr_fmt(
                                    "Tích hợp sẵn bên trong gói ({count}):",
                                    "Bundled inside package ({count}):",
                                    &[("count", &plan.embedded_deps.len().to_string())],
                                ))
                                .size(12.2)
                                .strong()
                                .color(p.muted),
                            );
                            for emb in &plan.embedded_deps {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("  • {} ({})", emb.title, emb.note))
                                            .size(11.8)
                                            .color(p.muted),
                                    )
                                    .wrap(),
                                );
                            }
                            ui.add_space(6.0);
                        }

                        // Existing same filename / same mod_id guard (opt-in only!)
                        if !plan.existing_same_filename.is_empty() {
                            egui::Frame::none()
                                .fill(p.amber_soft)
                                .stroke(Stroke::new(1.0_f32, p.amber_border))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(egui::Margin::same(8.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.checkbox(
                                        &mut modal.replace_existing_filename,
                                        tr_fmt(
                                            "Xác nhận thay thế file trùng tên hiện có: {files}",
                                            "Confirm replacing existing file(s) with same name: {files}",
                                            &[("files", &plan.existing_same_filename.join(", "))],
                                        ),
                                    );
                                });
                            ui.add_space(4.0);
                        }
                        if !plan.existing_same_mod_id_files.is_empty() {
                            let pairs: Vec<String> = plan
                                .existing_same_mod_id_files
                                .iter()
                                .map(|(id, f)| format!("{} ({})", id, f))
                                .collect();
                            egui::Frame::none()
                                .fill(p.amber_soft)
                                .stroke(Stroke::new(1.0_f32, p.amber_border))
                                .rounding(Rounding::same(8.0))
                                .inner_margin(egui::Margin::same(8.0))
                                .show(ui, |ui| {
                                    ui.set_width(ui.available_width());
                                    ui.checkbox(
                                        &mut modal.replace_existing_same_mod_id,
                                        tr_fmt(
                                            "Xác nhận thay thế mod cùng ID đã cài: {mods}",
                                            "Confirm replacing installed mod(s) with same ID: {mods}",
                                            &[("mods", &pairs.join(", "))],
                                        ),
                                    );
                                });
                            ui.add_space(4.0);
                        }

                        for w in &plan.warnings {
                            if Some(w) != plan.modpack_populated_warning.as_ref() {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(format!("⚠ {}", w))
                                            .size(12.0)
                                            .color(p.amber_text),
                                    )
                                    .wrap(),
                                );
                            }
                        }

                        let dup_file_ok =
                            plan.existing_same_filename.is_empty() || modal.replace_existing_filename;
                        let dup_id_ok = plan.existing_same_mod_id_files.is_empty()
                            || modal.replace_existing_same_mod_id;
                        let modpack_ok =
                            !plan.requires_new_instance_or_confirm || modal.confirm_populated_modpack;
                        can_install = !has_blockers && dup_file_ok && dup_id_ok && modpack_ok;
                        ready_plan = Some(plan.clone());
                    }

                    // Execution status / outcome
                    if modal.executing {
                        ui.add_space(8.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spinner();
                            let st = modal
                                .exec_status
                                .lock()
                                .map(|g| resolve_msg(&g))
                                .unwrap_or_default();
                            ui.label(RichText::new(st).size(12.5).strong().color(p.text));
                            if ui.add(btn_soft(tr("✕ Huỷ cài", "✕ Cancel install"))).clicked() {
                                if let Some(ref c) = modal.exec_cancel {
                                    c.store(true, Ordering::SeqCst);
                                }
                            }
                        });
                    } else if let Some(ref outcome_res) = modal.exec_outcome {
                        ui.add_space(8.0);
                        match outcome_res {
                            Ok(oc) => {
                                egui::Frame::none()
                                    .fill(p.green_soft)
                                    .stroke(Stroke::new(1.1_f32, p.green))
                                    .rounding(Rounding::same(8.0))
                                    .inner_margin(egui::Margin::same(10.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(&oc.summary_message)
                                                    .size(13.0)
                                                    .strong()
                                                    .color(p.green_dark),
                                            )
                                            .wrap(),
                                        );
                                        if !oc.replaced_files.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(tr_fmt(
                                                        "Đã thay thế: {files}",
                                                        "Replaced: {files}",
                                                        &[("files", &oc.replaced_files.join(", "))],
                                                    ))
                                                    .size(11.8)
                                                    .color(p.text),
                                                )
                                                .wrap(),
                                            );
                                        }
                                        if !oc.skipped_already_installed.is_empty() {
                                            ui.add(
                                                egui::Label::new(
                                                    RichText::new(tr_fmt(
                                                        "Giữ nguyên đã cài sẵn: {files}",
                                                        "Kept already installed: {files}",
                                                        &[("files", &oc.skipped_already_installed.join(", "))],
                                                    ))
                                                    .size(11.8)
                                                    .color(p.muted),
                                                )
                                                .wrap(),
                                            );
                                        }
                                    });
                            }
                            Err(err) => {
                                egui::Frame::none()
                                    .fill(p.error_soft)
                                    .stroke(Stroke::new(1.1_f32, p.error_border))
                                    .rounding(Rounding::same(8.0))
                                    .inner_margin(egui::Margin::same(10.0))
                                    .show(ui, |ui| {
                                        ui.set_width(ui.available_width());
                                        ui.add(
                                            egui::Label::new(
                                                RichText::new(tr_fmt(
                                                    "✗ Cài đặt thất bại: {err}",
                                                    "✗ Install failed: {err}",
                                                    &[("err", err)],
                                                ))
                                                    .size(12.2)
                                                    .color(p.error_text),
                                            )
                                            .wrap(),
                                        );
                                    });
                            }
                        }
                    }

                    if modal.downloading_local {
                        ui.add_space(6.0);
                        ui.horizontal_wrapped(|ui| {
                            ui.spinner();
                            let st = modal
                                .download_status
                                .lock()
                                .map(|g| resolve_msg(&g))
                                .unwrap_or_default();
                            ui.label(RichText::new(st).size(12.0).color(p.text));
                            if ui.add(btn_soft(tr("✕ Huỷ tải", "✕ Cancel download"))).clicked() {
                                if let Some(ref c) = modal.download_cancel {
                                    c.store(true, Ordering::SeqCst);
                                }
                            }
                        });
                    } else if let Some(ref dl_res) = modal.download_result {
                        ui.add_space(6.0);
                        match dl_res {
                            Ok(saved) => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(tr_fmt(
                                            "✓ Đã tải về: {path}",
                                            "✓ Downloaded to: {path}",
                                            &[("path", &saved.display().to_string())],
                                        ))
                                            .size(12.0)
                                            .color(p.green_dark),
                                    )
                                    .wrap(),
                                );
                            }
                            Err(e) => {
                                ui.add(
                                    egui::Label::new(
                                        RichText::new(tr_fmt(
                                            "✗ Lỗi tải: {err}",
                                            "✗ Download error: {err}",
                                            &[("err", e)],
                                        ))
                                            .size(12.0)
                                            .color(p.error_text),
                                    )
                                    .wrap(),
                                );
                            }
                        }
                    }
                });

            ui.add_space(8.0);
            // Footer Action Buttons
            ui.horizontal_wrapped(|ui| {
                let finished_ok = matches!(modal.exec_outcome, Some(Ok(_)));
                if finished_ok {
                    let lbl = tr("✓ Xem trong Đã cài", "✓ View in Installed");
                    if ui
                        .add(btn_primary(lbl).wrap_mode(button_wrap_mode_for_width(ui, lbl, plan_inner_w)))
                        .clicked()
                    {
                        switch_to_installed = true;
                        keep_open = false;
                    }
                } else if let Some(plan) = ready_plan {
                    let lbl = tr("✓ Xác nhận cài đặt", "✓ Confirm install");
                    if ui
                        .add_enabled(
                            can_install && !modal.executing && !modal.plan_loading,
                            btn_primary(lbl).wrap_mode(button_wrap_mode_for_width(ui, lbl, plan_inner_w)),
                        )
                        .clicked()
                    {
                        trigger_exec = Some(plan);
                    }
                }

                let dl_lbl = tr("💾 Chỉ tải file về máy...", "💾 Download file only...");
                if ui
                    .add_enabled(
                        !modal.downloading_local,
                        btn_soft(dl_lbl).wrap_mode(button_wrap_mode_for_width(ui, dl_lbl, plan_inner_w)),
                    )
                    .clicked()
                {
                    if let Some(dest) = rfd::FileDialog::new()
                        .set_title(tr("Lưu file từ Modrinth về máy", "Save file to computer"))
                        .set_file_name(&modal.selected_file.filename)
                        .save_file()
                    {
                        trigger_save_local = Some((modal.selected_file.clone(), dest));
                    }
                }

                let change_lbl = tr("🔍 Đổi phiên bản/file", "🔍 Change version/file");
                if store.project_detail_modal.is_some()
                    && ui
                        .add_enabled(
                            !modal.executing,
                            btn_soft(change_lbl).wrap_mode(button_wrap_mode_for_width(ui, change_lbl, plan_inner_w)),
                        )
                        .clicked()
                {
                    back_to_picker = true;
                    keep_open = false;
                }

                let close_lbl = tr("✕ Đóng", "✕ Close");
                if ui
                    .add(btn_soft(close_lbl).wrap_mode(button_wrap_mode_for_width(ui, close_lbl, plan_inner_w)))
                    .clicked()
                {
                    keep_open = false;
                }
            });
        });

    if target_changed || retry_plan {
        store.trigger_build_install_plan(&mut modal, config, ctx);
    }
    if let Some(plan) = trigger_exec {
        store.trigger_execute_install_plan(&mut modal, plan, ctx);
    }
    if let Some((file, dest)) = trigger_save_local {
        let mut cancel_slot = modal.download_cancel.take();
        let status_arc = Arc::clone(&modal.download_status);
        let pend_arc = Arc::clone(&modal.pending_download);
        let mut dl_flag = modal.downloading_local;
        let mut res_slot = modal.download_result.take();
        store.start_exact_file_download_modal(
            file,
            dest,
            &mut cancel_slot,
            &status_arc,
            &pend_arc,
            &mut dl_flag,
            &mut res_slot,
            ctx,
        );
        modal.download_cancel = cancel_slot;
        modal.downloading_local = dl_flag;
        modal.download_result = res_slot;
    }

    let target_id_for_switch = modal.target_instance_id.clone();
    let kind_for_switch = modal.kind;

    if !keep_open || (!modal.executing && super::dialogs::modal_escape_pressed_pub(ctx)) {
        modal.cancel_all();
    } else {
        store.install_plan_modal = Some(modal);
    }

    let mut followup = InstallModalFollowup::default();
    if switch_to_installed {
        store.project_detail_modal = None;
        followup.switch_to_installed = Some((target_id_for_switch, kind_for_switch));
    } else if back_to_picker {
        if let Some(ref mut det) = store.project_detail_modal {
            det.active_tab = DetailModalTab::Versions;
        }
    }
    followup.open_create_for_version = open_create_for_version;
    Some(followup)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ThemeMode;
    use eframe::egui::{Pos2, RawInput, Rect};
    use std::cell::Cell;

    #[derive(Clone)]
    struct TextShapeInfo {
        text: String,
        rect: Rect,
        rows: usize,
    }

    fn collect_text_shapes(shapes: &[egui::epaint::ClippedShape]) -> Vec<TextShapeInfo> {
        fn walk(s: &egui::epaint::Shape, clip: Rect, out: &mut Vec<TextShapeInfo>) {
            match s {
                egui::epaint::Shape::Text(ts) => {
                    let r = ts.galley.rect.translate(ts.pos.to_vec2()).intersect(clip);
                    if r.width() > 0.5 && r.height() > 0.5 {
                        out.push(TextShapeInfo {
                            text: ts.galley.text().to_string(),
                            rect: r,
                            rows: ts.galley.rows.len(),
                        });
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
    }

    fn make_sample_hits() -> Vec<CatalogProjectHit> {
        vec![
            CatalogProjectHit {
                project_id: "FLK".into(),
                project_type: "mod".into(),
                slug: "fabric-language-kotlin".into(),
                title: "Fabric Language Kotlin".into(),
                description: "This is a mod that enables usage of the Kotlin programming language for Fabric mods.".into(),
                author: "modmuss50".into(),
                downloads: 134_000_000,
                follows: 12_000,
                icon_url: None,
                versions: vec![
                    "1.14".into(),
                    "1.21.11".into(),
                    "26.2".into(),
                    "26.3".into(),
                    "3D-Shareware-v1.34".into(),
                ],
                categories: vec!["fabric".into(), "library".into()],
                display_categories: vec!["fabric".into(), "library".into()],
                client_side: "required".into(),
                server_side: "required".into(),
                ..Default::default()
            },
            CatalogProjectHit {
                project_id: "XAERO".into(),
                project_type: "mod".into(),
                slug: "xaeros-minimap".into(),
                title: "Xaero's Minimap".into(),
                description: "Displays a map of the nearby world terrain, players, mobs, entities in the corner of your screen.".into(),
                author: "thexaero".into(),
                downloads: 123_000_000,
                follows: 45_000,
                icon_url: None,
                versions: vec!["1.21.11".into(), "26.2".into(), "26.3-rc-3".into()],
                categories: vec![
                    "fabric".into(),
                    "forge".into(),
                    "neoforge".into(),
                    "adventure".into(),
                    "transportation".into(),
                ],
                display_categories: vec![
                    "fabric".into(),
                    "forge".into(),
                    "neoforge".into(),
                    "adventure".into(),
                    "transportation".into(),
                ],
                client_side: "required".into(),
                server_side: "optional".into(),
                ..Default::default()
            },
            CatalogProjectHit {
                project_id: "FORGE_ONLY".into(),
                project_type: "mod".into(),
                slug: "forge-compat-mod".into(),
                title: "Legacy Forge Addon With Long Name".into(),
                description: "Compatibility mod for older 1.20.1 Forge modpacks.".into(),
                author: "forge_dev".into(),
                downloads: 420_000,
                follows: 900,
                icon_url: None,
                versions: vec!["1.20.1".into()],
                categories: vec!["forge".into(), "utility".into()],
                display_categories: vec!["forge".into(), "utility".into()],
                client_side: "required".into(),
                server_side: "required".into(),
                ..Default::default()
            },
        ]
    }

    #[test]
    fn test_catalog_grid_columns_switches_cleanly_to_one_col_on_narrow_widths() {
        for narrow in [320.0_f32, 480.0, 550.0, 640.0, 656.0, 720.0, 760.0] {
            assert_eq!(
                ModrinthStoreState::catalog_grid_columns(narrow),
                1,
                "Width {} must fall back cleanly to 1 column",
                narrow
            );
        }
        for wide in [764.0_f32, 800.0, 816.0, 960.0, 1200.0] {
            assert_eq!(
                ModrinthStoreState::catalog_grid_columns(wide),
                2,
                "Width {} fits 2 comfortable cards + scrollbar/gap -> 2 columns",
                wide
            );
        }
        assert_eq!(
            ModrinthStoreState::catalog_grid_columns_for(770.0, 24.0),
            1,
            "Larger scrollbar reserve must force 1 col instead of squeezing"
        );
    }

    #[test]
    fn test_small_chip_flow_never_breaks_xaero_chips_vertically_across_widths_and_dpi() {
        let ctx = egui::Context::default();
        setup_fonts(&ctx);
        let frame_time = Cell::new(0.0_f64);

        let xaero_chips = vec![
            AtomicChip {
                text: "Fabric".into(),
                fill: LIGHT_PALETTE.green_soft,
                fg: LIGHT_PALETTE.green_dark,
                stroke: None,
            },
            AtomicChip {
                text: "Forge".into(),
                fill: LIGHT_PALETTE.green_soft,
                fg: LIGHT_PALETTE.green_dark,
                stroke: None,
            },
            AtomicChip {
                text: "NeoForge".into(),
                fill: LIGHT_PALETTE.green_soft,
                fg: LIGHT_PALETTE.green_dark,
                stroke: None,
            },
            AtomicChip {
                text: "Phiêu lưu".into(),
                fill: LIGHT_PALETTE.tile_bg,
                fg: LIGHT_PALETTE.muted,
                stroke: Some(LIGHT_PALETTE.border),
            },
            AtomicChip {
                text: "Di chuyển".into(),
                fill: LIGHT_PALETTE.tile_bg,
                fg: LIGHT_PALETTE.muted,
                stroke: Some(LIGHT_PALETTE.border),
            },
            AtomicChip {
                text: "MC 26.3-rc-3".into(),
                fill: LIGHT_PALETTE.green_mist,
                fg: LIGHT_PALETTE.green_dark,
                stroke: Some(LIGHT_PALETTE.border),
            },
        ];

        for &(width, ppp) in &[
            (210.0_f32, 1.0_f32),
            (260.0, 1.0),
            (295.0, 1.0),
            (320.0, 1.25),
            (360.0, 1.5),
            (540.0, 1.0),
        ] {
            ctx.set_pixels_per_point(ppp);
            let mut texts = Vec::new();
            for _ in 0..3 {
                let t = frame_time.get() + 0.05;
                frame_time.set(t);
                let out = ctx.run(
                    RawInput {
                        time: Some(t),
                        screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(width, 400.0))),
                        ..Default::default()
                    },
                    |c| {
                        apply_theme(c, ThemeMode::Dark);
                        egui::CentralPanel::default()
                            .frame(egui::Frame::none().inner_margin(egui::Margin::same(0.0)))
                            .show(c, |ui| {
                                render_chip_flow(ui, &xaero_chips);
                                ui.add_space(6.0);
                                // Standalone small_chip inside horizontal_wrapped after a long label
                                // must move cleanly to next line instead of squeezing into ~20px!
                                ui.horizontal_wrapped(|ui| {
                                    ui.label("Nhãn rất dài chiếm gần hết một dòng hẹp");
                                    small_chip(
                                        ui,
                                        "MC 26.3-rc-3",
                                        DARK_PALETTE.green_mist,
                                        DARK_PALETTE.green_dark,
                                        Some(DARK_PALETTE.border),
                                    );
                                });
                            });
                    },
                );
                texts = collect_text_shapes(&out.shapes);
            }

            for label in ["Fabric", "Forge", "NeoForge", "Phiêu lưu", "Di chuyển", "MC 26.3-rc-3"] {
                let matches: Vec<&TextShapeInfo> =
                    texts.iter().filter(|s| s.text == label).collect();
                assert!(
                    !matches.is_empty(),
                    "[{width}px @{ppp}] Missing atomic chip '{}'",
                    label
                );
                for m in matches {
                    assert_eq!(
                        m.rows, 1,
                        "[{width}px @{ppp}] Chip '{}' must NEVER wrap across lines (rows={})",
                        label, m.rows
                    );
                    assert!(
                        m.rect.height() <= 24.0,
                        "[{width}px @{ppp}] Chip '{}' height {} indicates vertical char-by-char wrap!",
                        label,
                        m.rect.height()
                    );
                    assert!(
                        m.rect.max.x <= width + 1.0,
                        "[{width}px @{ppp}] Chip '{}' overflowed right edge: {} > {}",
                        label,
                        m.rect.max.x,
                        width
                    );
                }
            }
        }

        // Oversized single pill exceeding entire container width must truncate cleanly with '…' on 1 line
        ctx.set_pixels_per_point(1.0);
        let oversized = vec![AtomicChip {
            text: "DanhMụcSiêuDàiKhôngThểVừaTrongKhungHẹp140px".into(),
            fill: LIGHT_PALETTE.tile_bg,
            fg: LIGHT_PALETTE.muted,
            stroke: Some(LIGHT_PALETTE.border),
        }];
        let t = frame_time.get() + 0.05;
        let out = ctx.run(
            RawInput {
                time: Some(t),
                screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(140.0, 200.0))),
                ..Default::default()
            },
            |c| {
                apply_theme(c, ThemeMode::Light);
                egui::CentralPanel::default()
                    .frame(egui::Frame::none().inner_margin(egui::Margin::same(0.0)))
                    .show(c, |ui| {
                        render_chip_flow(ui, &oversized);
                    });
            },
        );
        let trunc_texts = collect_text_shapes(&out.shapes);
        let trunc = trunc_texts
            .iter()
            .find(|s| s.text.ends_with('…'))
            .expect("Oversized chip must truncate with '…'");
        assert_eq!(trunc.rows, 1);
        assert!(trunc.rect.height() <= 24.0);
        assert!(trunc.rect.max.x <= 140.0 + 1.0);
    }

    #[test]
    fn test_store_responsive_cards_filters_and_modals_never_clip_across_widths_and_dpi() {
        let base = std::env::temp_dir().join(format!("vn_store_responsive_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let inst = InstanceConfig::new("Minecraft 1.21.11", "1.21.11", ModLoader::Fabric);
        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        cfg.selected_instance_id = inst.id.clone();
        cfg.instances = vec![inst.clone()];

        let mut store = ModrinthStoreState::new(cfg.shared_dir(), true);
        store.has_searched_once = true;
        store.page = Some(CatalogSearchPage {
            hits: make_sample_hits(),
            offset: 0,
            limit: 20,
            total_hits: 3,
        });

        let ctx = egui::Context::default();
        setup_fonts(&ctx);
        let frame_time = Cell::new(0.0_f64);
        let known_vers = vec!["26.3".to_string(), "1.21.11".to_string(), "1.20.1".to_string()];

        // 1. Test narrow card width (280px) -> buttons wrap cleanly to 2 rows, zero clip
        ctx.set_pixels_per_point(1.0);
        let mut narrow_card_texts = Vec::new();
        let xaero_hit = make_sample_hits().remove(1);
        for _ in 0..3 {
            let t = frame_time.get() + 0.05;
            frame_time.set(t);
            let out = ctx.run(
                RawInput {
                    time: Some(t),
                    screen_rect: Some(Rect::from_min_size(Pos2::ZERO, egui::vec2(280.0, 500.0))),
                    ..Default::default()
                },
                |c| {
                    apply_theme(c, ThemeMode::Dark);
                    egui::CentralPanel::default()
                        .frame(egui::Frame::none().inner_margin(egui::Margin::same(0.0)))
                        .show(c, |ui| {
                            let mut open_out = None;
                            render_project_card(
                                ui,
                                &mut store,
                                c,
                                &xaero_hit,
                                &inst,
                                280.0,
                                &mut open_out,
                            );
                        });
                },
            );
            narrow_card_texts = collect_text_shapes(&out.shapes);
        }
        let b_det = narrow_card_texts
            .iter()
            .find(|s| s.text == "Chi tiết & Chọn bản")
            .expect("Detail button must render");
        let b_quick = narrow_card_texts
            .iter()
            .find(|s| s.text == "Cài / Tải nhanh")
            .expect("Quick install button must render");
        assert_eq!(b_det.rows, 1);
        assert_eq!(b_quick.rows, 1);
        assert!(
            b_quick.rect.min.y > b_det.rect.max.y,
            "At 280px narrow card, second action button ({:?}) must wrap cleanly onto row 2 below {:?}",
            b_quick.rect,
            b_det.rect
        );
        assert!(b_det.rect.max.x <= 280.0 && b_quick.rect.max.x <= 280.0);

        // 2. Test full store subtab across narrow & wide content widths, fit_instance true/false, Light/Dark, 100-150% DPI
        for mode in [ThemeMode::Light, ThemeMode::Dark] {
            for fit in [false, true] {
                store.fit_instance = fit;
                for &(content_w, content_h, ppp) in &[
                    (550.0_f32, 720.0_f32, 1.0_f32),
                    (656.0, 720.0, 1.0),
                    (816.0, 720.0, 1.0),
                    (656.0, 720.0, 1.5),
                ] {
                    ctx.set_pixels_per_point(ppp);
                    let mut kind = ContentKind::Mod;
                    let mut texts = Vec::new();
                    for _ in 0..3 {
                        let t = frame_time.get() + 0.05;
                        frame_time.set(t);
                        let out = ctx.run(
                            RawInput {
                                time: Some(t),
                                screen_rect: Some(Rect::from_min_size(
                                    Pos2::ZERO,
                                    egui::vec2(content_w, content_h),
                                )),
                                ..Default::default()
                            },
                            |c| {
                                apply_theme(c, mode);
                                egui::CentralPanel::default()
                                    .frame(egui::Frame::none().inner_margin(egui::Margin::same(0.0)))
                                    .show(c, |ui| {
                                        egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                                            render_store_subtab_inner(
                                                &mut store,
                                                &mut kind,
                                                &known_vers,
                                                &cfg.shared_dir(),
                                                ui,
                                                &inst,
                                            );
                                        });
                                    });
                            },
                        );
                        texts = collect_text_shapes(&out.shapes);
                    }

                    // Must NEVER show April Fools joke string on Fabric Language Kotlin card
                    assert!(
                        !texts.iter().any(|s| s.text.contains("3D-Shareware")),
                        "[{content_w} @{ppp}] Must never render MC 3D-Shareware-v1.34!"
                    );
                    assert!(
                        texts.iter().any(|s| s.text == "MC 26.3"),
                        "[{content_w} @{ppp}] Fabric Language Kotlin must show semantic MC 26.3"
                    );
                    // Xaero's Minimap prefers stable 26.2 over 26.3-rc-3 and chips stay single-line
                    assert!(
                        texts.iter().any(|s| s.text == "MC 26.2"),
                        "[{content_w} @{ppp}] Xaero must prefer stable MC 26.2 over 26.3-rc-3"
                    );
                    for chip_lbl in ["Fabric", "Forge", "NeoForge", "Phiêu lưu", "Di chuyển", "MC 26.2", "MC 26.3"] {
                        for m in texts.iter().filter(|s| s.text == chip_lbl) {
                            assert_eq!(m.rows, 1, "[{content_w} @{ppp}] Chip '{}' broke lines", chip_lbl);
                            assert!(m.rect.height() <= 24.0, "[{content_w} @{ppp}] Chip '{}' height {}", chip_lbl, m.rect.height());
                            assert!(m.rect.max.x <= content_w + 1.0, "[{content_w} @{ppp}] Chip '{}' clipped right", chip_lbl);
                        }
                    }

                    // Filter bar & card action buttons stay single-line and inside content_w
                    let expected_mc_filter = if fit { "MC: 1.21.11 (Theo instance)" } else { "MC: Tất cả" };
                    let mc_f = texts
                        .iter()
                        .find(|s| s.text == expected_mc_filter)
                        .unwrap_or_else(|| panic!("[{content_w} @{ppp}] Missing/clipped filter '{}'", expected_mc_filter));
                    assert_eq!(mc_f.rows, 1);
                    assert!(mc_f.rect.max.x <= content_w + 1.0);

                    for btn_lbl in ["Chi tiết & Chọn bản", "Cài / Tải nhanh"] {
                        let btns: Vec<&TextShapeInfo> = texts.iter().filter(|s| s.text == btn_lbl).collect();
                        assert!(!btns.is_empty());
                        for b in btns {
                            assert_eq!(b.rows, 1, "[{content_w} @{ppp}] Button '{}' wrapped awkwardly", btn_lbl);
                            assert!(b.rect.max.x <= content_w + 1.0, "[{content_w} @{ppp}] Button '{}' overflowed", btn_lbl);
                        }
                    }
                }
            }
        }

        // 3. Test ProjectDetailModal & InstallPlanModal across 800x540, 960x600, 1120x720 at 100%-150% DPI
        let ver_sample = CatalogVersion {
            id: "V1".into(),
            project_id: "XAERO".into(),
            author_id: None,
            featured: true,
            name: "Xaero's Minimap 25.2.0 for 1.21.11".into(),
            version_number: "25.2.0".into(),
            version_type: "release".into(),
            date_published: "2026-06-01T00:00:00Z".into(),
            downloads: 50_000,
            game_versions: vec!["1.21.11".into(), "26.2".into()],
            loaders: vec!["fabric".into()],
            files: vec![CatalogVersionFile {
                url: "https://example.com/xaero.jar".into(),
                filename: "Xaeros_Minimap_25.2.0_Fabric_1.21.11.jar".into(),
                primary: true,
                size: 1_250_000,
                file_type: None,
                sha1: None,
                sha512: None,
            }],
            dependencies: Vec::new(),
        };
        let mut detail_modal = ProjectDetailModalState::from_hit(&xaero_hit, DetailModalTab::Versions, false);
        detail_modal.versions_loaded = true;
        detail_modal.versions = vec![ver_sample.clone()];
        detail_modal.select_version(&ver_sample);
        store.project_detail_modal = Some(detail_modal);

        for &(w, h, ppp) in &[
            (800.0_f32, 540.0_f32, 1.0_f32),
            (960.0, 600.0, 1.0),
            (1120.0, 720.0, 1.0),
            (1120.0, 720.0, 1.5),
        ] {
            ctx.set_pixels_per_point(ppp);
            let mut rects = Vec::new();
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
                        apply_theme(c, ThemeMode::Dark);
                        let max_h = (h - 210.0).max(160.0);
                        render_project_detail_modal_with_config(&mut store, &cfg, Some(&inst.id), c, max_h);
                    },
                );
                rects = collect_text_shapes(&out.shapes);
            }
            let title_r = rects.iter().find(|s| s.text.contains("Xaero's Minimap")).unwrap().rect;
            let close_r = rects.iter().find(|s| s.text == "✕ Đóng").unwrap().rect;
            let dl_r = rects.iter().find(|s| s.text.contains("Chỉ tải file về máy")).unwrap().rect;
            let inst_r = rects.iter().find(|s| s.text.contains("Cài vào instance")).unwrap().rect;
            assert!(!title_r.intersects(close_r));
            for (name, r) in [("✕ Đóng", close_r), ("Chỉ tải", dl_r), ("Cài vào instance", inst_r)] {
                assert!(
                    r.max.x <= w + 1.0 && r.max.y <= h + 1.0,
                    "[{w}x{h} @{ppp}] Detail modal button '{}' clipped: {:?}",
                    name,
                    r
                );
            }
        }

        let plan_modal = InstallPlanModalState::new(
            ContentKind::Mod,
            "xaeros-minimap".into(),
            "Xaero's Minimap".into(),
            ver_sample.clone(),
            ver_sample.files[0].clone(),
            inst.id.clone(),
        );
        store.install_plan_modal = Some(plan_modal);
        for &(w, h, ppp) in &[
            (800.0_f32, 540.0_f32, 1.0_f32),
            (960.0, 600.0, 1.0),
            (1120.0, 720.0, 1.5),
        ] {
            ctx.set_pixels_per_point(ppp);
            let mut rects = Vec::new();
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
                        apply_theme(c, ThemeMode::Light);
                        let max_h = (h - 210.0).max(160.0);
                        render_install_plan_modal_with_config(&mut store, &cfg, c, max_h);
                    },
                );
                rects = collect_text_shapes(&out.shapes);
            }
            let close_r = rects.iter().find(|s| s.text == "✕ Đóng").unwrap().rect;
            let dl_r = rects.iter().find(|s| s.text.contains("Chỉ tải file về máy")).unwrap().rect;
            assert!(close_r.max.x <= w + 1.0 && close_r.max.y <= h + 1.0);
            assert!(dl_r.max.x <= w + 1.0 && dl_r.max.y <= h + 1.0);
        }

        let _ = fs::remove_dir_all(&base);
    }
}
