use crate::mojang::download_file_verified;
use rayon::prelude::*;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const API: &str = "https://api.modrinth.com/v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentKind {
    Mod,
    ResourcePack,
    Shader,
    Modpack,
}

impl ContentKind {
    pub fn label(&self) -> &'static str {
        match self {
            ContentKind::Mod => "Mod",
            ContentKind::ResourcePack => "Gói tài nguyên",
            ContentKind::Shader => "Shader",
            ContentKind::Modpack => "Modpack",
        }
    }
    pub fn project_type(&self) -> &'static str {
        match self {
            ContentKind::Mod => "mod",
            ContentKind::ResourcePack => "resourcepack",
            ContentKind::Shader => "shader",
            ContentKind::Modpack => "modpack",
        }
    }
    pub fn folder(&self) -> &'static str {
        match self {
            ContentKind::Mod => "mods",
            ContentKind::ResourcePack => "resourcepacks",
            ContentKind::Shader => "shaderpacks",
            ContentKind::Modpack => "modpacks",
        }
    }
    pub fn file_ext(&self) -> &'static str {
        match self {
            ContentKind::Mod => "jar",
            ContentKind::Modpack => "mrpack",
            _ => "zip",
        }
    }
}

/// Full 20-mod Ultra-FPS suite for all Minecraft versions (1.16.5 -> 26.3+)
/// (Bobby / Distant Horizons 1024-chunk mods are NOT auto-installed here; they are optional 1-click downloads on the Home tab)
pub const FPS_PACK: &[(&str, &str)] = &[
    ("fabric-api", "Fabric API – Thư viện nền tảng bắt buộc"),
    ("sodium", "Sodium – Tăng 300–500% FPS & tối ưu render GPU"),
    ("lithium", "Lithium – Tối ưu vật lý, AI quái & chunk tick"),
    ("ferrite-core", "FerriteCore – Giảm ~45% lượng RAM tiêu thụ"),
    ("modernfix", "ModernFix – Tăng tốc mở game, giảm RAM sâu & chống tràn bộ nhớ"),
    ("immediatelyfast", "ImmediatelyFast – Tối ưu render GUI, HUD, Entity & Block Entity"),
    ("entityculling", "EntityCulling – Ẩn thực thể/khối bị tường che khuất"),
    ("moreculling", "More Culling – Ẩn mặt khối, lá cây & khung vật phẩm bị khuất"),
    ("badoptimizations", "BadOptimizations – Tối ưu lightmap, bầu trời & các tác vụ thừa"),
    ("noisium", "Noisium – Tăng tốc 30% thuật toán tạo địa hình (Worldgen)"),
    ("krypton", "Krypton – Tối ưu nén gói tin mạng, giảm trễ khi chơi server"),
    ("fast-ip-ping", "Fast IP Ping – Tối ưu kết nối & ping máy chủ tức thì"),
    ("sodium-extra", "Sodium Extra – Tuỳ chỉnh chi tiết sương mù, hạt & hiệu ứng"),
    ("reeses-sodium-options", "Reese's Sodium Options – Giao diện cài đặt đồ hoạ gọn đẹp"),
    ("dynamic-fps", "Dynamic FPS – Tự giảm tải GPU/CPU khi thu nhỏ cửa sổ"),
    ("iris", "Iris Shaders – Hỗ trợ chạy Shader mượt kèm Sodium"),
    ("appleskin", "AppleSkin – Hiển thị độ no & hồi máu của thức ăn"),
    ("simple-voice-chat", "Simple Voice Chat – Nói chuyện bằng Mic trực tiếp trong game (phím V)"),
    ("modmenu", "Mod Menu – Danh sách & chỉnh cài đặt mod trong game"),
];
/// Extra legacy optimization mods automatically included when installing on older MC versions (1.16.5..1.20.4)
pub const LEGACY_EXTRA_MODS: &[(&str, &str)] = &[
    ("indium", "Indium – Tương thích Fabric Rendering API cho Sodium bản cũ"),
    ("lazydfu", "LazyDFU – Tăng tốc khởi động cho Minecraft 1.16–1.19"),
    ("starlight", "Starlight – Tối ưu hệ thống ánh sáng cho Minecraft 1.16–1.20.4"),
];
pub const DH_SLUG: &str = "distanthorizons";
pub const IRIS_SLUG: &str = "iris";

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct FamousMod {
    pub slug: String,
    pub name: String,
    pub desc: String,
}

pub const FAMOUS_MODS_FALLBACK: &[(&str, &str, &str)] = &[
    ("jei", "Just Enough Items (JEI)", "Xem công thức chế tạo, nấu chảy & cách kiếm mọi vật phẩm"),
    ("xaeros-minimap", "Xaero's Minimap", "Bản đồ nhỏ góc màn hình, đánh dấu toạ độ nhà & chỗ chết"),
    ("xaeros-world-map", "Xaero's World Map", "Bản đồ thế giới toàn cảnh (bấm M) đồng bộ với Minimap"),
    ("jade", "Jade (WAILA)", "Chỉ tâm vào khối, rương hoặc quái là hiện tên & lượng máu"),
    ("zoomify", "Zoomify", "Phóng to tầm nhìn mượt mà (phím C) thay thế OptiFine Zoom"),
    ("continuity", "Continuity", "Nối liền viền kính & khối giống hệt OptiFine"),
    ("lambdynamiclights", "LambDynamicLights", "Cầm đuốc trên tay hoặc ném ra đất là tự phát sáng xung quanh"),
    ("mouse-tweaks", "Mouse Tweaks", "Giữ & kéo chuột chuyển đồ siêu nhanh trong rương/túi đồ"),
    ("item-scroller", "Item Scroller", "Lăn con lăn chuột để chuyển hoặc chế tạo hàng loạt vật phẩm"),
    ("3dskinlayers", "3D Skin Layers", "Biến lớp áo khoác, mũ, tóc của Skin thành khối nổi 3D cực đẹp"),
    ("not-enough-animations", "Not Enough Animations", "Thêm hoạt ảnh ăn uống, chèo thuyền, cầm bản đồ thật hơn"),
    ("visuality", "Visuality", "Hiệu ứng hạt lấp lánh khi đánh quái, đào quặng & đom đóm ban đêm"),
    ("sound-physics-remastered", "Sound Physics Remastered", "Hiệu ứng âm thanh vang dội trong hang động & dưới nước cực thật"),
    ("presence-footsteps", "Presence Footsteps", "Âm thanh bước chân chi tiết theo từng loại cỏ, đá, gỗ, tuyết"),
    ("chat-heads", "Chat Heads", "Hiện đầu nhân vật bên cạnh tên người chơi trong khung chat"),
    ("betterf3", "BetterF3", "Làm đẹp & tô màu bảng thông số F3 giúp dễ đọc FPS, toạ độ"),
    ("controlling", "Controlling", "Tìm kiếm phím tắt & kiểm tra trùng phím trong cài đặt điều khiển"),
    ("gamma-utils", "Gamma Utils (Fullbright)", "Bật sáng ban đêm & trong hang tối chỉ với 1 phím bấm"),
    ("clumps", "Clumps", "Gộp hàng trăm hạt kinh nghiệm XP thành 1 cục chống lag máy farm"),
    ("fallingtree", "FallingTree", "Chặt 1 khúc gỗ dưới gốc là đổ cả cây (tiện chơi sinh tồn)"),
    ("shulkerboxtooltip", "Shulker Box Tooltip", "Di chuột vào hộp Shulker là xem ngay đồ bên trong"),
    ("waystones", "Waystones", "Đặt cột đá dịch chuyển nhanh giữa các căn cứ trong sinh tồn"),
    ("travelersbackpack", "Traveler's Backpack", "Ba lô đeo lưng mở rộng túi đồ kèm bình chứa & túi ngủ"),
    ("litematica", "Litematica", "Hiện bản vẽ mẫu (Schematic) giúp xây công trình lớn chuẩn từng khối"),
    ("tweakeroo", "Tweakeroo", "Bộ công cụ hỗ trợ đặt khối, Redstone & sinh tồn chuyên nghiệp"),
    ("minihud", "MiniHUD", "Hiện gọn toạ độ, FPS, ranh giới Chunk & vùng quái spawn"),
    ("freecam", "Freecam", "Tách camera bay tự do quan sát công trình khi nhân vật đứng yên"),
    ("replaymod", "Replay Mod", "Ghi lại toàn bộ quá trình chơi để quay video góc nhìn điện ảnh"),
    ("worldedit", "WorldEdit", "Xây dựng, sao chép & tạo địa hình hàng loạt bằng lệnh"),
    ("axiom", "Axiom", "Công cụ xây dựng 3D & điêu khắc địa hình hiện đại cho Builder"),
    ("simple-voice-chat", "Simple Voice Chat", "Trò chuyện bằng mic trực tiếp trong game theo khoảng cách gần xa"),
    ("emotecraft", "Emotecraft", "Nhảy múa, vẫy tay & thực hiện các động tác biểu cảm nhân vật"),
];

pub const FAMOUS_PACKS_FALLBACK: &[(&str, &str, &str)] = &[
    ("fresh-animations", "Fresh Animations", "Hoạt ảnh quái, dân làng & động vật sống động như trailer Minecraft"),
    ("faithful-32x", "Faithful 32x", "Nâng độ phân giải khối & vật phẩm lên 32x sắc nét, giữ đúng chất gốc"),
    ("faithful-64x", "Faithful 64x", "Phiên bản 64x siêu chi tiết & sắc nét cho máy tầm trung - cao"),
    ("bare-bones", "Bare Bones", "Đồ hoạ phẳng tối giản giống hệt trailer chính thức, cực nhẹ & tăng FPS"),
    ("better-leaves", "Motschen's Better Leaves", "Làm tán lá cây xum xuê, tự nhiên mà vẫn giữ FPS cao"),
    ("xalis-enhanced-vanilla", "xali's Enhanced Vanilla", "Tăng chi tiết gạch đá, hoa cỏ, đèn lồng cực đẹp theo phong cách Vanilla"),
    ("default-dark-mode", "Default Dark Mode", "Đổi toàn bộ menu, rương, túi đồ sang nền tối (Dark Mode) dịu mắt"),
    ("clean-connected-glass", "Clean Connected Glass", "Kính trong suốt & nối liền viền gọn đẹp"),
    ("even-better-enchants", "Even Better Enchants", "Mỗi cuốn sách phù phép có hình vẽ riêng biệt cực dễ phân biệt"),
    ("icons", "Icons", "Thêm các biểu tượng nhỏ tinh tế vào nút bấm và menu trong game"),
];

pub const FAMOUS_SHADERS_FALLBACK: &[(&str, &str, &str)] = &[
    ("makeup-ultra-fast-shaders", "MakeUp - Ultra Fast", "Shader siêu nhẹ FPS cao nhất, phù hợp cả máy yếu & laptop văn phòng"),
    ("mellow", "Mellow", "Shader nhẹ nhàng, ánh nắng ấm áp và mặt nước mượt mà"),
    ("complementary-reimagined", "Complementary Reimagined", "Shader nổi tiếng nhất: giữ chất khối Minecraft nhưng ánh sáng & nước cực đẹp"),
    ("complementary-unbound", "Complementary Unbound", "Mây thể tích, nước phản chiếu chân thật & hiệu ứng bầu trời đỉnh cao"),
    ("bsl-shaders", "BSL Shaders", "Màu sắc rực rỡ, ánh nắng ấm & sương mù kinh điển"),
    ("sildurs-vibrant-shaders", "Sildur's Vibrant Shaders", "Màu sắc sống động, có sẵn nhiều mức từ Lite đến Extreme"),
    ("photon-shader", "Photon Shaders", "Ánh sáng bầu trời thực tế & mây nhiều tầng cực chân thật"),
    ("solas-shader", "Solas Shader", "Ánh sáng ban đêm, cực quang & hang động huyền ảo"),
    ("bliss-shader", "Bliss Shaders", "Hiệu ứng sương mù & thời tiết thay đổi theo vùng cực tự nhiên"),
    ("super-duper-vanilla", "Super Duper Vanilla", "Phong cách ánh sáng sắc nét giống trailer Minecraft"),
    ("rethinking-voxels", "Rethinking Voxels", "Ánh sáng dò tia (Path-tracing) bóng đổ siêu thực cho máy cấu hình mạnh"),
    ("insanity-shader", "Insanity Shader", "Không khí u ám, sương mù rùng rợn chuyên chơi map kinh dị"),
];

fn to_famous_vec(slice: &[(&str, &str, &str)]) -> Vec<FamousMod> {
    slice
        .iter()
        .map(|(slug, name, desc)| FamousMod {
            slug: (*slug).to_string(),
            name: (*name).to_string(),
            desc: (*desc).to_string(),
        })
        .collect()
}

pub fn default_famous_mods() -> Vec<FamousMod> {
    to_famous_vec(FAMOUS_MODS_FALLBACK)
}

pub fn default_famous_packs() -> Vec<FamousMod> {
    to_famous_vec(FAMOUS_PACKS_FALLBACK)
}

pub fn default_famous_shaders() -> Vec<FamousMod> {
    to_famous_vec(FAMOUS_SHADERS_FALLBACK)
}

/// Fetches the latest curated famous list (`famous_mods.json` / `famous_packs.json` / `famous_shaders.json`) from GitHub.
pub fn fetch_remote_famous_list(client: &Client, file_name: &str) -> Option<Vec<FamousMod>> {
    let url = format!("{}{}", crate::branding::github_raw_base_url(), file_name);
    let resp = client
        .get(&url)
        .header("User-Agent", crate::updater::app_user_agent())
        .timeout(Duration::from_secs(10))
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let list: Vec<FamousMod> = resp.json().ok()?;
    if list.is_empty() { None } else { Some(list) }
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SearchResponse {
    pub hits: Vec<SearchHit>,
}

#[derive(Debug, Clone, Deserialize, Serialize)]
pub struct SearchHit {
    pub project_id: String,
    pub slug: String,
    pub title: String,
    pub description: String,
    pub author: String,
    pub downloads: u64,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub versions: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub latest_version: Option<String>,
}

impl SearchHit {
    /// Checks strict instance compatibility against `(kind, mc_version, loader_slug)` without
    /// falling back to "close-enough" versions.
    pub fn supports_instance(&self, kind: ContentKind, mc_version: &str, loader_slug: &str) -> bool {
        let mc_ok = self.versions.is_empty() || self.versions.iter().any(|v| v == mc_version);
        if !mc_ok {
            return false;
        }
        match kind {
            ContentKind::Mod => {
                if loader_slug.is_empty() || loader_slug == "vanilla" {
                    return false;
                }
                let loader_tags: Vec<&str> = self
                    .categories
                    .iter()
                    .map(|s| s.as_str())
                    .filter(|c| matches!(c.to_lowercase().as_str(), "fabric" | "neoforge" | "forge" | "quilt"))
                    .collect();
                loader_tags.is_empty() || loader_tags.iter().any(|c| c.eq_ignore_ascii_case(loader_slug))
            }
            ContentKind::Modpack => {
                if loader_slug.is_empty() || loader_slug == "vanilla" {
                    return true;
                }
                let loader_tags: Vec<&str> = self
                    .categories
                    .iter()
                    .map(|s| s.as_str())
                    .filter(|c| matches!(c.to_lowercase().as_str(), "fabric" | "neoforge" | "forge" | "quilt"))
                    .collect();
                loader_tags.is_empty() || loader_tags.iter().any(|c| c.eq_ignore_ascii_case(loader_slug))
            }
            ContentKind::Shader | ContentKind::ResourcePack => true,
        }
    }

    pub fn compatibility_label(&self, kind: ContentKind, mc_version: &str, loader_slug: &str) -> String {
        if kind == ContentKind::Mod && (loader_slug.is_empty() || loader_slug == "vanilla") {
            return format!("Instance đang là Vanilla (cần Fabric/NeoForge/Forge để cài Mod)");
        }
        if self.supports_instance(kind, mc_version, loader_slug) {
            match kind {
                ContentKind::Mod | ContentKind::Modpack => {
                    format!("Hỗ trợ MC {} · {}", mc_version, loader_slug)
                }
                _ => format!("Hỗ trợ MC {}", mc_version),
            }
        } else {
            format!("Không hỗ trợ instance hiện tại ({} · {})", mc_version, loader_slug)
        }
    }
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct ProjectVersion {
    #[serde(default)]
    pub(crate) id: String,
    #[serde(default)]
    pub(crate) project_id: String,
    #[serde(default)]
    pub(crate) version_number: Option<String>,
    #[serde(default)]
    pub(crate) version_type: Option<String>,
    #[serde(default)]
    pub(crate) game_versions: Vec<String>,
    #[serde(default)]
    pub(crate) loaders: Vec<String>,
    pub(crate) files: Vec<VersionFile>,
    #[serde(default)]
    pub(crate) dependencies: Vec<Dependency>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct VersionFile {
    pub(crate) url: String,
    pub(crate) filename: String,
    pub(crate) primary: Option<bool>,
    pub(crate) hashes: Option<Hashes>,
}

#[derive(Debug, Clone, Default, Deserialize)]
pub(crate) struct Hashes {
    #[serde(default)]
    pub(crate) sha1: Option<String>,
    #[serde(default)]
    pub(crate) sha512: Option<String>,
}

#[derive(Debug, Clone, Deserialize)]
pub(crate) struct Dependency {
    pub(crate) project_id: Option<String>,
    pub(crate) version_id: Option<String>,
    pub(crate) dependency_type: String,
}

#[derive(Debug, Clone)]
pub struct InstalledItem {
    pub name: String,
    pub path: PathBuf,
    pub enabled: bool,
    pub size_kb: u64,
    pub is_dir: bool,
    pub mod_id: Option<String>,
    pub display_name: Option<String>,
    pub version: Option<String>,
    pub description: Option<String>,
    pub loader_hint: Option<String>,
}

#[derive(Default)]
struct JarMetadata {
    mod_id: Option<String>,
    display_name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    loader_hint: Option<String>,
}

fn parse_toml_field(content: &str, key: &str) -> Option<String> {
    for line in content.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('#') {
            continue;
        }
        if let Some((k, v)) = trimmed.split_once('=') {
            if k.trim() == key {
                let val = v.trim();
                let cleaned = val.trim_matches('"').trim_matches('\'').trim();
                if !cleaned.is_empty() {
                    return Some(cleaned.to_string());
                }
            }
        }
    }
    None
}

fn parse_jar_metadata(path: &Path) -> JarMetadata {
    let Ok(file) = fs::File::open(path) else {
        return JarMetadata::default();
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return JarMetadata::default();
    };

    if let Ok(mut f) = archive.by_name("fabric.mod.json") {
        let mut raw = String::new();
        if std::io::Read::read_to_string(&mut f, &mut raw).is_ok() {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(&raw) {
                return JarMetadata {
                    mod_id: v.get("id").and_then(|x| x.as_str()).map(String::from),
                    display_name: v.get("name").and_then(|x| x.as_str()).map(String::from),
                    version: v.get("version").and_then(|x| x.as_str()).map(String::from),
                    description: v.get("description").and_then(|x| x.as_str()).map(|s| {
                        s.lines().next().unwrap_or(s).chars().take(120).collect()
                    }),
                    loader_hint: Some("fabric".into()),
                };
            }
        }
    }

    for (entry_name, loader) in [
        ("META-INF/neoforge.mods.toml", "neoforge"),
        ("META-INF/mods.toml", "forge"),
    ] {
        if let Ok(mut f) = archive.by_name(entry_name) {
            let mut raw = String::new();
            if std::io::Read::read_to_string(&mut f, &mut raw).is_ok() {
                return JarMetadata {
                    mod_id: parse_toml_field(&raw, "modId"),
                    display_name: parse_toml_field(&raw, "displayName"),
                    version: parse_toml_field(&raw, "version"),
                    description: parse_toml_field(&raw, "description").map(|s| s.chars().take(120).collect()),
                    loader_hint: Some(loader.into()),
                };
            }
        }
    }

    JarMetadata::default()
}

pub fn content_dir_fingerprint(kind: ContentKind, game_dir: &Path) -> u64 {
    let dir = game_dir.join(kind.folder());
    let Ok(entries) = fs::read_dir(&dir) else {
        return 0;
    };
    let mut hash: u64 = 14695981039346656037;
    for entry in entries.flatten() {
        if let Some(name) = entry.file_name().to_str() {
            for b in name.as_bytes() {
                hash ^= *b as u64;
                hash = hash.wrapping_mul(1099511628211);
            }
        }
        if let Ok(meta) = entry.metadata() {
            hash ^= meta.len();
            hash = hash.wrapping_mul(1099511628211);
        }
    }
    hash
}

pub fn search(client: &Client, kind: ContentKind, query: &str, mc_version: &str, loader_slug: &str) -> Result<Vec<SearchHit>, String> {
    let facets = match kind {
        ContentKind::Mod | ContentKind::Modpack => {
            if loader_slug.is_empty() || loader_slug == "vanilla" {
                format!(
                    "[[\"project_type:{}\"],[\"versions:{}\"]]",
                    kind.project_type(),
                    mc_version
                )
            } else {
                format!(
                    "[[\"project_type:{}\"],[\"versions:{}\"],[\"categories:{}\"]]",
                    kind.project_type(),
                    mc_version,
                    loader_slug
                )
            }
        }
        ContentKind::Shader => format!(
            "[[\"project_type:shader\"],[\"versions:{}\"]]",
            mc_version
        ),
        ContentKind::ResourcePack => format!(
            "[[\"project_type:resourcepack\"],[\"versions:{}\"]]",
            mc_version
        ),
    };
    let index = if query.trim().is_empty() { "downloads" } else { "relevance" };
    let resp = client
        .get(format!("{}/search", API))
        .header("User-Agent", crate::updater::app_user_agent())
        .query(&[("query", query), ("facets", facets.as_str()), ("index", index), ("limit", "30")])
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Không kết nối được Modrinth: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("Modrinth trả về lỗi HTTP {}", resp.status()));
    }
    resp.json::<SearchResponse>()
        .map(|r| r.hits)
        .map_err(|e| format!("Lỗi đọc kết quả Modrinth: {}", e))
}

pub fn fetch_icon_bytes(client: &Client, icon_url: &str) -> Option<Vec<u8>> {
    let url = icon_url.trim();
    if url.is_empty() || !(url.starts_with("https://") || url.starts_with("http://")) {
        return None;
    }
    let resp = client
        .get(url)
        .header("User-Agent", crate::updater::app_user_agent())
        .timeout(Duration::from_secs(8))
        .send()
        .ok()?;
    if !resp.status().is_success() {
        return None;
    }
    let bytes = resp.bytes().ok()?;
    if bytes.len() > 2 * 1024 * 1024 {
        return None;
    }
    Some(bytes.to_vec())
}

pub(crate) fn fetch_versions(
    client: &Client,
    project: &str,
    loaders: Option<&str>,
    mc_version: Option<&str>,
) -> Result<Vec<ProjectVersion>, String> {
    let mut query: Vec<(&str, String)> = Vec::new();
    if let Some(l) = loaders {
        query.push(("loaders", l.to_string()));
    }
    if let Some(v) = mc_version {
        query.push(("game_versions", format!("[\"{}\"]", v)));
    }
    let resp = client
        .get(format!("{}/project/{}/version", API, project))
        .header("User-Agent", crate::updater::app_user_agent())
        .query(&query)
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Không kết nối được Modrinth: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("Không tìm thấy '{}' trên Modrinth (HTTP {})", project, resp.status()));
    }
    resp.json().map_err(|e| format!("Lỗi đọc phiên bản '{}': {}", project, e))
}

/// Installs a mod / resource pack / shader for the given Minecraft version (test helper).
#[cfg(test)]
#[allow(dead_code)]
pub fn install_project(
    client: &Client,
    kind: ContentKind,
    project: &str,
    mc_version: &str,
    game_dir: &Path,
    status: &Arc<Mutex<String>>,
) -> Result<String, String> {
    install_project_for_loader(client, kind, project, mc_version, "fabric", game_dir, status)
}

/// Installs a mod / resource pack / shader strictly for the exact `(mc_version, loader_slug)`
/// using staging + dependency resolution + internal JAR metadata & conflict verification before modifying `mods/`.
pub fn install_project_for_loader(
    client: &Client,
    kind: ContentKind,
    project: &str,
    mc_version: &str,
    loader_slug: &str,
    game_dir: &Path,
    status: &Arc<Mutex<String>>,
) -> Result<String, String> {
    let target = game_dir.join(kind.folder());
    fs::create_dir_all(&target).map_err(|e| e.to_string())?;
    let l = loader_slug.trim().to_lowercase();
    if kind == ContentKind::Mod && (l.is_empty() || l == "vanilla") {
        return Err(
            "Instance đang ở chế độ Vanilla — không thể cài mod. Hãy chọn Fabric, NeoForge hoặc Forge."
                .to_string(),
        );
    }

    if kind != ContentKind::Mod {
        let mut visited = HashSet::new();
        let eff_l = if l.is_empty() { "minecraft".to_string() } else { l };
        return install_recursive_strict(
            client,
            kind,
            project,
            mc_version,
            &eff_l,
            &target,
            &target,
            status,
            &mut visited,
        );
    }

    let stage_dir = game_dir.join(format!(
        ".vn_stage_mod_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_millis())
            .unwrap_or(0)
    ));
    fs::create_dir_all(&stage_dir).map_err(|e| e.to_string())?;

    let outcome = (|| -> Result<String, String> {
        let mut visited = HashSet::new();
        let primary_name = install_recursive_strict(
            client,
            ContentKind::Mod,
            project,
            mc_version,
            &l,
            &stage_dir,
            &target,
            status,
            &mut visited,
        )?;
        verify_staged_mods_before_commit(&stage_dir, &target, &l, mc_version)?;

        let entries: Vec<PathBuf> = fs::read_dir(&stage_dir)
            .map_err(|e| e.to_string())?
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("jar")).unwrap_or(false))
            .collect();

        for staged_jar in &entries {
            if let Some(fname) = staged_jar.file_name() {
                let dest = target.join(fname);
                fs::copy(staged_jar, &dest).map_err(|e| format!("Không chép được {:?}: {}", fname, e))?;
                if let Some(meta) = crate::optimize_pack::parse_jar_metadata_for_loader(&dest, Some(&l)) {
                    remove_other_jars_with_mod_id(&target, &dest, &meta.mod_id);
                }
            }
        }
        if l == "fabric" && project != "sodium" {
            reconcile_sodium_version(client, mc_version, &l, &target, status);
        }
        Ok(primary_name)
    })();

    let _ = fs::remove_dir_all(&stage_dir);
    outcome
}

fn verify_staged_mods_before_commit(
    stage_dir: &Path,
    target_mods_dir: &Path,
    loader_slug: &str,
    mc_version: &str,
) -> Result<(), String> {
    let mut staged_metas: Vec<(String, crate::optimize_pack::JarMetadata)> = Vec::new();
    if let Ok(entries) = fs::read_dir(stage_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()).map(|x| x.eq_ignore_ascii_case("jar")).unwrap_or(false) {
                let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
                let meta = crate::optimize_pack::parse_jar_metadata_for_loader(&p, Some(loader_slug))
                    .ok_or_else(|| format!("Tệp '{}' không đọc được metadata JAR hợp lệ.", fname))?;
                if let Some(ref lk) = meta.loader_kind {
                    let loader_ok = match loader_slug {
                        "fabric" => lk == "fabric",
                        "neoforge" => lk == "neoforge" || lk == "forge",
                        "forge" => lk == "forge",
                        _ => false,
                    };
                    if !loader_ok {
                        return Err(format!(
                            "Mod '{}' ({}) dành cho {} — không tương thích instance {}.",
                            fname, meta.mod_id, lk, loader_slug
                        ));
                    }
                }
                if let Some(mc_req) = meta.depends.get("minecraft") {
                    if !satisfies_all_constraints(mc_version, mc_req, &[]) {
                        return Err(format!(
                            "Mod '{}' ({}) yêu cầu Minecraft {:?}, không khớp {}.",
                            fname, meta.mod_id, mc_req, mc_version
                        ));
                    }
                }
                let rec_j = crate::java::recommended_java_major(mc_version, None);
                let bc_rep = crate::diagnostics::inspect_jar_bytecode(&p, Some(rec_j));
                if bc_rep.corrupted {
                    return Err(format!("Mod '{}' bị hỏng cấu trúc JAR/bytecode.", fname));
                }
                let bc_j = bc_rep.required_java;
                let req_j = match (meta.req_java, bc_j) {
                    (Some(a), Some(b)) => Some(a.max(b)),
                    (a, b) => a.or(b),
                };
                if let Some(rj) = req_j {
                    if rj > rec_j {
                        return Err(format!(
                            "Mod '{}' yêu cầu Java {}+, vượt quá Java {} của {}.",
                            fname, rj, rec_j, mc_version
                        ));
                    }
                }
                staged_metas.push((fname, meta));
            }
        }
    }

    let mut existing_metas: Vec<(String, crate::optimize_pack::JarMetadata)> = Vec::new();
    if let Ok(entries) = fs::read_dir(target_mods_dir) {
        for e in entries.flatten() {
            let p = e.path();
            if p.extension().and_then(|x| x.to_str()).map(|x| x.eq_ignore_ascii_case("jar")).unwrap_or(false) {
                let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
                if let Some(meta) = crate::optimize_pack::parse_jar_metadata_for_loader(&p, Some(loader_slug)) {
                    existing_metas.push((fname, meta));
                }
            }
        }
    }

    // Build combined view (staged overrides matching existing mod_id)
    let mut by_id: HashMap<String, (String, crate::optimize_pack::JarMetadata)> = HashMap::new();
    for (fname, m) in existing_metas {
        by_id.insert(m.mod_id.to_lowercase(), (fname, m));
    }
    for (fname, m) in &staged_metas {
        if let Some((old_fname, _)) = by_id.insert(m.mod_id.to_lowercase(), (fname.clone(), m.clone())) {
            let _ = old_fname;
        }
    }

    let mut available: HashMap<String, Vec<String>> = HashMap::new();
    let has_fabric_api = by_id.contains_key("fabric-api");
    for (_, m) in by_id.values() {
        available.entry(m.mod_id.to_lowercase()).or_default().push(m.version.clone());
        for p in &m.provides {
            available.entry(p.clone()).or_default().push(m.version.clone());
        }
        for (nid, nver) in &m.nested_jars {
            available.entry(nid.clone()).or_default().push(nver.clone());
        }
    }

    for (fname, m) in &staged_metas {
        for (dep_id, constraints) in &m.depends {
            if matches!(dep_id.as_str(), "java" | "minecraft" | "fabricloader" | "neoforge" | "forge")
                || (loader_slug == "fabric" && dep_id == "mixinextras")
            {
                continue;
            }
            if loader_slug == "fabric" && (dep_id == "fabric" || dep_id == "fabric-api" || dep_id.starts_with("fabric-")) {
                if !has_fabric_api && !available.contains_key(dep_id) {
                    return Err(format!("Mod '{}' thiếu dependency bắt buộc '{}'.", fname, dep_id));
                }
                continue;
            }
            match available.get(dep_id) {
                None => return Err(format!("Mod '{}' thiếu dependency bắt buộc '{}'.", fname, dep_id)),
                Some(vers) if !vers.iter().any(|v| satisfies_all_constraints(v, constraints, &[])) => {
                    return Err(format!(
                        "Mod '{}' yêu cầu '{}' {:?} nhưng phiên bản hiện có không khớp ({:?}).",
                        fname, dep_id, constraints, vers
                    ));
                }
                _ => {}
            }
        }
        // Check conflicts/breaks against existing mods
        for (other_fname, other) in by_id.values() {
            if other.mod_id.eq_ignore_ascii_case(&m.mod_id) {
                continue;
            }
            let check_pair = |a: &crate::optimize_pack::JarMetadata, b: &crate::optimize_pack::JarMetadata| -> bool {
                let mut ids = vec![b.mod_id.to_lowercase()];
                ids.extend(b.provides.iter().cloned());
                for id in ids {
                    if let Some(br) = a.breaks.get(&id) {
                        if !satisfies_all_constraints(&b.version, &[], br) {
                            return false;
                        }
                    }
                    if let Some(cf) = a.conflicts.get(&id) {
                        if !satisfies_all_constraints(&b.version, &[], cf) {
                            return false;
                        }
                    }
                }
                true
            };
            if !check_pair(m, other) || !check_pair(other, m) {
                return Err(format!(
                    "Xung đột mod: '{}' ({}) không tương thích với '{}' ({}) đang cài.",
                    fname, m.mod_id, other_fname, other.mod_id
                ));
            }
        }
    }
    Ok(())
}

fn shared_mod_cache_dir(target_mods_dir: &Path, loader_slug: &str, mc_version: &str) -> Option<PathBuf> {
    let data_dir = target_mods_dir.parent()?.parent()?.parent()?.parent()?;
    Some(data_dir.join("shared").join("mod_cache").join(loader_slug).join(mc_version))
}

pub(crate) fn fetch_version_by_id(client: &Client, version_id: &str) -> Result<ProjectVersion, String> {
    let resp = client
        .get(format!("{}/version/{}", API, version_id))
        .header("User-Agent", crate::updater::app_user_agent())
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Không kết nối được Modrinth: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("Không tìm thấy phiên bản '{}' trên Modrinth (HTTP {})", version_id, resp.status()));
    }
    resp.json().map_err(|e| format!("Lỗi đọc phiên bản '{}': {}", version_id, e))
}

/// Orders Modrinth versions by stability (`release` -> `beta` -> `alpha`), preserving newest-first within each tier.
pub(crate) fn order_versions_by_stability(versions: &[ProjectVersion]) -> Vec<&ProjectVersion> {
    let mut releases = Vec::new();
    let mut betas = Vec::new();
    let mut others = Vec::new();
    for v in versions {
        match v.version_type.as_deref() {
            Some("release") => releases.push(v),
            Some("beta") => betas.push(v),
            _ => others.push(v),
        }
    }
    releases.extend(betas);
    releases.extend(others);
    releases
}

pub(crate) fn parse_java_major_constraint(raw: &str) -> Option<u32> {
    let s = raw.trim();
    if let Some(rest) = s.strip_prefix(">=") {
        rest.trim().split('.').next()?.parse::<u32>().ok()
    } else if let Some(rest) = s.strip_prefix('>') {
        rest.trim().split('.').next()?.parse::<u32>().ok().map(|n| n + 1)
    } else if let Some(rest) = s.trim_start_matches(['^', '~', '=']).split('.').next() {
        rest.trim().parse::<u32>().ok()
    } else {
        None
    }
}

/// Reads `fabric.mod.json` inside a `.jar` to extract `(mod_id, required_java_major)`.
pub fn jar_fabric_id_and_java(jar_path: &Path) -> (Option<String>, Option<u32>) {
    let Ok(file) = fs::File::open(jar_path) else {
        return (None, None);
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return (None, None);
    };
    let Ok(mut entry) = archive.by_name("fabric.mod.json") else {
        return (None, None);
    };
    let mut buf = String::new();
    if entry.read_to_string(&mut buf).is_err() {
        return (None, None);
    }
    let Ok(val) = serde_json::from_str::<serde_json::Value>(&buf) else {
        return (None, None);
    };
    let mod_id = val.get("id").and_then(|v| v.as_str()).map(|s| s.to_string());
    let req_java = val.get("depends").and_then(|d| d.get("java")).and_then(|j| {
        if let Some(s) = j.as_str() {
            parse_java_major_constraint(s)
        } else if let Some(arr) = j.as_array() {
            arr.iter()
                .filter_map(|x| x.as_str().and_then(parse_java_major_constraint))
                .max()
        } else {
            None
        }
    });
    (mod_id, req_java)
}

pub fn jar_required_java_major(jar_path: &Path) -> Option<u32> {
    jar_fabric_id_and_java(jar_path).1
}

/// Removes any other `.jar` in `target` that declares the same Fabric `mod_id` (prevents duplicate/conflicting versions).
fn remove_other_jars_with_mod_id(target: &Path, keep_path: &Path, mod_id: &str) {
    let Ok(entries) = fs::read_dir(target) else {
        return;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p == keep_path {
            continue;
        }
        let is_jar = p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("jar")).unwrap_or(false);
        if !is_jar {
            continue;
        }
        if jar_fabric_id_and_java(&p).0.as_deref() == Some(mod_id) {
            let _ = fs::remove_file(&p);
        }
    }
}

fn download_version_file(
    client: &Client,
    kind: ContentKind,
    project: &str,
    ver: &ProjectVersion,
    loader_slug: &str,
    mc_version: &str,
    dest_dir: &Path,
    cache_anchor_dir: &Path,
    status: &Arc<Mutex<String>>,
) -> Result<PathBuf, String> {
    let file = ver
        .files
        .iter()
        .find(|f| f.primary.unwrap_or(false))
        .or_else(|| ver.files.first())
        .ok_or_else(|| format!("'{}' không có file tải về", project))?;

    let expected_sha1 = file.hashes.as_ref().and_then(|h| h.sha1.as_deref());
    let dest = dest_dir.join(&file.filename);
    if !dest.exists() || !crate::mojang::verify_file_sha1(&dest, expected_sha1) {
        let _ = fs::remove_file(&dest);
        let cache_file = if kind == ContentKind::Mod {
            shared_mod_cache_dir(cache_anchor_dir, loader_slug, mc_version).map(|d| d.join(&file.filename))
        } else {
            None
        };
        if let Some(ref cf) = cache_file {
            if cf.exists() && crate::mojang::verify_file_sha1(cf, expected_sha1) {
                let _ = fs::copy(cf, &dest);
            }
        }
        if !dest.exists() {
            set_status(status, &format!("Đang tải {}...", file.filename));
            download_file_verified(client, &file.url, &dest, expected_sha1)?;
            if let Some(ref cf) = cache_file {
                if let Some(parent) = cf.parent() {
                    let _ = fs::create_dir_all(parent);
                }
                let _ = fs::copy(&dest, cf);
            }
        }
    }
    Ok(dest)
}

fn install_exact_version_strict(
    client: &Client,
    kind: ContentKind,
    project: &str,
    version_id: &str,
    mc_version: &str,
    loader_slug: &str,
    dest_dir: &Path,
    cache_anchor_dir: &Path,
    status: &Arc<Mutex<String>>,
    visited: &mut HashSet<String>,
) -> Result<String, String> {
    let ver = fetch_version_by_id(client, version_id)?;
    if kind == ContentKind::Mod {
        if !ver.game_versions.is_empty() && !ver.game_versions.iter().any(|g| g == mc_version) {
            return Err(format!(
                "Dependency '{}' ({}) không hỗ trợ Minecraft {} — dừng cài để tránh lỗi.",
                project, version_id, mc_version
            ));
        }
        if !ver.loaders.is_empty() && !ver.loaders.iter().any(|l| l.eq_ignore_ascii_case(loader_slug)) {
            return Err(format!(
                "Dependency '{}' ({}) không hỗ trợ loader {} — dừng cài để tránh lỗi.",
                project, version_id, loader_slug
            ));
        }
        for dep in &ver.dependencies {
            if dep.dependency_type == "required" {
                if let Some(id) = &dep.project_id {
                    if let Some(vid) = &dep.version_id {
                        if visited.insert(format!("{}:{}", id, vid)) {
                            install_exact_version_strict(
                                client, kind, id, vid, mc_version, loader_slug, dest_dir, cache_anchor_dir, status, visited,
                            )?;
                        }
                    } else {
                        install_recursive_strict(
                            client, kind, id, mc_version, loader_slug, dest_dir, cache_anchor_dir, status, visited,
                        )?;
                    }
                }
            }
        }
    }
    let dest = download_version_file(
        client, kind, project, &ver, loader_slug, mc_version, dest_dir, cache_anchor_dir, status,
    )?;
    if kind == ContentKind::Mod {
        if let (Some(mod_id), _) = jar_fabric_id_and_java(&dest) {
            remove_other_jars_with_mod_id(dest_dir, &dest, &mod_id);
        }
    }
    Ok(dest.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string())
}

fn install_recursive_strict(
    client: &Client,
    kind: ContentKind,
    project: &str,
    mc_version: &str,
    loader_slug: &str,
    dest_dir: &Path,
    cache_anchor_dir: &Path,
    status: &Arc<Mutex<String>>,
    visited: &mut HashSet<String>,
) -> Result<String, String> {
    if !visited.insert(project.to_string()) {
        return Ok(String::new());
    }
    let loaders = match kind {
        ContentKind::Mod | ContentKind::Modpack => format!("[\"{}\"]", loader_slug),
        ContentKind::ResourcePack => "[\"minecraft\"]".to_string(),
        ContentKind::Shader => "[\"iris\",\"optifine\",\"vanilla\"]".to_string(),
    };
    let mut versions = fetch_versions(client, project, Some(&loaders), Some(mc_version)).unwrap_or_default();
    if versions.is_empty() && kind == ContentKind::Mod && project == "modernfix" {
        versions = fetch_versions(client, "modernfix-mvus", Some(&loaders), Some(mc_version)).unwrap_or_default();
    }

    let ordered = order_versions_by_stability(&versions);
    if ordered.is_empty() {
        return Err(format!(
            "'{}' chưa có bản tương thích chính xác cho Minecraft {} ({}) — không dùng bản gần giống.",
            project, mc_version, loader_slug
        ));
    }

    let rec_java = crate::java::recommended_java_major(mc_version, None);
    let max_tries = if kind == ContentKind::Mod { ordered.len().min(6) } else { 1 };
    let mut chosen_dest: Option<PathBuf> = None;
    let mut chosen_ver: Option<&ProjectVersion> = None;

    for ver in ordered.into_iter().take(max_tries) {
        let dest = download_version_file(
            client, kind, project, ver, loader_slug, mc_version, dest_dir, cache_anchor_dir, status,
        )?;
        if kind == ContentKind::Mod {
            let meta_j = jar_required_java_major(&dest);
            let bc_j = crate::diagnostics::jar_bytecode_java_major(&dest);
            let eff_j = match (meta_j, bc_j) {
                (Some(a), Some(b)) => Some(a.max(b)),
                (a, b) => a.or(b),
            };
            if let Some(req_java) = eff_j {
                if req_java > rec_java {
                    let _ = fs::remove_file(&dest);
                    continue;
                }
            }
        }
        chosen_dest = Some(dest);
        chosen_ver = Some(ver);
        break;
    }

    let (Some(dest), Some(ver)) = (chosen_dest, chosen_ver) else {
        return Err(format!(
            "'{}' chỉ có bản yêu cầu Java mới hơn Java {} cho Minecraft {}",
            project, rec_java, mc_version
        ));
    };

    if kind == ContentKind::Mod {
        if let (Some(mod_id), _) = jar_fabric_id_and_java(&dest) {
            remove_other_jars_with_mod_id(dest_dir, &dest, &mod_id);
        }
        for dep in &ver.dependencies {
            if dep.dependency_type == "required" {
                if let Some(id) = &dep.project_id {
                    if let Some(vid) = &dep.version_id {
                        if visited.insert(format!("{}:{}", id, vid)) {
                            install_exact_version_strict(
                                client, kind, id, vid, mc_version, loader_slug, dest_dir, cache_anchor_dir, status, visited,
                            )?;
                        }
                    } else {
                        install_recursive_strict(
                            client, kind, id, mc_version, loader_slug, dest_dir, cache_anchor_dir, status, visited,
                        )?;
                    }
                }
            }
        }
    }

    Ok(dest.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct SimpleSemver {
    nums: [u32; 3],
    pre: Option<String>,
}

fn parse_simple_semver(raw: &str) -> Option<SimpleSemver> {
    let base = raw.trim().split('+').next()?.trim();
    let (core, pre) = match base.split_once('-') {
        Some((c, p)) => (c, Some(p.to_string())),
        None => (base, None),
    };
    let mut parts = core.split('.');
    let major = parts.next()?.parse::<u32>().ok()?;
    let minor = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    let patch = parts.next().and_then(|s| s.parse::<u32>().ok()).unwrap_or(0);
    Some(SimpleSemver {
        nums: [major, minor, patch],
        pre,
    })
}

fn cmp_prerelease(pa: &str, pb: &str) -> std::cmp::Ordering {
    let mut ia = pa.split('.');
    let mut ib = pb.split('.');
    loop {
        match (ia.next(), ib.next()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, Some(_)) => return std::cmp::Ordering::Less,
            (Some(_), None) => return std::cmp::Ordering::Greater,
            (Some(sa), Some(sb)) => {
                let ord = match (sa.parse::<u32>(), sb.parse::<u32>()) {
                    (Ok(na), Ok(nb)) => na.cmp(&nb),
                    (Ok(_), Err(_)) => std::cmp::Ordering::Less,
                    (Err(_), Ok(_)) => std::cmp::Ordering::Greater,
                    (Err(_), Err(_)) => sa.cmp(sb),
                };
                if ord != std::cmp::Ordering::Equal {
                    return ord;
                }
            }
        }
    }
}

fn cmp_semver(a: &SimpleSemver, b: &SimpleSemver) -> std::cmp::Ordering {
    match a.nums.cmp(&b.nums) {
        std::cmp::Ordering::Equal => match (&a.pre, &b.pre) {
            (None, None) => std::cmp::Ordering::Equal,
            (None, Some(_)) => std::cmp::Ordering::Greater, // release > pre-release
            (Some(_), None) => std::cmp::Ordering::Less,
            (Some(pa), Some(pb)) => cmp_prerelease(pa, pb),
        },
        ord => ord,
    }
}

pub(crate) fn satisfies_single_constraint(ver: &str, raw_constraint: &str) -> bool {
    let c = raw_constraint.trim();
    if c.is_empty() || c == "*" {
        return true;
    }
    if let Some(rest) = c.strip_prefix(">=") {
        if let (Some(va), Some(vb)) = (parse_simple_semver(ver), parse_simple_semver(rest)) {
            return cmp_semver(&va, &vb) != std::cmp::Ordering::Less;
        }
    } else if let Some(rest) = c.strip_prefix("<=") {
        if let (Some(va), Some(vb)) = (parse_simple_semver(ver), parse_simple_semver(rest)) {
            return cmp_semver(&va, &vb) != std::cmp::Ordering::Greater;
        }
    } else if let Some(rest) = c.strip_prefix('>') {
        if let (Some(va), Some(vb)) = (parse_simple_semver(ver), parse_simple_semver(rest)) {
            return cmp_semver(&va, &vb) == std::cmp::Ordering::Greater;
        }
    } else if let Some(rest) = c.strip_prefix('<') {
        if let (Some(va), Some(vb)) = (parse_simple_semver(ver), parse_simple_semver(rest)) {
            return cmp_semver(&va, &vb) == std::cmp::Ordering::Less;
        }
    } else if let Some(rest) = c.strip_prefix('^') {
        if let (Some(va), Some(vb)) = (parse_simple_semver(ver), parse_simple_semver(rest)) {
            return va.nums[0] == vb.nums[0] && cmp_semver(&va, &vb) != std::cmp::Ordering::Less;
        }
    } else if let Some(rest) = c.strip_prefix('~') {
        if let (Some(va), Some(vb)) = (parse_simple_semver(ver), parse_simple_semver(rest)) {
            return va.nums[0] == vb.nums[0]
                && va.nums[1] == vb.nums[1]
                && cmp_semver(&va, &vb) != std::cmp::Ordering::Less;
        }
    } else {
        let target = c.strip_prefix('=').unwrap_or(c).trim();
        if let Some(prefix) = target.strip_suffix(".x").or_else(|| target.strip_suffix(".*")) {
            return ver == prefix || ver.starts_with(&format!("{}.", prefix));
        }
        if ver.trim() == target {
            return true;
        }
        if let (Some(va), Some(vb)) = (parse_simple_semver(ver), parse_simple_semver(target)) {
            return va == vb;
        }
    }
    false
}

pub(crate) fn satisfies_all_constraints(ver: &str, depends: &[String], breaks: &[String]) -> bool {
    let deps_ok = depends.is_empty()
        || depends.iter().any(|c| {
            c.split(' ')
                .filter(|s| !s.trim().is_empty())
                .all(|part| satisfies_single_constraint(ver, part))
        });
    let breaks_hit = breaks.iter().any(|c| {
        c.split(' ')
            .filter(|s| !s.trim().is_empty())
            .all(|part| satisfies_single_constraint(ver, part))
    });
    deps_ok && !breaks_hit
}

fn extract_sodium_constraints(val: &serde_json::Value, section: &str, out: &mut Vec<String>) {
    let Some(entry) = val.get(section).and_then(|s| s.get("sodium")) else {
        return;
    };
    if let Some(s) = entry.as_str() {
        out.push(s.to_string());
    } else if let Some(arr) = entry.as_array() {
        for item in arr {
            if let Some(s) = item.as_str() {
                out.push(s.to_string());
            }
        }
    }
}

fn normalize_modrinth_sodium_ver(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("mc") {
        if let Some((_mc, after)) = rest.split_once('-') {
            return after.trim().to_string();
        }
    }
    trimmed.to_string()
}

/// Ensures the installed `sodium` jar satisfies bidirectional `depends`/`breaks`/`conflicts`
/// with all other mods in `mods_dir` (`other -> sodium` AND `sodium -> other`).
fn reconcile_sodium_version(
    client: &Client,
    mc_version: &str,
    loader_slug: &str,
    mods_dir: &Path,
    status: &Arc<Mutex<String>>,
) {
    let Ok(entries) = fs::read_dir(mods_dir) else {
        return;
    };
    let mut current_sodium_ver: Option<String> = None;
    let mut current_sodium_breaks: HashMap<String, Vec<String>> = HashMap::new();
    let mut depends: Vec<String> = Vec::new();
    let mut breaks: Vec<String> = Vec::new();
    let mut other_mods: Vec<(String, String)> = Vec::new();

    for entry in entries.flatten() {
        let p = entry.path();
        if !p.extension().and_then(|e| e.to_str()).map(|e| e.eq_ignore_ascii_case("jar")).unwrap_or(false) {
            continue;
        }
        let Ok(file) = fs::File::open(&p) else { continue };
        let Ok(mut archive) = zip::ZipArchive::new(file) else { continue };
        let Ok(mut fmj) = archive.by_name("fabric.mod.json") else { continue };
        let mut buf = String::new();
        if fmj.read_to_string(&mut buf).is_err() {
            continue;
        }
        let Ok(val) = serde_json::from_str::<serde_json::Value>(&buf) else { continue };
        if let Some(id) = val.get("id").and_then(|v| v.as_str()) {
            let ver = val.get("version").and_then(|v| v.as_str()).unwrap_or("unknown").to_string();
            if id == "sodium" {
                current_sodium_ver = Some(ver);
                for sec in ["breaks", "conflicts"] {
                    if let Some(obj) = val.get(sec).and_then(|s| s.as_object()) {
                        for (k, v) in obj {
                            let entry_list = current_sodium_breaks.entry(k.to_lowercase()).or_default();
                            if let Some(s) = v.as_str() {
                                entry_list.push(s.to_string());
                            } else if let Some(arr) = v.as_array() {
                                for item in arr {
                                    if let Some(s) = item.as_str() {
                                        entry_list.push(s.to_string());
                                    }
                                }
                            }
                        }
                    }
                }
            } else {
                other_mods.push((id.to_lowercase(), ver));
                extract_sodium_constraints(&val, "depends", &mut depends);
                extract_sodium_constraints(&val, "breaks", &mut breaks);
            }
        }
    }

    if depends.is_empty() && breaks.is_empty() && current_sodium_breaks.is_empty() {
        return;
    }
    let sodium_breaks_other = |breaks_map: &HashMap<String, Vec<String>>| -> bool {
        other_mods.iter().any(|(oid, over)| {
            breaks_map
                .get(oid)
                .map(|bcons| !satisfies_all_constraints(over, &[], bcons))
                .unwrap_or(false)
        })
    };
    if let Some(ref cur) = current_sodium_ver {
        if satisfies_all_constraints(cur, &depends, &breaks) && !sodium_breaks_other(&current_sodium_breaks) {
            return;
        }
    }

    let loaders = format!("[\"{}\"]", loader_slug);
    let Ok(versions) = fetch_versions(client, "sodium", Some(&loaders), Some(mc_version)) else {
        return;
    };
    let ordered = order_versions_by_stability(&versions);
    for ver in ordered {
        let matches_incoming = ver
            .version_number
            .as_deref()
            .map(|vn| {
                let norm = normalize_modrinth_sodium_ver(vn);
                satisfies_all_constraints(&norm, &depends, &breaks)
                    || satisfies_all_constraints(vn, &depends, &breaks)
            })
            .unwrap_or(false);
        if !matches_incoming {
            continue;
        }
        set_status(status, "🔄 Đang đồng bộ phiên bản Sodium tương thích...");
        if let Ok(dest) = download_version_file(client, ContentKind::Mod, "sodium", ver, loader_slug, mc_version, mods_dir, mods_dir, status) {
            if let Some(meta) = crate::optimize_pack::parse_jar_metadata_for_loader(&dest, Some(loader_slug)) {
                let hits_other = other_mods.iter().any(|(oid, over)| {
                    meta.breaks
                        .get(oid)
                        .or_else(|| meta.conflicts.get(oid))
                        .map(|bcons| !satisfies_all_constraints(over, &[], bcons))
                        .unwrap_or(false)
                });
                if hits_other {
                    let _ = fs::remove_file(&dest);
                    continue;
                }
            }
            remove_other_jars_with_mod_id(mods_dir, &dest, "sodium");
            break;
        }
    }
}

pub fn list_installed(kind: ContentKind, game_dir: &Path) -> Vec<InstalledItem> {
    let dir = game_dir.join(kind.folder());
    let mut list = Vec::new();
    let Ok(entries) = fs::read_dir(&dir) else {
        return list;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        let Some(name) = path.file_name().and_then(|n| n.to_str()).map(|s| s.to_string()) else {
            continue;
        };
        let is_dir = path.is_dir();
        let enabled = match kind {
            ContentKind::Mod => {
                if name.ends_with(".jar") {
                    true
                } else if name.ends_with(".jar.disabled") {
                    false
                } else {
                    continue;
                }
            }
            _ => {
                if !(is_dir || name.ends_with(".zip")) {
                    continue;
                }
                true
            }
        };
        let size_kb = if is_dir { 0 } else { entry.metadata().map(|m| m.len() / 1024).unwrap_or(0) };
        let meta = if kind == ContentKind::Mod && !is_dir {
            parse_jar_metadata(&path)
        } else {
            JarMetadata::default()
        };
        list.push(InstalledItem {
            name,
            path,
            enabled,
            size_kb,
            is_dir,
            mod_id: meta.mod_id,
            display_name: meta.display_name,
            version: meta.version,
            description: meta.description,
            loader_hint: meta.loader_hint,
        });
    }
    list.sort_by_key(|a| a.name.to_lowercase());
    list
}

pub fn matches_mod_slug(filename: &str, slug: &str) -> bool {
    let lower = filename.to_lowercase();
    let s = slug.to_lowercase();
    if s == "sodium" {
        return lower.starts_with("sodium-") && !lower.starts_with("sodium-extra");
    }
    let clean_file = lower.replace(['-', '_', '.'], "");
    let clean_slug = s.replace(['-', '_', '.'], "");
    clean_file.contains(&clean_slug)
}

pub fn has_mod(game_dir: &Path, needle: &str) -> bool {
    list_installed(ContentKind::Mod, game_dir)
        .iter()
        .any(|m| m.enabled && matches_mod_slug(&m.name, needle))
}

/// Returns a friendly Vietnamese title + description for known optimization/utility mod JARs
pub fn describe_mod_file(filename: &str) -> Option<&'static str> {
    for (slug, label) in FPS_PACK.iter().chain(LEGACY_EXTRA_MODS.iter()) {
        if matches_mod_slug(filename, slug) {
            return Some(*label);
        }
    }
    if matches_mod_slug(filename, DH_SLUG) {
        return Some("Distant Horizons – Vẽ địa hình giả lập LOD tầm xa (tới 1024 chunk)");
    }
    for (slug, _name, desc) in FAMOUS_MODS_FALLBACK {
        if matches_mod_slug(filename, slug) {
            return Some(*desc);
        }
    }
    None
}

pub fn toggle_mod(item: &InstalledItem) -> Result<(), String> {
    let new_name = if item.enabled {
        format!("{}.disabled", item.name)
    } else {
        item.name.trim_end_matches(".disabled").to_string()
    };
    let new_path = item.path.parent().unwrap_or_else(|| Path::new(".")).join(new_name);
    fs::rename(&item.path, new_path).map_err(|e| format!("Không đổi được trạng thái: {}", e))
}

pub fn delete_item(item: &InstalledItem) -> Result<(), String> {
    if item.is_dir {
        fs::remove_dir_all(&item.path).map_err(|e| e.to_string())
    } else {
        fs::remove_file(&item.path).map_err(|e| e.to_string())
    }
}

fn set_status(status: &Arc<Mutex<String>>, msg: &str) {
    if let Ok(mut g) = status.lock() {
        *g = msg.to_string();
    }
}

#[derive(Debug, Clone, Deserialize)]
struct MrpackIndex {
    #[serde(default, rename = "formatVersion")]
    format_version: Option<u32>,
    #[serde(default)]
    game: Option<String>,
    #[serde(default, rename = "versionId")]
    version_id: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    dependencies: HashMap<String, String>,
    #[serde(default)]
    files: Vec<MrpackFile>,
}

#[derive(Debug, Clone, Deserialize)]
struct MrpackFile {
    path: String,
    #[serde(default)]
    downloads: Vec<String>,
    hashes: Option<Hashes>,
    env: Option<MrpackEnv>,
    #[serde(default, rename = "fileSize")]
    file_size: Option<u64>,
}

#[derive(Debug, Clone, Deserialize)]
struct MrpackEnv {
    client: Option<String>,
}

#[derive(Debug, Clone)]
pub struct MrpackInstallResult {
    pub pack_name: String,
    pub version_id: String,
    pub mc_version: String,
    pub loader: crate::config::ModLoader,
    pub loader_version: Option<String>,
    pub file_count: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModpackLockInfo {
    pub pack_name: String,
    pub version_id: String,
    pub mc_version: String,
    pub loader: String,
    pub loader_version: Option<String>,
    pub source: String,
    pub file_count: usize,
    pub installed_at_epoch: u64,
}

/// Sanitizes an archive relative path inside a `.mrpack` (blocks absolute paths, drive prefixes,
/// NUL bytes, backslash escapes, and `..` traversal).
pub fn sanitize_mrpack_rel_path(raw: &str) -> Result<PathBuf, String> {
    if raw.contains('\0') {
        return Err("Đường dẫn chứa ký tự null không an toàn".to_string());
    }
    let normalized = raw.replace('\\', "/");
    let trimmed = normalized.trim();
    if trimmed.is_empty() || trimmed.starts_with('/') {
        return Err(format!("Đường dẫn không hợp lệ trong modpack: '{}'", raw));
    }
    let bytes = trimmed.as_bytes();
    if bytes.len() >= 2 && bytes[1] == b':' {
        return Err(format!("Đường dẫn chứa ổ đĩa không an toàn: '{}'", raw));
    }
    let mut out = PathBuf::new();
    for seg in trimmed.split('/') {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." {
            return Err(format!("Phát hiện đường dẫn thoát thư mục ('..'): '{}'", raw));
        }
        out.push(seg);
    }
    if out.as_os_str().is_empty() {
        return Err(format!("Đường dẫn rỗng trong modpack: '{}'", raw));
    }
    Ok(out)
}

fn resolve_mrpack_loader(deps: &HashMap<String, String>) -> Result<(crate::config::ModLoader, Option<String>), String> {
    if let Some(v) = deps.get("fabric-loader") {
        return Ok((crate::config::ModLoader::Fabric, Some(v.clone())));
    }
    if let Some(v) = deps.get("neoforge") {
        return Ok((crate::config::ModLoader::NeoForge, Some(v.clone())));
    }
    if let Some(v) = deps.get("forge") {
        return Ok((crate::config::ModLoader::Forge, Some(v.clone())));
    }
    if deps.contains_key("quilt-loader") {
        return Err("Modpack này dùng Quilt Loader — chưa được VN Launcher v2.6.0 hỗ trợ.".to_string());
    }
    Ok((crate::config::ModLoader::Vanilla, None))
}

fn verify_mrpack_hashes(path: &Path, hashes: Option<&Hashes>) -> Result<(), String> {
    let Some(h) = hashes else {
        return Ok(());
    };
    if let Some(ref s1) = h.sha1 {
        if !crate::mojang::verify_file_sha1(path, Some(s1)) {
            return Err("Sai mã kiểm tra SHA-1".to_string());
        }
    }
    if let Some(ref s512) = h.sha512 {
        let actual = crate::mojang::sha512_file_hex(path)
            .ok_or_else(|| "Không đọc được file để kiểm tra SHA-512".to_string())?;
        if !actual.eq_ignore_ascii_case(s512) {
            return Err("Sai mã kiểm tra SHA-512".to_string());
        }
    }
    Ok(())
}

/// Installs a standard `.mrpack` Modrinth modpack into `game_dir` transactionally via staging.
/// Rejects unsupported formats (manual folders, CurseForge zips), verifies SHA-1 & SHA-512 + safe paths,
/// rolls back completely on any failed file, and writes `.vn_modpack_lock.json`.
pub fn install_mrpack_file_v2(
    client: &Client,
    mrpack_path: &Path,
    game_dir: &Path,
    status: &Arc<Mutex<String>>,
) -> Result<MrpackInstallResult, String> {
    if mrpack_path.is_dir() {
        return Err("Đây là thư mục thường (copy thủ công), không phải tệp modpack chuẩn .mrpack.".to_string());
    }
    let ext = mrpack_path
        .extension()
        .and_then(|e| e.to_str())
        .map(|s| s.to_lowercase())
        .unwrap_or_default();
    let f = fs::File::open(mrpack_path).map_err(|e| format!("Không mở được tệp modpack: {}", e))?;
    let mut archive = zip::ZipArchive::new(f)
        .map_err(|_| format!("Tệp '{}' không phải định dạng .mrpack / ZIP hợp lệ.", mrpack_path.display()))?;

    let index: MrpackIndex = {
        let raw_opt = match archive.by_name("modrinth.index.json") {
            Ok(mut entry) => {
                let mut raw = String::new();
                entry.read_to_string(&mut raw).map_err(|e| e.to_string())?;
                Some(raw)
            }
            Err(_) => None,
        };
        if let Some(raw) = raw_opt {
            serde_json::from_str(&raw).map_err(|e| format!("Lỗi đọc modrinth.index.json: {}", e))?
        } else {
            let is_cf = archive.by_name("manifest.json").is_ok();
            if is_cf {
                return Err("Tệp này là modpack định dạng CurseForge (manifest.json), chưa được hỗ trợ trong v2.6.0. Chỉ hỗ trợ chuẩn Modrinth (.mrpack).".to_string());
            }
            return Err(format!(
                "Định dạng modpack không được hỗ trợ ('{}' thiếu modrinth.index.json).",
                if ext.is_empty() { "unknown" } else { ext.as_str() }
            ));
        }
    };

    if let Some(fv) = index.format_version {
        if fv != 1 {
            return Err(format!("Phiên bản định dạng .mrpack ({}) chưa được hỗ trợ.", fv));
        }
    }
    if let Some(ref game) = index.game {
        if game != "minecraft" {
            return Err(format!("Modpack dành cho '{}' không phải Minecraft.", game));
        }
    }
    let mc_version = index
        .dependencies
        .get("minecraft")
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| "modrinth.index.json thiếu phiên bản minecraft trong dependencies.".to_string())?;
    let (loader, loader_version) = resolve_mrpack_loader(&index.dependencies)?;
    let pack_name = if index.name.trim().is_empty() {
        mrpack_path
            .file_stem()
            .and_then(|n| n.to_str())
            .unwrap_or("Modpack")
            .to_string()
    } else {
        index.name.clone()
    };

    let client_files: Vec<MrpackFile> = index
        .files
        .into_iter()
        .filter(|mf| {
            mf.env
                .as_ref()
                .and_then(|e| e.client.as_deref())
                .map(|c| c != "unsupported")
                .unwrap_or(true)
        })
        .collect();

    let mut validated_files: Vec<(PathBuf, MrpackFile)> = Vec::with_capacity(client_files.len());
    for mf in client_files {
        let rel = sanitize_mrpack_rel_path(&mf.path)?;
        validated_files.push((rel, mf));
    }

    const MAX_MRPACK_ENTRIES: usize = 20_000;
    const MAX_MRPACK_OVERRIDE_ENTRY_BYTES: u64 = 128 * 1024 * 1024;
    const MAX_MRPACK_OVERRIDE_TOTAL_BYTES: u64 = 512 * 1024 * 1024;

    if archive.len() > MAX_MRPACK_ENTRIES {
        return Err(format!(
            "Modpack vượt quá giới hạn an toàn ({} > {} mục trong archive).",
            archive.len(),
            MAX_MRPACK_ENTRIES
        ));
    }

    // Pre-validate override entry paths & declared sizes before downloading or touching game_dir
    let mut declared_override_total: u64 = 0;
    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else { continue };
        let name = entry.name().replace('\\', "/");
        if let Some(rel_raw) = name
            .strip_prefix("overrides/")
            .or_else(|| name.strip_prefix("client-overrides/"))
        {
            if !rel_raw.is_empty() && !rel_raw.ends_with('/') {
                sanitize_mrpack_rel_path(rel_raw)?;
                if entry.size() > MAX_MRPACK_OVERRIDE_ENTRY_BYTES {
                    return Err(format!(
                        "Tệp overrides '{}' vượt quá giới hạn dung lượng 128 MB.",
                        name
                    ));
                }
                declared_override_total = declared_override_total.saturating_add(entry.size());
                if declared_override_total > MAX_MRPACK_OVERRIDE_TOTAL_BYTES {
                    return Err("Tổng dung lượng overrides vượt quá giới hạn an toàn 512 MB.".to_string());
                }
            } else if rel_raw.contains("..") {
                return Err(format!("Đường dẫn overrides không an toàn: '{}'", name));
            }
        }
    }

    let epoch_ms = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let stage_dir = game_dir
        .parent()
        .unwrap_or(game_dir)
        .join(format!(".vn_mrpack_stage_{}_{}", std::process::id(), epoch_ms));
    fs::create_dir_all(&stage_dir).map_err(|e| format!("Không tạo được vùng tạm modpack: {}", e))?;

    let stage_result: Result<usize, String> = (|| {
        let total = validated_files.len();
        set_status(status, &format!("⬇ Đang tải {} file của modpack {} vào vùng tạm...", total, pack_name));

        let done_count = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let errs: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));

        validated_files.par_iter().for_each(|(rel, mf)| {
            let staged_dest = stage_dir.join(rel);
            if let Some(parent) = staged_dest.parent() {
                if let Err(e) = fs::create_dir_all(parent) {
                    if let Ok(mut eg) = errs.lock() {
                        eg.push(format!("{} ({})", rel.display(), e));
                    }
                    return;
                }
            }
            let sha1 = mf.hashes.as_ref().and_then(|h| h.sha1.as_deref());
            let mut ok = false;
            if mf.downloads.is_empty() {
                if let Ok(mut eg) = errs.lock() {
                    eg.push(format!("{} (thiếu URL tải)", rel.display()));
                }
                return;
            }
            for url in &mf.downloads {
                let size_ok = |p: &Path| {
                    mf.file_size
                        .map(|exp| exp == 0 || fs::metadata(p).map(|m| m.len() == exp).unwrap_or(false))
                        .unwrap_or(true)
                };
                if download_file_verified(client, url, &staged_dest, sha1).is_ok()
                    && verify_mrpack_hashes(&staged_dest, mf.hashes.as_ref()).is_ok()
                    && size_ok(&staged_dest)
                {
                    ok = true;
                    break;
                }
                let _ = fs::remove_file(&staged_dest);
            }
            if !ok {
                if let Ok(mut eg) = errs.lock() {
                    eg.push(rel.display().to_string());
                }
            }
            let n = done_count.fetch_add(1, std::sync::atomic::Ordering::Relaxed) + 1;
            set_status(status, &format!("⬇ Đang tải {} ({}/{})...", pack_name, n, total));
        });

        if let Ok(err_list) = errs.lock() {
            if !err_list.is_empty() {
                let sample = err_list.iter().take(4).cloned().collect::<Vec<_>>().join(", ");
                return Err(format!(
                    "Cài modpack thất bại: {}/{} file tải hoặc kiểm tra hash không đạt ({}). Không sửa instance hiện tại — hãy thử tải lại.",
                    err_list.len(),
                    total,
                    sample
                ));
            }
        }

        // Stage overrides/ then client-overrides/ in staging BEFORE modifying game_dir (with decompression cap)
        set_status(status, &format!("📦 Đang giải nén cấu hình {}...", pack_name));
        let mut override_rels: Vec<PathBuf> = Vec::new();
        let mut extracted_override_bytes: u64 = 0;
        for prefix in ["overrides/", "client-overrides/"] {
            for i in 0..archive.len() {
                let Ok(entry) = archive.by_index(i) else { continue };
                let name = entry.name().replace('\\', "/");
                let Some(rel_raw) = name.strip_prefix(prefix) else { continue };
                if rel_raw.is_empty() || entry.is_dir() {
                    continue;
                }
                let rel = sanitize_mrpack_rel_path(rel_raw)?;
                let remaining = MAX_MRPACK_OVERRIDE_TOTAL_BYTES.saturating_sub(extracted_override_bytes);
                let staged_ov = stage_dir.join(&rel);
                if let Some(parent) = staged_ov.parent() {
                    fs::create_dir_all(parent).map_err(|e| e.to_string())?;
                }
                let mut out = fs::File::create(&staged_ov).map_err(|e| e.to_string())?;
                let copied = std::io::copy(&mut entry.take(remaining.saturating_add(1)), &mut out)
                    .map_err(|e| e.to_string())?;
                extracted_override_bytes = extracted_override_bytes.saturating_add(copied);
                if extracted_override_bytes > MAX_MRPACK_OVERRIDE_TOTAL_BYTES {
                    return Err("Dữ liệu giải nén overrides vượt quá giới hạn an toàn 512 MB.".to_string());
                }
                if !override_rels.contains(&rel) {
                    override_rels.push(rel);
                }
            }
        }

        fs::create_dir_all(game_dir).map_err(|e| format!("Không tạo được thư mục game: {}", e))?;

        let mut all_commit_rels: Vec<PathBuf> = validated_files.iter().map(|(rel, _)| rel.clone()).collect();
        for rel in override_rels {
            if !all_commit_rels.contains(&rel) {
                all_commit_rels.push(rel);
            }
        }
        for rel in &all_commit_rels {
            let src = stage_dir.join(rel);
            let dest = game_dir.join(rel);
            if let Some(parent) = dest.parent() {
                fs::create_dir_all(parent).map_err(|e| e.to_string())?;
            }
            fs::copy(&src, &dest).map_err(|e| format!("Lỗi chép '{}': {}", rel.display(), e))?;
        }

        let lock = ModpackLockInfo {
            pack_name: pack_name.clone(),
            version_id: index.version_id.clone(),
            mc_version: mc_version.clone(),
            loader: loader.modrinth_slug().to_string(),
            loader_version: loader_version.clone(),
            source: "modrinth-mrpack".to_string(),
            file_count: total,
            installed_at_epoch: (epoch_ms / 1000) as u64,
        };
        if let Ok(lock_json) = serde_json::to_string_pretty(&lock) {
            fs::write(game_dir.join(".vn_modpack_lock.json"), lock_json)
                .map_err(|e| format!("Không ghi được .vn_modpack_lock.json: {}", e))?;
        }

        Ok(total)
    })();

    let _ = fs::remove_dir_all(&stage_dir);
    let file_count = stage_result?;

    Ok(MrpackInstallResult {
        pack_name,
        version_id: index.version_id,
        mc_version,
        loader,
        loader_version,
        file_count,
    })
}

pub fn install_mrpack_from_modrinth_v2(
    client: &Client,
    project: &str,
    mc_version: &str,
    loader_slug: &str,
    game_dir: &Path,
    status: &Arc<Mutex<String>>,
) -> Result<MrpackInstallResult, String> {
    let loader = loader_slug.trim().to_lowercase();
    let versions = if loader.is_empty() || loader == "vanilla" {
        fetch_versions(client, project, None, Some(mc_version))?
    } else {
        let l = format!("[\"{}\"]", loader);
        fetch_versions(client, project, Some(&l), Some(mc_version))?
    };
    let ordered = order_versions_by_stability(&versions);
    let ver = ordered
        .into_iter()
        .find(|v| {
            (v.game_versions.is_empty() || v.game_versions.iter().any(|g| g == mc_version))
                && (loader.is_empty()
                    || loader == "vanilla"
                    || v.loaders.is_empty()
                    || v.loaders.iter().any(|l| l.eq_ignore_ascii_case(&loader)))
        })
        .ok_or_else(|| {
            format!(
                "Modpack '{}' không có bản tương thích với Minecraft {} ({}).",
                project, mc_version, loader_slug
            )
        })?;
    let file = ver
        .files
        .iter()
        .find(|f| f.primary.unwrap_or(false))
        .or_else(|| ver.files.first())
        .ok_or_else(|| "Modpack không có file .mrpack tải về.".to_string())?;
    let tmp = std::env::temp_dir().join(format!("vn_dl_{}_{}", std::process::id(), file.filename));
    set_status(status, &format!("⬇ Đang tải {}...", file.filename));
    let expected_sha1 = file.hashes.as_ref().and_then(|h| h.sha1.as_deref());
    let dl_res = download_file_verified(client, &file.url, &tmp, expected_sha1);
    if let Err(e) = dl_res {
        let _ = fs::remove_file(&tmp);
        return Err(e);
    }
    let res = install_mrpack_file_v2(client, &tmp, game_dir, status);
    let _ = fs::remove_file(&tmp);
    res
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_fps_pack_excludes_heavy_stutter_mods() {
        let slugs: Vec<&str> = FPS_PACK.iter().map(|(s, _)| *s).collect();
        assert_eq!(slugs.len(), 19);
        assert!(!slugs.contains(&"c2me-fabric"));
        assert!(!slugs.contains(&"exordium"));
        assert!(!slugs.contains(&"threadtweak"));
        assert!(!slugs.contains(&"inventoryhud"), "CurseForge-only InventoryHUD must be excluded");
        assert!(slugs.contains(&"sodium"));
        assert!(slugs.contains(&"lithium"));
    }

    #[test]
    fn test_order_versions_by_stability() {
        let mk = |vn: &str, vt: &str| ProjectVersion {
            id: String::new(),
            project_id: String::new(),
            version_number: Some(vn.to_string()),
            version_type: Some(vt.to_string()),
            game_versions: Vec::new(),
            loaders: Vec::new(),
            files: Vec::new(),
            dependencies: Vec::new(),
        };
        let list = vec![
            mk("0.4.0-alpha", "alpha"),
            mk("0.8.14-beta.3", "beta"),
            mk("0.6.13", "release"),
        ];
        let ordered = order_versions_by_stability(&list);
        assert_eq!(ordered[0].version_number.as_deref(), Some("0.6.13"));
        assert_eq!(ordered[1].version_number.as_deref(), Some("0.8.14-beta.3"));
        assert_eq!(ordered[2].version_number.as_deref(), Some("0.4.0-alpha"));
    }

    #[test]
    fn test_sodium_constraint_matching() {
        let deps = vec!["0.9.3+mc26.3".to_string()];
        let breaks = vec!["<=0.9.3-beta.1".to_string()];
        assert!(!satisfies_all_constraints("0.9.2+mc26.3", &deps, &breaks));
        assert!(satisfies_all_constraints("0.9.3+mc26.3", &deps, &breaks));

        let deps_beta = vec!["0.8.14-beta.2+mc1.21.1".to_string()];
        assert!(satisfies_all_constraints("0.8.14-beta.2+mc1.21.1", &deps_beta, &[]));
        assert!(!satisfies_all_constraints("0.8.14-beta.3+mc1.21.1", &deps_beta, &[]));
    }

    #[test]
    fn test_jar_fabric_id_and_java_parsing() {
        let tmp = std::env::temp_dir().join("vn_launcher_test_c2me_java25.jar");
        {
            let f = fs::File::create(&tmp).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("fabric.mod.json", opts).unwrap();
            zw.write_all(br#"{"id":"c2me-opts-natives-math","version":"0.4.0","depends":{"java":">=25"}}"#).unwrap();
            zw.finish().unwrap();
        }
        let (mid, req_java) = jar_fabric_id_and_java(&tmp);
        let _ = fs::remove_file(&tmp);
        assert_eq!(mid.as_deref(), Some("c2me-opts-natives-math"));
        assert_eq!(req_java, Some(25));
    }

    #[test]
    fn test_search_hit_strict_instance_compatibility() {
        let hit = SearchHit {
            project_id: "AANobbMI".into(),
            slug: "sodium".into(),
            title: "Sodium".into(),
            description: "Fast renderer".into(),
            author: "jellysquid3".into(),
            downloads: 100_000,
            icon_url: Some("https://cdn.modrinth.com/icon.png".into()),
            versions: vec!["1.21.11".into(), "26.3".into()],
            categories: vec!["optimization".into(), "fabric".into(), "neoforge".into()],
            latest_version: Some("0.9.3".into()),
        };
        assert!(hit.supports_instance(ContentKind::Mod, "26.3", "fabric"));
        assert!(hit.supports_instance(ContentKind::Mod, "1.21.11", "neoforge"));
        assert!(!hit.supports_instance(ContentKind::Mod, "1.21.11", "forge"));
        assert!(!hit.supports_instance(ContentKind::Mod, "1.21.10", "fabric"), "No close-enough MC fallback");
        assert!(!hit.supports_instance(ContentKind::Mod, "26.3", "vanilla"));
    }

    #[test]
    fn test_mrpack_sanitize_paths_and_rejects_curseforge_or_manual_dir() {
        assert!(sanitize_mrpack_rel_path("../evil.jar").is_err());
        assert!(sanitize_mrpack_rel_path("/etc/passwd").is_err());
        assert!(sanitize_mrpack_rel_path("C:\\Windows\\system.dll").is_err());
        assert_eq!(
            sanitize_mrpack_rel_path("mods/sodium-0.9.3.jar").unwrap(),
            PathBuf::from("mods").join("sodium-0.9.3.jar")
        );

        let base = std::env::temp_dir().join(format!("vn_mrpack_fmt_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("manual_mods")).unwrap();
        let game_dir = base.join("game");
        let client = crate::mojang::build_http_client(5).unwrap();
        let status = Arc::new(Mutex::new(String::new()));

        // Directory is rejected cleanly
        let err_dir = install_mrpack_file_v2(&client, &base.join("manual_mods"), &game_dir, &status).unwrap_err();
        assert!(err_dir.contains("thư mục thường"));

        // CurseForge zip is rejected cleanly
        let cf_zip = base.join("cf-pack.zip");
        {
            let f = fs::File::create(&cf_zip).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("manifest.json", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(br#"{"minecraft":{"version":"1.20.1"}}"#).unwrap();
            zw.finish().unwrap();
        }
        let err_cf = install_mrpack_file_v2(&client, &cf_zip, &game_dir, &status).unwrap_err();
        assert!(err_cf.contains("CurseForge"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_mrpack_staged_sha512_rollback_and_lockfile() {
        use sha1::{Digest, Sha1};
        use std::io::Read as _;
        use std::net::TcpListener;

        let base = std::env::temp_dir().join(format!("vn_mrpack_e2e_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let game_dir = base.join("game");
        fs::create_dir_all(&game_dir).unwrap();

        let payload = b"PK_DUMMY_MOD_CONTENT_FOR_MRPACK_TEST";
        let sha1_hex = {
            let mut h = Sha1::new();
            h.update(payload);
            format!("{:x}", h.finalize())
        };
        let sha512_hex = crate::mojang::sha512_bytes_hex(payload);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let payload_vec = payload.to_vec();
        std::thread::spawn(move || {
            for _ in 0..8 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut req_buf = [0u8; 1024];
                    let n = stream.read(&mut req_buf).unwrap_or(0);
                    let req_s = String::from_utf8_lossy(&req_buf[..n]);
                    if req_s.contains("GET /ok.jar") {
                        let hdr = format!(
                            "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                            payload_vec.len()
                        );
                        let _ = stream.write_all(hdr.as_bytes());
                        let _ = stream.write_all(&payload_vec);
                    } else {
                        let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                    }
                    let _ = stream.flush();
                }
            }
        });

        let client = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
        let status = Arc::new(Mutex::new(String::new()));

        // 1. Failing download pack -> MUST abort without extracting overrides or writing lockfile
        let fail_pack = base.join("fail.mrpack");
        {
            let f = fs::File::create(&fail_pack).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("modrinth.index.json", opts).unwrap();
            let idx = serde_json::json!({
                "formatVersion": 1,
                "game": "minecraft",
                "versionId": "1.0.0",
                "name": "FailPack",
                "dependencies": {"minecraft": "26.3", "neoforge": "26.3.0.1"},
                "files": [{
                    "path": "mods/missing.jar",
                    "downloads": [format!("http://{}/missing.jar", addr)],
                    "hashes": {"sha1": sha1_hex, "sha512": sha512_hex}
                }]
            });
            zw.write_all(idx.to_string().as_bytes()).unwrap();
            zw.start_file("overrides/options.txt", opts).unwrap();
            zw.write_all(b"fov:1.0\n").unwrap();
            zw.finish().unwrap();
        }
        let fail_err = install_mrpack_file_v2(&client, &fail_pack, &game_dir, &status).unwrap_err();
        assert!(fail_err.contains("thất bại"));
        assert!(!game_dir.join("options.txt").exists(), "Failed pack must NOT extract partial overrides");
        assert!(!game_dir.join(".vn_modpack_lock.json").exists());

        // 2. Valid SHA1+SHA512 NeoForge pack -> installs files, overrides, loader, & lockfile
        let ok_pack = base.join("ok.mrpack");
        {
            let f = fs::File::create(&ok_pack).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            zw.start_file("modrinth.index.json", opts).unwrap();
            let idx = serde_json::json!({
                "formatVersion": 1,
                "game": "minecraft",
                "versionId": "2.6.0",
                "name": "NeoPack",
                "dependencies": {"minecraft": "26.3", "neoforge": "26.3.0.12"},
                "files": [{
                    "path": "mods/sample.jar",
                    "downloads": [format!("http://{}/ok.jar", addr)],
                    "hashes": {"sha1": sha1_hex, "sha512": sha512_hex}
                }]
            });
            zw.write_all(idx.to_string().as_bytes()).unwrap();
            zw.start_file("overrides/config/sample.txt", opts).unwrap();
            zw.write_all(b"ok=true\n").unwrap();
            zw.finish().unwrap();
        }
        let ok = install_mrpack_file_v2(&client, &ok_pack, &game_dir, &status).unwrap();
        assert_eq!(ok.pack_name, "NeoPack");
        assert_eq!(ok.mc_version, "26.3");
        assert_eq!(ok.loader, crate::config::ModLoader::NeoForge);
        assert_eq!(ok.loader_version.as_deref(), Some("26.3.0.12"));
        assert!(game_dir.join("mods").join("sample.jar").exists());
        assert!(game_dir.join("config").join("sample.txt").exists());
        assert!(game_dir.join(".vn_modpack_lock.json").exists());

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_staged_mod_install_aborts_on_existing_conflict() {
        let base = std::env::temp_dir().join(format!("vn_mod_stage_cnf_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let stage = base.join("stage");
        let mods = base.join("mods");
        fs::create_dir_all(&stage).unwrap();
        fs::create_dir_all(&mods).unwrap();

        let mk = |path: &Path, json: &str| {
            let f = fs::File::create(path).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(json.as_bytes()).unwrap();
            zw.finish().unwrap();
        };

        mk(&mods.join("sodium-0.9.3.jar"), r#"{"id":"sodium","version":"0.9.3"}"#);
        mk(&stage.join("old-iris.jar"), r#"{"id":"iris","version":"1.0.0","depends":{"sodium":"<0.9.0"}}"#);

        let err = verify_staged_mods_before_commit(&stage, &mods, "fabric", "26.3").unwrap_err();
        assert!(err.contains("sodium"));

        // Nested JAR-in-JAR inside a staged mod must satisfy dependency cleanly without false missing-dep errors
        let stage_ok = base.join("stage_nested");
        let mods_ok = base.join("mods_nested");
        fs::create_dir_all(&stage_ok).unwrap();
        fs::create_dir_all(&mods_ok).unwrap();
        {
            let mut sub_bytes = Vec::new();
            {
                let cur = std::io::Cursor::new(&mut sub_bytes);
                let mut szw = zip::ZipWriter::new(cur);
                szw.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
                szw.write_all(br#"{"id":"lib-sub","version":"2.1.0"}"#).unwrap();
                szw.finish().unwrap();
            }
            let f = fs::File::create(stage_ok.join("outer-mod.jar")).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            zw.start_file("fabric.mod.json", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(br#"{"id":"outer-mod","version":"1.0.0","depends":{"lib-sub":">=2.0.0"}}"#).unwrap();
            zw.start_file("META-INF/jars/lib-sub-2.1.0.jar", zip::write::SimpleFileOptions::default()).unwrap();
            zw.write_all(&sub_bytes).unwrap();
            zw.finish().unwrap();
        }
        verify_staged_mods_before_commit(&stage_ok, &mods_ok, "fabric", "26.3").unwrap();

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_fault_injection_http_errors_mrpack_env_and_archive_bounds() {
        use std::io::{Read, Write};
        use std::net::TcpListener;

        let base = std::env::temp_dir().join(format!("vn_modrinth_fi_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let gd = base.join("game");
        fs::create_dir_all(gd.join("mods")).unwrap();
        let existing_mod = gd.join("mods").join("keep-existing.jar");
        fs::write(&existing_mod, b"original").unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop_srv = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let stop_srv_bg = Arc::clone(&stop_srv);
        listener.set_nonblocking(true).unwrap();
        let srv = std::thread::spawn(move || {
            while !stop_srv_bg.load(std::sync::atomic::Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(std::time::Duration::from_millis(10));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut req_buf = [0u8; 1024];
                let n = stream.read(&mut req_buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&req_buf[..n]);
                if req.contains("/404") {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                } else if req.contains("/429") {
                    let _ = stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                } else if req.contains("/503") {
                    let _ = stream.write_all(b"HTTP/1.1 503 Service Unavailable\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                } else if req.contains("/trunc") {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1000\r\nConnection: close\r\n\r\nabc");
                } else if req.contains("/good.jar") {
                    let payload = b"fake-valid-client-mod-bytes";
                    let hdr = format!(
                        "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                        payload.len()
                    );
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(payload);
                }
            }
        });

        let client = crate::mojang::build_http_client(10).unwrap();
        let status = Arc::new(Mutex::new(String::new()));

        for code_path in ["404", "429", "503", "trunc"] {
            let err = download_file_verified(
                &client,
                &format!("http://{}/{}", addr, code_path),
                &base.join(format!("{}.jar", code_path)),
                None,
            )
            .unwrap_err();
            assert!(!err.is_empty(), "Expected error for fault /{}", code_path);
        }

        // .mrpack with server-only entry (must be skipped cleanly), valid client entry + overrides/ + client-overrides/
        let good_payload = b"fake-valid-client-mod-bytes";
        let good_sha1 = {
            use sha1::{Digest, Sha1};
            let mut h = Sha1::new();
            h.update(good_payload);
            format!("{:x}", h.finalize())
        };
        let mrpack_ok = base.join("client_server_env.mrpack");
        {
            let f = fs::File::create(&mrpack_ok).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            let idx = serde_json::json!({
                "formatVersion": 1,
                "game": "minecraft",
                "versionId": "v1",
                "name": "Env Filter Pack",
                "dependencies": { "minecraft": "1.21.11", "fabric-loader": "0.18.4" },
                "files": [
                    {
                        "path": "mods/server-only.jar",
                        "env": { "client": "unsupported", "server": "required" },
                        "hashes": { "sha1": "0000000000000000000000000000000000000000" },
                        "downloads": [format!("http://{}/404", addr)],
                        "fileSize": 100
                    },
                    {
                        "path": "mods/client-ok.jar",
                        "env": { "client": "required", "server": "optional" },
                        "hashes": { "sha1": good_sha1 },
                        "downloads": [format!("http://{}/good.jar", addr)],
                        "fileSize": good_payload.len()
                    }
                ]
            });
            zw.start_file("modrinth.index.json", opts).unwrap();
            zw.write_all(serde_json::to_string(&idx).unwrap().as_bytes()).unwrap();
            zw.start_file("overrides/config/common.txt", opts).unwrap();
            zw.write_all(b"common_cfg").unwrap();
            zw.start_file("client-overrides/options.txt", opts).unwrap();
            zw.write_all(b"fov:1.0").unwrap();
            zw.finish().unwrap();
        }
        let res = install_mrpack_file_v2(&client, &mrpack_ok, &gd, &status).unwrap();
        assert_eq!(res.file_count, 1);
        assert!(gd.join("mods/client-ok.jar").exists());
        assert!(!gd.join("mods/server-only.jar").exists(), "Server-only mod must be skipped cleanly");
        assert!(gd.join("config/common.txt").exists());
        assert!(gd.join("options.txt").exists());
        assert!(existing_mod.exists());

        // Path traversal inside overrides/ must reject BEFORE touching game_dir
        let mrpack_trav = base.join("trav.mrpack");
        {
            let f = fs::File::create(&mrpack_trav).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            let idx = serde_json::json!({
                "formatVersion": 1,
                "game": "minecraft",
                "versionId": "v1",
                "name": "Trav Pack",
                "dependencies": { "minecraft": "1.21.11", "fabric-loader": "0.18.4" },
                "files": []
            });
            zw.start_file("modrinth.index.json", opts).unwrap();
            zw.write_all(serde_json::to_string(&idx).unwrap().as_bytes()).unwrap();
            zw.start_file("overrides/../escape.txt", opts).unwrap();
            zw.write_all(b"evil").unwrap();
            zw.finish().unwrap();
        }
        assert!(install_mrpack_file_v2(&client, &mrpack_trav, &gd, &status).is_err());

        stop_srv.store(true, std::sync::atomic::Ordering::SeqCst);
        let _ = srv.join();
        let _ = fs::remove_dir_all(&base);
    }
}
