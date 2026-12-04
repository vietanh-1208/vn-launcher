use md5::{Digest, Md5};
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UiLanguage {
    #[default]
    Vi,
    En,
}

impl UiLanguage {
    pub fn label(&self) -> &'static str {
        match self {
            UiLanguage::Vi => "Tiếng Việt",
            UiLanguage::En => "English",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum OptimizationProfile {
    #[default]
    Auto,
    Low,
    Balanced,
    High,
}

impl OptimizationProfile {
    pub fn label(&self) -> &'static str {
        match self {
            OptimizationProfile::Auto => crate::ui::tr("Tự động theo máy", "Auto"),
            OptimizationProfile::Low => crate::ui::tr("Máy yếu (Potato PC)", "Low (Potato PC)"),
            OptimizationProfile::Balanced => crate::ui::tr("Tầm trung (Balanced)", "Balanced"),
            OptimizationProfile::High => crate::ui::tr("Máy khỏe (High-End)", "High-End"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ModLoader {
    Vanilla,
    Fabric,
    NeoForge,
    Forge,
}

impl ModLoader {
    pub fn label(&self) -> &'static str {
        match self {
            ModLoader::Vanilla => "Vanilla",
            ModLoader::Fabric => "Fabric",
            ModLoader::NeoForge => "NeoForge",
            ModLoader::Forge => "Forge",
        }
    }

    pub fn modrinth_slug(&self) -> &'static str {
        match self {
            ModLoader::Fabric => "fabric",
            ModLoader::NeoForge => "neoforge",
            ModLoader::Forge => "forge",
            ModLoader::Vanilla => "vanilla",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ServerEntry {
    pub name: String,
    pub address: String,
}

fn default_ram() -> u32 {
    recommended_ram_mb()
}
fn default_lod() -> u32 {
    256
}
fn default_width() -> u32 {
    1280
}
fn default_height() -> u32 {
    720
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstanceConfig {
    pub id: String,
    pub name: String,
    pub mc_version: String,
    pub loader: ModLoader,
    #[serde(default)]
    pub loader_version: Option<String>,
    #[serde(default = "default_ram")]
    pub ram_mb: u32,
    /// Distant Horizons LOD radius (only used when Distant Horizons is installed)
    #[serde(default = "default_lod")]
    pub lod_render_distance: u32,
    #[serde(default)]
    pub use_zgc: bool,
    #[serde(default)]
    pub custom_jvm_args: String,
    #[serde(default)]
    pub java_path: String,
    #[serde(default)]
    pub quick_join_server: String,
    #[serde(default = "default_width")]
    pub window_width: u32,
    #[serde(default = "default_height")]
    pub window_height: u32,
    #[serde(default)]
    pub fullscreen: bool,
    /// Optional custom directory where this version's game files are stored
    #[serde(default)]
    pub custom_game_dir: String,
    #[serde(default)]
    pub optimization_profile: OptimizationProfile,
    /// Optional fixed account ID bound specifically to this instance/tab (overrides sidebar active account)
    #[serde(default)]
    pub bound_account_id: Option<String>,
    /// Enables ultra-light AFK/multi-tab mode (UseSerialGC + minimal options.txt + small window)
    #[serde(default)]
    pub afk_mode: bool,
}

/// Recommended heap RAM in MB for AFK/multi-tab launches based on MC version and loader.
pub fn recommended_afk_ram_mb(mc_version: &str, loader: ModLoader) -> u32 {
    let is_120_plus = if let Some(rest) = mc_version.strip_prefix("1.") {
        rest.split('.').next().and_then(|m| m.parse::<u32>().ok()).unwrap_or(0) >= 20
    } else {
        true
    };
    if is_120_plus || matches!(loader, ModLoader::Forge | ModLoader::NeoForge) {
        1536
    } else {
        1280
    }
}

pub fn make_readable_folder_id(name: &str, mc_version: &str, loader: ModLoader) -> String {
    let clean_name: String = name
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '/' | '\\' | '|' | '?' | '*' => '-',
            _ if c.is_control() => ' ',
            _ => c,
        })
        .collect::<String>()
        .trim()
        .trim_matches('.')
        .to_string();
    let base = if clean_name.is_empty() {
        format!("Minecraft {}", mc_version)
    } else {
        clean_name
    };
    let loader_str = loader.label();
    if base.contains(mc_version) && base.to_lowercase().contains(&loader_str.to_lowercase()) {
        base
    } else if base.contains(mc_version) {
        format!("{} ({})", base, loader_str)
    } else {
        format!("{} ({} - {})", base, mc_version, loader_str)
    }
}

impl InstanceConfig {
    pub fn new(name: &str, mc_version: &str, loader: ModLoader) -> Self {
        Self {
            id: make_readable_folder_id(name, mc_version, loader),
            name: name.to_string(),
            mc_version: mc_version.to_string(),
            loader,
            loader_version: None,
            ram_mb: recommended_ram_mb(),
            lod_render_distance: default_lod(),
            use_zgc: false,
            custom_jvm_args: String::new(),
            java_path: String::new(),
            quick_join_server: String::new(),
            window_width: default_width(),
            window_height: default_height(),
            fullscreen: false,
            custom_game_dir: String::new(),
            optimization_profile: OptimizationProfile::Auto,
            bound_account_id: None,
            afk_mode: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum ThemeMode {
    Light,
    Dark,
    #[default]
    System,
}

impl ThemeMode {
    pub fn label(&self) -> &'static str {
        match self {
            ThemeMode::Light => crate::ui::tr("Sáng", "Light"),
            ThemeMode::Dark => crate::ui::tr("Tối", "Dark"),
            ThemeMode::System => crate::ui::tr("Theo hệ thống", "System"),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LauncherConfig {
    #[serde(default)]
    pub config_version: u32,
    #[serde(default)]
    pub theme_mode: ThemeMode,
    /// Legacy field (migrated into the account store)
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub portable_mode: bool,
    /// User-chosen root folder for game files (instances, shared, runtimes)
    #[serde(default)]
    pub custom_data_dir: String,
    #[serde(default)]
    pub custom_java_path: String,
    #[serde(default)]
    pub selected_instance_id: String,
    #[serde(default)]
    pub instances: Vec<InstanceConfig>,
    #[serde(default)]
    pub saved_servers: Vec<ServerEntry>,
    #[serde(default)]
    pub minimize_on_play: bool,
    #[serde(default)]
    pub show_snapshots: bool,
    /// Azure application (client) ID used for Microsoft sign-in
    #[serde(default)]
    pub ms_client_id: String,
    #[serde(default)]
    pub window_width: Option<f32>,
    #[serde(default)]
    pub window_height: Option<f32>,
    #[serde(default)]
    pub window_x: Option<f32>,
    #[serde(default)]
    pub window_y: Option<f32>,
    #[serde(default)]
    pub motion_reduced: bool,
    #[serde(default)]
    pub ui_sound_enabled: bool,
    #[serde(default = "default_ui_sound_volume")]
    pub ui_sound_volume: f32,
    #[serde(default)]
    pub ui_language: UiLanguage,
    #[serde(skip)]
    pub last_save_error: Option<String>,
}

fn default_ui_sound_volume() -> f32 {
    0.85
}

pub const CONFIG_VERSION: u32 = 2;

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct ConfigLoadReport {
    pub path: PathBuf,
    pub existed: bool,
    pub broken_backup_path: Option<PathBuf>,
    pub load_error: Option<String>,
    pub save_warning: Option<String>,
}

/// Validates persisted window geometry (`x`, `y`, `width`, `height`), rejecting non-finite values,
/// Windows minimized sentinels (`-32000`), extreme offscreen coordinates, and non-positive/too-small sizes.
#[allow(dead_code)]
pub fn sanitize_window_bounds(x: f32, y: f32, w: f32, h: f32) -> Option<(f32, f32, f32, f32)> {
    if !x.is_finite() || !y.is_finite() || !w.is_finite() || !h.is_finite() {
        return None;
    }
    if x <= -16000.0 || y <= -16000.0 || x >= 32000.0 || y >= 32000.0 {
        return None;
    }
    if w <= 0.0 || h <= 0.0 || w < 64.0 || h < 64.0 || w > 16384.0 || h > 16384.0 {
        return None;
    }
    Some((x, y, w, h))
}

impl Default for LauncherConfig {
    fn default() -> Self {
        Self {
            config_version: CONFIG_VERSION,
            theme_mode: ThemeMode::System,
            username: String::new(),
            portable_mode: false,
            custom_data_dir: String::new(),
            custom_java_path: String::new(),
            selected_instance_id: String::new(),
            instances: Vec::new(),
            saved_servers: vec![ServerEntry {
                name: crate::branding::pinned_server_name(),
                address: crate::branding::pinned_server_address(),
            }],
            minimize_on_play: false,
            show_snapshots: false,
            ms_client_id: String::new(),
            window_width: None,
            window_height: None,
            window_x: None,
            window_y: None,
            motion_reduced: false,
            ui_sound_enabled: false,
            ui_sound_volume: default_ui_sound_volume(),
            ui_language: UiLanguage::Vi,
            last_save_error: None,
        }
    }
}

impl LauncherConfig {
    pub fn exe_dir() -> PathBuf {
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.to_path_buf()))
            .or_else(|| std::env::current_dir().ok())
            .unwrap_or_else(|| PathBuf::from("."))
    }

    pub fn default_appdata_data_dir() -> PathBuf {
        dirs::data_dir()
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(Self::exe_dir)
            .join(".vn_launcher")
    }

    /// Normalizes a user-supplied or persisted directory path using `std::path` APIs:
    /// - Converts bare Windows drive prefixes like `"E:"` into rooted `"E:\\"` so `.join(...)`
    ///   never produces drive-relative paths (`"E:runtimes"`, `"E:instances"`, `"E:shared"`).
    /// - Resolves any other relative path via `std::path::absolute`.
    /// - Preserves drive roots (`E:\`), subdirectories, spaces, Vietnamese characters, and UNC paths.
    pub fn normalize_data_dir(raw: &Path) -> PathBuf {
        let trimmed = raw.to_string_lossy().trim().to_string();
        if trimmed.is_empty() {
            return PathBuf::new();
        }
        let candidate = PathBuf::from(&trimmed);
        #[cfg(windows)]
        {
            use std::path::Component;
            let comps: Vec<Component<'_>> = candidate.components().collect();
            if let Some(Component::Prefix(prefix)) = comps.first() {
                if comps.len() == 1 {
                    let mut rooted = prefix.as_os_str().to_os_string();
                    rooted.push(std::path::MAIN_SEPARATOR_STR);
                    return PathBuf::from(rooted);
                }
                if !matches!(comps.get(1), Some(Component::RootDir)) {
                    return std::path::absolute(&candidate).unwrap_or(candidate);
                }
            }
        }
        if candidate.is_absolute() {
            candidate
        } else {
            std::path::absolute(&candidate).unwrap_or(candidate)
        }
    }

    pub fn base_data_dir(&self) -> PathBuf {
        if !self.custom_data_dir.trim().is_empty() {
            Self::normalize_data_dir(Path::new(self.custom_data_dir.trim()))
        } else if self.portable_mode {
            Self::exe_dir().join("vn_launcher_data")
        } else {
            Self::default_appdata_data_dir()
        }
    }

    pub fn config_file_path() -> PathBuf {
        let portable_cfg = Self::exe_dir().join("vn_launcher_config.json");
        if portable_cfg.exists() {
            return portable_cfg;
        }
        let dir = dirs::config_dir()
            .or_else(dirs::data_local_dir)
            .unwrap_or_else(Self::exe_dir)
            .join("VNLauncher");
        let _ = fs::create_dir_all(&dir);
        dir.join("vn_launcher_config.json")
    }

    pub fn load() -> Self {
        Self::load_with_report().0
    }

    pub fn load_with_report() -> (Self, ConfigLoadReport) {
        let path = Self::config_file_path();
        Self::load_with_report_from_path(&path)
    }

    pub fn load_with_report_from_path(path: &std::path::Path) -> (Self, ConfigLoadReport) {
        let mut report = ConfigLoadReport {
            path: path.to_path_buf(),
            existed: path.is_file(),
            broken_backup_path: None,
            load_error: None,
            save_warning: None,
        };

        let mut cfg = match fs::read_to_string(path) {
            Ok(raw) => match serde_json::from_str::<LauncherConfig>(&raw) {
                Ok(parsed) => parsed,
                Err(parse_err) => {
                    report.load_error = Some(format!(
                        "Tệp cấu hình hỏng ({}): {}",
                        path.display(),
                        parse_err
                    ));
                    // Never silently lose the user's config: keep a copy before writing defaults
                    let backup = path.with_extension("json.broken");
                    match fs::copy(path, &backup) {
                        Ok(_) => report.broken_backup_path = Some(backup),
                        Err(copy_err) => {
                            report.save_warning = Some(format!(
                                "Không thể sao lưu cấu hình hỏng tới {}: {}",
                                backup.display(),
                                copy_err
                            ));
                        }
                    }
                    LauncherConfig::default()
                }
            },
            Err(read_err) => {
                if report.existed {
                    report.load_error = Some(format!(
                        "Không đọc được cấu hình ({}): {}",
                        path.display(),
                        read_err
                    ));
                }
                LauncherConfig::default()
            }
        };

        if cfg.config_version < CONFIG_VERSION {
            // Migrate v1 configs: friendlier names & safe RAM for the user's PC
            let safe_ram = recommended_ram_mb();
            for inst in &mut cfg.instances {
                if inst.name.contains("VN Ultra") || inst.name.starts_with('⚡') {
                    inst.name = format!("Minecraft {} ({})", inst.mc_version, inst.loader.label());
                }
                if inst.ram_mb > safe_ram {
                    inst.ram_mb = safe_ram;
                }
                if inst.lod_render_distance == 0 || (safe_ram <= 4096 && inst.lod_render_distance > default_lod()) {
                    inst.lod_render_distance = default_lod();
                }
            }
            cfg.config_version = CONFIG_VERSION;
        }
        if !cfg.custom_data_dir.trim().is_empty() {
            cfg.custom_data_dir = Self::normalize_data_dir(Path::new(cfg.custom_data_dir.trim()))
                .to_string_lossy()
                .to_string();
        }
        for inst in &mut cfg.instances {
            if !inst.custom_game_dir.trim().is_empty() {
                inst.custom_game_dir =
                    Self::normalize_data_dir(Path::new(inst.custom_game_dir.trim()))
                        .to_string_lossy()
                        .to_string();
            }
        }
        cfg.migrate_readable_folder_names();
        cfg.ensure_pinned_server_first();
        if let Err(e) = cfg.save_to_path_tracked(path) {
            let msg = match report.save_warning.take() {
                Some(prev) => format!("{}; {}", prev, e),
                None => e,
            };
            report.save_warning = Some(msg);
        }
        (cfg, report)
    }

    /// Always pins the official server at index 0 and deduplicates any clones.
    pub fn ensure_pinned_server_first(&mut self) {
        let pinned_name = crate::branding::pinned_server_name();
        let pinned_addr = crate::branding::pinned_server_address();
        self.saved_servers
            .retain(|s| !crate::branding::is_pinned_server_address(&s.address));
        self.saved_servers.insert(
            0,
            ServerEntry {
                name: pinned_name,
                address: pinned_addr,
            },
        );
    }

    /// Removes a user-added server entry, refusing removal of index 0 or the official pinned server.
    pub fn remove_user_server(&mut self, index: usize) -> bool {
        self.ensure_pinned_server_first();
        if index == 0 || index >= self.saved_servers.len() {
            return false;
        }
        if crate::branding::is_pinned_server_address(&self.saved_servers[index].address) {
            return false;
        }
        self.saved_servers.remove(index);
        true
    }

    pub fn unique_folder_id(&self, name: &str, mc_version: &str, loader: ModLoader, ignore_id: Option<&str>) -> String {
        let base = make_readable_folder_id(name, mc_version, loader);
        let mut candidate = base.clone();
        let mut idx = 2u32;
        loop {
            let taken_in_cfg = self
                .instances
                .iter()
                .any(|i| Some(i.id.as_str()) != ignore_id && i.id.eq_ignore_ascii_case(&candidate));
            let dir_exists = Some(candidate.as_str()) != ignore_id && self.instance_dir(&candidate).exists();
            if !taken_in_cfg && !dir_exists {
                return candidate;
            }
            candidate = format!("{} - {}", base, idx);
            idx += 1;
        }
    }

    pub fn migrate_readable_folder_names(&mut self) {
        let count = self.instances.len();
        for i in 0..count {
            let old_id = self.instances[i].id.clone();
            if self.instances[i].afk_mode || old_id.starts_with("afk_") {
                continue;
            }
            let desired = self.unique_folder_id(
                &self.instances[i].name,
                &self.instances[i].mc_version,
                self.instances[i].loader,
                Some(&old_id),
            );
            if old_id == desired {
                continue;
            }
            // Automatically rename timestamp-style `inst-...` folders (or whenever desired differs and rename succeeds)
            let old_dir = self.instance_dir(&old_id);
            let new_dir = self.instance_dir(&desired);
            let renamed_ok = if old_dir.exists() {
                !new_dir.exists() && fs::rename(&old_dir, &new_dir).is_ok()
            } else {
                true
            };
            if renamed_ok {
                if self.selected_instance_id == old_id {
                    self.selected_instance_id = desired.clone();
                }
                self.instances[i].id = desired;
            }
        }
    }

    pub fn save(&self) -> Result<(), String> {
        self.save_to_path(&Self::config_file_path())
    }

    #[allow(dead_code)]
    pub fn save_tracked(&mut self) -> Result<(), String> {
        let path = Self::config_file_path();
        self.save_to_path_tracked(&path)
    }

    pub fn save_to_path_tracked(&mut self, path: &std::path::Path) -> Result<(), String> {
        let res = self.save_to_path(path);
        self.last_save_error = res.as_ref().err().cloned();
        res
    }

    pub fn save_to_path(&self, path: &std::path::Path) -> Result<(), String> {
        let pinned_name = crate::branding::pinned_server_name();
        let pinned_addr = crate::branding::pinned_server_address();
        let needs_fix = self
            .saved_servers
            .first()
            .map(|s| s.name != pinned_name || !s.address.eq_ignore_ascii_case(&pinned_addr))
            .unwrap_or(true)
            || self
                .saved_servers
                .iter()
                .skip(1)
                .any(|s| crate::branding::is_pinned_server_address(&s.address));
        let json = if needs_fix {
            let mut canonical = self.clone();
            canonical.ensure_pinned_server_first();
            serde_json::to_string_pretty(&canonical).map_err(|e| e.to_string())?
        } else {
            serde_json::to_string_pretty(self).map_err(|e| e.to_string())?
        };
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                if let Err(e) = fs::create_dir_all(parent) {
                    return Err(format!(
                        "Không tạo được thư mục cấu hình ({}): {}",
                        parent.display(),
                        e
                    ));
                }
            }
        }
        fs::write(path, json)
            .map_err(|e| format!("Không ghi được tệp cấu hình ({}): {}", path.display(), e))
    }

    pub fn shared_dir(&self) -> PathBuf {
        self.base_data_dir().join("shared")
    }

    pub fn runtimes_dir(&self) -> PathBuf {
        self.base_data_dir().join("runtimes")
    }

    pub fn instances_dir(&self) -> PathBuf {
        self.base_data_dir().join("instances")
    }

    pub fn instance_dir(&self, instance_id: &str) -> PathBuf {
        if let Some(inst) = self.instances.iter().find(|i| i.id == instance_id) {
            if !inst.custom_game_dir.trim().is_empty() {
                return Self::normalize_data_dir(Path::new(inst.custom_game_dir.trim()));
            }
        }
        self.instances_dir().join(instance_id)
    }

    pub fn instance_game_dir(&self, instance_id: &str) -> PathBuf {
        if let Some(inst) = self.instances.iter().find(|i| i.id == instance_id) {
            if !inst.custom_game_dir.trim().is_empty() {
                let custom = Self::normalize_data_dir(Path::new(inst.custom_game_dir.trim()));
                return if custom.file_name().and_then(|n| n.to_str()) == Some(".minecraft") {
                    custom
                } else {
                    custom.join(".minecraft")
                };
            }
        }
        self.instance_dir(instance_id).join(".minecraft")
    }
}

/// Standard Minecraft offline-mode UUID (v3 of "OfflinePlayer:<name>")
pub fn generate_offline_uuid(username: &str) -> String {
    let mut hasher = Md5::new();
    hasher.update(format!("OfflinePlayer:{}", username).as_bytes());
    let mut b: [u8; 16] = hasher.finalize().into();
    b[6] = (b[6] & 0x0f) | 0x30;
    b[8] = (b[8] & 0x3f) | 0x80;
    format!(
        "{:02x}{:02x}{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}-{:02x}{:02x}{:02x}{:02x}{:02x}{:02x}",
        b[0], b[1], b[2], b[3], b[4], b[5], b[6], b[7], b[8], b[9], b[10], b[11], b[12], b[13], b[14], b[15]
    )
}

/// Total physical RAM of this PC in MB
pub fn total_ram_mb() -> u64 {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::SystemInformation::{GlobalMemoryStatusEx, MEMORYSTATUSEX};
        let mut m: MEMORYSTATUSEX = std::mem::zeroed();
        m.dwLength = std::mem::size_of::<MEMORYSTATUSEX>() as u32;
        if GlobalMemoryStatusEx(&mut m) != 0 {
            return m.ullTotalPhys / (1024 * 1024);
        }
    }
    #[cfg(not(windows))]
    {
        let mut sys = sysinfo::System::new();
        sys.refresh_memory();
        let mb = sys.total_memory() / (1024 * 1024);
        if mb > 0 {
            return mb;
        }
    }
    8192
}

/// Safe RAM for Minecraft: leaves enough memory for Windows so the game never swaps to disk
pub fn recommended_ram_mb() -> u32 {
    let total = total_ram_mb();
    if total <= 4_600 {
        1536
    } else if total <= 6_600 {
        2048
    } else if total <= 8_700 {
        3072
    } else if total <= 12_700 {
        4096
    } else if total <= 16_700 {
        6144
    } else {
        8192
    }
}

pub fn max_ram_mb() -> u32 {
    let total = total_ram_mb() as u32;
    total.saturating_sub(2560).max(1536)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_ram_bounds() {
        assert!(max_ram_mb() >= 1536);
        assert!(recommended_ram_mb() <= max_ram_mb());
    }

    #[test]
    fn test_v25x_to_v260_migration_preserves_accounts_instances_saves_and_settings() {
        let legacy_v251_json = r#"{
            "config_version": 2,
            "username": "LegacyPlayer",
            "portable_mode": false,
            "custom_data_dir": "D:\\Games\\VNData",
            "custom_java_path": "",
            "selected_instance_id": "nightfall-forge",
            "instances": [
                {
                    "id": "nightfall-forge",
                    "name": "Nightfall",
                    "mc_version": "1.20.1",
                    "loader": "Forge",
                    "ram_mb": 6144,
                    "lod_render_distance": 128,
                    "use_zgc": false,
                    "custom_jvm_args": "",
                    "java_path": "",
                    "quick_join_server": "",
                    "window_width": 1280,
                    "window_height": 720,
                    "fullscreen": false,
                    "custom_game_dir": "",
                    "optimization_profile": "High"
                },
                {
                    "id": "modern-fabric",
                    "name": "Survival 1.21.11",
                    "mc_version": "1.21.11",
                    "loader": "Fabric"
                }
            ],
            "saved_servers": [
                { "name": "NGV SMP", "address": "ngvsmp.asia:25616" }
            ],
            "minimize_on_play": true,
            "show_snapshots": false,
            "ms_client_id": "11111111-2222-3333-4444-555555555555"
        }"#;
        let migrated: LauncherConfig = serde_json::from_str(legacy_v251_json).unwrap();
        assert_eq!(migrated.theme_mode, ThemeMode::System);
        assert_eq!(migrated.selected_instance_id, "nightfall-forge");
        assert_eq!(migrated.instances.len(), 2);
        assert_eq!(migrated.instances[0].loader, ModLoader::Forge);
        assert_eq!(migrated.instances[0].ram_mb, 6144);
        assert_eq!(migrated.instances[1].mc_version, "1.21.11");
        assert_eq!(migrated.custom_data_dir, "D:\\Games\\VNData");
        assert!(migrated.minimize_on_play);
        assert_eq!(migrated.saved_servers[0].address, "ngvsmp.asia:25616");

        let legacy_accounts_json = r#"{
            "active_id": "acc1",
            "accounts": [
                {
                    "id": "acc1",
                    "username": "Vanh25",
                    "kind": "Offline",
                    "uuid": "00000000-0000-3000-8000-000000000001",
                    "offline_skin": "C:\\Users\\Vanh\\AppData\\Roaming\\VNLauncher\\skins\\Vanh25.png"
                }
            ]
        }"#;
        let store: crate::auth::AccountStore = serde_json::from_str(legacy_accounts_json).unwrap();
        assert_eq!(store.active_id.as_deref(), Some("acc1"));
        assert_eq!(store.accounts.len(), 1);
        assert_eq!(store.accounts[0].username, "Vanh25");
        assert!(store.accounts[0].offline_skin.ends_with("Vanh25.png"));
    }

    #[test]
    fn test_clean_fresh_install_config_has_empty_state() {
        let default_cfg = LauncherConfig::default();
        assert!(default_cfg.instances.is_empty());
        assert!(default_cfg.selected_instance_id.is_empty());
        assert!(default_cfg.username.is_empty());

        // Matches initial config JSON written by installer_wizard.cs on clean systems
        let installer_init_json = r#"{
  "config_version": 2,
  "username": "",
  "portable_mode": false,
  "custom_data_dir": "",
  "custom_java_path": "",
  "selected_instance_id": "",
  "instances": [],
  "saved_servers": [],
  "minimize_on_play": false,
  "show_snapshots": false,
  "ms_client_id": ""
}"#;
        let parsed: LauncherConfig = serde_json::from_str(installer_init_json).unwrap();
        assert!(parsed.instances.is_empty());
        assert!(parsed.selected_instance_id.is_empty());
        assert!(parsed.saved_servers.is_empty());

        let empty_accounts = crate::auth::AccountStore::default();
        assert!(empty_accounts.accounts.is_empty());
        assert!(empty_accounts.active_id.is_none());
    }

    #[test]
    fn test_pinned_server_always_first_and_non_deletable() {
        let mut cfg = LauncherConfig::default();
        cfg.saved_servers = vec![
            ServerEntry {
                name: "Other Server".into(),
                address: "play.example.com".into(),
            },
            ServerEntry {
                name: "Tampered Name".into(),
                address: "NGVSMP.ASIA:25616".into(),
            },
        ];
        cfg.ensure_pinned_server_first();
        assert_eq!(cfg.saved_servers[0].name, "NGV SMP");
        assert_eq!(cfg.saved_servers[0].address, "ngvsmp.asia:25616");
        assert_eq!(cfg.saved_servers.len(), 2);
        assert_eq!(cfg.saved_servers[1].address, "play.example.com");

        // Index 0 cannot be removed
        assert!(!cfg.remove_user_server(0));
        assert_eq!(cfg.saved_servers[0].address, "ngvsmp.asia:25616");

        // Index 1 CAN be removed cleanly
        assert!(cfg.remove_user_server(1));
        assert_eq!(cfg.saved_servers.len(), 1);
        assert_eq!(cfg.saved_servers[0].address, "ngvsmp.asia:25616");
    }

    #[test]
    fn test_sanitize_window_bounds_rejects_sentinels_nan_and_non_positive() {
        assert_eq!(
            sanitize_window_bounds(120.0, 80.0, 1120.0, 720.0),
            Some((120.0, 80.0, 1120.0, 720.0))
        );
        // Negative coordinates from a left secondary monitor are valid unless extreme sentinel
        assert_eq!(
            sanitize_window_bounds(-1200.0, 100.0, 1120.0, 720.0),
            Some((-1200.0, 100.0, 1120.0, 720.0))
        );
        // Windows minimized sentinel (-32000) & extreme values
        assert_eq!(sanitize_window_bounds(-32000.0, -32000.0, 1120.0, 720.0), None);
        assert_eq!(sanitize_window_bounds(40000.0, 100.0, 1120.0, 720.0), None);
        // Non-finite
        assert_eq!(sanitize_window_bounds(f32::NAN, 0.0, 1120.0, 720.0), None);
        assert_eq!(sanitize_window_bounds(0.0, f32::INFINITY, 1120.0, 720.0), None);
        assert_eq!(sanitize_window_bounds(0.0, 0.0, f32::NAN, 720.0), None);
        // Non-positive or tiny sizes
        assert_eq!(sanitize_window_bounds(0.0, 0.0, 0.0, 720.0), None);
        assert_eq!(sanitize_window_bounds(0.0, 0.0, 1120.0, -10.0), None);
        assert_eq!(sanitize_window_bounds(0.0, 0.0, 32.0, 32.0), None);
    }

    #[test]
    fn test_load_with_report_backs_up_broken_json_and_tracks_defaults_and_save_errors() {
        let dir = std::env::temp_dir().join(format!("vn_cfg_diag_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();

        let cfg_path = dir.join("vn_launcher_config.json");
        fs::write(&cfg_path, "{ broken json !!!").unwrap();

        let (cfg, report) = LauncherConfig::load_with_report_from_path(&cfg_path);
        assert!(report.existed);
        assert!(report.load_error.is_some());
        assert_eq!(
            report.broken_backup_path.as_deref(),
            Some(dir.join("vn_launcher_config.json.broken").as_path())
        );
        assert!(dir.join("vn_launcher_config.json.broken").is_file());
        assert!(!cfg.motion_reduced);
        assert!(!cfg.ui_sound_enabled);
        assert!(cfg.last_save_error.is_none());
        assert!(report.save_warning.is_none());

        // Legacy JSON without motion_reduced / ui_sound_enabled deserializes with both false
        let legacy_json = r#"{"config_version":2,"username":"TestUser"}"#;
        let parsed: LauncherConfig = serde_json::from_str(legacy_json).unwrap();
        assert!(!parsed.motion_reduced);
        assert!(!parsed.ui_sound_enabled);

        // Unwritable path (parent is a regular file) surfaces save_warning and last_save_error
        let file_blocker = dir.join("not_a_dir");
        fs::write(&file_blocker, "blocker").unwrap();
        let blocked_cfg_path = file_blocker.join("vn_launcher_config.json");
        let (blocked_cfg, blocked_rep) = LauncherConfig::load_with_report_from_path(&blocked_cfg_path);
        assert!(blocked_rep.save_warning.is_some());
        assert!(blocked_cfg.last_save_error.is_some());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn test_normalize_data_dir_drive_root_spaces_and_vietnamese() {
        let mut cfg = LauncherConfig::default();

        // 1. Bare Windows drive prefix ("E:") must become rooted ("E:\"), never drive-relative "E:runtimes"
        cfg.custom_data_dir = "E:".to_string();
        assert_eq!(cfg.base_data_dir(), PathBuf::from(r"E:\"));
        assert!(cfg.base_data_dir().is_absolute());
        assert_eq!(cfg.runtimes_dir(), PathBuf::from(r"E:\runtimes"));
        assert_eq!(cfg.instances_dir(), PathBuf::from(r"E:\instances"));
        assert_eq!(cfg.shared_dir(), PathBuf::from(r"E:\shared"));

        // 2. Drive root with backslash ("E:\") stays rooted
        cfg.custom_data_dir = r"E:\".to_string();
        assert_eq!(cfg.base_data_dir(), PathBuf::from(r"E:\"));
        assert_eq!(cfg.shared_dir(), PathBuf::from(r"E:\shared"));

        // 3. Subdirectory with spaces
        cfg.custom_data_dir = r"E:\Games Folder\VN Launcher".to_string();
        assert_eq!(cfg.base_data_dir(), PathBuf::from(r"E:\Games Folder\VN Launcher"));
        assert!(cfg.base_data_dir().is_absolute());
        assert_eq!(
            cfg.shared_dir(),
            PathBuf::from(r"E:\Games Folder\VN Launcher\shared")
        );

        // 4. Subdirectory with Vietnamese accents & spaces
        cfg.custom_data_dir = r"E:\Dữ liệu game\Phiên bản Việt".to_string();
        assert_eq!(
            cfg.base_data_dir(),
            PathBuf::from(r"E:\Dữ liệu game\Phiên bản Việt")
        );
        assert!(cfg.base_data_dir().is_absolute());
        assert_eq!(
            cfg.runtimes_dir(),
            PathBuf::from(r"E:\Dữ liệu game\Phiên bản Việt\runtimes")
        );

        // 5. UNC path must remain intact
        cfg.custom_data_dir = r"\\server\share\VN Launcher".to_string();
        assert_eq!(
            cfg.base_data_dir(),
            PathBuf::from(r"\\server\share\VN Launcher")
        );
        assert!(cfg.base_data_dir().is_absolute());
        assert_eq!(
            cfg.shared_dir(),
            PathBuf::from(r"\\server\share\VN Launcher\shared")
        );
    }

    #[test]
    fn test_legacy_config_with_vn_ape_fields_loads_cleanly_and_preserves_settings() {
        let json_with_vn_ape = r#"{
            "config_version": 2,
            "theme_mode": "dark",
            "username": "Steve",
            "custom_data_dir": "E:\\MinecraftVN",
            "custom_java_path": "E:\\Java21\\bin\\java.exe",
            "minimize_on_play": true,
            "ui_language": "En",
            "vn_ape": {
                "schema_version": 1,
                "enabled": true,
                "auto_ram_budget": true,
                "idle_launcher_on_play": true,
                "local_metrics_enabled": true,
                "gc_log_enabled": true
            },
            "instances": [
                {
                    "id": "inst-1",
                    "name": "Survival 1.21.11",
                    "mc_version": "1.21.11",
                    "loader": "Fabric",
                    "ram_mb": 4096,
                    "custom_jvm_args": "-XX:+UseG1GC"
                }
            ]
        }"#;
        let cfg: LauncherConfig = serde_json::from_str(json_with_vn_ape)
            .expect("Config containing legacy vn_ape block must still deserialize cleanly");
        assert_eq!(cfg.username, "Steve");
        assert_eq!(cfg.custom_data_dir, r"E:\MinecraftVN");
        assert_eq!(cfg.custom_java_path, r"E:\Java21\bin\java.exe");
        assert!(cfg.minimize_on_play);
        assert_eq!(cfg.ui_language, UiLanguage::En);
        assert_eq!(cfg.instances.len(), 1);
        assert_eq!(cfg.instances[0].ram_mb, 4096);
        assert_eq!(cfg.instances[0].custom_jvm_args, "-XX:+UseG1GC");
    }
}
