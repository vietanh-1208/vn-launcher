use crate::mojang::download_file_verified;
use rayon::prelude::*;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::fs;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

const API: &str = "https://api.modrinth.com/v2";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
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
            ContentKind::ResourcePack => crate::ui::tr("Gói tài nguyên", "Resource Packs"),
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
    #[allow(dead_code)]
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

#[allow(dead_code)]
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

#[allow(dead_code)]
pub fn default_famous_mods() -> Vec<FamousMod> {
    to_famous_vec(FAMOUS_MODS_FALLBACK)
}

#[allow(dead_code)]
pub fn default_famous_packs() -> Vec<FamousMod> {
    to_famous_vec(FAMOUS_PACKS_FALLBACK)
}

#[allow(dead_code)]
pub fn default_famous_shaders() -> Vec<FamousMod> {
    to_famous_vec(FAMOUS_SHADERS_FALLBACK)
}

/// Fetches the latest curated famous list (`famous_mods.json` / `famous_packs.json` / `famous_shaders.json`) from GitHub.
#[allow(dead_code)]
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

#[allow(dead_code)]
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

#[derive(Default, Clone)]
struct JarMetadata {
    mod_id: Option<String>,
    display_name: Option<String>,
    version: Option<String>,
    description: Option<String>,
    loader_hint: Option<String>,
    supported_loaders: Vec<String>,
    mc_constraints: Vec<String>,
    required_deps: Vec<String>,
    provides: Vec<String>,
    declared_java: Option<u32>,
}

/// Strips inline `#` comments outside TOML single/double quotes and unquotes scalar strings.
fn strip_toml_scalar(raw: &str) -> String {
    let mut out = String::new();
    let mut in_single = false;
    let mut in_double = false;
    let mut escape = false;
    for ch in raw.chars() {
        if escape {
            out.push(ch);
            escape = false;
            continue;
        }
        if in_double && ch == '\\' {
            out.push(ch);
            escape = true;
            continue;
        }
        if ch == '\'' && !in_double {
            in_single = !in_single;
            out.push(ch);
            continue;
        }
        if ch == '"' && !in_single {
            in_double = !in_double;
            out.push(ch);
            continue;
        }
        if ch == '#' && !in_single && !in_double {
            break;
        }
        out.push(ch);
    }
    let trimmed = out.trim();
    if (trimmed.starts_with('"') && trimmed.ends_with('"') && trimmed.len() >= 2)
        || (trimmed.starts_with('\'') && trimmed.ends_with('\'') && trimmed.len() >= 2)
    {
        trimmed[1..trimmed.len() - 1].trim().to_string()
    } else {
        trimmed.trim_matches(['"', '\'']).trim().to_string()
    }
}

fn parse_mods_toml_metadata_full(content: &str, default_loader: &str) -> JarMetadata {
    #[derive(Default)]
    struct DepEntry {
        mod_id: String,
        version_range: String,
        dep_type: String,
        mandatory: Option<bool>,
        side: String,
    }

    let mut meta = JarMetadata::default();
    let mut loader_kind = default_loader.to_string();
    let mut mod_table_index = 0usize;
    let mut in_primary_mod = false;
    let mut in_dep = false;
    let mut cur_dep = DepEntry::default();
    let mut multiline_key: Option<(String, &'static str, String)> = None;
    let mut deps: Vec<DepEntry> = Vec::new();

    for raw_line in content.lines() {
        if let Some((key, delim, mut acc)) = multiline_key.take() {
            if let Some(end_idx) = raw_line.find(delim) {
                acc.push_str(&raw_line[..end_idx]);
                if in_primary_mod && key == "description" {
                    let clean = acc.trim().lines().next().unwrap_or("").trim();
                    if !clean.is_empty() {
                        meta.description = Some(clean.chars().take(120).collect());
                    }
                }
            } else {
                acc.push_str(raw_line);
                acc.push('\n');
                multiline_key = Some((key, delim, acc));
            }
            continue;
        }

        let trimmed = raw_line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }

        // Handle TOML section headers `[section]` or `[[section]]`, ignoring inline `#` comments.
        if trimmed.starts_with('[') {
            let header_part = trimmed.split('#').next().unwrap_or(trimmed).trim();
            if header_part.ends_with(']') {
                if in_dep && !cur_dep.mod_id.is_empty() {
                    deps.push(std::mem::take(&mut cur_dep));
                }
                in_primary_mod = false;
                in_dep = false;
                let header = header_part.trim_matches(['[', ']', ' ']);
                if header == "mods" {
                    mod_table_index += 1;
                    if mod_table_index == 1 {
                        in_primary_mod = true;
                    }
                } else if header == "dependencies" || header.starts_with("dependencies.") {
                    in_dep = true;
                    cur_dep = DepEntry::default();
                }
                continue;
            }
        }

        let Some((k_raw, v_raw)) = trimmed.split_once('=') else {
            continue;
        };
        let key = k_raw.trim();
        let val_raw_trimmed = v_raw.trim();

        // Track triple-quoted TOML strings (`'''...'''` or `"""..."""`) so inner text cannot be parsed as keys/headers.
        for delim in ["'''", "\"\"\""] {
            if let Some(rest) = val_raw_trimmed.strip_prefix(delim) {
                if let Some(end_idx) = rest.find(delim) {
                    if in_primary_mod && key == "description" {
                        let clean = rest[..end_idx].trim().lines().next().unwrap_or("").trim();
                        if !clean.is_empty() {
                            meta.description = Some(clean.chars().take(120).collect());
                        }
                    }
                } else {
                    multiline_key = Some((key.to_string(), delim, format!("{}\n", rest)));
                }
                break;
            }
        }
        if multiline_key.is_some()
            || val_raw_trimmed.starts_with("'''")
            || val_raw_trimmed.starts_with("\"\"\"")
        {
            continue;
        }

        let val = strip_toml_scalar(val_raw_trimmed);
        if in_primary_mod {
            match key {
                "modId" if !val.is_empty() => meta.mod_id = Some(val),
                "displayName" if !val.is_empty() => meta.display_name = Some(val),
                "version" if !val.is_empty() => meta.version = Some(val),
                "description" if !val.is_empty() => {
                    meta.description = Some(val.lines().next().unwrap_or(&val).chars().take(120).collect());
                }
                _ => {}
            }
        } else if in_dep {
            match key {
                "modId" => cur_dep.mod_id = val.to_lowercase(),
                "versionRange" => cur_dep.version_range = val,
                "type" => cur_dep.dep_type = val.to_lowercase(),
                "mandatory" => cur_dep.mandatory = Some(val.eq_ignore_ascii_case("true")),
                "side" => cur_dep.side = val.to_uppercase(),
                _ => {}
            }
        }
    }
    if in_dep && !cur_dep.mod_id.is_empty() {
        deps.push(cur_dep);
    }

    for dep in deps {
        if dep.mod_id == "neoforge" {
            loader_kind = "neoforge".to_string();
        }
        let required = if !dep.dep_type.is_empty() {
            dep.dep_type == "required"
        } else {
            dep.mandatory.unwrap_or(true)
        };
        if !required || dep.side == "SERVER" {
            continue;
        }
        if dep.mod_id == "minecraft" {
            if !dep.version_range.trim().is_empty() && dep.version_range.trim() != "*" {
                meta.mc_constraints
                    .extend(crate::optimize_pack::maven_range_to_constraints(&dep.version_range));
            }
        } else if dep.mod_id == "java" {
            for c in crate::optimize_pack::maven_range_to_constraints(&dep.version_range) {
                for part in c.split(' ') {
                    if let Some(m) = parse_java_major_constraint(part) {
                        meta.declared_java = Some(meta.declared_java.map_or(m, |cur| cur.max(m)));
                    }
                }
            }
        } else if !matches!(
            dep.mod_id.as_str(),
            "forge" | "neoforge" | "fabric" | "fabricloader" | "fabric-loader" | "fml"
        ) && !meta.required_deps.contains(&dep.mod_id)
        {
            meta.required_deps.push(dep.mod_id);
        }
    }

    meta.loader_hint = Some(loader_kind);
    meta
}

fn push_json_mc_or_deps(val: &serde_json::Value, meta: &mut JarMetadata) {
    let Some(obj) = val.as_object() else {
        return;
    };
    for (k, v) in obj {
        let low = k.to_lowercase();
        let mut list = Vec::new();
        if let Some(s) = v.as_str() {
            list.push(s.to_string());
        } else if let Some(arr) = v.as_array() {
            for x in arr {
                if let Some(s) = x.as_str() {
                    list.push(s.to_string());
                }
            }
        }
        if low == "minecraft" {
            meta.mc_constraints.extend(list);
        } else if low == "java" {
            for c in list {
                for part in c.split(' ') {
                    if let Some(m) = parse_java_major_constraint(part) {
                        meta.declared_java = Some(meta.declared_java.map_or(m, |cur| cur.max(m)));
                    }
                }
            }
        } else if !matches!(
            low.as_str(),
            "fabricloader" | "fabric-loader" | "quilt_loader" | "quilt-loader" | "mixinextras"
        ) && !meta.required_deps.contains(&low)
        {
            meta.required_deps.push(low);
        }
    }
}

pub(crate) fn detect_archive_loaders<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
) -> (Vec<String>, bool) {
    let mut has_fabric_json = false;
    let mut has_quilt_json = false;
    let mut has_mods_toml = false;
    let mut has_neoforge_toml = false;
    let mut has_forge_locator = false;
    let mut has_neoforge_locator = false;
    let mut has_modlauncher_service = false;
    let mut has_forge_pkg = false;
    let mut has_neoforge_pkg = false;
    let mut has_modlauncher_pkg = false;

    for i in 0..archive.len() {
        let Ok(entry) = archive.by_index(i) else {
            continue;
        };
        let norm = entry.name().replace('\\', "/").to_ascii_lowercase();
        let trimmed = norm.trim_start_matches("./");
        match trimmed {
            "fabric.mod.json" => has_fabric_json = true,
            "quilt.mod.json" => has_quilt_json = true,
            "meta-inf/mods.toml" => has_mods_toml = true,
            "meta-inf/neoforge.mods.toml" => has_neoforge_toml = true,
            "meta-inf/services/net.minecraftforge.forgespi.locating.imodlocator" => {
                has_forge_locator = true;
            }
            "meta-inf/services/net.neoforged.neoforgespi.locating.imodfilecandidatelocator"
            | "meta-inf/services/net.neoforged.neoforgespi.earlywindow.graphicsbootstrapper" => {
                has_neoforge_locator = true;
            }
            "meta-inf/services/cpw.mods.modlauncher.api.itransformationservice" => {
                has_modlauncher_service = true;
            }
            _ => {}
        }
        if trimmed.ends_with(".class") {
            let mut parts: Vec<&str> = trimmed.split('/').collect();
            if !parts.is_empty() {
                parts.pop();
            }
            for seg in parts {
                if matches!(seg, "forge" | "lexforge" | "forgelike") {
                    has_forge_pkg = true;
                } else if seg == "neoforge" {
                    has_neoforge_pkg = true;
                } else if seg == "modlauncher" {
                    has_modlauncher_pkg = true;
                }
            }
        }
    }

    let mut loaders = Vec::new();
    if has_fabric_json {
        loaders.push("fabric".to_string());
    }
    if has_quilt_json {
        loaders.push("quilt".to_string());
    }
    if has_mods_toml || has_forge_locator || (has_modlauncher_service && has_forge_pkg) {
        loaders.push("forge".to_string());
    }
    if has_neoforge_toml || has_neoforge_locator || (has_modlauncher_service && has_neoforge_pkg) {
        loaders.push("neoforge".to_string());
    }
    (loaders, has_modlauncher_pkg)
}

pub fn detect_jar_supported_loaders(path: &Path) -> Vec<String> {
    let Ok(file) = fs::File::open(path) else {
        return Vec::new();
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return Vec::new();
    };
    detect_archive_loaders(&mut archive).0
}

fn read_fabric_meta_from_archive<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>) -> Option<JarMetadata> {
    let mut f = archive.by_name("fabric.mod.json").ok()?;
    let mut raw = String::new();
    std::io::Read::read_to_string(&mut f, &mut raw).ok()?;
    let v = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    let mut meta = JarMetadata {
        mod_id: v.get("id").and_then(|x| x.as_str()).map(String::from),
        display_name: v.get("name").and_then(|x| x.as_str()).map(String::from),
        version: v.get("version").and_then(|x| x.as_str()).map(String::from),
        description: v.get("description").and_then(|x| x.as_str()).map(|s| {
            s.lines().next().unwrap_or(s).chars().take(120).collect()
        }),
        loader_hint: Some("fabric".into()),
        provides: v
            .get("provides")
            .and_then(|x| x.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|p| p.as_str().map(|s| s.to_lowercase()))
                    .collect()
            })
            .unwrap_or_default(),
        ..Default::default()
    };
    if let Some(deps) = v.get("depends") {
        push_json_mc_or_deps(deps, &mut meta);
    }
    Some(meta)
}

fn read_quilt_meta_from_archive<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>) -> Option<JarMetadata> {
    let mut f = archive.by_name("quilt.mod.json").ok()?;
    let mut raw = String::new();
    std::io::Read::read_to_string(&mut f, &mut raw).ok()?;
    let v = serde_json::from_str::<serde_json::Value>(&raw).ok()?;
    let ql = v.get("quilt_loader");
    let md = ql.and_then(|q| q.get("metadata"));
    let mut meta = JarMetadata {
        mod_id: ql.and_then(|q| q.get("id")).and_then(|x| x.as_str()).map(String::from),
        display_name: md.and_then(|m| m.get("name")).and_then(|x| x.as_str()).map(String::from),
        version: ql.and_then(|q| q.get("version")).and_then(|x| x.as_str()).map(String::from),
        description: md
            .and_then(|m| m.get("description"))
            .and_then(|x| x.as_str())
            .map(|s| s.lines().next().unwrap_or(s).chars().take(120).collect()),
        loader_hint: Some("quilt".into()),
        ..Default::default()
    };
    if let Some(arr) = ql.and_then(|q| q.get("depends")).and_then(|x| x.as_array()) {
        for dep in arr {
            if dep.get("optional").and_then(|x| x.as_bool()).unwrap_or(false) {
                continue;
            }
            if let Some(id) = dep.get("id").and_then(|x| x.as_str()) {
                let low = id.to_lowercase();
                if low == "minecraft" {
                    if let Some(v) = dep.get("versions").and_then(|x| x.as_str()) {
                        meta.mc_constraints.push(v.to_string());
                    }
                } else if !matches!(low.as_str(), "quilt_loader" | "quilt-loader" | "java")
                    && !meta.required_deps.contains(&low)
                {
                    meta.required_deps.push(low);
                }
            }
        }
    }
    Some(meta)
}

fn read_toml_meta_from_archive<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    entry_name: &str,
    loader: &str,
) -> Option<JarMetadata> {
    let mut f = archive.by_name(entry_name).ok()?;
    let mut raw = String::new();
    std::io::Read::read_to_string(&mut f, &mut raw).ok()?;
    Some(parse_mods_toml_metadata_full(&raw, loader))
}

fn parse_jar_metadata_detailed_for<R: Read + std::io::Seek>(
    archive: &mut zip::ZipArchive<R>,
    target_loader: Option<crate::config::ModLoader>,
) -> JarMetadata {
    let (loaders, _) = detect_archive_loaders(archive);

    let mut meta_opt = match target_loader {
        Some(crate::config::ModLoader::Forge) => {
            read_toml_meta_from_archive(archive, "META-INF/mods.toml", "forge")
                .or_else(|| {
                    if loaders.iter().any(|l| l == "forge") {
                        read_toml_meta_from_archive(archive, "META-INF/neoforge.mods.toml", "forge")
                    } else {
                        None
                    }
                })
                .or_else(|| {
                    if loaders.iter().any(|l| l == "forge") {
                        let mut fm = read_fabric_meta_from_archive(archive)?;
                        fm.required_deps.retain(|d| !d.starts_with("fabric"));
                        fm.loader_hint = Some("forge".into());
                        Some(fm)
                    } else {
                        None
                    }
                })
                .or_else(|| read_fabric_meta_from_archive(archive))
                .or_else(|| read_quilt_meta_from_archive(archive))
                .or_else(|| read_toml_meta_from_archive(archive, "META-INF/neoforge.mods.toml", "neoforge"))
        }
        Some(crate::config::ModLoader::NeoForge) => {
            read_toml_meta_from_archive(archive, "META-INF/neoforge.mods.toml", "neoforge")
                .or_else(|| read_toml_meta_from_archive(archive, "META-INF/mods.toml", "forge"))
                .or_else(|| {
                    if loaders.iter().any(|l| l == "neoforge") {
                        let mut fm = read_fabric_meta_from_archive(archive)?;
                        fm.required_deps.retain(|d| !d.starts_with("fabric"));
                        fm.loader_hint = Some("neoforge".into());
                        Some(fm)
                    } else {
                        None
                    }
                })
                .or_else(|| read_fabric_meta_from_archive(archive))
                .or_else(|| read_quilt_meta_from_archive(archive))
        }
        _ => read_fabric_meta_from_archive(archive)
            .or_else(|| read_quilt_meta_from_archive(archive))
            .or_else(|| read_toml_meta_from_archive(archive, "META-INF/neoforge.mods.toml", "neoforge"))
            .or_else(|| read_toml_meta_from_archive(archive, "META-INF/mods.toml", "forge")),
    };

    if let Some(ref mut meta) = meta_opt {
        meta.supported_loaders = loaders.clone();
        if target_loader.is_none() && loaders.len() > 1 {
            meta.loader_hint = Some(loaders.join("/"));
        }
        return meta.clone();
    }

    JarMetadata::default()
}

fn parse_jar_metadata_detailed<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>) -> JarMetadata {
    parse_jar_metadata_detailed_for(archive, None)
}

fn parse_jar_metadata(path: &Path) -> JarMetadata {
    let Ok(file) = fs::File::open(path) else {
        return JarMetadata::default();
    };
    let Ok(mut archive) = zip::ZipArchive::new(file) else {
        return JarMetadata::default();
    };
    parse_jar_metadata_detailed(&mut archive)
}

pub fn content_dir_fingerprint(kind: ContentKind, game_dir: &Path) -> u64 {
    let dir = game_dir.join(kind.folder());
    let Ok(entries) = fs::read_dir(&dir) else {
        return 0;
    };
    let mut items: Vec<(String, u64)> = entries
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().to_string_lossy().to_string();
            let size = entry.metadata().map(|m| m.len()).unwrap_or(0);
            Some((name, size))
        })
        .collect();
    items.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hash: u64 = 14695981039346656037;
    for (name, size) in items {
        for b in name.as_bytes() {
            hash ^= *b as u64;
            hash = hash.wrapping_mul(1099511628211);
        }
        hash ^= size;
        hash = hash.wrapping_mul(1099511628211);
    }
    hash
}

#[allow(dead_code)]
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

#[allow(dead_code)]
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
        let lower_name = name.to_ascii_lowercase();
        let enabled = match kind {
            ContentKind::Mod => {
                if lower_name.ends_with(".jar") {
                    true
                } else if lower_name.ends_with(".jar.disabled") {
                    false
                } else {
                    continue;
                }
            }
            _ => {
                if !(is_dir || lower_name.ends_with(".zip")) {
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

fn describe_io_error(err: &std::io::Error) -> String {
    match err.raw_os_error() {
        Some(32) | Some(33) => "file đang được game hoặc tiến trình khác mở/khoá (sharing violation)".to_string(),
        Some(5) => "bị từ chối quyền ghi/truy cập (kiểm tra quyền thư mục hoặc file đang bị khoá)".to_string(),
        _ if err.kind() == std::io::ErrorKind::PermissionDenied => {
            "không đủ quyền truy cập hoặc file đang bị tiến trình khác khoá".to_string()
        }
        _ if err.kind() == std::io::ErrorKind::NotFound => "không tìm thấy file hoặc thư mục".to_string(),
        _ => err.to_string(),
    }
}

pub fn has_shader_support_mod(game_dir: &Path) -> bool {
    list_installed(ContentKind::Mod, game_dir).iter().any(|m| {
        if !m.enabled {
            return false;
        }
        let id = m.mod_id.as_deref().unwrap_or("").to_ascii_lowercase();
        matches!(id.as_str(), "iris" | "oculus" | "optifine")
            || matches_mod_slug(&m.name, "iris")
            || matches_mod_slug(&m.name, "oculus")
            || matches_mod_slug(&m.name, "optifine")
    })
}

pub fn toggle_mod(item: &InstalledItem) -> Result<(), String> {
    let new_name = if item.enabled {
        format!("{}.disabled", item.name)
    } else if item.name.len() > 9 && item.name[item.name.len() - 9..].eq_ignore_ascii_case(".disabled") {
        item.name[..item.name.len() - 9].to_string()
    } else {
        item.name.clone()
    };
    let new_path = item.path.parent().unwrap_or_else(|| Path::new(".")).join(new_name);
    fs::rename(&item.path, new_path)
        .map_err(|e| format!("Không đổi được trạng thái '{}': {}", item.name, describe_io_error(&e)))
}

pub fn delete_item(item: &InstalledItem) -> Result<(), String> {
    if item.is_dir {
        fs::remove_dir_all(&item.path)
            .map_err(|e| format!("Không xoá được thư mục '{}': {}", item.name, describe_io_error(&e)))
    } else {
        fs::remove_file(&item.path)
            .map_err(|e| format!("Không xoá được '{}': {}", item.name, describe_io_error(&e)))
    }
}

#[derive(Debug, Clone, Default)]
pub struct LocalImportReport {
    pub instance_id: String,
    pub instance_name: String,
    pub kind_label: String,
    pub dest_folder: String,
    pub cancelled: bool,
    pub added: Vec<String>,
    pub skipped: Vec<String>,
    pub warnings: Vec<String>,
    pub errors: Vec<String>,
}

impl LocalImportReport {
    pub fn summary_message(&self) -> (String, bool) {
        if self.cancelled {
            return (
                format!("Đã huỷ chọn {} từ máy — không thay đổi dữ liệu của {}.", self.kind_label.to_lowercase(), self.instance_name),
                false,
            );
        }
        if !self.added.is_empty() && self.errors.is_empty() && self.skipped.is_empty() && self.warnings.is_empty() {
            return (
                format!(
                    "Đã thêm {} {} vào {}/ của {}.",
                    self.added.len(),
                    self.kind_label.to_lowercase(),
                    self.dest_folder,
                    self.instance_name
                ),
                false,
            );
        }
        let mut parts = Vec::new();
        if !self.added.is_empty() {
            parts.push(format!("thêm {}", self.added.len()));
        }
        if !self.skipped.is_empty() {
            parts.push(format!("bỏ qua {}", self.skipped.len()));
        }
        if !self.warnings.is_empty() {
            parts.push(format!("{} cảnh báo", self.warnings.len()));
        }
        if !self.errors.is_empty() {
            parts.push(format!("{} lỗi", self.errors.len()));
        }
        let has_err = self.added.is_empty() && !self.errors.is_empty();
        let detail = self
            .errors
            .first()
            .or_else(|| self.warnings.first())
            .or_else(|| self.skipped.first())
            .map(|s| format!(" ({})", s))
            .unwrap_or_default();
        (
            format!(
                "Nhập {} vào {}/ ({}): {}{}",
                self.kind_label.to_lowercase(),
                self.dest_folder,
                self.instance_name,
                if parts.is_empty() { "không có file nào".to_string() } else { parts.join(", ") },
                detail
            ),
            has_err,
        )
    }
}

fn collect_nested_jar_ids<R: Read + std::io::Seek>(archive: &mut zip::ZipArchive<R>) -> Vec<String> {
    let mut ids = Vec::new();
    let names: Vec<String> = (0..archive.len())
        .filter_map(|i| {
            let entry = archive.by_index(i).ok()?;
            let n = entry.name().to_string();
            let low = n.to_ascii_lowercase();
            if low.starts_with("meta-inf/jars/") && low.ends_with(".jar") && entry.size() <= 16 * 1024 * 1024 {
                Some(n)
            } else {
                None
            }
        })
        .take(64)
        .collect();
    for name in names {
        let mut buf = Vec::new();
        if let Ok(mut entry) = archive.by_name(&name) {
            if entry.read_to_end(&mut buf).is_ok() {
                if let Ok(mut sub) = zip::ZipArchive::new(std::io::Cursor::new(buf)) {
                    let sub_meta = parse_jar_metadata_detailed(&mut sub);
                    if let Some(mid) = sub_meta.mod_id {
                        ids.push(mid.to_lowercase());
                    }
                    ids.extend(sub_meta.provides);
                }
            }
        }
    }
    ids
}

fn copy_file_no_overwrite(src: &Path, dest: &Path) -> Result<(), String> {
    let parent = dest.parent().ok_or_else(|| "Đường dẫn đích không hợp lệ".to_string())?;
    fs::create_dir_all(parent)
        .map_err(|e| format!("Không tạo được thư mục '{}': {}", parent.display(), describe_io_error(&e)))?;

    let tmp = parent.join(format!(
        ".vn_import_tmp_{}_{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0)
    ));
    let copy_res = (|| -> Result<(), String> {
        let mut reader = fs::File::open(src)
            .map_err(|e| format!("Không mở được file nguồn '{}': {}", src.display(), describe_io_error(&e)))?;
        let mut writer = fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)
            .map_err(|e| format!("Không tạo được file tạm tại đích: {}", describe_io_error(&e)))?;
        std::io::copy(&mut reader, &mut writer)
            .map_err(|e| format!("Lỗi chép dữ liệu file: {}", describe_io_error(&e)))?;
        writer
            .sync_all()
            .map_err(|e| format!("Lỗi đồng bộ file xuống đĩa: {}", describe_io_error(&e)))?;
        if dest.exists() {
            return Err("File đích đã tồn tại (không ghi đè âm thầm)".to_string());
        }
        fs::rename(&tmp, dest)
            .map_err(|e| format!("Không lưu được vào '{}': {}", dest.display(), describe_io_error(&e)))?;
        Ok(())
    })();
    if copy_res.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    copy_res
}

fn build_existing_mod_ids(mods_dir: &Path) -> HashMap<String, String> {
    let mut map = HashMap::new();
    let Ok(entries) = fs::read_dir(mods_dir) else {
        return map;
    };
    for entry in entries.flatten() {
        let p = entry.path();
        if p.is_dir() {
            continue;
        }
        let fname = match p.file_name().and_then(|n| n.to_str()) {
            Some(s) => s.to_string(),
            None => continue,
        };
        let low = fname.to_ascii_lowercase();
        if !(low.ends_with(".jar") || low.ends_with(".jar.disabled")) {
            continue;
        }
        if let Ok(f) = fs::File::open(&p) {
            if let Ok(mut archive) = zip::ZipArchive::new(f) {
                let meta = parse_jar_metadata_detailed(&mut archive);
                if let Some(mid) = meta.mod_id {
                    map.entry(mid.to_lowercase()).or_insert_with(|| fname.clone());
                }
                for prov in meta.provides {
                    map.entry(prov).or_insert_with(|| fname.clone());
                }
                for nested in collect_nested_jar_ids(&mut archive) {
                    map.entry(nested).or_insert_with(|| fname.clone());
                }
            }
        }
    }
    map
}

pub fn import_local_files(
    kind: ContentKind,
    files: &[PathBuf],
    dest_game_dir: &Path,
    instance: &crate::config::InstanceConfig,
) -> LocalImportReport {
    let folder = kind.folder();
    let mut report = LocalImportReport {
        instance_id: instance.id.clone(),
        instance_name: instance.name.clone(),
        kind_label: kind.label().to_string(),
        dest_folder: folder.to_string(),
        ..Default::default()
    };

    if files.is_empty() {
        report.cancelled = true;
        return report;
    }

    let dest_dir = dest_game_dir.join(folder);
    if let Err(e) = fs::create_dir_all(&dest_dir) {
        report.errors.push(format!(
            "Không chuẩn bị được thư mục {}/ của '{}': {}",
            folder,
            instance.name,
            describe_io_error(&e)
        ));
        return report;
    }

    let existing_lower_names: HashSet<String> = fs::read_dir(&dest_dir)
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().to_str().map(|s| s.to_ascii_lowercase()))
        .collect();

    let mut seen_batch_names: HashSet<String> = HashSet::new();
    let mut known_mod_ids = if kind == ContentKind::Mod {
        build_existing_mod_ids(&dest_dir)
    } else {
        HashMap::new()
    };

    struct CopiedModAudit {
        filename: String,
        meta: JarMetadata,
        bytecode_java: Option<u32>,
    }
    let mut copied_mods: Vec<CopiedModAudit> = Vec::new();
    let mut copied_any_shader = false;
    let instance_java_major = crate::java::recommended_java_major(&instance.mc_version, None);

    for src in files {
        let Some(fname_os) = src.file_name() else {
            report.errors.push(format!("Đường dẫn không hợp lệ: {}", src.display()));
            continue;
        };
        let fname = fname_os.to_string_lossy().to_string();
        let low_name = fname.to_ascii_lowercase();

        if !src.exists() {
            report.errors.push(format!("Không tìm thấy file '{}' ({}).", fname, src.display()));
            continue;
        }
        if src.is_dir() {
            report.skipped.push(format!(
                "Bỏ qua thư mục '{}': '+ Thêm file từ máy' chỉ nhận file ({}).",
                fname,
                match kind {
                    ContentKind::Mod => ".jar",
                    ContentKind::ResourcePack | ContentKind::Shader => ".zip nguyên bản",
                    ContentKind::Modpack => ".mrpack",
                }
            ));
            continue;
        }

        // Validate expected file extension per content type
        match kind {
            ContentKind::Mod => {
                if !low_name.ends_with(".jar") {
                    let hint_extra = if low_name.ends_with(".mrpack") {
                        "Đây là Modpack .mrpack — hãy chuyển sang mục Modpack để nhập."
                    } else if low_name.ends_with(".exe") || low_name.ends_with(".msi") {
                        "Đây là bộ cài riêng (.exe/.msi) hoặc client độc lập, không phải mod .jar để chép vào mods/."
                    } else if low_name.ends_with(".zip") {
                        "File .zip không phải mod .jar (nếu là Gói tài nguyên hoặc Shader, hãy chọn đúng mục tương ứng; không tự giải nén)."
                    } else {
                        "Chỉ hỗ trợ file mod định dạng .jar."
                    };
                    report.errors.push(format!("File '{}' không đúng định dạng mod .jar: {}", fname, hint_extra));
                    continue;
                }
            }
            ContentKind::ResourcePack | ContentKind::Shader => {
                if !low_name.ends_with(".zip") {
                    let hint_extra = if low_name.ends_with(".jar") {
                        "File .jar là mod — hãy chuyển sang mục Mod để thêm."
                    } else {
                        "Chỉ hỗ trợ file .zip (giữ nguyên file .zip, không tự giải nén)."
                    };
                    report.errors.push(format!("File '{}' không đúng định dạng .zip: {}", fname, hint_extra));
                    continue;
                }
            }
            ContentKind::Modpack => {
                report.errors.push(format!(
                    "File '{}' thuộc mục Modpack (.mrpack) và cần dùng trình nhập Modpack chuyên biệt.",
                    fname
                ));
                continue;
            }
        }

        // Check readability, sharing/lock errors, non-empty size, and valid ZIP/JAR header
        let open_file = match fs::File::open(src) {
            Ok(f) => f,
            Err(e) => {
                report.errors.push(format!("Không thể đọc '{}': {}", fname, describe_io_error(&e)));
                continue;
            }
        };
        let file_len = open_file.metadata().map(|m| m.len()).unwrap_or(0);
        if file_len == 0 {
            report.errors.push(format!("File '{}' bị rỗng (0 byte) hoặc hỏng.", fname));
            continue;
        }
        let mut archive = match zip::ZipArchive::new(open_file) {
            Ok(a) => a,
            Err(e) => {
                report.errors.push(format!(
                    "File '{}' không phải kho nén JAR/ZIP hợp lệ (file hỏng hoặc sai định dạng: {}).",
                    fname, e
                ));
                continue;
            }
        };

        // Check content-specific internal structure before copying
        let mut jar_meta = JarMetadata::default();
        let mut nested_ids = Vec::new();
        match kind {
            ContentKind::Mod => {
                jar_meta = parse_jar_metadata_detailed_for(&mut archive, Some(instance.loader));
                nested_ids = collect_nested_jar_ids(&mut archive);
                let has_mod_descriptor = archive.by_name("fabric.mod.json").is_ok()
                    || archive.by_name("quilt.mod.json").is_ok()
                    || archive.by_name("META-INF/mods.toml").is_ok()
                    || archive.by_name("META-INF/neoforge.mods.toml").is_ok()
                    || archive.by_name("mcmod.info").is_ok();
                let looks_like_standalone_installer = !has_mod_descriptor
                    && (low_name.contains("installer")
                        || archive.by_name("install_profile.json").is_ok()
                        || archive.by_name("net/fabricmc/installer/Main.class").is_ok());
                if looks_like_standalone_installer {
                    report.errors.push(format!(
                        "Bỏ qua '{}': Đây là file bộ cài đặt/client riêng, không phải mod .jar để chép vào mods/.",
                        fname
                    ));
                    continue;
                }
                if instance.loader == crate::config::ModLoader::Vanilla {
                    let req_loader = if jar_meta.supported_loaders.len() > 1 {
                        jar_meta.supported_loaders.join(" / ")
                    } else {
                        match jar_meta.loader_hint.as_deref() {
                            Some("fabric") => "Fabric".to_string(),
                            Some("neoforge") => "NeoForge".to_string(),
                            Some("forge") => "Forge".to_string(),
                            Some("quilt") => "Quilt".to_string(),
                            _ => "Fabric / NeoForge / Forge".to_string(),
                        }
                    };
                    report.skipped.push(format!(
                        "Đã bỏ qua '{}': Phiên bản '{}' đang chạy Minecraft Vanilla (không có bộ nạp mod). Thêm file mod .jar khác với cài mod loader — mod này cần bộ nạp {}. Launcher không tự đổi loader; hãy tạo hoặc chọn instance {} rồi thêm lại.",
                        fname, instance.name, req_loader, req_loader
                    ));
                    continue;
                }
            }
            ContentKind::ResourcePack => {
                let mut has_root_mcmeta = false;
                let mut has_nested_mcmeta = false;
                let mut looks_like_shader = false;
                let mut looks_like_mod = false;
                for i in 0..archive.len() {
                    if let Ok(entry) = archive.by_index(i) {
                        let norm = entry.name().replace('\\', "/");
                        let trimmed = norm.trim_start_matches("./");
                        if trimmed == "pack.mcmeta" {
                            has_root_mcmeta = true;
                        } else if trimmed.ends_with("/pack.mcmeta") {
                            has_nested_mcmeta = true;
                        } else if trimmed.starts_with("shaders/") || trimmed.contains("/shaders/") {
                            looks_like_shader = true;
                        } else if trimmed == "fabric.mod.json" || trimmed == "META-INF/mods.toml" || trimmed == "META-INF/neoforge.mods.toml" {
                            looks_like_mod = true;
                        }
                    }
                }
                if !has_root_mcmeta {
                    if has_nested_mcmeta {
                        report.skipped.push(format!(
                            "Bỏ qua '{}': pack.mcmeta nằm trong thư mục con thay vì ở gốc file .zip nên Minecraft sẽ không nhận. Launcher không tự giải nén hay đóng gói lại.",
                            fname
                        ));
                    } else if looks_like_shader {
                        report.errors.push(format!(
                            "File '{}' là Shader pack (có thư mục shaders/, thiếu pack.mcmeta) — hãy chọn tab Shader để thêm.",
                            fname
                        ));
                    } else if looks_like_mod {
                        report.errors.push(format!(
                            "File '{}' chứa dữ liệu Mod chứ không phải Gói tài nguyên (thiếu pack.mcmeta).",
                            fname
                        ));
                    } else {
                        report.errors.push(format!(
                            "File '{}' không phải Gói tài nguyên Minecraft hợp lệ (thiếu pack.mcmeta ở gốc file .zip).",
                            fname
                        ));
                    }
                    continue;
                }
            }
            ContentKind::Shader => {
                let mut has_shaders_dir = false;
                let mut has_shader_source = false;
                let mut has_pack_mcmeta = false;
                let mut looks_like_mod = false;
                for i in 0..archive.len() {
                    if let Ok(entry) = archive.by_index(i) {
                        let norm = entry.name().replace('\\', "/").to_ascii_lowercase();
                        let trimmed = norm.trim_start_matches("./");
                        if trimmed.starts_with("shaders/") || trimmed.contains("/shaders/") {
                            has_shaders_dir = true;
                        }
                        if trimmed.ends_with(".fsh") || trimmed.ends_with(".vsh") || trimmed.ends_with(".glsl") || trimmed.ends_with("shaders.properties") {
                            has_shader_source = true;
                        }
                        if trimmed == "pack.mcmeta" {
                            has_pack_mcmeta = true;
                        }
                        if trimmed == "fabric.mod.json" || trimmed == "meta-inf/mods.toml" || trimmed == "meta-inf/neoforge.mods.toml" {
                            looks_like_mod = true;
                        }
                    }
                }
                if !has_shaders_dir && !has_shader_source {
                    if has_pack_mcmeta {
                        report.errors.push(format!(
                            "File '{}' là Gói tài nguyên (có pack.mcmeta, thiếu shaders/) — hãy chọn tab Gói tài nguyên để thêm.",
                            fname
                        ));
                    } else if looks_like_mod {
                        report.errors.push(format!(
                            "File '{}' là Mod Minecraft — hãy chuyển sang tab Mod để thêm.",
                            fname
                        ));
                    } else {
                        report.errors.push(format!(
                            "File '{}' không có thư mục shaders/ hoặc file shader (.fsh/.vsh/.glsl) hợp lệ.",
                            fname
                        ));
                    }
                    continue;
                }
            }
            ContentKind::Modpack => {}
        }
        drop(archive);

        // Duplicate filename or source==dest check (never overwrite silently)
        let dest_path = dest_dir.join(&fname);
        let alt_disabled = format!("{}.disabled", low_name);
        let alt_enabled = low_name.strip_suffix(".disabled").unwrap_or(&low_name).to_string();
        let src_canon = fs::canonicalize(src).ok();
        let dest_canon = fs::canonicalize(&dest_path).ok();
        if src_canon.is_some() && src_canon == dest_canon {
            report.skipped.push(format!(
                "Bỏ qua '{}': File đã nằm sẵn trong {}/ của {}.",
                fname, folder, instance.name
            ));
            continue;
        }
        if !seen_batch_names.insert(low_name.clone())
            || existing_lower_names.contains(&low_name)
            || existing_lower_names.contains(&alt_disabled)
            || (low_name.ends_with(".disabled") && existing_lower_names.contains(&alt_enabled))
        {
            report.skipped.push(format!(
                "Bỏ qua '{}': Đã tồn tại file trùng tên trong {}/ của {} (không ghi đè âm thầm).",
                fname, folder, instance.name
            ));
            continue;
        }

        // Copy original file without extracting
        if let Err(e) = copy_file_no_overwrite(src, &dest_path) {
            report.errors.push(format!("Không thêm được '{}': {}", fname, e));
            continue;
        }

        report.added.push(fname.clone());
        if kind == ContentKind::Shader {
            copied_any_shader = true;
        }

        if kind == ContentKind::Mod {
            if let Some(ref mid) = jar_meta.mod_id {
                let low_id = mid.to_lowercase();
                if let Some(existing_fname) = known_mod_ids.get(&low_id) {
                    report.warnings.push(format!(
                        "Cảnh báo trùng mod ID '{}': '{}' có cùng ID với '{}' trong mods/ — nên kiểm tra lại tránh xung đột khi mở game.",
                        mid, fname, existing_fname
                    ));
                } else {
                    known_mod_ids.insert(low_id, fname.clone());
                }
            }
            for prov in &jar_meta.provides {
                known_mod_ids.entry(prov.clone()).or_insert_with(|| fname.clone());
            }
            for nid in nested_ids {
                known_mod_ids.entry(nid).or_insert_with(|| fname.clone());
            }
            let bc = crate::diagnostics::inspect_jar_bytecode_for_context(
                &dest_path,
                Some(instance_java_major),
                Some(instance.loader),
                Some(&instance.mc_version),
            );
            copied_mods.push(CopiedModAudit {
                filename: fname,
                meta: jar_meta,
                bytecode_java: bc.required_java,
            });
        }
    }

    // Evaluate loader, MC version, Java version, and missing dependency warnings on imported mods
    for m in &copied_mods {
        let supported = &m.meta.supported_loaders;
        if supported.is_empty() && m.meta.loader_hint.is_none() {
            report.warnings.push(format!(
                "Cảnh báo '{}': Không tìm thấy metadata mod chuẩn (fabric.mod.json / mods.toml) — launcher không xác nhận được file có tương thích với {} {} hay không.",
                m.filename,
                instance.loader.label(),
                instance.mc_version
            ));
        } else {
            let target_slug = instance.loader.modrinth_slug();
            let supports_target = if !supported.is_empty() {
                supported.iter().any(|l| l.eq_ignore_ascii_case(target_slug))
            } else {
                match (instance.loader, m.meta.loader_hint.as_deref()) {
                    (crate::config::ModLoader::Fabric, Some("fabric")) => true,
                    (crate::config::ModLoader::Forge, Some("forge")) => true,
                    (crate::config::ModLoader::NeoForge, Some("neoforge")) => true,
                    _ => false,
                }
            };
            if !supports_target {
                let dl = if !supported.is_empty() {
                    supported.join("/")
                } else {
                    m.meta.loader_hint.clone().unwrap_or_default()
                };
                report.warnings.push(format!(
                    "Cảnh báo sai bộ nạp (loader): '{}' dành cho {}, trong khi instance '{}' đang dùng {} — game có thể không nạp được hoặc crash.",
                    m.filename,
                    dl,
                    instance.name,
                    instance.loader.label()
                ));
            }
        }

        if !m.meta.mc_constraints.is_empty()
            && !satisfies_all_constraints(&instance.mc_version, &m.meta.mc_constraints, &[])
        {
            report.warnings.push(format!(
                "Cảnh báo sai phiên bản MC: '{}' khai báo hỗ trợ MC [{}], nhưng instance đang là MC {}.",
                m.filename,
                m.meta.mc_constraints.join(", "),
                instance.mc_version
            ));
        }

        let effective_java = match (m.meta.declared_java, m.bytecode_java) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        if let Some(req_j) = effective_java {
            if req_j > instance_java_major
                && !(matches!(instance.loader, crate::config::ModLoader::Forge | crate::config::ModLoader::NeoForge)
                    && crate::diagnostics::is_codeless_lowcode_mod(&dest_dir.join(&m.filename)))
            {
                report.warnings.push(format!(
                    "Cảnh báo phiên bản Java: '{}' yêu cầu Java {}+, trong khi MC {} đang dùng Java {}.",
                    m.filename, req_j, instance.mc_version, instance_java_major
                ));
            }
        }

        let mut missing = Vec::new();
        for dep in &m.meta.required_deps {
            if !known_mod_ids.contains_key(dep) {
                missing.push(dep.clone());
            }
        }
        if !missing.is_empty() {
            report.warnings.push(format!(
                "Cảnh báo thiếu phụ thuộc cho '{}': cần thêm mod [{}] trong thư mục mods/.",
                m.filename,
                missing.join(", ")
            ));
        }
    }

    if kind == ContentKind::Shader && copied_any_shader && !has_shader_support_mod(dest_game_dir) {
        let extra = match instance.loader {
            crate::config::ModLoader::Vanilla => format!(
                "'{}' đang chạy Vanilla (chưa có mod loader và mod hỗ trợ Shader như Iris/Oculus).",
                instance.name
            ),
            crate::config::ModLoader::Forge => format!(
                "'{}' (Forge) hiện chưa có mod hỗ trợ Shader (như Oculus/OptiFine).",
                instance.name
            ),
            crate::config::ModLoader::Fabric | crate::config::ModLoader::NeoForge => format!(
                "'{}' ({}) hiện chưa có mod Iris Shaders (kèm Sodium) trong mods/.",
                instance.name,
                instance.loader.label()
            ),
        };
        report.warnings.push(format!(
            "Lưu ý Shader: Đã giữ nguyên file .zip trong shaderpacks/, nhưng {} Shader chưa thể bật trong game cho tới khi bạn tự cài thành phần hỗ trợ tương ứng (launcher không tự sửa bộ mod đang dùng).",
            extra
        ));
    }

    report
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

// ============================================================================
// Modrinth Full Catalog v2 Store, Project Details, Icon Cache, Exact Download
// & Staged Version/File Compatibility Install Pipeline (v2.6.1)
// ============================================================================

#[allow(dead_code)]
mod catalog_store {
use super::*;

const MAX_ICON_BYTES: usize = 2 * 1024 * 1024;
const DEFAULT_ICON_CACHE_MAX_ENTRIES: usize = 256;

pub fn is_safe_flat_filename(raw: &str) -> bool {
    let trimmed = raw.trim();
    !trimmed.is_empty()
        && !trimmed.contains('\0')
        && !trimmed.contains('/')
        && !trimmed.contains('\\')
        && !trimmed.contains("..")
        && !trimmed.starts_with('.')
        && trimmed.as_bytes().get(1) != Some(&b':')
}

fn check_cancel(cancel: Option<&Arc<AtomicBool>>) -> Result<(), String> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        Err("Đã huỷ thao tác theo yêu cầu người dùng.".to_string())
    } else {
        Ok(())
    }
}

fn sleep_cancellable(total: Duration, cancel: Option<&Arc<AtomicBool>>) -> Result<(), String> {
    let deadline = Instant::now() + total;
    loop {
        check_cancel(cancel)?;
        let now = Instant::now();
        if now >= deadline {
            return Ok(());
        }
        let step = (deadline - now).min(Duration::from_millis(50));
        std::thread::sleep(step);
    }
}

fn percent_encode_segment(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.as_bytes() {
        let ok = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if ok {
            out.push(*b as char);
        } else {
            out.push_str(&format!("%{:02X}", b));
        }
    }
    out
}

fn format_url_with_query(url: &str, query: &[(&str, String)]) -> String {
    if query.is_empty() {
        return url.to_string();
    }
    let sep = if url.contains('?') { '&' } else { '?' };
    let qs = query
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join("&");
    format!("{}{}{}", url, sep, qs)
}

fn parse_retry_after_duration(resp: &reqwest::blocking::Response) -> Option<Duration> {
    let raw = resp.headers().get("retry-after")?.to_str().ok()?.trim();
    let secs = raw.parse::<u64>().ok()?;
    if secs == 0 {
        Some(Duration::from_millis(50))
    } else {
        Some(Duration::from_secs(secs.min(20)))
    }
}

fn send_modrinth_get_bytes(
    client: &Client,
    url: &str,
    query: &[(&str, String)],
    timeout: Duration,
    cancel: Option<&Arc<AtomicBool>>,
    max_attempts: usize,
) -> Result<Vec<u8>, String> {
    let full_url = format_url_with_query(url, query);
    let attempts = max_attempts.max(1);
    let mut last_err = String::new();

    for attempt in 0..attempts {
        check_cancel(cancel)?;
        let mut req = client
            .get(url)
            .header("User-Agent", crate::updater::app_user_agent())
            .timeout(timeout);
        if !query.is_empty() {
            req = req.query(query);
        }
        match req.send() {
            Ok(resp) => {
                let status = resp.status();
                if status.is_success() {
                    let bytes = resp.bytes().map_err(|e| {
                        format!("Lỗi đọc dữ liệu phản hồi từ Modrinth (URL: {}): {}", full_url, e)
                    })?;
                    return Ok(bytes.to_vec());
                }
                if status.as_u16() == 429 {
                    let wait = parse_retry_after_duration(&resp)
                        .unwrap_or_else(|| Duration::from_millis((400u64 << attempt.min(4)).min(8000)));
                    last_err = format!(
                        "Modrinth giới hạn tốc độ (HTTP {} tại URL: {}) — vui lòng thử lại sau ít giây.",
                        status, full_url
                    );
                    if attempt + 1 < attempts {
                        sleep_cancellable(wait, cancel)?;
                        continue;
                    }
                    return Err(last_err);
                }
                if status.is_server_error() {
                    last_err = format!("Modrinth trả về lỗi máy chủ HTTP {} (URL: {})", status, full_url);
                    if attempt + 1 < attempts {
                        let wait = Duration::from_millis((400u64 << attempt.min(3)).min(5000));
                        sleep_cancellable(wait, cancel)?;
                        continue;
                    }
                    return Err(last_err);
                }
                return Err(format!("Modrinth trả về lỗi HTTP {} (URL: {})", status, full_url));
            }
            Err(e) => {
                let reason = if e.is_timeout() {
                    format!("Hết thời gian chờ kết nối Modrinth (URL: {}): {}", full_url, e)
                } else {
                    format!("Không kết nối được Modrinth / đang ngoại tuyến (URL: {}): {}", full_url, e)
                };
                last_err = reason;
                if attempt + 1 < attempts {
                    let wait = Duration::from_millis((350u64 << attempt.min(3)).min(4000));
                    sleep_cancellable(wait, cancel)?;
                    continue;
                }
                return Err(last_err);
            }
        }
    }
    Err(if last_err.is_empty() {
        format!("Yêu cầu Modrinth thất bại (URL: {})", full_url)
    } else {
        last_err
    })
}

fn send_modrinth_get_json<T: serde::de::DeserializeOwned>(
    client: &Client,
    url: &str,
    query: &[(&str, String)],
    timeout: Duration,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<T, String> {
    let full_url = format_url_with_query(url, query);
    let bytes = send_modrinth_get_bytes(client, url, query, timeout, cancel, 4)?;
    serde_json::from_slice::<T>(&bytes)
        .map_err(|e| format!("Lỗi đọc JSON từ Modrinth (URL: {}): {}", full_url, e))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
pub enum CatalogSort {
    #[default]
    Relevance,
    Downloads,
    Follows,
    Newest,
    Updated,
}

impl CatalogSort {
    pub fn all() -> &'static [CatalogSort] {
        &[
            CatalogSort::Relevance,
            CatalogSort::Downloads,
            CatalogSort::Follows,
            CatalogSort::Newest,
            CatalogSort::Updated,
        ]
    }

    pub fn as_api_index(&self) -> &'static str {
        match self {
            CatalogSort::Relevance => "relevance",
            CatalogSort::Downloads => "downloads",
            CatalogSort::Follows => "follows",
            CatalogSort::Newest => "newest",
            CatalogSort::Updated => "updated",
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            CatalogSort::Relevance => crate::ui::tr("Phù hợp nhất", "Relevance"),
            CatalogSort::Downloads => crate::ui::tr("Lượt tải cao", "Downloads"),
            CatalogSort::Follows => crate::ui::tr("Theo dõi nhiều", "Follows"),
            CatalogSort::Newest => crate::ui::tr("Mới phát hành", "Newest"),
            CatalogSort::Updated => crate::ui::tr("Mới cập nhật", "Updated"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SearchCatalogQuery {
    pub query: String,
    pub kind: Option<ContentKind>,
    pub mc_version: Option<String>,
    pub loader: Option<String>,
    pub categories: Vec<String>,
    pub sort: CatalogSort,
    pub limit: u32,
    pub offset: u32,
    pub fit_instance: bool,
    pub instance_mc_version: Option<String>,
    pub instance_loader: Option<String>,
}

impl Default for SearchCatalogQuery {
    fn default() -> Self {
        Self {
            query: String::new(),
            kind: Some(ContentKind::Mod),
            mc_version: None,
            loader: None,
            categories: Vec::new(),
            sort: CatalogSort::Downloads,
            limit: 20,
            offset: 0,
            fit_instance: false,
            instance_mc_version: None,
            instance_loader: None,
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogSearchPage {
    #[serde(default)]
    pub hits: Vec<CatalogProjectHit>,
    #[serde(default)]
    pub offset: u32,
    #[serde(default)]
    pub limit: u32,
    #[serde(default)]
    pub total_hits: u32,
}

impl CatalogSearchPage {
    pub fn has_prev_page(&self) -> bool {
        self.offset > 0
    }

    pub fn has_next_page(&self) -> bool {
        self.limit > 0 && self.offset.saturating_add(self.hits.len() as u32) < self.total_hits
    }

    pub fn current_page(&self) -> u32 {
        if self.limit == 0 {
            1
        } else {
            (self.offset / self.limit) + 1
        }
    }

    pub fn total_pages(&self) -> u32 {
        if self.limit == 0 || self.total_hits == 0 {
            1
        } else {
            self.total_hits.div_ceil(self.limit)
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct CatalogProjectHit {
    #[serde(default)]
    pub project_id: String,
    #[serde(default)]
    pub project_type: String,
    #[serde(default)]
    pub slug: String,
    #[serde(default)]
    pub title: String,
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub author: String,
    #[serde(default)]
    pub downloads: u64,
    #[serde(default)]
    pub follows: u64,
    #[serde(default)]
    pub icon_url: Option<String>,
    #[serde(default)]
    pub versions: Vec<String>,
    #[serde(default)]
    pub categories: Vec<String>,
    #[serde(default)]
    pub display_categories: Vec<String>,
    #[serde(default)]
    pub client_side: String,
    #[serde(default)]
    pub server_side: String,
    #[serde(default)]
    pub date_created: String,
    #[serde(default)]
    pub date_modified: String,
    #[serde(default)]
    pub latest_version: Option<String>,
    #[serde(default)]
    pub license: Option<String>,
    #[serde(default)]
    pub gallery: Vec<String>,
    #[serde(default)]
    pub featured_gallery: Option<String>,
}

fn is_known_loader_tag(tag: &str) -> bool {
    matches!(
        tag.to_ascii_lowercase().as_str(),
        "fabric"
            | "neoforge"
            | "forge"
            | "quilt"
            | "liteloader"
            | "modloader"
            | "rift"
            | "iris"
            | "optifine"
            | "canvas"
            | "vanilla"
            | "minecraft"
            | "datapack"
            | "bukkit"
            | "spigot"
            | "paper"
            | "purpur"
            | "folia"
            | "sponge"
            | "velocity"
            | "bungeecord"
            | "waterfall"
    )
}

impl CatalogProjectHit {
    pub fn content_kind(&self) -> ContentKind {
        match self.project_type.to_ascii_lowercase().as_str() {
            "resourcepack" => ContentKind::ResourcePack,
            "shader" => ContentKind::Shader,
            "modpack" => ContentKind::Modpack,
            _ => ContentKind::Mod,
        }
    }

    pub fn clean_icon_url(&self) -> Option<&str> {
        self.icon_url
            .as_deref()
            .map(str::trim)
            .filter(|u| !u.is_empty() && (u.starts_with("https://") || u.starts_with("http://")))
    }

    pub fn loader_tags(&self) -> Vec<String> {
        let mut out = Vec::new();
        for cat in self.categories.iter().chain(self.display_categories.iter()) {
            let low = cat.trim().to_ascii_lowercase();
            if is_known_loader_tag(&low) && !out.iter().any(|x| x == &low) {
                out.push(low);
            }
        }
        out
    }

    pub fn display_category_tags(&self) -> Vec<String> {
        let src = if !self.display_categories.is_empty() {
            &self.display_categories
        } else {
            &self.categories
        };
        let mut out = Vec::new();
        for cat in src {
            let low = cat.trim().to_ascii_lowercase();
            if !low.is_empty() && !is_known_loader_tag(&low) && !out.iter().any(|x| x == &low) {
                out.push(low);
            }
        }
        out
    }

    /// Picks the semantically newest non-joke Minecraft version from `self.versions`,
    /// preferring stable `1.x[.y]` or `26.x[.y]` releases over snapshots/RCs.
    pub fn preferred_latest_mc_version(&self) -> Option<&str> {
        preferred_latest_mc_version(&self.versions)
    }

    /// Project-level overview hint (exact installation checks always use the selected version & file).
    pub fn supports_instance_overview(&self, mc_version: &str, loader_slug: &str) -> bool {
        let kind = self.content_kind();
        let mc_ok = self.versions.is_empty() || self.versions.iter().any(|v| v == mc_version);
        match kind {
            ContentKind::ResourcePack | ContentKind::Shader => mc_ok,
            ContentKind::Mod => {
                if !mc_ok || loader_slug.is_empty() || loader_slug.eq_ignore_ascii_case("vanilla") {
                    return false;
                }
                let mod_loaders: Vec<String> = self
                    .loader_tags()
                    .into_iter()
                    .filter(|l| matches!(l.as_str(), "fabric" | "neoforge" | "forge" | "quilt"))
                    .collect();
                mod_loaders.is_empty() || mod_loaders.iter().any(|l| l.eq_ignore_ascii_case(loader_slug))
            }
            ContentKind::Modpack => {
                if !mc_ok {
                    return false;
                }
                if loader_slug.is_empty() || loader_slug.eq_ignore_ascii_case("vanilla") {
                    return true;
                }
                let mod_loaders: Vec<String> = self
                    .loader_tags()
                    .into_iter()
                    .filter(|l| matches!(l.as_str(), "fabric" | "neoforge" | "forge" | "quilt"))
                    .collect();
                mod_loaders.is_empty() || mod_loaders.iter().any(|l| l.eq_ignore_ascii_case(loader_slug))
            }
        }
    }

    pub fn compatibility_hint_vi(&self, mc_version: &str, loader_slug: &str) -> String {
        let kind = self.content_kind();
        if kind == ContentKind::Mod && (loader_slug.is_empty() || loader_slug.eq_ignore_ascii_case("vanilla")) {
            return "Instance đang là Vanilla (cần Fabric/NeoForge/Forge để cài Mod)".to_string();
        }
        if self.supports_instance_overview(mc_version, loader_slug) {
            match kind {
                ContentKind::Mod | ContentKind::Modpack => {
                    format!("Có bản cho MC {} · {}", mc_version, loader_slug)
                }
                ContentKind::ResourcePack | ContentKind::Shader => {
                    format!("Có hỗ trợ MC {}", mc_version)
                }
            }
        } else {
            match kind {
                ContentKind::ResourcePack | ContentKind::Shader => {
                    format!("Dự án chưa gắn tag MC {} (vẫn xem/tải từng phiên bản được)", mc_version)
                }
                _ => format!("Không khớp instance hiện tại ({} · {})", mc_version, loader_slug),
            }
        }
    }
}

/// Returns true for Minecraft April Fools / joke / experimental branch version tags
/// (e.g. `3D-Shareware-v1.34`, `20w14infinite`, `24w14potato`, `25w14craftmine`, `2.0-purple`, `1.RV-Pre1`).
pub fn is_joke_or_april_fools_mc_version(raw: &str) -> bool {
    let s = raw.trim();
    if s.is_empty() {
        return true;
    }
    let low = s.to_ascii_lowercase();
    if low.contains("shareware")
        || low.contains("infinite")
        || low.contains('∞')
        || low.contains("oneblock")
        || low.contains("a_or_b")
        || low.contains("or_b")
        || low.contains("potato")
        || low.contains("craftmine")
        || low.contains("combat")
        || low.contains("experimental")
        || low == "15w14a"
        || low.starts_with("1.rv")
        || low == "2.0"
        || low.starts_with("2.0-")
        || low.starts_with("2.0_")
    {
        return true;
    }
    false
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum McVersionRank {
    Legacy(u8, u32, u32, u32),
    Snapshot(u8, u32, u32, u32, u32, u32, u32),
    Stable(u32, u32, u32),
}

fn parse_mc_dot_core(core: &str) -> Option<(u32, u32, u32)> {
    let mut parts = core.trim().split('.');
    let major_s = parts.next()?;
    let minor_s = parts.next()?;
    let patch_s = parts.next();
    if parts.next().is_some() {
        return None;
    }
    if major_s.is_empty()
        || minor_s.is_empty()
        || !major_s.bytes().all(|b| b.is_ascii_digit())
        || !minor_s.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    let major = major_s.parse::<u32>().ok()?;
    let minor = minor_s.parse::<u32>().ok()?;
    let patch = match patch_s {
        Some(ps) => {
            if ps.is_empty() || !ps.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            ps.parse::<u32>().ok()?
        }
        None => 0,
    };
    if (major == 1 || (25..=99).contains(&major)) && minor <= 999 && patch <= 999 {
        Some((major, minor, patch))
    } else {
        None
    }
}

fn parse_snapshot_suffix(raw_suffix: &str) -> Option<(u32, u32)> {
    let low = raw_suffix.trim().to_ascii_lowercase();
    for (prefix, stage) in [("rc", 2_u32), ("pre", 1_u32), ("snapshot", 0_u32)] {
        if let Some(rest) = low.strip_prefix(prefix) {
            let digits = rest.trim_start_matches(['-', '.', '_']);
            if digits.is_empty() {
                return Some((stage, 0));
            }
            if digits.bytes().all(|b| b.is_ascii_digit()) {
                if let Ok(num) = digits.parse::<u32>() {
                    return Some((stage, num));
                }
            }
        }
    }
    None
}

fn parse_weekly_snapshot(s: &str) -> Option<(u32, u32, u32)> {
    let b = s.as_bytes();
    if b.len() != 6 {
        return None;
    }
    if !(b[0].is_ascii_digit()
        && b[1].is_ascii_digit()
        && (b[2] == b'w' || b[2] == b'W')
        && b[3].is_ascii_digit()
        && b[4].is_ascii_digit()
        && b[5].is_ascii_alphabetic())
    {
        return None;
    }
    let yy = s[0..2].parse::<u32>().ok()?;
    let ww = s[3..5].parse::<u32>().ok()?;
    if yy < 11 || !(1..=53).contains(&ww) {
        return None;
    }
    let letter = (b[5].to_ascii_lowercase() - b'a') as u32;
    Some((yy, ww, letter))
}

fn parse_mc_version_rank(raw: &str) -> Option<McVersionRank> {
    let s = raw.trim();
    if is_joke_or_april_fools_mc_version(s) {
        return None;
    }
    if let Some((major, minor, patch)) = parse_mc_dot_core(s) {
        return Some(McVersionRank::Stable(major, minor, patch));
    }
    if let Some((core, suffix)) = s.split_once('-') {
        if let (Some((major, minor, patch)), Some((stage, num))) =
            (parse_mc_dot_core(core), parse_snapshot_suffix(suffix))
        {
            if major >= 25 {
                return Some(McVersionRank::Snapshot(2, major, 1, minor, patch, stage, num));
            }
            return Some(McVersionRank::Snapshot(1, 1, minor, patch, stage, num, 0));
        }
    }
    if let Some((yy, ww, letter)) = parse_weekly_snapshot(s) {
        if yy >= 26 {
            return Some(McVersionRank::Snapshot(2, yy, 0, ww, letter, 0, 0));
        }
        return Some(McVersionRank::Snapshot(1, 0, yy, ww, letter, 0, 0));
    }
    let low = s.to_ascii_lowercase();
    if let Some(rest) = low.strip_prefix('b').or_else(|| low.strip_prefix('a')) {
        let tier = if low.starts_with('b') { 1 } else { 0 };
        if let Some((major, minor, patch)) = parse_mc_dot_core(rest) {
            return Some(McVersionRank::Legacy(tier, major, minor, patch));
        }
    }
    None
}

/// Picks the semantically newest non-joke Minecraft version from a slice of version tags.
/// Prefers highest stable `1.x[.y]` or `26.x[.y]` release over snapshots/pre-releases/RCs
/// whenever at least one stable release is present, and ignores April Fools / joke tags
/// such as `3D-Shareware-v1.34`.
pub fn preferred_latest_mc_version<'a, S: AsRef<str>>(versions: &'a [S]) -> Option<&'a str> {
    let mut best: Option<(McVersionRank, &'a str)> = None;
    for item in versions {
        let s = item.as_ref().trim();
        let Some(rank) = parse_mc_version_rank(s) else {
            continue;
        };
        if best.is_none_or(|(best_rank, _)| rank > best_rank) {
            best = Some((rank, item.as_ref().trim()));
        }
    }
    best.map(|(_, s)| s)
}

/// Sorts non-joke Minecraft versions semantically newest-first (stable releases before snapshots).
pub fn sort_mc_versions_newest_first<'a, S: AsRef<str>>(versions: &'a [S]) -> Vec<&'a str> {
    let mut ranked: Vec<(McVersionRank, &'a str)> = versions
        .iter()
        .filter_map(|item| {
            let s = item.as_ref().trim();
            parse_mc_version_rank(s).map(|rank| (rank, s))
        })
        .collect();
    ranked.sort_by(|a, b| b.0.cmp(&a.0));
    ranked.into_iter().map(|(_, s)| s).collect()
}

pub fn build_catalog_facets(query: &SearchCatalogQuery) -> Option<String> {
    let mut facets: Vec<Vec<String>> = Vec::new();
    if let Some(kind) = query.kind {
        facets.push(vec![format!("project_type:{}", kind.project_type())]);
    }

    let explicit_mc = query
        .mc_version
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    let effective_mc = explicit_mc.or_else(|| {
        if query.fit_instance {
            query
                .instance_mc_version
                .as_deref()
                .map(str::trim)
                .filter(|s| !s.is_empty())
        } else {
            None
        }
    });
    if let Some(mc) = effective_mc {
        facets.push(vec![format!("versions:{}", mc)]);
    }

    let explicit_loader = query
        .loader
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    let effective_loader = match query.kind {
        Some(ContentKind::ResourcePack) => explicit_loader.filter(|l| {
            !matches!(
                l.to_ascii_lowercase().as_str(),
                "fabric" | "neoforge" | "forge" | "quilt" | "vanilla"
            )
        }),
        Some(ContentKind::Shader) => explicit_loader.filter(|l| {
            !matches!(
                l.to_ascii_lowercase().as_str(),
                "fabric" | "neoforge" | "forge" | "quilt"
            )
        }),
        _ => explicit_loader
            .or_else(|| {
                if query.fit_instance {
                    query
                        .instance_loader
                        .as_deref()
                        .map(str::trim)
                        .filter(|s| !s.is_empty())
                } else {
                    None
                }
            })
            .filter(|l| !l.eq_ignore_ascii_case("vanilla")),
    };
    if let Some(ldr) = effective_loader {
        facets.push(vec![format!("categories:{}", ldr.to_ascii_lowercase())]);
    }

    let mut seen_cats = HashSet::new();
    for cat in &query.categories {
        let low = cat.trim().to_ascii_lowercase();
        if !low.is_empty() && low != "all" && seen_cats.insert(low.clone()) {
            facets.push(vec![format!("categories:{}", low)]);
        }
    }

    if facets.is_empty() {
        None
    } else {
        serde_json::to_string(&facets).ok()
    }
}

pub(super) fn fetch_catalog_page_with_base(
    client: &Client,
    api_base: &str,
    query: &SearchCatalogQuery,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<CatalogSearchPage, String> {
    let limit = if query.limit == 0 { 20 } else { query.limit.clamp(1, 100) };
    let mut params: Vec<(&str, String)> = vec![
        ("index", query.sort.as_api_index().to_string()),
        ("limit", limit.to_string()),
        ("offset", query.offset.to_string()),
    ];
    let q_trimmed = query.query.trim();
    if !q_trimmed.is_empty() {
        params.push(("query", q_trimmed.to_string()));
    }
    if let Some(facets) = build_catalog_facets(query) {
        params.push(("facets", facets));
    }
    let url = format!("{}/search", api_base.trim_end_matches('/'));
    send_modrinth_get_json::<CatalogSearchPage>(client, &url, &params, Duration::from_secs(20), cancel)
}

pub fn fetch_catalog_page(
    client: &Client,
    query: &SearchCatalogQuery,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<CatalogSearchPage, String> {
    fetch_catalog_page_with_base(client, API, query, cancel)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModrinthCategoryTag {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub project_type: String,
    #[serde(default)]
    pub header: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModrinthLoaderTag {
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub supported_project_types: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ModrinthGameVersionTag {
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub version_type: String,
    #[serde(default)]
    pub major: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ModrinthTagsCatalog {
    #[serde(default)]
    pub categories: Vec<ModrinthCategoryTag>,
    #[serde(default)]
    pub loaders: Vec<ModrinthLoaderTag>,
    #[serde(default)]
    pub game_versions: Vec<ModrinthGameVersionTag>,
    #[serde(default)]
    pub from_fallback: bool,
}

impl ModrinthTagsCatalog {
    pub fn categories_for(&self, kind: ContentKind) -> Vec<String> {
        let ptype = kind.project_type();
        let mut out = Vec::new();
        for c in &self.categories {
            if c.project_type.eq_ignore_ascii_case(ptype) && !out.iter().any(|x| x == &c.name) {
                out.push(c.name.clone());
            }
        }
        out
    }

    pub fn loaders_for(&self, kind: ContentKind) -> Vec<String> {
        let ptype = kind.project_type();
        let mut out = Vec::new();
        for l in &self.loaders {
            if (l.supported_project_types.is_empty()
                || l.supported_project_types.iter().any(|t| t.eq_ignore_ascii_case(ptype)))
                && !out.iter().any(|x| x == &l.name)
            {
                out.push(l.name.clone());
            }
        }
        out
    }

    pub fn release_game_versions(&self) -> Vec<String> {
        let mut out = Vec::new();
        for gv in &self.game_versions {
            if gv.version_type.eq_ignore_ascii_case("release") && !out.iter().any(|x| x == &gv.version) {
                out.push(gv.version.clone());
            }
        }
        out
    }
}

pub fn default_modrinth_tags_fallback() -> ModrinthTagsCatalog {
    let mod_cats = [
        "adventure", "cursed", "decoration", "economy", "equipment", "food", "game-mechanics",
        "library", "magic", "management", "minigame", "mobs", "optimization", "social",
        "storage", "technology", "transportation", "utility", "worldgen",
    ];
    let rp_cats = [
        "combat", "cursed", "decoration", "modded", "realistic", "simplistic", "themed",
        "tweaks", "utility", "vanilla-like",
    ];
    let shader_cats = [
        "atmosphere", "bloom", "cartoon", "cursed", "fantasy", "foliage", "horror",
        "path-tracing", "pbr", "potato", "realistic", "semi-realistic", "shadows",
        "vanilla-like",
    ];
    let modpack_cats = [
        "adventure", "challenging", "combat", "kitchen-sink", "lightweight", "magic",
        "multiplayer", "optimization", "quests", "technology",
    ];

    let mut categories = Vec::new();
    for (ptype, list) in [
        ("mod", mod_cats.as_slice()),
        ("resourcepack", rp_cats.as_slice()),
        ("shader", shader_cats.as_slice()),
        ("modpack", modpack_cats.as_slice()),
    ] {
        for name in list {
            categories.push(ModrinthCategoryTag {
                name: (*name).to_string(),
                project_type: ptype.to_string(),
                header: "categories".to_string(),
            });
        }
    }

    let loaders = vec![
        ModrinthLoaderTag {
            name: "fabric".to_string(),
            supported_project_types: vec!["mod".into(), "modpack".into()],
        },
        ModrinthLoaderTag {
            name: "neoforge".to_string(),
            supported_project_types: vec!["mod".into(), "modpack".into()],
        },
        ModrinthLoaderTag {
            name: "forge".to_string(),
            supported_project_types: vec!["mod".into(), "modpack".into()],
        },
        ModrinthLoaderTag {
            name: "quilt".to_string(),
            supported_project_types: vec!["mod".into(), "modpack".into()],
        },
        ModrinthLoaderTag {
            name: "iris".to_string(),
            supported_project_types: vec!["shader".into()],
        },
        ModrinthLoaderTag {
            name: "optifine".to_string(),
            supported_project_types: vec!["shader".into()],
        },
        ModrinthLoaderTag {
            name: "vanilla".to_string(),
            supported_project_types: vec!["shader".into()],
        },
        ModrinthLoaderTag {
            name: "minecraft".to_string(),
            supported_project_types: vec!["resourcepack".into()],
        },
    ];

    let game_versions = [
        "26.3", "26.2", "26.1.2", "26.1.1", "26.1", "1.21.11", "1.21.10", "1.21.8",
        "1.21.5", "1.21.4", "1.21.1", "1.21", "1.20.6", "1.20.4", "1.20.1", "1.19.4",
        "1.19.2", "1.18.2", "1.16.5",
    ]
    .into_iter()
    .map(|v| ModrinthGameVersionTag {
        version: v.to_string(),
        version_type: "release".to_string(),
        major: !v.contains('.'),
    })
    .collect();

    ModrinthTagsCatalog {
        categories,
        loaders,
        game_versions,
        from_fallback: true,
    }
}

pub(super) fn fetch_modrinth_tags_live_with_base(
    client: &Client,
    api_base: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<ModrinthTagsCatalog, String> {
    let base = api_base.trim_end_matches('/');
    let categories: Vec<ModrinthCategoryTag> = send_modrinth_get_json(
        client,
        &format!("{}/tag/category", base),
        &[],
        Duration::from_secs(15),
        cancel,
    )?;
    let loaders: Vec<ModrinthLoaderTag> = send_modrinth_get_json(
        client,
        &format!("{}/tag/loader", base),
        &[],
        Duration::from_secs(15),
        cancel,
    )?;
    let game_versions: Vec<ModrinthGameVersionTag> = send_modrinth_get_json(
        client,
        &format!("{}/tag/game_version", base),
        &[],
        Duration::from_secs(15),
        cancel,
    )?;
    Ok(ModrinthTagsCatalog {
        categories,
        loaders,
        game_versions,
        from_fallback: false,
    })
}

pub fn fetch_modrinth_tags_live(
    client: &Client,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<ModrinthTagsCatalog, String> {
    fetch_modrinth_tags_live_with_base(client, API, cancel)
}

pub fn fetch_modrinth_tags(
    client: &Client,
    cache_dir: Option<&Path>,
    cancel: Option<&Arc<AtomicBool>>,
) -> ModrinthTagsCatalog {
    let cache_path = cache_dir.map(|d| d.join("modrinth_tags_cache.json"));
    if let Ok(live) = fetch_modrinth_tags_live(client, cancel) {
        if let Some(ref cp) = cache_path {
            if let Some(parent) = cp.parent() {
                let _ = fs::create_dir_all(parent);
            }
            if let Ok(bytes) = serde_json::to_vec_pretty(&live) {
                let tmp = cp.with_extension("json.tmp");
                if fs::write(&tmp, &bytes).is_ok() {
                    let _ = fs::rename(&tmp, cp);
                } else {
                    let _ = fs::remove_file(&tmp);
                }
            }
        }
        return live;
    }
    if let Some(ref cp) = cache_path {
        if let Ok(raw) = fs::read(cp) {
            if let Ok(mut cached) = serde_json::from_slice::<ModrinthTagsCatalog>(&raw) {
                if !cached.categories.is_empty() && !cached.loaders.is_empty() {
                    cached.from_fallback = true;
                    return cached;
                }
            }
        }
    }
    default_modrinth_tags_fallback()
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ProjectLicense {
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub name: String,
    #[serde(default)]
    pub url: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ProjectGalleryImage {
    #[serde(default)]
    pub url: String,
    #[serde(default)]
    pub featured: bool,
    #[serde(default)]
    pub title: Option<String>,
    #[serde(default)]
    pub description: Option<String>,
    #[serde(default)]
    pub created: String,
    #[serde(default)]
    pub ordering: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct ProjectAuthor {
    #[serde(default)]
    pub user_id: String,
    #[serde(default)]
    pub username: String,
    #[serde(default)]
    pub display_name: Option<String>,
    #[serde(default)]
    pub avatar_url: Option<String>,
    #[serde(default)]
    pub role: String,
    #[serde(default)]
    pub ordering: i64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectDetail {
    pub id: String,
    pub slug: String,
    pub project_type: String,
    pub title: String,
    pub author: String,
    pub authors: Vec<ProjectAuthor>,
    pub description: String,
    pub body: String,
    pub icon_url: Option<String>,
    pub source_url: Option<String>,
    pub issues_url: Option<String>,
    pub wiki_url: Option<String>,
    pub discord_url: Option<String>,
    pub modrinth_url: String,
    pub license: Option<ProjectLicense>,
    pub categories: Vec<String>,
    pub additional_categories: Vec<String>,
    pub loaders: Vec<String>,
    pub game_versions: Vec<String>,
    pub gallery: Vec<ProjectGalleryImage>,
    pub downloads: u64,
    pub followers: u64,
    pub client_side: String,
    pub server_side: String,
    pub published: String,
    pub updated: String,
}

impl ProjectDetail {
    pub fn content_kind(&self) -> ContentKind {
        match self.project_type.to_ascii_lowercase().as_str() {
            "resourcepack" => ContentKind::ResourcePack,
            "shader" => ContentKind::Shader,
            "modpack" => ContentKind::Modpack,
            _ => ContentKind::Mod,
        }
    }

    pub fn license_label(&self) -> Option<&str> {
        self.license.as_ref().and_then(|l| {
            let n = l.name.trim();
            if !n.is_empty() {
                Some(n)
            } else {
                let id = l.id.trim();
                if !id.is_empty() { Some(id) } else { None }
            }
        })
    }
}

#[derive(Debug, Deserialize)]
struct ApiProjectDetail {
    #[serde(default)]
    id: String,
    #[serde(default)]
    slug: String,
    #[serde(default)]
    project_type: String,
    #[serde(default)]
    title: String,
    #[serde(default)]
    description: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    icon_url: Option<String>,
    #[serde(default)]
    source_url: Option<String>,
    #[serde(default)]
    issues_url: Option<String>,
    #[serde(default)]
    wiki_url: Option<String>,
    #[serde(default)]
    discord_url: Option<String>,
    #[serde(default)]
    license: Option<ProjectLicense>,
    #[serde(default)]
    categories: Vec<String>,
    #[serde(default)]
    additional_categories: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    gallery: Vec<ProjectGalleryImage>,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    followers: u64,
    #[serde(default)]
    client_side: String,
    #[serde(default)]
    server_side: String,
    #[serde(default)]
    published: String,
    #[serde(default)]
    updated: String,
}

#[derive(Debug, Deserialize)]
struct ApiTeamMember {
    #[serde(default)]
    role: String,
    #[serde(default)]
    ordering: i64,
    #[serde(default)]
    user: ApiTeamUser,
}

#[derive(Debug, Default, Deserialize)]
struct ApiTeamUser {
    #[serde(default)]
    id: String,
    #[serde(default)]
    username: String,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    avatar_url: Option<String>,
}

fn clean_opt_url(v: Option<String>) -> Option<String> {
    v.and_then(|s| {
        let t = s.trim().to_string();
        if t.is_empty() { None } else { Some(t) }
    })
}

pub(super) fn fetch_project_detail_with_base(
    client: &Client,
    api_base: &str,
    id_or_slug: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<ProjectDetail, String> {
    let trimmed = id_or_slug.trim();
    if trimmed.is_empty() {
        return Err("Thiếu ID hoặc slug dự án Modrinth.".to_string());
    }
    let seg = percent_encode_segment(trimmed);
    let base = api_base.trim_end_matches('/');
    let proj_url = format!("{}/project/{}", base, seg);
    let raw: ApiProjectDetail =
        send_modrinth_get_json(client, &proj_url, &[], Duration::from_secs(20), cancel)?;

    check_cancel(cancel)?;
    let members_url = format!("{}/project/{}/members", base, seg);
    let mut authors: Vec<ProjectAuthor> =
        match send_modrinth_get_json::<Vec<ApiTeamMember>>(client, &members_url, &[], Duration::from_secs(15), cancel) {
            Ok(list) => list
                .into_iter()
                .map(|m| ProjectAuthor {
                    user_id: m.user.id,
                    username: m.user.username,
                    display_name: m.user.name.filter(|s| !s.trim().is_empty()),
                    avatar_url: clean_opt_url(m.user.avatar_url),
                    role: m.role,
                    ordering: m.ordering,
                })
                .collect(),
            Err(e) => {
                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                    return Err(e);
                }
                Vec::new()
            }
        };
    authors.sort_by_key(|a| a.ordering);

    let primary_author = authors
        .first()
        .map(|a| {
            a.display_name
                .as_deref()
                .filter(|s| !s.trim().is_empty())
                .unwrap_or(a.username.as_str())
                .to_string()
        })
        .unwrap_or_default();

    let mut gallery = raw.gallery;
    gallery.sort_by_key(|g| g.ordering);

    let ptype = if raw.project_type.is_empty() {
        "mod".to_string()
    } else {
        raw.project_type
    };
    let slug_or_id = if raw.slug.is_empty() { raw.id.clone() } else { raw.slug.clone() };
    let modrinth_url = format!("https://modrinth.com/{}/{}", ptype, slug_or_id);

    Ok(ProjectDetail {
        id: raw.id,
        slug: raw.slug,
        project_type: ptype,
        title: raw.title,
        author: primary_author,
        authors,
        description: raw.description,
        body: raw.body,
        icon_url: clean_opt_url(raw.icon_url),
        source_url: clean_opt_url(raw.source_url),
        issues_url: clean_opt_url(raw.issues_url),
        wiki_url: clean_opt_url(raw.wiki_url),
        discord_url: clean_opt_url(raw.discord_url),
        modrinth_url,
        license: raw.license,
        categories: raw.categories,
        additional_categories: raw.additional_categories,
        loaders: raw.loaders,
        game_versions: raw.game_versions,
        gallery,
        downloads: raw.downloads,
        followers: raw.followers,
        client_side: raw.client_side,
        server_side: raw.server_side,
        published: raw.published,
        updated: raw.updated,
    })
}

pub fn fetch_project_detail(
    client: &Client,
    id_or_slug: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<ProjectDetail, String> {
    fetch_project_detail_with_base(client, API, id_or_slug, cancel)
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum DependencyKind {
    Required,
    Optional,
    Incompatible,
    Embedded,
}

impl DependencyKind {
    pub fn from_api_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "required" => DependencyKind::Required,
            "incompatible" => DependencyKind::Incompatible,
            "embedded" => DependencyKind::Embedded,
            _ => DependencyKind::Optional,
        }
    }

    pub fn label_vi(&self) -> &'static str {
        match self {
            DependencyKind::Required => crate::ui::tr("Bắt buộc", "Required"),
            DependencyKind::Optional => crate::ui::tr("Tuỳ chọn", "Optional"),
            DependencyKind::Incompatible => crate::ui::tr("Xung đột", "Incompatible"),
            DependencyKind::Embedded => crate::ui::tr("Tích hợp sẵn", "Embedded"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ReleaseChannel {
    Release,
    Beta,
    Alpha,
}

impl ReleaseChannel {
    pub fn from_api_str(raw: &str) -> Self {
        match raw.trim().to_ascii_lowercase().as_str() {
            "beta" => ReleaseChannel::Beta,
            "alpha" => ReleaseChannel::Alpha,
            _ => ReleaseChannel::Release,
        }
    }

    pub fn label(&self) -> &'static str {
        match self {
            ReleaseChannel::Release => "Release",
            ReleaseChannel::Beta => "Beta",
            ReleaseChannel::Alpha => "Alpha",
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogDependency {
    #[serde(default)]
    pub project_id: Option<String>,
    #[serde(default)]
    pub version_id: Option<String>,
    #[serde(default)]
    pub file_name: Option<String>,
    pub kind: DependencyKind,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct CatalogVersionFile {
    pub url: String,
    pub filename: String,
    #[serde(default)]
    pub primary: bool,
    #[serde(default)]
    pub size: u64,
    #[serde(default)]
    pub file_type: Option<String>,
    #[serde(default)]
    pub sha1: Option<String>,
    #[serde(default)]
    pub sha512: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CatalogVersion {
    pub id: String,
    pub project_id: String,
    pub author_id: Option<String>,
    pub featured: bool,
    pub name: String,
    pub version_number: String,
    pub version_type: String,
    pub date_published: String,
    pub downloads: u64,
    pub game_versions: Vec<String>,
    pub loaders: Vec<String>,
    pub files: Vec<CatalogVersionFile>,
    pub dependencies: Vec<CatalogDependency>,
}

impl CatalogVersion {
    pub fn channel(&self) -> ReleaseChannel {
        ReleaseChannel::from_api_str(&self.version_type)
    }

    pub fn primary_file(&self) -> Option<&CatalogVersionFile> {
        self.files
            .iter()
            .find(|f| f.primary)
            .or_else(|| self.files.first())
    }

    pub fn file_or_primary(&self, file_index: Option<usize>) -> Option<&CatalogVersionFile> {
        file_index
            .and_then(|idx| self.files.get(idx))
            .or_else(|| self.primary_file())
    }
}

#[derive(Debug, Deserialize)]
struct ApiCatalogDependency {
    #[serde(default)]
    project_id: Option<String>,
    #[serde(default)]
    version_id: Option<String>,
    #[serde(default)]
    file_name: Option<String>,
    #[serde(default)]
    dependency_type: String,
}

#[derive(Debug, Deserialize)]
struct ApiCatalogVersionFile {
    #[serde(default)]
    url: String,
    #[serde(default)]
    filename: String,
    #[serde(default)]
    primary: Option<bool>,
    #[serde(default)]
    size: u64,
    #[serde(default)]
    file_type: Option<String>,
    #[serde(default)]
    hashes: Option<Hashes>,
}

#[derive(Debug, Deserialize)]
struct ApiCatalogVersion {
    #[serde(default)]
    id: String,
    #[serde(default)]
    project_id: String,
    #[serde(default)]
    author_id: Option<String>,
    #[serde(default)]
    featured: bool,
    #[serde(default)]
    name: String,
    #[serde(default)]
    version_number: String,
    #[serde(default)]
    version_type: String,
    #[serde(default)]
    date_published: String,
    #[serde(default)]
    downloads: u64,
    #[serde(default)]
    game_versions: Vec<String>,
    #[serde(default)]
    loaders: Vec<String>,
    #[serde(default)]
    files: Vec<ApiCatalogVersionFile>,
    #[serde(default)]
    dependencies: Vec<ApiCatalogDependency>,
}

impl From<ApiCatalogVersion> for CatalogVersion {
    fn from(raw: ApiCatalogVersion) -> Self {
        let files = raw
            .files
            .into_iter()
            .map(|f| CatalogVersionFile {
                url: f.url,
                filename: f.filename,
                primary: f.primary.unwrap_or(false),
                size: f.size,
                file_type: f.file_type,
                sha1: f.hashes.as_ref().and_then(|h| h.sha1.clone()),
                sha512: f.hashes.and_then(|h| h.sha512),
            })
            .collect();
        let dependencies = raw
            .dependencies
            .into_iter()
            .map(|d| CatalogDependency {
                project_id: d.project_id,
                version_id: d.version_id,
                file_name: d.file_name,
                kind: DependencyKind::from_api_str(&d.dependency_type),
            })
            .collect();
        Self {
            id: raw.id,
            project_id: raw.project_id,
            author_id: raw.author_id,
            featured: raw.featured,
            name: raw.name,
            version_number: raw.version_number,
            version_type: raw.version_type,
            date_published: raw.date_published,
            downloads: raw.downloads,
            game_versions: raw.game_versions,
            loaders: raw.loaders,
            files,
            dependencies,
        }
    }
}

pub(super) fn fetch_project_versions_detailed_with_base(
    client: &Client,
    api_base: &str,
    id_or_slug: &str,
    loaders_filter: Option<&[String]>,
    mc_filter: Option<&[String]>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<CatalogVersion>, String> {
    let trimmed = id_or_slug.trim();
    if trimmed.is_empty() {
        return Err("Thiếu ID hoặc slug dự án Modrinth.".to_string());
    }
    let seg = percent_encode_segment(trimmed);
    let mut params: Vec<(&str, String)> = vec![("include_changelog", "false".to_string())];
    if let Some(loaders) = loaders_filter {
        let clean: Vec<&str> = loaders
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !clean.is_empty() {
            if let Ok(json) = serde_json::to_string(&clean) {
                params.push(("loaders", json));
            }
        }
    }
    if let Some(mcs) = mc_filter {
        let clean: Vec<&str> = mcs
            .iter()
            .map(|s| s.trim())
            .filter(|s| !s.is_empty())
            .collect();
        if !clean.is_empty() {
            if let Ok(json) = serde_json::to_string(&clean) {
                params.push(("game_versions", json));
            }
        }
    }
    let url = format!("{}/project/{}/version", api_base.trim_end_matches('/'), seg);
    let raw: Vec<ApiCatalogVersion> =
        send_modrinth_get_json(client, &url, &params, Duration::from_secs(20), cancel)?;
    Ok(raw.into_iter().map(CatalogVersion::from).collect())
}

pub fn fetch_project_versions_detailed(
    client: &Client,
    id_or_slug: &str,
    loaders_filter: Option<&[String]>,
    mc_filter: Option<&[String]>,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<CatalogVersion>, String> {
    fetch_project_versions_detailed_with_base(client, API, id_or_slug, loaders_filter, mc_filter, cancel)
}

fn fetch_catalog_version_by_id_with_base(
    client: &Client,
    api_base: &str,
    version_id: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<CatalogVersion, String> {
    let trimmed = version_id.trim();
    if trimmed.is_empty() {
        return Err("Thiếu ID phiên bản Modrinth.".to_string());
    }
    let url = format!(
        "{}/version/{}",
        api_base.trim_end_matches('/'),
        percent_encode_segment(trimmed)
    );
    let raw: ApiCatalogVersion =
        send_modrinth_get_json(client, &url, &[], Duration::from_secs(20), cancel)?;
    Ok(CatalogVersion::from(raw))
}

pub fn filter_catalog_versions<'a>(
    versions: &'a [CatalogVersion],
    mc_version: Option<&str>,
    loader: Option<&str>,
    channels: Option<&[ReleaseChannel]>,
) -> Vec<&'a CatalogVersion> {
    let mc = mc_version.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    let ldr = loader.map(str::trim).filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("all"));
    versions
        .iter()
        .filter(|v| {
            let mc_ok = mc.is_none_or(|m| v.game_versions.iter().any(|g| g == m));
            let ldr_ok = ldr.is_none_or(|l| v.loaders.iter().any(|vl| vl.eq_ignore_ascii_case(l)));
            let ch_ok = channels.is_none_or(|cs| cs.is_empty() || cs.contains(&v.channel()));
            mc_ok && ldr_ok && ch_ok
        })
        .collect()
}

// --- Icon Cache (Bounded LRU RAM + Disk shared/icon_cache + Negative Cache / 429 Cooldown) ---

#[derive(Debug, Clone)]
pub struct CachedIconRgba {
    pub width: u32,
    pub height: u32,
    pub rgba: Vec<u8>,
}

#[derive(Clone)]
struct IconCacheEntry {
    bytes: Option<Vec<u8>>,
    rgba: Option<CachedIconRgba>,
    failed_until: Option<Instant>,
}

struct IconCacheInner {
    max_entries: usize,
    order: VecDeque<String>,
    entries: HashMap<String, IconCacheEntry>,
    host_cooldown_until: Option<Instant>,
}

impl IconCacheInner {
    fn touch(&mut self, key: &str) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
        }
        self.order.push_back(key.to_string());
    }

    fn insert(&mut self, key: String, entry: IconCacheEntry) {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), entry);
            self.touch(&key);
            return;
        }
        while self.entries.len() >= self.max_entries {
            if let Some(evicted) = self.order.pop_front() {
                self.entries.remove(&evicted);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, entry);
    }
}

pub struct CatalogIconCache {
    disk_dir: Option<PathBuf>,
    inner: Mutex<IconCacheInner>,
}

impl CatalogIconCache {
    pub fn shared_icon_cache_dir(shared_dir: &Path) -> PathBuf {
        shared_dir.join("icon_cache")
    }

    pub fn new(disk_cache_dir: Option<PathBuf>, max_memory_entries: usize) -> Self {
        let max_entries = if max_memory_entries == 0 {
            DEFAULT_ICON_CACHE_MAX_ENTRIES
        } else {
            max_memory_entries.max(8)
        };
        Self {
            disk_dir: disk_cache_dir,
            inner: Mutex::new(IconCacheInner {
                max_entries,
                order: VecDeque::with_capacity(max_entries),
                entries: HashMap::with_capacity(max_entries),
                host_cooldown_until: None,
            }),
        }
    }

    pub fn memory_len(&self) -> usize {
        self.inner.lock().map(|g| g.entries.len()).unwrap_or(0)
    }

    pub fn clear_memory(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.order.clear();
            g.entries.clear();
            g.host_cooldown_until = None;
        }
    }

    pub fn is_in_negative_cache(&self, icon_url: &str) -> bool {
        let key = icon_url.trim();
        if key.is_empty() {
            return true;
        }
        let Ok(g) = self.inner.lock() else {
            return false;
        };
        if let Some(until) = g.host_cooldown_until {
            if Instant::now() < until {
                return true;
            }
        }
        g.entries
            .get(key)
            .and_then(|e| e.failed_until)
            .is_some_and(|until| Instant::now() < until)
    }

    fn disk_path_for(&self, url: &str) -> Option<PathBuf> {
        let dir = self.disk_dir.as_ref()?;
        let hash = crate::mojang::sha256_bytes_hex(url.as_bytes());
        Some(dir.join(format!("{}.img", hash)))
    }

    pub fn get_cached_bytes(&self, icon_url: &str) -> Option<Vec<u8>> {
        let url = icon_url.trim();
        if url.is_empty() {
            return None;
        }
        if let Ok(mut g) = self.inner.lock() {
            if let Some(existing) = g.entries.get(url).and_then(|e| e.bytes.clone()) {
                g.touch(url);
                return Some(existing);
            }
        }
        if let Some(dp) = self.disk_path_for(url) {
            if let Ok(meta) = fs::metadata(&dp) {
                if meta.len() > 0 && meta.len() <= MAX_ICON_BYTES as u64 {
                    if let Ok(bytes) = fs::read(&dp) {
                        if let Ok(mut g) = self.inner.lock() {
                            g.insert(
                                url.to_string(),
                                IconCacheEntry {
                                    bytes: Some(bytes.clone()),
                                    rgba: None,
                                    failed_until: None,
                                },
                            );
                        }
                        return Some(bytes);
                    }
                }
            }
        }
        None
    }

    fn record_failure(&self, url: &str, ttl: Duration, set_host_cooldown: bool) {
        if let Ok(mut g) = self.inner.lock() {
            let until = Instant::now() + ttl;
            if set_host_cooldown {
                g.host_cooldown_until = Some(until);
            }
            g.insert(
                url.to_string(),
                IconCacheEntry {
                    bytes: None,
                    rgba: None,
                    failed_until: Some(until),
                },
            );
        }
    }

    pub fn get_or_fetch_bytes(&self, client: &Client, icon_url: &str) -> Option<Vec<u8>> {
        let url = icon_url.trim();
        if url.is_empty() || !(url.starts_with("https://") || url.starts_with("http://")) {
            return None;
        }
        if let Some(cached) = self.get_cached_bytes(url) {
            return Some(cached);
        }
        if self.is_in_negative_cache(url) {
            return None;
        }

        let resp = match client
            .get(url)
            .header("User-Agent", crate::updater::app_user_agent())
            .timeout(Duration::from_secs(10))
            .send()
        {
            Ok(r) => r,
            Err(_) => {
                self.record_failure(url, Duration::from_secs(30), false);
                return None;
            }
        };

        let status = resp.status();
        if status.as_u16() == 429 {
            let cooldown = parse_retry_after_duration(&resp)
                .unwrap_or(Duration::from_secs(15))
                .max(Duration::from_secs(5));
            self.record_failure(url, cooldown, true);
            return None;
        }
        if !status.is_success() {
            self.record_failure(url, Duration::from_secs(60), false);
            return None;
        }
        if resp.content_length().is_some_and(|len| len > MAX_ICON_BYTES as u64) {
            self.record_failure(url, Duration::from_secs(300), false);
            return None;
        }

        let mut buf = Vec::new();
        let mut reader = resp.take((MAX_ICON_BYTES + 1) as u64);
        if reader.read_to_end(&mut buf).is_err() || buf.is_empty() || buf.len() > MAX_ICON_BYTES {
            self.record_failure(url, Duration::from_secs(120), false);
            return None;
        }

        if let Some(dp) = self.disk_path_for(url) {
            if let Some(parent) = dp.parent() {
                let _ = fs::create_dir_all(parent);
            }
            let tmp = dp.with_extension(format!("{}.tmp", std::process::id()));
            if fs::write(&tmp, &buf).is_ok() {
                if fs::rename(&tmp, &dp).is_err() {
                    let _ = fs::remove_file(&tmp);
                }
            } else {
                let _ = fs::remove_file(&tmp);
            }
        }

        if let Ok(mut g) = self.inner.lock() {
            g.insert(
                url.to_string(),
                IconCacheEntry {
                    bytes: Some(buf.clone()),
                    rgba: None,
                    failed_until: None,
                },
            );
        }
        Some(buf)
    }

    pub fn get_or_fetch_rgba(&self, client: &Client, icon_url: &str) -> Option<CachedIconRgba> {
        let url = icon_url.trim();
        if url.is_empty() {
            return None;
        }
        if let Ok(mut g) = self.inner.lock() {
            if let Some(entry) = g.entries.get(url) {
                if let Some(ref rgba) = entry.rgba {
                    let out = rgba.clone();
                    g.touch(url);
                    return Some(out);
                }
                if entry.failed_until.is_some_and(|u| Instant::now() < u) {
                    return None;
                }
            }
        }
        let bytes = self.get_or_fetch_bytes(client, url)?;
        let img = match image::load_from_memory(&bytes) {
            Ok(im) => im,
            Err(_) => {
                if let Some(dp) = self.disk_path_for(url) {
                    let _ = fs::remove_file(dp);
                }
                self.record_failure(url, Duration::from_secs(180), false);
                return None;
            }
        };
        let (w, h) = (img.width(), img.height());
        if w == 0 || h == 0 || w > 4096 || h > 4096 {
            if let Some(dp) = self.disk_path_for(url) {
                let _ = fs::remove_file(dp);
            }
            self.record_failure(url, Duration::from_secs(180), false);
            return None;
        }
        let rgba_img = if w > 128 || h > 128 {
            let resized = img.resize(128, 128, image::imageops::FilterType::Triangle);
            resized.to_rgba8()
        } else {
            img.to_rgba8()
        };
        let decoded = CachedIconRgba {
            width: rgba_img.width(),
            height: rgba_img.height(),
            rgba: rgba_img.into_raw(),
        };
        if let Ok(mut g) = self.inner.lock() {
            g.insert(
                url.to_string(),
                IconCacheEntry {
                    bytes: Some(bytes),
                    rgba: Some(decoded.clone()),
                    failed_until: None,
                },
            );
        }
        Some(decoded)
    }
}

pub fn fetch_icon_bytes_cached(
    cache: &CatalogIconCache,
    client: &Client,
    icon_url: &str,
) -> Option<Vec<u8>> {
    cache.get_or_fetch_bytes(client, icon_url)
}

// --- Streaming SHA-512 + Exact File Download ---

pub(super) struct StreamingSha512 {
    h: [u64; 8],
    buf: [u8; 128],
    buf_len: usize,
    total_bytes: u128,
}

impl StreamingSha512 {
    pub(super) fn new() -> Self {
        Self {
            h: [
                0x6a09e667f3bcc908, 0xbb67ae8584caa73b, 0x3c6ef372fe94f82b, 0xa54ff53a5f1d36f1,
                0x510e527fade682d1, 0x9b05688c2b3e6c1f, 0x1f83d9abfb41bd6b, 0x5be0cd19137e2179,
            ],
            buf: [0u8; 128],
            buf_len: 0,
            total_bytes: 0,
        }
    }

    fn compress(h: &mut [u64; 8], chunk: &[u8; 128]) {
        const K: [u64; 80] = [
            0x428a2f98d728ae22, 0x7137449123ef65cd, 0xb5c0fbcfec4d3b2f, 0xe9b5dba58189dbbc,
            0x3956c25bf348b538, 0x59f111f1b605d019, 0x923f82a4af194f9b, 0xab1c5ed5da6d8118,
            0xd807aa98a3030242, 0x12835b0145706fbe, 0x243185be4ee4b28c, 0x550c7dc3d5ffb4e2,
            0x72be5d74f27b896f, 0x80deb1fe3b1696b1, 0x9bdc06a725c71235, 0xc19bf174cf692694,
            0xe49b69c19ef14ad2, 0xefbe4786384f25e3, 0x0fc19dc68b8cd5b5, 0x240ca1cc77ac9c65,
            0x2de92c6f592b0275, 0x4a7484aa6ea6e483, 0x5cb0a9dcbd41fbd4, 0x76f988da831153b5,
            0x983e5152ee66dfab, 0xa831c66d2db43210, 0xb00327c898fb213f, 0xbf597fc7beef0ee4,
            0xc6e00bf33da88fc2, 0xd5a79147930aa725, 0x06ca6351e003826f, 0x142929670a0e6e70,
            0x27b70a8546d22ffc, 0x2e1b21385c26c926, 0x4d2c6dfc5ac42aed, 0x53380d139d95b3df,
            0x650a73548baf63de, 0x766a0abb3c77b2a8, 0x81c2c92e47edaee6, 0x92722c851482353b,
            0xa2bfe8a14cf10364, 0xa81a664bbc423001, 0xc24b8b70d0f89791, 0xc76c51a30654be30,
            0xd192e819d6ef5218, 0xd69906245565a910, 0xf40e35855771202a, 0x106aa07032bbd1b8,
            0x19a4c116b8d2d0c8, 0x1e376c085141ab53, 0x2748774cdf8eeb99, 0x34b0bcb5e19b48a8,
            0x391c0cb3c5c95a63, 0x4ed8aa4ae3418acb, 0x5b9cca4f7763e373, 0x682e6ff3d6b2b8a3,
            0x748f82ee5defb2fc, 0x78a5636f43172f60, 0x84c87814a1f0ab72, 0x8cc702081a6439ec,
            0x90befffa23631e28, 0xa4506cebde82bde9, 0xbef9a3f7b2c67915, 0xc67178f2e372532b,
            0xca273eceea26619c, 0xd186b8c721c0c207, 0xeada7dd6cde0eb1e, 0xf57d4f7fee6ed178,
            0x06f067aa72176fba, 0x0a637dc5a2c898a6, 0x113f9804bef90dae, 0x1b710b35131c471b,
            0x28db77f523047d84, 0x32caab7b40c72493, 0x3c9ebe0a15c9bebc, 0x431d67c49c100d4c,
            0x4cc5d4becb3e42b6, 0x597f299cfc657e2a, 0x5fcb6fab3ad6faec, 0x6c44198c4a475817,
        ];
        let mut w = [0u64; 80];
        for i in 0..16 {
            w[i] = u64::from_be_bytes([
                chunk[i * 8], chunk[i * 8 + 1], chunk[i * 8 + 2], chunk[i * 8 + 3],
                chunk[i * 8 + 4], chunk[i * 8 + 5], chunk[i * 8 + 6], chunk[i * 8 + 7],
            ]);
        }
        for i in 16..80 {
            let s0 = w[i - 15].rotate_right(1) ^ w[i - 15].rotate_right(8) ^ (w[i - 15] >> 7);
            let s1 = w[i - 2].rotate_right(19) ^ w[i - 2].rotate_right(61) ^ (w[i - 2] >> 6);
            w[i] = w[i - 16].wrapping_add(s0).wrapping_add(w[i - 7]).wrapping_add(s1);
        }
        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = *h;
        for i in 0..80 {
            let s1 = e.rotate_right(14) ^ e.rotate_right(18) ^ e.rotate_right(41);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh.wrapping_add(s1).wrapping_add(ch).wrapping_add(K[i]).wrapping_add(w[i]);
            let s0 = a.rotate_right(28) ^ a.rotate_right(34) ^ a.rotate_right(39);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);
            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }
        for (slot, delta) in h.iter_mut().zip([a, b, c, d, e, f, g, hh]) {
            *slot = slot.wrapping_add(delta);
        }
    }

    pub(super) fn update(&mut self, mut data: &[u8]) {
        self.total_bytes += data.len() as u128;
        if self.buf_len > 0 {
            let need = 128 - self.buf_len;
            if data.len() < need {
                self.buf[self.buf_len..self.buf_len + data.len()].copy_from_slice(data);
                self.buf_len += data.len();
                return;
            }
            self.buf[self.buf_len..128].copy_from_slice(&data[..need]);
            let block = self.buf;
            Self::compress(&mut self.h, &block);
            self.buf_len = 0;
            data = &data[need..];
        }
        while data.len() >= 128 {
            let block: &[u8; 128] = data[..128].try_into().expect("128-byte chunk");
            Self::compress(&mut self.h, block);
            data = &data[128..];
        }
        if !data.is_empty() {
            self.buf[..data.len()].copy_from_slice(data);
            self.buf_len = data.len();
        }
    }

    pub(super) fn finalize_hex(mut self) -> String {
        let bit_len = self.total_bytes * 8;
        self.buf[self.buf_len] = 0x80;
        self.buf_len += 1;
        if self.buf_len > 112 {
            self.buf[self.buf_len..128].fill(0);
            let block = self.buf;
            Self::compress(&mut self.h, &block);
            self.buf_len = 0;
        }
        self.buf[self.buf_len..112].fill(0);
        self.buf[112..128].copy_from_slice(&bit_len.to_be_bytes());
        let block = self.buf;
        Self::compress(&mut self.h, &block);
        let mut out = String::with_capacity(128);
        for word in self.h {
            out.push_str(&format!("{:016x}", word));
        }
        out
    }
}

fn verify_file_sha512_and_sha1(
    path: &Path,
    expected_sha512: Option<&str>,
    expected_sha1: Option<&str>,
) -> Result<(), String> {
    use sha1::{Digest, Sha1};
    let mut f = fs::File::open(path)
        .map_err(|e| format!("Không mở được file '{}' để kiểm tra hash: {}", path.display(), describe_io_error(&e)))?;
    let mut h512 = StreamingSha512::new();
    let mut h1 = Sha1::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;
    loop {
        let n = f
            .read(&mut buf)
            .map_err(|e| format!("Lỗi đọc file '{}' khi kiểm tra hash: {}", path.display(), e))?;
        if n == 0 {
            break;
        }
        total += n as u64;
        if expected_sha512.is_some() {
            h512.update(&buf[..n]);
        }
        if expected_sha1.is_some() {
            h1.update(&buf[..n]);
        }
    }
    if total == 0 {
        return Err("File rỗng (0 byte)".to_string());
    }
    if let Some(exp512) = expected_sha512.map(str::trim).filter(|s| !s.is_empty()) {
        let actual512 = h512.finalize_hex();
        if !actual512.eq_ignore_ascii_case(exp512) {
            return Err(format!("Sai mã kiểm tra SHA-512 (kỳ vọng {}, thực tế {})", exp512, actual512));
        }
    }
    if let Some(exp1) = expected_sha1.map(str::trim).filter(|s| !s.is_empty()) {
        let actual1 = format!("{:x}", h1.finalize());
        if !actual1.eq_ignore_ascii_case(exp1) {
            return Err(format!("Sai mã kiểm tra SHA-1 (kỳ vọng {}, thực tế {})", exp1, actual1));
        }
    }
    Ok(())
}

/// Downloads the EXACT `file.url` chosen by the user atomically via `.tmp`, verifying SHA-512 / SHA-1
/// and expected file size. Supports cancellation and `429 Retry-After` / backoff retries.
/// Intentionally permits downloading files even when incompatible with any local instance.
pub fn download_exact_file_to_path(
    client: &Client,
    file: &CatalogVersionFile,
    dest_path: &Path,
    cancel: Option<&Arc<AtomicBool>>,
    status: &Arc<Mutex<String>>,
) -> Result<PathBuf, String> {
    use sha1::{Digest, Sha1};

    let url = file.url.trim();
    if url.is_empty() || !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("URL tải file không hợp lệ: '{}'", file.url));
    }
    let parent = dest_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| {
        format!("Không tạo được thư mục lưu '{}': {}", parent.display(), describe_io_error(&e))
    })?;

    static DL_SEQ: AtomicUsize = AtomicUsize::new(0);
    let max_attempts = 4usize;
    let mut last_err = String::new();

    for attempt in 0..max_attempts {
        check_cancel(cancel)?;
        set_status(status, &format!("⬇ Đang tải {}...", file.filename));

        let resp = match client
            .get(url)
            .header("User-Agent", crate::updater::app_user_agent())
            .timeout(Duration::from_secs(90))
            .send()
        {
            Ok(r) => r,
            Err(e) => {
                last_err = if e.is_timeout() {
                    format!("Hết thời gian chờ khi tải {} (URL: {}): {}", file.filename, url, e)
                } else {
                    format!("Không kết nối được khi tải {} (URL: {}): {}", file.filename, url, e)
                };
                if attempt + 1 < max_attempts {
                    sleep_cancellable(Duration::from_millis(500u64 << attempt), cancel)?;
                    continue;
                }
                return Err(last_err);
            }
        };

        let http_status = resp.status();
        if http_status.as_u16() == 429 {
            let wait = parse_retry_after_duration(&resp)
                .unwrap_or_else(|| Duration::from_millis((500u64 << attempt).min(8000)));
            last_err = format!(
                "Modrinth giới hạn tốc độ tải (HTTP {} cho URL: {}).",
                http_status, url
            );
            if attempt + 1 < max_attempts {
                sleep_cancellable(wait, cancel)?;
                continue;
            }
            return Err(last_err);
        }
        if http_status.is_server_error() {
            last_err = format!("Lỗi máy chủ Modrinth HTTP {} khi tải {}", http_status, url);
            if attempt + 1 < max_attempts {
                sleep_cancellable(Duration::from_millis(500u64 << attempt), cancel)?;
                continue;
            }
            return Err(last_err);
        }
        if !http_status.is_success() {
            return Err(format!("Không tải được file '{}' (HTTP {} tại URL: {})", file.filename, http_status, url));
        }

        let content_len = resp.content_length();
        let seq = DL_SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp_name = format!(
            ".{}.{}.{}.tmp",
            dest_path
                .file_name()
                .and_then(|n| n.to_str())
                .unwrap_or("download"),
            std::process::id(),
            seq
        );
        let tmp_path = parent.join(tmp_name);

        let stream_res = (|| -> Result<(), String> {
            let mut reader = resp;
            let f = fs::File::create(&tmp_path).map_err(|e| {
                format!("Không tạo được file tạm '{}': {}", tmp_path.display(), describe_io_error(&e))
            })?;
            let mut writer = std::io::BufWriter::with_capacity(65536, f);
            let mut h512 = StreamingSha512::new();
            let mut h1 = Sha1::new();
            let mut buf = [0u8; 65536];
            let mut written = 0u64;

            loop {
                check_cancel(cancel)?;
                match reader.read(&mut buf) {
                    Ok(0) => break,
                    Ok(n) => {
                        writer.write_all(&buf[..n]).map_err(|e| {
                            format!("Lỗi ghi đĩa '{}': {}", tmp_path.display(), describe_io_error(&e))
                        })?;
                        written += n as u64;
                        if file.sha512.is_some() {
                            h512.update(&buf[..n]);
                        }
                        if file.sha1.is_some() {
                            h1.update(&buf[..n]);
                        }
                    }
                    Err(e) => {
                        return Err(format!("Đứt luồng tải từ {}: {}", url, e));
                    }
                }
            }
            writer
                .flush()
                .map_err(|e| format!("Lỗi flush đệm đĩa: {}", e))?;
            let inner_file = writer
                .into_inner()
                .map_err(|e| format!("Lỗi hoàn tất file tạm: {}", e))?;
            inner_file
                .sync_all()
                .map_err(|e| format!("Lỗi đồng bộ dữ liệu xuống đĩa: {}", e))?;
            drop(inner_file);

            if written == 0 {
                return Err(format!("File tải về từ {} bị rỗng (0 byte)", url));
            }
            if let Some(cl) = content_len {
                if cl > 0 && written != cl {
                    return Err(format!("Tải thiếu dữ liệu ({}/{} bytes) từ {}", written, cl, url));
                }
            }
            if file.size > 0 && written != file.size {
                return Err(format!(
                    "Dung lượng file '{}' không khớp ({} != {} bytes)",
                    file.filename, written, file.size
                ));
            }
            if let Some(exp512) = file.sha512.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let actual512 = h512.finalize_hex();
                if !actual512.eq_ignore_ascii_case(exp512) {
                    return Err(format!(
                        "Sai mã kiểm tra SHA-512 cho '{}' (kỳ vọng {}, thực tế {})",
                        file.filename, exp512, actual512
                    ));
                }
            }
            if let Some(exp1) = file.sha1.as_deref().map(str::trim).filter(|s| !s.is_empty()) {
                let actual1 = format!("{:x}", h1.finalize());
                if !actual1.eq_ignore_ascii_case(exp1) {
                    return Err(format!(
                        "Sai mã kiểm tra SHA-1 cho '{}' (kỳ vọng {}, thực tế {})",
                        file.filename, exp1, actual1
                    ));
                }
            }
            Ok(())
        })();

        match stream_res {
            Ok(()) => {
                if dest_path.exists() {
                    let _ = fs::remove_file(dest_path);
                }
                if let Err(e) = fs::rename(&tmp_path, dest_path) {
                    let _ = fs::remove_file(&tmp_path);
                    return Err(format!(
                        "Không lưu được file vào '{}': {}",
                        dest_path.display(),
                        describe_io_error(&e)
                    ));
                }
                set_status(status, &format!("✓ Đã tải xong {}", file.filename));
                return Ok(dest_path.to_path_buf());
            }
            Err(err_msg) => {
                let _ = fs::remove_file(&tmp_path);
                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                    return Err(err_msg);
                }
                last_err = err_msg;
                if attempt + 1 < max_attempts {
                    sleep_cancellable(Duration::from_millis(450u64 << attempt), cancel)?;
                    continue;
                }
                return Err(last_err);
            }
        }
    }

    Err(if last_err.is_empty() {
        format!("Không tải được '{}'", file.filename)
    } else {
        last_err
    })
}

// --- Version/File Compatibility, Dependency Plan & Atomic Staged Execution ---

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TargetInstanceCompat {
    pub instance_id: String,
    pub instance_name: String,
    pub mc_version: String,
    pub loader: crate::config::ModLoader,
    pub compatible: bool,
    pub blocking_reasons: Vec<String>,
    pub warnings: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedDependencyItem {
    pub project_id: String,
    pub slug: Option<String>,
    pub title: String,
    pub kind: DependencyKind,
    pub requested_version_id: Option<String>,
    pub resolved_version_id: Option<String>,
    pub resolved_version_number: Option<String>,
    pub resolved_file: Option<CatalogVersionFile>,
    pub already_installed_filename: Option<String>,
    pub satisfied: bool,
    pub note: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PlannedConflictItem {
    pub source_name: String,
    pub target_name: String,
    pub target_mod_id: Option<String>,
    pub existing_filename: Option<String>,
    pub reason: String,
    pub is_modrinth_declared: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstallPlan {
    pub project_id: String,
    pub project_slug: String,
    pub project_title: String,
    pub kind: ContentKind,
    pub selected_version: CatalogVersion,
    pub selected_file: CatalogVersionFile,
    pub target_instance_id: String,
    pub target_instance_name: String,
    pub target_mc_version: String,
    pub target_loader: crate::config::ModLoader,
    pub target_game_dir: PathBuf,
    pub target_shared_dir: PathBuf,
    pub compat: TargetInstanceCompat,
    pub required_to_install: Vec<PlannedDependencyItem>,
    pub already_satisfied: Vec<PlannedDependencyItem>,
    pub optional_deps: Vec<PlannedDependencyItem>,
    pub embedded_deps: Vec<PlannedDependencyItem>,
    pub incompatible_conflicts: Vec<PlannedConflictItem>,
    pub existing_same_filename: Vec<String>,
    pub existing_same_mod_id_files: Vec<(String, String)>,
    pub required_java_major: Option<u32>,
    pub instance_java_major: u32,
    pub java_compatible: bool,
    pub optimize_divergence_warning: Option<String>,
    pub modpack_populated_warning: Option<String>,
    pub requires_new_instance_or_confirm: bool,
    pub warnings: Vec<String>,
    pub blocking_errors: Vec<String>,
}

#[derive(Debug, Clone, Default)]
pub struct InstallExecutionOptions {
    pub selected_optional_project_ids: Vec<String>,
    pub replace_existing_same_mod_id: bool,
    pub replace_existing_filename: bool,
    pub confirm_populated_modpack: bool,
}

#[derive(Debug, Clone)]
pub struct InstallOutcome {
    pub installed_files: Vec<PathBuf>,
    pub replaced_files: Vec<String>,
    pub skipped_already_installed: Vec<String>,
    pub warnings: Vec<String>,
    pub optimize_divergence_warning: Option<String>,
    pub mrpack_result: Option<MrpackInstallResult>,
    pub summary_message: String,
}

fn known_modrinth_project_aliases(project_id: &str, slug: Option<&str>) -> Vec<String> {
    let mut ids = Vec::new();
    if let Some(s) = slug {
        let low = s.trim().to_ascii_lowercase();
        if !low.is_empty() {
            ids.push(low.clone());
            ids.push(low.replace('-', ""));
            ids.push(low.replace('-', "_"));
        }
    }
    match project_id {
        "P7dR8mSH" => ids.extend(["fabric-api".into(), "fabric".into()]),
        "AANobbMI" => ids.push("sodium".into()),
        "YL57xq9U" => ids.push("iris".into()),
        "gvQqBUqZ" => ids.push("lithium".into()),
        "uXXizFIs" => ids.extend(["ferritecore".into(), "ferrite-core".into()]),
        "9s6osm5g" => ids.extend(["cloth-config".into(), "cloth-config2".into(), "cloth_config".into()]),
        "eXts2L7r" => ids.extend(["placeholder-api".into(), "placeholder_api".into()]),
        "mOgUt4GM" => ids.push("modmenu".into()),
        "EsAfCjCV" => ids.push("appleskin".into()),
        "5ZwdcRci" => ids.push("immediatelyfast".into()),
        "NNAgCjsB" => ids.push("entityculling".into()),
        "51shyZVL" => ids.extend(["moreculling".into(), "more-culling".into()]),
        _ => {}
    }
    ids
}

fn normalize_mod_key(raw: &str) -> String {
    raw.trim().to_ascii_lowercase().replace(['-', '_', '.'], "")
}

pub struct LocalModEntry {
    pub filename: String,
    pub enabled: bool,
    pub meta: crate::optimize_pack::JarMetadata,
    pub manifest_project_id: Option<String>,
}

#[derive(Default)]
pub struct LocalModIndex {
    pub entries: Vec<LocalModEntry>,
}

pub fn build_local_mod_index(game_dir: &Path, target_loader: crate::config::ModLoader) -> LocalModIndex {
    let mods_dir = game_dir.join("mods");
    let mut manifest_pids: HashMap<String, String> = HashMap::new();
    if let Ok(raw) = fs::read_to_string(game_dir.join(".vn_optimize_manifest.json")) {
        if let Ok(man) = serde_json::from_str::<crate::optimize_pack::OptimizeManifest>(&raw) {
            for rec in man.managed_entries {
                if !rec.filename.is_empty() && !rec.project_id.is_empty() {
                    manifest_pids.insert(rec.filename.to_ascii_lowercase(), rec.project_id);
                }
            }
        }
    }

    let mut entries = Vec::new();
    let loader_slug = target_loader.modrinth_slug();

    if let Ok(rd) = fs::read_dir(&mods_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                continue;
            }
            let Some(fname) = p.file_name().and_then(|n| n.to_str()).map(String::from) else {
                continue;
            };
            let low = fname.to_ascii_lowercase();
            let enabled = if low.ends_with(".jar") {
                true
            } else if low.ends_with(".jar.disabled") {
                false
            } else {
                continue;
            };
            if let Some(meta) = crate::optimize_pack::parse_jar_metadata_for_loader(&p, Some(loader_slug)) {
                let manifest_project_id = manifest_pids.get(&low).cloned();
                entries.push(LocalModEntry {
                    filename: fname,
                    enabled,
                    meta,
                    manifest_project_id,
                });
            }
        }
    }

    LocalModIndex { entries }
}

impl LocalModIndex {
    pub fn find_enabled_match(&self, project_id: &str, slug: Option<&str>) -> Option<&LocalModEntry> {
        let aliases = known_modrinth_project_aliases(project_id, slug);
        let norm_aliases: Vec<String> = aliases.iter().map(|a| normalize_mod_key(a)).collect();
        for entry in self.entries.iter().filter(|e| e.enabled) {
            if entry.manifest_project_id.as_deref() == Some(project_id) {
                return Some(entry);
            }
            let mod_norm = normalize_mod_key(&entry.meta.mod_id);
            if norm_aliases.iter().any(|a| a == &mod_norm) {
                return Some(entry);
            }
            for p in &entry.meta.provides {
                let pn = normalize_mod_key(p);
                if norm_aliases.iter().any(|a| a == &pn) {
                    return Some(entry);
                }
            }
            for (nid, _) in &entry.meta.nested_jars {
                let nn = normalize_mod_key(nid);
                if norm_aliases.iter().any(|a| a == &nn) {
                    return Some(entry);
                }
            }
            if let Some(s) = slug {
                if matches_mod_slug(&entry.filename, s) {
                    return Some(entry);
                }
            }
        }
        None
    }

    fn find_disabled_match(&self, project_id: &str, slug: Option<&str>) -> Option<&LocalModEntry> {
        let aliases = known_modrinth_project_aliases(project_id, slug);
        let norm_aliases: Vec<String> = aliases.iter().map(|a| normalize_mod_key(a)).collect();
        for entry in self.entries.iter().filter(|e| !e.enabled) {
            let mod_norm = normalize_mod_key(&entry.meta.mod_id);
            if norm_aliases.iter().any(|a| a == &mod_norm)
                || slug.is_some_and(|s| matches_mod_slug(&entry.filename, s))
            {
                return Some(entry);
            }
        }
        None
    }

    fn find_same_mod_id_files(&self, mod_id_or_slug: &str) -> Vec<(String, String)> {
        let target_norm = normalize_mod_key(mod_id_or_slug);
        if target_norm.is_empty() {
            return Vec::new();
        }
        let mut out = Vec::new();
        for entry in &self.entries {
            if normalize_mod_key(&entry.meta.mod_id) == target_norm {
                out.push((entry.meta.mod_id.clone(), entry.filename.clone()));
            }
        }
        out
    }
}

pub fn check_filename_collision_in_dir(dir: &Path, filename: &str) -> Option<String> {
    let low = filename.to_ascii_lowercase();
    let alt_disabled = format!("{}.disabled", low);
    let alt_enabled = low.strip_suffix(".disabled").unwrap_or(&low).to_string();
    let rd = fs::read_dir(dir).ok()?;
    for e in rd.flatten() {
        let existing_name = e.file_name().to_string_lossy().to_string();
        let ex_low = existing_name.to_ascii_lowercase();
        if ex_low == low || ex_low == alt_disabled || (low.ends_with(".disabled") && ex_low == alt_enabled) {
            return Some(existing_name);
        }
    }
    None
}

fn shader_missing_engine_warning(game_dir: &Path, instance: &crate::config::InstanceConfig) -> Option<String> {
    if has_shader_support_mod(game_dir) {
        return None;
    }
    Some(match instance.loader {
        crate::config::ModLoader::Vanilla => format!(
            "Lưu ý Shader: Instance '{}' đang chạy Vanilla (chưa có mod loader và mod hỗ trợ Shader như Iris/Oculus). Launcher chỉ lưu file .zip vào shaderpacks/ và KHÔNG tự đổi loader.",
            instance.name
        ),
        crate::config::ModLoader::Forge => format!(
            "Lưu ý Shader: Instance '{}' (Forge) hiện chưa có mod hỗ trợ Shader (như Oculus hoặc OptiFine) trong mods/. Shader sẽ chưa bật được cho tới khi bạn tự cài mod hỗ trợ.",
            instance.name
        ),
        crate::config::ModLoader::Fabric | crate::config::ModLoader::NeoForge => format!(
            "Lưu ý Shader: Instance '{}' ({}) hiện chưa có mod Iris Shaders trong mods/. Shader sẽ lưu trong shaderpacks/ nhưng chưa bật được cho tới khi bạn tự cài Iris.",
            instance.name,
            instance.loader.label()
        ),
    })
}

pub fn evaluate_version_compat_for_instance(
    kind: ContentKind,
    version: &CatalogVersion,
    file: &CatalogVersionFile,
    config: &crate::config::LauncherConfig,
    instance: &crate::config::InstanceConfig,
) -> TargetInstanceCompat {
    let game_dir = config.instance_game_dir(&instance.id);
    let mut blocking_reasons = Vec::new();
    let mut warnings = Vec::new();
    let low_fname = file.filename.trim().to_ascii_lowercase();

    match kind {
        ContentKind::Mod => {
            if instance.loader == crate::config::ModLoader::Vanilla {
                blocking_reasons.push(format!(
                    "Instance '{}' đang chạy Minecraft Vanilla (chưa có bộ nạp Fabric / NeoForge / Forge). Launcher không tự ý đổi loader — hãy chọn hoặc tạo instance có mod loader.",
                    instance.name
                ));
            } else {
                let target_loader = instance.loader.modrinth_slug();
                if version.loaders.is_empty() {
                    warnings.push(
                        "Metadata loader của bản này chưa được khai báo đầy đủ — launcher không khẳng định mod lỗi và vẫn cho phép tải về để bạn kiểm tra.".to_string(),
                    );
                } else if !version.loaders.iter().any(|l| l.eq_ignore_ascii_case(target_loader)) {
                    blocking_reasons.push(format!(
                        "Phiên bản '{}' chỉ hỗ trợ loader [{}], không tương thích {} của instance '{}'.",
                        version.version_number,
                        version.loaders.join(", "),
                        instance.loader.label(),
                        instance.name
                    ));
                }
            }
            if version.game_versions.is_empty() {
                warnings.push(
                    "Metadata phiên bản Minecraft của bản này chưa được khai báo — launcher vẫn cho phép tải về để bạn kiểm tra.".to_string(),
                );
            } else if !version.game_versions.iter().any(|g| g == &instance.mc_version) {
                blocking_reasons.push(format!(
                    "Phiên bản '{}' chỉ hỗ trợ Minecraft [{}], không khớp MC {} của instance '{}'.",
                    version.version_number,
                    version.game_versions.join(", "),
                    instance.mc_version,
                    instance.name
                ));
            }
            if !low_fname.ends_with(".jar") {
                blocking_reasons.push(format!("File đã chọn '{}' không phải tệp mod .jar.", file.filename));
            }
        }
        ContentKind::ResourcePack => {
            if !low_fname.ends_with(".zip") {
                blocking_reasons.push(format!("File đã chọn '{}' không phải gói tài nguyên .zip.", file.filename));
            }
            if !version.game_versions.is_empty()
                && !version.game_versions.iter().any(|g| g == &instance.mc_version)
            {
                warnings.push(format!(
                    "Gói tài nguyên bản '{}' gắn tag MC [{}], khác MC {} của '{}' (vẫn cài được nhưng có thể báo gói cũ trong game).",
                    version.version_number,
                    version.game_versions.join(", "),
                    instance.mc_version,
                    instance.name
                ));
            }
        }
        ContentKind::Shader => {
            if !low_fname.ends_with(".zip") {
                blocking_reasons.push(format!("File đã chọn '{}' không phải shader pack .zip.", file.filename));
            }
            if !version.game_versions.is_empty()
                && !version.game_versions.iter().any(|g| g == &instance.mc_version)
            {
                warnings.push(format!(
                    "Shader bản '{}' gắn tag MC [{}], chưa gắn trực tiếp MC {} (vẫn chép vào shaderpacks/ được).",
                    version.version_number,
                    version.game_versions.join(", "),
                    instance.mc_version
                ));
            }
            if let Some(w) = shader_missing_engine_warning(&game_dir, instance) {
                warnings.push(w);
            }
        }
        ContentKind::Modpack => {
            if !low_fname.ends_with(".mrpack") {
                blocking_reasons.push(format!(
                    "File đã chọn '{}' không phải định dạng Modpack chuẩn .mrpack.",
                    file.filename
                ));
            }
        }
    }

    TargetInstanceCompat {
        instance_id: instance.id.clone(),
        instance_name: instance.name.clone(),
        mc_version: instance.mc_version.clone(),
        loader: instance.loader,
        compatible: blocking_reasons.is_empty(),
        blocking_reasons,
        warnings,
    }
}

fn order_catalog_versions_by_stability(versions: &[CatalogVersion]) -> Vec<&CatalogVersion> {
    let mut releases = Vec::new();
    let mut betas = Vec::new();
    let mut others = Vec::new();
    for v in versions {
        match v.channel() {
            ReleaseChannel::Release => releases.push(v),
            ReleaseChannel::Beta => betas.push(v),
            ReleaseChannel::Alpha => others.push(v),
        }
    }
    releases.extend(betas);
    releases.extend(others);
    releases
}

fn resolve_dep_version_for_target_with_base(
    client: &Client,
    api_base: &str,
    dep_project_id: &str,
    requested_version_id: Option<&str>,
    mc_version: &str,
    loader_slug: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<(Option<String>, String, CatalogVersion), String> {
    let detail_res = fetch_project_detail_with_base(client, api_base, dep_project_id, cancel);
    let (slug, title) = match detail_res {
        Ok(d) => (Some(d.slug), if d.title.is_empty() { dep_project_id.to_string() } else { d.title }),
        Err(e) => {
            if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                return Err(e);
            }
            (None, dep_project_id.to_string())
        }
    };

    if let Some(vid) = requested_version_id.map(str::trim).filter(|s| !s.is_empty()) {
        let ver = fetch_catalog_version_by_id_with_base(client, api_base, vid, cancel)?;
        if !ver.game_versions.is_empty() && !ver.game_versions.iter().any(|g| g == mc_version) {
            return Err(format!(
                "Dependency '{}' (bản ghim {}) chỉ hỗ trợ MC [{}], không khớp MC {}.",
                title,
                ver.version_number,
                ver.game_versions.join(", "),
                mc_version
            ));
        }
        if !ver.loaders.is_empty() && !ver.loaders.iter().any(|l| l.eq_ignore_ascii_case(loader_slug)) {
            return Err(format!(
                "Dependency '{}' (bản ghim {}) chỉ hỗ trợ loader [{}], không khớp {}.",
                title,
                ver.version_number,
                ver.loaders.join(", "),
                loader_slug
            ));
        }
        return Ok((slug, title, ver));
    }

    let loaders_arr = [loader_slug.to_string()];
    let mc_arr = [mc_version.to_string()];
    let versions = fetch_project_versions_detailed_with_base(
        client,
        api_base,
        dep_project_id,
        Some(&loaders_arr),
        Some(&mc_arr),
        cancel,
    )?;
    let ordered = order_catalog_versions_by_stability(&versions);
    let chosen = ordered
        .into_iter()
        .find(|v| {
            (v.game_versions.is_empty() || v.game_versions.iter().any(|g| g == mc_version))
                && (v.loaders.is_empty() || v.loaders.iter().any(|l| l.eq_ignore_ascii_case(loader_slug)))
                && v.primary_file().is_some()
        })
        .cloned()
        .ok_or_else(|| {
            format!(
                "Dependency bắt buộc '{}' ({}) không có phiên bản tương thích MC {} ({}).",
                title, dep_project_id, mc_version, loader_slug
            )
        })?;
    Ok((slug, title, chosen))
}

fn check_modpack_populated_state(game_dir: &Path) -> Option<String> {
    let mut markers = Vec::new();
    if let Some(pack_name) = crate::optimize_pack::is_modpack_instance(game_dir) {
        markers.push(format!("đã cài Modpack '{}'", pack_name));
    }
    if game_dir.join(".vn_optimize_manifest.json").is_file() {
        markers.push("đã cài Bộ tối ưu VN".to_string());
    }
    let mods_count = fs::read_dir(game_dir.join("mods"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| {
            let n = e.file_name().to_string_lossy().to_ascii_lowercase();
            n.ends_with(".jar") || n.ends_with(".jar.disabled")
        })
        .count();
    if mods_count > 0 {
        markers.push(format!("có {} mod trong mods/", mods_count));
    }
    let saves_count = fs::read_dir(game_dir.join("saves"))
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .filter(|e| e.path().is_dir())
        .count();
    if saves_count > 0 {
        markers.push(format!("có {} thế giới trong saves/", saves_count));
    }
    if markers.is_empty() {
        None
    } else {
        Some(format!(
            "Không khuyến khích trộn Modpack vào instance đã có dữ liệu ({}). Hãy tạo instance mới chuyên biệt cho Modpack này, hoặc xác nhận rõ nếu bạn chắc chắn muốn cài đè/trộn vào instance đang chọn.",
            markers.join(", ")
        ))
    }
}

fn build_optimize_divergence_notice(
    kind: ContentKind,
    config: &crate::config::LauncherConfig,
    instance: &crate::config::InstanceConfig,
    game_dir: &Path,
) -> Option<String> {
    if kind != ContentKind::Mod {
        return None;
    }
    let integrity = crate::optimize_pack::check_manifest_integrity(game_dir);
    let elig = crate::optimize_pack::evaluate_optimize_eligibility(config, None, instance);
    let verified_combo = matches!(elig, crate::optimize_pack::OptimizeEligibility::Eligible(ref c) if c.verified);
    match integrity {
        crate::optimize_pack::ManifestIntegrityStatus::NoManifest => None,
        crate::optimize_pack::ManifestIntegrityStatus::Intact { mod_count } => Some(format!(
            "Cảnh báo bộ tối ưu đã kiểm chứng: Instance '{}' đang nguyên bản Bộ tối ưu VN ({} mod theo .vn_optimize_manifest.json{}). Cài thêm hoặc thay mod từ Kho Modrinth sẽ làm cấu hình khác với bộ đã kiểm chứng (bạn vẫn có thể cài nếu muốn).",
            instance.name,
            mod_count,
            if verified_combo { " · đã kiểm chứng" } else { "" }
        )),
        crate::optimize_pack::ManifestIntegrityStatus::Modified { summary } => Some(format!(
            "Lưu ý bộ tối ưu: Instance '{}' đang có manifest Bộ tối ưu VN ({}) — thao tác cài này sẽ tiếp tục làm thay đổi danh sách mod so với bộ ghim chuẩn.",
            instance.name, summary
        )),
    }
}

pub(super) fn build_install_plan_for_version_with_base(
    client: &Client,
    api_base: &str,
    kind: ContentKind,
    project_slug: &str,
    project_title: &str,
    version: &CatalogVersion,
    file: &CatalogVersionFile,
    config: &crate::config::LauncherConfig,
    instance: &crate::config::InstanceConfig,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<InstallPlan, String> {
    check_cancel(cancel)?;
    if !is_safe_flat_filename(&file.filename) {
        return Err(format!("Tên file tải về không hợp lệ hoặc không an toàn: '{}'", file.filename));
    }
    let game_dir = config.instance_game_dir(&instance.id);
    let shared_dir = config.shared_dir();
    let compat = evaluate_version_compat_for_instance(kind, version, file, config, instance);
    let instance_java_major = crate::java::recommended_java_major(&instance.mc_version, None);

    let mut required_to_install: Vec<PlannedDependencyItem> = Vec::new();
    let mut already_satisfied: Vec<PlannedDependencyItem> = Vec::new();
    let mut optional_deps: Vec<PlannedDependencyItem> = Vec::new();
    let mut embedded_deps: Vec<PlannedDependencyItem> = Vec::new();
    let mut incompatible_conflicts: Vec<PlannedConflictItem> = Vec::new();
    let mut existing_same_filename: Vec<String> = Vec::new();
    let mut existing_same_mod_id_files: Vec<(String, String)> = Vec::new();
    let mut warnings = compat.warnings.clone();
    let mut blocking_errors = compat.blocking_reasons.clone();

    let target_dir = game_dir.join(kind.folder());
    if kind != ContentKind::Modpack {
        if let Some(ex) = check_filename_collision_in_dir(&target_dir, &file.filename) {
            existing_same_filename.push(ex.clone());
            warnings.push(format!(
                "Đã tồn tại tệp trùng tên '{}' trong {}/ — sẽ KHÔNG tự ghi đè trừ khi bạn xác nhận thay thế.",
                ex,
                kind.folder()
            ));
        }
    }

    let local_mods = if kind == ContentKind::Mod {
        build_local_mod_index(&game_dir, instance.loader)
    } else {
        LocalModIndex { entries: Vec::new() }
    };

    if kind == ContentKind::Mod {
        for pair in local_mods.find_same_mod_id_files(project_slug) {
            if !existing_same_mod_id_files.iter().any(|x| x == &pair) {
                existing_same_mod_id_files.push(pair);
            }
        }
        // Pre-check existing local JAR `breaks`/`conflicts` against this project's slug + version_number
        let norm_incoming_ver = normalize_modrinth_sodium_ver(&version.version_number);
        let slug_aliases = known_modrinth_project_aliases(&version.project_id, Some(project_slug));
        for entry in local_mods.entries.iter().filter(|e| e.enabled) {
            for (target_id, constraints) in entry.meta.breaks.iter().chain(entry.meta.conflicts.iter()) {
                let tid_low = target_id.to_ascii_lowercase();
                if slug_aliases.iter().any(|a| a == &tid_low || normalize_mod_key(a) == normalize_mod_key(&tid_low)) {
                    let hits_break = !satisfies_all_constraints(&norm_incoming_ver, &[], constraints)
                        || !satisfies_all_constraints(&version.version_number, &[], constraints);
                    if hits_break {
                        let reason = format!(
                            "Mod đang cài '{}' ({} {}) khai báo breaks/conflicts với '{}' {:?}",
                            entry.filename, entry.meta.mod_id, entry.meta.version, project_slug, constraints
                        );
                        incompatible_conflicts.push(PlannedConflictItem {
                            source_name: entry.filename.clone(),
                            target_name: format!("{} {}", project_title, version.version_number),
                            target_mod_id: Some(project_slug.to_string()),
                            existing_filename: Some(entry.filename.clone()),
                            reason: reason.clone(),
                            is_modrinth_declared: false,
                        });
                        blocking_errors.push(reason);
                    }
                }
            }
        }
    }

    let loader_slug = instance.loader.modrinth_slug();
    let mut visited_required: HashSet<String> = HashSet::new();
    visited_required.insert(version.project_id.clone());

    if kind == ContentKind::Mod && compat.compatible {
        // BFS queue for transitive `Required` dependencies: (dep, depth)
        let mut queue: VecDeque<(CatalogDependency, usize)> = VecDeque::new();
        for dep in &version.dependencies {
            match dep.kind {
                DependencyKind::Required => queue.push_back((dep.clone(), 1)),
                DependencyKind::Optional => {
                    if let Some(ref pid) = dep.project_id {
                        let existing = local_mods.find_enabled_match(pid, None);
                        let (opt_slug, opt_title, opt_ver, opt_file) = match resolve_dep_version_for_target_with_base(
                            client,
                            api_base,
                            pid,
                            dep.version_id.as_deref(),
                            &instance.mc_version,
                            loader_slug,
                            cancel,
                        ) {
                            Ok((s, t, v)) => {
                                let f = v.primary_file().cloned();
                                (s, t, Some(v), f)
                            }
                            Err(e) => {
                                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                                    return Err(e);
                                }
                                (None, pid.clone(), None, None)
                            }
                        };
                        let matched = existing.or_else(|| local_mods.find_enabled_match(pid, opt_slug.as_deref()));
                        optional_deps.push(PlannedDependencyItem {
                            project_id: pid.clone(),
                            slug: opt_slug,
                            title: opt_title,
                            kind: DependencyKind::Optional,
                            requested_version_id: dep.version_id.clone(),
                            resolved_version_id: opt_ver.as_ref().map(|v| v.id.clone()),
                            resolved_version_number: opt_ver.as_ref().map(|v| v.version_number.clone()),
                            resolved_file: opt_file,
                            already_installed_filename: matched.map(|m| m.filename.clone()),
                            satisfied: matched.is_some(),
                            note: "Tuỳ chọn — KHÔNG tự cài nếu bạn không chọn.".to_string(),
                        });
                    }
                }
                DependencyKind::Embedded => {
                    if let Some(ref pid) = dep.project_id {
                        let (emb_slug, emb_title) = match fetch_project_detail_with_base(client, api_base, pid, cancel) {
                            Ok(d) => (Some(d.slug), if d.title.is_empty() { pid.clone() } else { d.title }),
                            Err(e) => {
                                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                                    return Err(e);
                                }
                                (None, pid.clone())
                            }
                        };
                        embedded_deps.push(PlannedDependencyItem {
                            project_id: pid.clone(),
                            slug: emb_slug,
                            title: emb_title,
                            kind: DependencyKind::Embedded,
                            requested_version_id: dep.version_id.clone(),
                            resolved_version_id: dep.version_id.clone(),
                            resolved_version_number: None,
                            resolved_file: None,
                            already_installed_filename: None,
                            satisfied: true,
                            note: "Đã tích hợp sẵn bên trong gói mod.".to_string(),
                        });
                    }
                }
                DependencyKind::Incompatible => {
                    if let Some(ref pid) = dep.project_id {
                        let (inc_slug, inc_title) = match fetch_project_detail_with_base(client, api_base, pid, cancel) {
                            Ok(d) => (Some(d.slug), if d.title.is_empty() { pid.clone() } else { d.title }),
                            Err(e) => {
                                if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                                    return Err(e);
                                }
                                (None, pid.clone())
                            }
                        };
                        if let Some(installed_match) = local_mods.find_enabled_match(pid, inc_slug.as_deref()) {
                            let reason = format!(
                                "Modrinth khai báo '{}' không tương thích với '{}' ({}) đang bật trong mods/.",
                                project_title, inc_title, installed_match.filename
                            );
                            incompatible_conflicts.push(PlannedConflictItem {
                                source_name: project_title.to_string(),
                                target_name: inc_title,
                                target_mod_id: Some(installed_match.meta.mod_id.clone()),
                                existing_filename: Some(installed_match.filename.clone()),
                                reason: reason.clone(),
                                is_modrinth_declared: true,
                            });
                            blocking_errors.push(reason);
                        }
                    }
                }
            }
        }

        const MAX_DEP_DEPTH: usize = 12;
        const MAX_TOTAL_DEPS: usize = 64;
        while let Some((dep, depth)) = queue.pop_front() {
            check_cancel(cancel)?;
            if depth > MAX_DEP_DEPTH || required_to_install.len() + already_satisfied.len() >= MAX_TOTAL_DEPS {
                warnings.push("Đồ thị phụ thuộc vượt quá giới hạn độ sâu an toàn — đã dừng mở rộng thêm.".to_string());
                break;
            }
            let Some(ref pid) = dep.project_id else {
                continue;
            };
            if !visited_required.insert(pid.clone()) {
                continue;
            }
            let resolved = resolve_dep_version_for_target_with_base(
                client,
                api_base,
                pid,
                dep.version_id.as_deref(),
                &instance.mc_version,
                loader_slug,
                cancel,
            );
            let (dep_slug, dep_title, dep_ver) = match resolved {
                Ok(v) => v,
                Err(e) => {
                    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
                        return Err(e);
                    }
                    // If already installed locally by project_id even when offline/unmatched, still check local
                    if let Some(installed) = local_mods.find_enabled_match(pid, None) {
                        already_satisfied.push(PlannedDependencyItem {
                            project_id: pid.clone(),
                            slug: None,
                            title: installed.meta.mod_id.clone(),
                            kind: DependencyKind::Required,
                            requested_version_id: dep.version_id.clone(),
                            resolved_version_id: None,
                            resolved_version_number: Some(installed.meta.version.clone()),
                            resolved_file: None,
                            already_installed_filename: Some(installed.filename.clone()),
                            satisfied: true,
                            note: format!("Đã có sẵn trong mods/: {}", installed.filename),
                        });
                        continue;
                    }
                    blocking_errors.push(e);
                    continue;
                }
            };

            if let Some(installed) = local_mods.find_enabled_match(pid, dep_slug.as_deref()) {
                already_satisfied.push(PlannedDependencyItem {
                    project_id: pid.clone(),
                    slug: dep_slug,
                    title: dep_title,
                    kind: DependencyKind::Required,
                    requested_version_id: dep.version_id.clone(),
                    resolved_version_id: Some(dep_ver.id.clone()),
                    resolved_version_number: Some(installed.meta.version.clone()),
                    resolved_file: dep_ver.primary_file().cloned(),
                    already_installed_filename: Some(installed.filename.clone()),
                    satisfied: true,
                    note: format!("Đã có sẵn trong mods/: {}", installed.filename),
                });
                continue;
            }

            if let Some(disabled) = local_mods.find_disabled_match(pid, dep_slug.as_deref()) {
                warnings.push(format!(
                    "Mod phụ thuộc '{}' đang nằm trong mods/ ở trạng thái ĐÃ TẮT ({}). Cần bật lại hoặc xác nhận trước khi ghi file mới.",
                    dep_title, disabled.filename
                ));
            }

            let dep_file = dep_ver.primary_file().cloned();
            if let Some(ref df) = dep_file {
                if let Some(ex) = check_filename_collision_in_dir(&target_dir, &df.filename) {
                    if !existing_same_filename.iter().any(|x| x == &ex) {
                        existing_same_filename.push(ex);
                    }
                }
            }
            if let Some(ref ds) = dep_slug {
                for pair in local_mods.find_same_mod_id_files(ds) {
                    if !existing_same_mod_id_files.iter().any(|x| x == &pair) {
                        existing_same_mod_id_files.push(pair);
                    }
                }
            }

            for sub_dep in &dep_ver.dependencies {
                match sub_dep.kind {
                    DependencyKind::Required => queue.push_back((sub_dep.clone(), depth + 1)),
                    DependencyKind::Incompatible => {
                        if let Some(ref inc_pid) = sub_dep.project_id {
                            if let Some(installed_match) = local_mods.find_enabled_match(inc_pid, None) {
                                let reason = format!(
                                    "Dependency '{}' không tương thích với mod '{}' đang cài.",
                                    dep_title, installed_match.filename
                                );
                                incompatible_conflicts.push(PlannedConflictItem {
                                    source_name: dep_title.clone(),
                                    target_name: installed_match.filename.clone(),
                                    target_mod_id: Some(installed_match.meta.mod_id.clone()),
                                    existing_filename: Some(installed_match.filename.clone()),
                                    reason: reason.clone(),
                                    is_modrinth_declared: true,
                                });
                                blocking_errors.push(reason);
                            }
                        }
                    }
                    _ => {}
                }
            }

            required_to_install.push(PlannedDependencyItem {
                project_id: pid.clone(),
                slug: dep_slug,
                title: dep_title,
                kind: DependencyKind::Required,
                requested_version_id: dep.version_id.clone(),
                resolved_version_id: Some(dep_ver.id.clone()),
                resolved_version_number: Some(dep_ver.version_number.clone()),
                resolved_file: dep_file,
                already_installed_filename: None,
                satisfied: false,
                note: "Cần tải & cài kèm (dependency bắt buộc).".to_string(),
            });
        }

        // Also check incompatible deps against staged `required_to_install` list
        let req_ids: HashSet<String> = required_to_install.iter().map(|r| r.project_id.clone()).collect();
        for dep in &version.dependencies {
            if dep.kind == DependencyKind::Incompatible {
                if let Some(ref pid) = dep.project_id {
                    if req_ids.contains(pid) {
                        let reason = format!(
                            "Xung đột nội bộ: '{}' vừa yêu cầu vừa không tương thích với '{}'.",
                            project_title, pid
                        );
                        incompatible_conflicts.push(PlannedConflictItem {
                            source_name: project_title.to_string(),
                            target_name: pid.clone(),
                            target_mod_id: None,
                            existing_filename: None,
                            reason: reason.clone(),
                            is_modrinth_declared: true,
                        });
                        blocking_errors.push(reason);
                    }
                }
            }
        }
    }

    let (modpack_populated_warning, requires_new_instance_or_confirm) = if kind == ContentKind::Modpack {
        match check_modpack_populated_state(&game_dir) {
            Some(msg) => {
                warnings.push(msg.clone());
                (Some(msg), true)
            }
            None => (None, false),
        }
    } else {
        (None, false)
    };

    let optimize_divergence_warning = build_optimize_divergence_notice(kind, config, instance, &game_dir);

    Ok(InstallPlan {
        project_id: version.project_id.clone(),
        project_slug: project_slug.to_string(),
        project_title: project_title.to_string(),
        kind,
        selected_version: version.clone(),
        selected_file: file.clone(),
        target_instance_id: instance.id.clone(),
        target_instance_name: instance.name.clone(),
        target_mc_version: instance.mc_version.clone(),
        target_loader: instance.loader,
        target_game_dir: game_dir,
        target_shared_dir: shared_dir,
        compat,
        required_to_install,
        already_satisfied,
        optional_deps,
        embedded_deps,
        incompatible_conflicts,
        existing_same_filename,
        existing_same_mod_id_files,
        required_java_major: None,
        instance_java_major,
        java_compatible: true,
        optimize_divergence_warning,
        modpack_populated_warning,
        requires_new_instance_or_confirm,
        warnings,
        blocking_errors,
    })
}

pub fn build_install_plan_for_version(
    client: &Client,
    kind: ContentKind,
    project_slug: &str,
    project_title: &str,
    version: &CatalogVersion,
    file: &CatalogVersionFile,
    config: &crate::config::LauncherConfig,
    instance: &crate::config::InstanceConfig,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<InstallPlan, String> {
    build_install_plan_for_version_with_base(
        client,
        API,
        kind,
        project_slug,
        project_title,
        version,
        file,
        config,
        instance,
        cancel,
    )
}

fn validate_staged_zip_content(kind: ContentKind, staged_path: &Path, filename: &str) -> Result<(), String> {
    let f = fs::File::open(staged_path)
        .map_err(|e| format!("Không mở được file đã tải '{}': {}", filename, describe_io_error(&e)))?;
    let mut archive = zip::ZipArchive::new(f)
        .map_err(|e| format!("File '{}' không phải kho nén ZIP/JAR hợp lệ: {}", filename, e))?;
    match kind {
        ContentKind::ResourcePack => {
            let mut has_root_mcmeta = false;
            for i in 0..archive.len() {
                if let Ok(entry) = archive.by_index(i) {
                    let norm = entry.name().replace('\\', "/");
                    if norm.trim_start_matches("./") == "pack.mcmeta" {
                        has_root_mcmeta = true;
                        break;
                    }
                }
            }
            if !has_root_mcmeta {
                return Err(format!(
                    "File '{}' không phải Gói tài nguyên hợp lệ (thiếu pack.mcmeta ở gốc file .zip).",
                    filename
                ));
            }
        }
        ContentKind::Shader => {
            let mut has_shader = false;
            for i in 0..archive.len() {
                if let Ok(entry) = archive.by_index(i) {
                    let norm = entry.name().replace('\\', "/").to_ascii_lowercase();
                    let trimmed = norm.trim_start_matches("./");
                    if trimmed.starts_with("shaders/")
                        || trimmed.contains("/shaders/")
                        || trimmed.ends_with(".fsh")
                        || trimmed.ends_with(".vsh")
                        || trimmed.ends_with(".glsl")
                        || trimmed.ends_with("shaders.properties")
                    {
                        has_shader = true;
                        break;
                    }
                }
            }
            if !has_shader {
                return Err(format!(
                    "File '{}' không có thư mục shaders/ hoặc tệp shader hợp lệ.",
                    filename
                ));
            }
        }
        _ => {}
    }
    Ok(())
}

fn verify_staged_catalog_mods_strict(
    staged_jars: &[PathBuf],
    mods_dir: &Path,
    plan: &InstallPlan,
    options: &InstallExecutionOptions,
) -> Result<(Vec<PathBuf>, Vec<(String, PathBuf)>), String> {
    let loader_slug = plan.target_loader.modrinth_slug();
    let rec_java = plan.instance_java_major;

    let mut staged_metas: Vec<(String, PathBuf, crate::optimize_pack::JarMetadata)> = Vec::new();
    for jar_path in staged_jars {
        let fname = jar_path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default()
            .to_string();

        let supported_loaders = detect_jar_supported_loaders(jar_path);
        if !supported_loaders.is_empty() && !supported_loaders.iter().any(|l| l.eq_ignore_ascii_case(loader_slug)) {
            return Err(format!(
                "Tệp '{}' chỉ hỗ trợ loader [{}], không tương thích instance {}.",
                fname,
                supported_loaders.join("/"),
                plan.target_loader.label()
            ));
        }

        let meta = crate::optimize_pack::parse_jar_metadata_for_loader(jar_path, Some(loader_slug))
            .ok_or_else(|| format!("Tệp '{}' không đọc được metadata mod hợp lệ (fabric.mod.json / mods.toml).", fname))?;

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
                    fname,
                    meta.mod_id,
                    lk,
                    plan.target_loader.label()
                ));
            }
        }
        if let Some(mc_req) = meta.depends.get("minecraft") {
            if !satisfies_all_constraints(&plan.target_mc_version, mc_req, &[]) {
                return Err(format!(
                    "Mod '{}' ({}) yêu cầu Minecraft {:?}, không khớp {}.",
                    fname, meta.mod_id, mc_req, plan.target_mc_version
                ));
            }
        }

        let bc_rep = crate::diagnostics::inspect_jar_bytecode_for_context(
            jar_path,
            Some(rec_java),
            Some(plan.target_loader),
            Some(&plan.target_mc_version),
        );
        if bc_rep.corrupted {
            return Err(format!(
                "Tệp '{}' bị hỏng cấu trúc JAR/bytecode ({}).",
                fname,
                bc_rep.limit_note.as_deref().unwrap_or("JAR hỏng")
            ));
        }
        let eff_java = match (meta.req_java, bc_rep.required_java) {
            (Some(a), Some(b)) => Some(a.max(b)),
            (a, b) => a.or(b),
        };
        if let Some(rj) = eff_java {
            if rj > rec_java
                && !(matches!(plan.target_loader, crate::config::ModLoader::Forge | crate::config::ModLoader::NeoForge)
                    && crate::diagnostics::is_codeless_lowcode_mod(jar_path))
            {
                return Err(format!(
                    "Mod '{}' yêu cầu Java {}+, vượt quá Java {} của Minecraft {}.",
                    fname, rj, rec_java, plan.target_mc_version
                ));
            }
        }
        staged_metas.push((fname, jar_path.clone(), meta));
    }

    // Read ALL existing mods (.jar AND .jar.disabled) for non-destructive overwrite/duplicate guard
    let mut existing_all: Vec<(String, PathBuf, bool, crate::optimize_pack::JarMetadata)> = Vec::new();
    if let Ok(rd) = fs::read_dir(mods_dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                continue;
            }
            let fname = p.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
            let low = fname.to_ascii_lowercase();
            let enabled = if low.ends_with(".jar") {
                true
            } else if low.ends_with(".jar.disabled") {
                false
            } else {
                continue;
            };
            if let Some(meta) = crate::optimize_pack::parse_jar_metadata_for_loader(&p, Some(loader_slug)) {
                existing_all.push((fname, p, enabled, meta));
            }
        }
    }

    // Check filename & mod_id collisions before touching `mods/`
    let mut to_replace_existing: Vec<(String, PathBuf)> = Vec::new();
    for (fname, _path, meta) in &staged_metas {
        if let Some(ex_fname) = check_filename_collision_in_dir(mods_dir, fname) {
            let ex_low = ex_fname.to_ascii_lowercase();
            if ex_low.ends_with(".disabled") && !options.replace_existing_filename {
                return Err(format!(
                    "Đã có file tắt '{}' trùng tên trong mods/ — không tự ghi đè trừ khi bạn xác nhận thay thế.",
                    ex_fname
                ));
            }
            if !options.replace_existing_filename && !options.replace_existing_same_mod_id {
                return Err(format!(
                    "Đã tồn tại tệp '{}' trong mods/ — không tự ghi đè file của bạn khi chưa xác nhận.",
                    ex_fname
                ));
            }
            let ex_path = mods_dir.join(&ex_fname);
            if !to_replace_existing.iter().any(|(_, p)| p == &ex_path) {
                to_replace_existing.push((ex_fname, ex_path));
            }
        }

        for (ex_fname, ex_path, ex_enabled, ex_meta) in &existing_all {
            if ex_meta.mod_id.eq_ignore_ascii_case(&meta.mod_id) {
                let ex_base = ex_fname.to_ascii_lowercase();
                let ex_base_no_dis = ex_base.strip_suffix(".disabled").unwrap_or(&ex_base);
                let same_base_filename = ex_base_no_dis == fname.to_ascii_lowercase();

                if !ex_enabled {
                    let confirmed = if same_base_filename {
                        options.replace_existing_filename
                    } else {
                        options.replace_existing_same_mod_id || options.replace_existing_filename
                    };
                    if !confirmed {
                        return Err(format!(
                            "Mod '{}' (ID '{}') đang có bản tắt '{}' trong mods/ — launcher không tự xoá file đã tắt của bạn trừ khi xác nhận thay thế.",
                            fname, meta.mod_id, ex_fname
                        ));
                    }
                } else if !options.replace_existing_same_mod_id {
                    return Err(format!(
                        "Đã có mod cùng ID '{}' trong mods/ ('{}') — không tự xoá/ghi đè mod hiện có của bạn khi chưa xác nhận.",
                        meta.mod_id, ex_fname
                    ));
                }
                if !to_replace_existing.iter().any(|(_, p)| p == ex_path) {
                    to_replace_existing.push((ex_fname.clone(), ex_path.clone()));
                }
            }
        }
    }

    // Build combined enabled mod map (excluding any replaced files, adding staged files)
    let replaced_names: HashSet<String> = to_replace_existing.iter().map(|(n, _)| n.clone()).collect();
    let mut by_id: HashMap<String, (String, crate::optimize_pack::JarMetadata)> = HashMap::new();
    for (fname, _path, enabled, m) in existing_all {
        if enabled && !replaced_names.contains(&fname) {
            by_id.insert(m.mod_id.to_lowercase(), (fname, m));
        }
    }
    for (fname, _, m) in &staged_metas {
        by_id.insert(m.mod_id.to_lowercase(), (fname.clone(), m.clone()));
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

    for (fname, _, m) in &staged_metas {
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
        for (other_fname, other) in by_id.values() {
            if other.mod_id.eq_ignore_ascii_case(&m.mod_id) {
                continue;
            }
            let check_pair = |a: &crate::optimize_pack::JarMetadata, b: &crate::optimize_pack::JarMetadata| -> bool {
                let mut ids = vec![b.mod_id.to_lowercase()];
                ids.extend(b.provides.iter().cloned());
                for (nid, _) in &b.nested_jars {
                    ids.push(nid.clone());
                }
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
                    "Xung đột mod: '{}' ({}) không tương thích với '{}' ({}) trong mods/.",
                    fname, m.mod_id, other_fname, other.mod_id
                ));
            }
        }
    }

    Ok((staged_jars.to_vec(), to_replace_existing))
}

fn fetch_or_stage_catalog_file(
    client: &Client,
    file: &CatalogVersionFile,
    stage_dir: &Path,
    cache_dir: Option<&Path>,
    cancel: Option<&Arc<AtomicBool>>,
    status: &Arc<Mutex<String>>,
) -> Result<PathBuf, String> {
    check_cancel(cancel)?;
    if !is_safe_flat_filename(&file.filename) {
        return Err(format!("Tên file tải về không hợp lệ hoặc không an toàn: '{}'", file.filename));
    }
    let staged_dest = stage_dir.join(&file.filename);
    let has_hash = file.sha512.is_some() || file.sha1.is_some();
    if has_hash {
        if let Some(cd) = cache_dir {
            let cf = cd.join(&file.filename);
            if cf.is_file()
                && (file.size == 0 || fs::metadata(&cf).map(|m| m.len() == file.size).unwrap_or(false))
                && verify_file_sha512_and_sha1(&cf, file.sha512.as_deref(), file.sha1.as_deref()).is_ok()
            {
                if fs::copy(&cf, &staged_dest).is_ok() {
                    return Ok(staged_dest);
                }
            }
        }
    }
    download_exact_file_to_path(client, file, &staged_dest, cancel, status)?;
    if has_hash {
        if let Some(cd) = cache_dir {
            if fs::create_dir_all(cd).is_ok() {
                let cf = cd.join(&file.filename);
                let _ = fs::copy(&staged_dest, &cf);
            }
        }
    }
    Ok(staged_dest)
}

pub fn execute_staged_install_plan(
    client: &Client,
    plan: &InstallPlan,
    options: &InstallExecutionOptions,
    cancel: Option<&Arc<AtomicBool>>,
    status: &Arc<Mutex<String>>,
) -> Result<InstallOutcome, String> {
    check_cancel(cancel)?;
    if !plan.compat.compatible {
        return Err(plan
            .compat
            .blocking_reasons
            .first()
            .cloned()
            .unwrap_or_else(|| "Phiên bản đã chọn không tương thích với instance đích.".to_string()));
    }
    if !plan.blocking_errors.is_empty() {
        return Err(plan.blocking_errors.join(" | "));
    }
    if plan.kind == ContentKind::Modpack
        && plan.requires_new_instance_or_confirm
        && !options.confirm_populated_modpack
    {
        return Err(plan
            .modpack_populated_warning
            .clone()
            .unwrap_or_else(|| "Instance đã có dữ liệu — cần tạo instance mới hoặc xác nhận rõ trước khi cài Modpack.".to_string()));
    }

    let epoch_ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let stage_root = plan.target_game_dir.join(format!(
        ".vn_store_stage_{}_{}",
        std::process::id(),
        epoch_ms
    ));
    let stage_files_dir = stage_root.join("files");
    let backup_dir = stage_root.join("backup");
    fs::create_dir_all(&stage_files_dir)
        .map_err(|e| format!("Không tạo được thư mục staging: {}", describe_io_error(&e)))?;

    let skipped_already_installed: Vec<String> = plan
        .already_satisfied
        .iter()
        .filter_map(|d| d.already_installed_filename.clone())
        .collect();

    let res = (|| -> Result<InstallOutcome, String> {
        if plan.kind == ContentKind::Modpack {
            let staged_mrpack = fetch_or_stage_catalog_file(
                client,
                &plan.selected_file,
                &stage_files_dir,
                None,
                cancel,
                status,
            )?;
            check_cancel(cancel)?;
            let mrpack_res = install_mrpack_file_v2(client, &staged_mrpack, &plan.target_game_dir, status)?;
            return Ok(InstallOutcome {
                installed_files: vec![plan.target_game_dir.join(".vn_modpack_lock.json")],
                replaced_files: Vec::new(),
                skipped_already_installed: Vec::new(),
                warnings: plan.warnings.clone(),
                optimize_divergence_warning: None,
                summary_message: format!(
                    "✓ Đã cài Modpack {} ({} · MC {} · {} · {} file).",
                    mrpack_res.pack_name,
                    mrpack_res.version_id,
                    mrpack_res.mc_version,
                    mrpack_res.loader.label(),
                    mrpack_res.file_count
                ),
                mrpack_result: Some(mrpack_res),
            });
        }

        let target_dir = plan.target_game_dir.join(plan.kind.folder());
        fs::create_dir_all(&target_dir)
            .map_err(|e| format!("Không tạo được thư mục đích: {}", describe_io_error(&e)))?;

        let cache_dir = if plan.kind == ContentKind::Mod {
            Some(
                plan.target_shared_dir
                    .join("mod_cache")
                    .join(plan.target_loader.modrinth_slug())
                    .join(&plan.target_mc_version),
            )
        } else {
            None
        };

        let mut files_to_stage: Vec<CatalogVersionFile> = vec![plan.selected_file.clone()];
        for dep in &plan.required_to_install {
            if let Some(ref df) = dep.resolved_file {
                if !files_to_stage.iter().any(|f| f.filename == df.filename) {
                    files_to_stage.push(df.clone());
                }
            }
        }
        // Only include optional dependencies explicitly selected by the user
        let selected_opts: HashSet<&str> = options
            .selected_optional_project_ids
            .iter()
            .map(|s| s.trim())
            .collect();
        for opt in &plan.optional_deps {
            if !opt.satisfied && selected_opts.contains(opt.project_id.as_str()) {
                if let Some(ref ofile) = opt.resolved_file {
                    if !files_to_stage.iter().any(|f| f.filename == ofile.filename) {
                        files_to_stage.push(ofile.clone());
                    }
                }
            }
        }

        let mut staged_paths = Vec::with_capacity(files_to_stage.len());
        for f in &files_to_stage {
            let p = fetch_or_stage_catalog_file(
                client,
                f,
                &stage_files_dir,
                cache_dir.as_deref(),
                cancel,
                status,
            )?;
            staged_paths.push(p);
        }
        check_cancel(cancel)?;

        let mut to_replace: Vec<(String, PathBuf)> = Vec::new();
        if plan.kind == ContentKind::Mod {
            let (_verified, rep) = verify_staged_catalog_mods_strict(&staged_paths, &target_dir, plan, options)?;
            to_replace = rep;
        } else {
            for sp in &staged_paths {
                let fname = sp.file_name().and_then(|n| n.to_str()).unwrap_or_default().to_string();
                validate_staged_zip_content(plan.kind, sp, &fname)?;
                if let Some(ex_name) = check_filename_collision_in_dir(&target_dir, &fname) {
                    if !options.replace_existing_filename {
                        return Err(format!(
                            "Đã tồn tại tệp '{}' trong {}/ — không tự ghi đè file của bạn khi chưa xác nhận.",
                            ex_name,
                            plan.kind.folder()
                        ));
                    }
                    let ex_path = target_dir.join(&ex_name);
                    if !to_replace.iter().any(|(_, p)| p == &ex_path) {
                        to_replace.push((ex_name, ex_path));
                    }
                }
            }
        }

        check_cancel(cancel)?;
        // Atomic commit with backup + rollback on any failure
        fs::create_dir_all(&backup_dir).map_err(|e| e.to_string())?;
        let mut backed_up: Vec<(PathBuf, PathBuf)> = Vec::new();
        let mut committed_new: Vec<PathBuf> = Vec::new();

        let commit_res = (|| -> Result<Vec<PathBuf>, String> {
            for (ex_name, ex_path) in &to_replace {
                let bpath = backup_dir.join(ex_name);
                fs::copy(ex_path, &bpath).map_err(|e| {
                    format!("Không sao lưu được '{}' trước khi thay thế: {}", ex_name, describe_io_error(&e))
                })?;
                backed_up.push((ex_path.clone(), bpath));
                fs::remove_file(ex_path).map_err(|e| {
                    format!("Không gỡ được '{}' cũ để thay thế: {}", ex_name, describe_io_error(&e))
                })?;
            }
            for sp in &staged_paths {
                let fname = sp.file_name().ok_or_else(|| "Tên file staging không hợp lệ".to_string())?;
                let dest = target_dir.join(fname);
                copy_file_no_overwrite(sp, &dest)?;
                committed_new.push(dest);
            }
            Ok(committed_new.clone())
        })();

        let installed_files = match commit_res {
            Ok(files) => files,
            Err(commit_err) => {
                for new_p in &committed_new {
                    let _ = fs::remove_file(new_p);
                }
                for (orig_p, bkp_p) in &backed_up {
                    let _ = fs::copy(bkp_p, orig_p);
                }
                return Err(format!("Cài đặt thất bại (đã hoàn tác nguyên trạng): {}", commit_err));
            }
        };

        let replaced_files: Vec<String> = to_replace.into_iter().map(|(n, _)| n).collect();
        let summary_message = format!(
            "✓ Đã cài {} ({}) vào {} ({} file mới{}).",
            plan.project_title,
            plan.selected_version.version_number,
            plan.target_instance_name,
            installed_files.len(),
            if replaced_files.is_empty() {
                String::new()
            } else {
                format!(", thay thế {} file cũ", replaced_files.len())
            }
        );
        set_status(status, &summary_message);

        Ok(InstallOutcome {
            installed_files,
            replaced_files,
            skipped_already_installed,
            warnings: plan.warnings.clone(),
            optimize_divergence_warning: plan.optimize_divergence_warning.clone(),
            mrpack_result: None,
            summary_message,
        })
    })();

    let _ = fs::remove_dir_all(&stage_root);
    res
}

} // mod catalog_store

pub use catalog_store::*;

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[test]
    fn test_fps_pack_excludes_heavy_stutter_mods() {
        let slugs: Vec<&str> = FPS_PACK.iter().map(|(s, _)| *s).collect();
        assert_eq!(slugs.len(), 18);
        assert!(!slugs.contains(&"c2me-fabric"));
        assert!(!slugs.contains(&"exordium"));
        assert!(!slugs.contains(&"threadtweak"));
        assert!(!slugs.contains(&"inventoryhud"), "CurseForge-only InventoryHUD must be excluded");
        assert!(!slugs.contains(&"simple-voice-chat"), "Simple Voice Chat must not be pre-installed");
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
    fn test_preferred_latest_mc_version_ignores_jokes_and_prefers_stable_releases() {
        // Real Modrinth Fabric Language Kotlin bug: "3D-Shareware-v1.34" at the end!
        let flk = vec![
            "1.14".to_string(),
            "1.20.1".to_string(),
            "1.21.4".to_string(),
            "1.21.11".to_string(),
            "26.1".to_string(),
            "26.1.2".to_string(),
            "26.2".to_string(),
            "26.3-rc-3".to_string(),
            "26.3".to_string(),
            "3D-Shareware-v1.34".to_string(),
        ];
        assert_eq!(preferred_latest_mc_version(&flk), Some("26.3"));

        // Stable 1.x[.y] or 26.2 must win over snapshots/RCs like 26.3-rc-3 when 26.3 stable isn't in list
        assert_eq!(
            preferred_latest_mc_version(&["1.21.11", "26.2", "26.3-rc-3", "26w10a", "3D-Shareware-v1.34"]),
            Some("26.2")
        );
        assert_eq!(
            preferred_latest_mc_version(&["1.21.4", "1.21.11", "1.21.2", "26.3-rc-3", "25w14craftmine"]),
            Some("1.21.11")
        );

        // Reject all April Fools / joke / experimental versions
        for joke in [
            "3D-Shareware-v1.34",
            "20w14infinite",
            "20w14∞",
            "22w13oneblockatatime",
            "23w13a_or_b",
            "24w14potato",
            "25w14craftmine",
            "15w14a",
            "1.RV-Pre1",
            "2.0",
            "2.0-purple",
            "1.14.3 - Combat Test",
        ] {
            assert_eq!(
                preferred_latest_mc_version(&[joke]),
                None,
                "Joke/April Fools tag '{}' must be ignored",
                joke
            );
            assert_eq!(
                preferred_latest_mc_version(&["1.20.1", joke]),
                Some("1.20.1"),
                "Joke tag '{}' must never override stable 1.20.1",
                joke
            );
        }

        // Snapshot-only projects fall back cleanly to newest non-joke RC/pre/snapshot
        assert_eq!(
            preferred_latest_mc_version(&["26w10a", "26.3-snapshot-1", "26.3-rc-1", "26.3-rc-3", "3D-Shareware-v1.34"]),
            Some("26.3-rc-3")
        );
        assert_eq!(
            preferred_latest_mc_version(&["25w02a", "25w10a", "24w14potato"]),
            Some("25w10a")
        );

        // CatalogProjectHit helper + semantic newest-first list for Overview modal
        let hit = CatalogProjectHit {
            versions: flk.clone(),
            ..Default::default()
        };
        assert_eq!(hit.preferred_latest_mc_version(), Some("26.3"));
        let sorted = sort_mc_versions_newest_first(&flk);
        assert_eq!(sorted[0], "26.3");
        assert_eq!(sorted[1], "26.2");
        assert_eq!(sorted[2], "26.1.2");
        assert!(!sorted.contains(&"3D-Shareware-v1.34"));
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

    fn write_test_zip(path: &Path, entries: &[(&str, &[u8])]) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).unwrap();
        }
        let f = fs::File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = zip::write::SimpleFileOptions::default();
        for (name, data) in entries {
            zw.start_file(*name, opts).unwrap();
            std::io::Write::write_all(&mut zw, data).unwrap();
        }
        zw.finish().unwrap();
    }

    #[test]
    fn test_mods_toml_ignores_dependency_forge_id_and_comments() {
        let base = std::env::temp_dir().join(format!("vn_mods_toml_fix_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let mods_dir = base.join("mods");
        fs::create_dir_all(&mods_dir).unwrap();

        // Reproduce Image 4 failure mode: [[dependencies.*]] declaring modId="forge" plus #mandatory comments & multiline description
        let lootbeams_toml = r#"
modLoader="javafml"
loaderVersion="[47,)"
license="MIT"

[[dependencies.lootbeams]]
    modId="forge" #mandatory
    mandatory=true
    versionRange="[47,)"
    side="BOTH"

[[mods]]
modId="lootbeams" #mandatory
version="1.20.1-3.4.7" #mandatory
displayName="Loot Beams Refork" #mandatory
description='''
modId="fake_inside_description"
[[dependencies.ignored]]
'''

[[dependencies.lootbeams]]
    modId="minecraft"
    mandatory=true
    versionRange="[1.20.1]"
"#;
        let tooltips_toml = r#"
modLoader="javafml"
loaderVersion="[47,)"
license="MIT"

[[mods]]
modId="tooltipscore" #mandatory
version="1.20.1-0.1.0"
displayName="Tooltips Core"

[[dependencies.tooltipscore]]
    modId="forge"
    mandatory=true
    versionRange="[47,)"
"#;
        write_test_zip(
            &mods_dir.join("Loot Beams Refork-forge-1.20.1-3.4.7.jar"),
            &[("META-INF/mods.toml", lootbeams_toml.as_bytes())],
        );
        write_test_zip(
            &mods_dir.join("Tooltips Core-forge-1.20.1-0.1.0.jar"),
            &[("META-INF/mods.toml", tooltips_toml.as_bytes())],
        );

        let items = list_installed(ContentKind::Mod, &base);
        assert_eq!(items.len(), 2);
        let ids: Vec<Option<String>> = items.iter().map(|i| i.mod_id.clone()).collect();
        assert!(ids.contains(&Some("lootbeams".to_string())), "Expected lootbeams, got {:?}", ids);
        assert!(ids.contains(&Some("tooltipscore".to_string())), "Expected tooltipscore, got {:?}", ids);
        assert!(!ids.contains(&Some("forge".to_string())), "Must never misread dependency modId='forge' as mod's own ID: {:?}", ids);

        let lb = items.iter().find(|i| i.mod_id.as_deref() == Some("lootbeams")).unwrap();
        assert_eq!(lb.display_name.as_deref(), Some("Loot Beams Refork"));
        assert_eq!(lb.version.as_deref(), Some("1.20.1-3.4.7"));
        assert_eq!(lb.loader_hint.as_deref(), Some("forge"));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_local_import_edge_cases_and_instance_isolation() {
        use crate::config::{InstanceConfig, ModLoader};

        let base = std::env::temp_dir().join(format!("vn_local_import_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("Thư mục có dấu & khoảng trắng");
        let gd_a = base.join("inst_a/.minecraft");
        let gd_b = base.join("inst_b/.minecraft");
        let gd_vanilla = base.join("inst_van/.minecraft");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&gd_a).unwrap();
        fs::create_dir_all(&gd_b).unwrap();
        fs::create_dir_all(&gd_vanilla).unwrap();

        let inst_fab = InstanceConfig::new("Fabric 1.21.1", "1.21.1", ModLoader::Fabric);
        let inst_frg = InstanceConfig::new("Forge 1.20.1", "1.20.1", ModLoader::Forge);
        let inst_van = InstanceConfig::new("Vanilla 1.21.1", "1.21.1", ModLoader::Vanilla);

        let fabric_mod_jar = src_dir.join("mod thử nghiệm-1.0.jar");
        write_test_zip(
            &fabric_mod_jar,
            &[(
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"testmod","version":"1.0.0","name":"Test Mod","depends":{"minecraft":"~1.21","fabric-api":"*"}}"#,
            )],
        );
        let fabric_api_jar = src_dir.join("fabric-api-0.100.0.jar");
        write_test_zip(
            &fabric_api_jar,
            &[(
                "fabric.mod.json",
                br#"{"schemaVersion":1,"id":"fabric-api","version":"0.100.0","name":"Fabric API","depends":{"minecraft":"~1.21"}}"#,
            )],
        );

        // 1. Cancel dialog (empty file slice)
        let rep_cancel = import_local_files(ContentKind::Mod, &[], &gd_a, &inst_fab);
        assert!(rep_cancel.cancelled);
        assert!(!rep_cancel.summary_message().1);

        // 2. Vanilla instance must skip .jar and explain loader distinction without copying or mutating loader
        let rep_van = import_local_files(ContentKind::Mod, &[fabric_mod_jar.clone()], &gd_vanilla, &inst_van);
        assert!(rep_van.added.is_empty());
        assert_eq!(rep_van.skipped.len(), 1);
        assert!(rep_van.skipped[0].contains("Vanilla"));
        assert!(!gd_vanilla.join("mods/mod thử nghiệm-1.0.jar").exists());

        // 3. Single Fabric mod missing fabric-api warns, keeps original source file, isolates to inst_a only
        let rep_single = import_local_files(ContentKind::Mod, &[fabric_mod_jar.clone()], &gd_a, &inst_fab);
        assert_eq!(rep_single.added.len(), 1);
        assert!(fabric_mod_jar.exists(), "Original source file must remain intact");
        assert!(gd_a.join("mods/mod thử nghiệm-1.0.jar").exists());
        assert!(!gd_b.join("mods/mod thử nghiệm-1.0.jar").exists(), "Must never copy into wrong instance");
        assert!(rep_single.warnings.iter().any(|w| w.contains("fabric-api")));

        // 4. Duplicate filename must NOT overwrite silently
        let rep_dup = import_local_files(ContentKind::Mod, &[fabric_mod_jar.clone()], &gd_a, &inst_fab);
        assert!(rep_dup.added.is_empty());
        assert_eq!(rep_dup.skipped.len(), 1);
        assert!(rep_dup.skipped[0].contains("trùng tên"));

        // 5. Wrong loader & wrong MC version warns clearly (adding Fabric 1.21 mod into Forge 1.20.1)
        let rep_mismatch = import_local_files(
            ContentKind::Mod,
            &[fabric_mod_jar.clone(), fabric_api_jar.clone()],
            &gd_b,
            &inst_frg,
        );
        assert_eq!(rep_mismatch.added.len(), 2);
        assert!(rep_mismatch.warnings.iter().any(|w| w.contains("loader")));
        assert!(rep_mismatch.warnings.iter().any(|w| w.contains("phiên bản MC")));
        assert!(
            !rep_mismatch.warnings.iter().any(|w| w.contains("thiếu phụ thuộc")),
            "Batch import providing fabric-api must satisfy dependency without false warning: {:?}",
            rep_mismatch.warnings
        );

        // 6. Corrupt/empty/wrong extension files produce Vietnamese errors
        let empty_jar = src_dir.join("empty.jar");
        fs::write(&empty_jar, b"").unwrap();
        let bad_zip = src_dir.join("not_a_jar.txt");
        fs::write(&bad_zip, b"hello").unwrap();
        let rep_err = import_local_files(ContentKind::Mod, &[empty_jar, bad_zip], &gd_a, &inst_fab);
        assert!(rep_err.added.is_empty());
        assert_eq!(rep_err.errors.len(), 2);

        // 7. ResourcePack valid .zip stays unextracted in resourcepacks/ + nested pack.mcmeta skipped
        let valid_rp = src_dir.join("Gói Test Có Dấu.ZIP");
        write_test_zip(&valid_rp, &[("pack.mcmeta", br#"{"pack":{"pack_format":34,"description":"Test"}}"#)]);
        let nested_rp = src_dir.join("nested_rp.zip");
        write_test_zip(&nested_rp, &[("WrapperFolder/pack.mcmeta", br#"{"pack":{"pack_format":34,"description":"Nested"}}"#)]);
        let rep_rp = import_local_files(ContentKind::ResourcePack, &[valid_rp.clone(), nested_rp], &gd_a, &inst_fab);
        assert_eq!(rep_rp.added.len(), 1);
        assert_eq!(rep_rp.skipped.len(), 1);
        assert!(gd_a.join("resourcepacks/Gói Test Có Dấu.ZIP").is_file());
        let listed_rp = list_installed(ContentKind::ResourcePack, &gd_a);
        assert_eq!(listed_rp.len(), 1, "Case-insensitive .ZIP must appear immediately in list_installed");

        // 8. Shader valid .zip copied unextracted into shaderpacks/ + warns when Iris/Oculus missing
        let valid_shader = src_dir.join("Test Shader Light.zip");
        write_test_zip(&valid_shader, &[("shaders/gbuffers_terrain.fsh", b"void main() {}")]);
        let rep_sh = import_local_files(ContentKind::Shader, &[valid_shader], &gd_a, &inst_fab);
        assert_eq!(rep_sh.added.len(), 1);
        assert!(gd_a.join("shaderpacks/Test Shader Light.zip").is_file());
        assert!(rep_sh.warnings.iter().any(|w| w.contains("Iris") && w.contains("không tự sửa")));

        // 9. Locked / in-use file on Windows produces clear Vietnamese sharing-violation message
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let locked_jar = src_dir.join("locked_mod.jar");
            write_test_zip(&locked_jar, &[("fabric.mod.json", br#"{"id":"locked","version":"1.0"}"#)]);
            let _lock_guard = fs::OpenOptions::new()
                .read(true)
                .write(true)
                .share_mode(0)
                .open(&locked_jar)
                .unwrap();
            let rep_lock = import_local_files(ContentKind::Mod, &[locked_jar], &gd_a, &inst_fab);
            assert!(rep_lock.added.is_empty());
            assert_eq!(rep_lock.errors.len(), 1, "Expected locked file error: {:?}", rep_lock);
        }

        let _ = fs::remove_dir_all(&base);
    }

    fn make_test_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut bytes = Vec::new();
        {
            let cur = std::io::Cursor::new(&mut bytes);
            let mut zw = zip::ZipWriter::new(cur);
            let opts = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                zw.start_file(*name, opts).unwrap();
                zw.write_all(data).unwrap();
            }
            zw.finish().unwrap();
        }
        bytes
    }

    fn sha1_hex_bytes(data: &[u8]) -> String {
        use sha1::{Digest, Sha1};
        let mut h = Sha1::new();
        h.update(data);
        format!("{:x}", h.finalize())
    }

    #[test]
    fn test_streaming_sha512_matches_mojang_fips_vectors() {
        for sample in [
            b"".as_slice(),
            b"abc".as_slice(),
            &vec![b'x'; 111],
            &vec![b'y'; 112],
            &vec![b'z'; 128],
            &vec![b'w'; 129],
            &vec![0x5Au8; 65539],
        ] {
            let mut hasher = catalog_store::StreamingSha512::new();
            hasher.update(&sample[..sample.len() / 2]);
            hasher.update(&sample[sample.len() / 2..]);
            assert_eq!(hasher.finalize_hex(), crate::mojang::sha512_bytes_hex(sample));
        }
    }

    #[test]
    fn test_search_catalog_facets_default_unbound_and_resourcepack_shader_loader_rules() {
        let def = SearchCatalogQuery::default();
        let def_facets = build_catalog_facets(&def).unwrap();
        assert_eq!(def_facets, r#"[["project_type:mod"]]"#);

        // Unbound even if instance metadata is supplied when fit_instance == false
        let mut unbound_with_inst = SearchCatalogQuery::default();
        unbound_with_inst.instance_mc_version = Some("1.21.11".into());
        unbound_with_inst.instance_loader = Some("fabric".into());
        assert_eq!(
            build_catalog_facets(&unbound_with_inst).unwrap(),
            r#"[["project_type:mod"]]"#
        );

        // Opt-in fit_instance for Mod applies both MC and loader
        let mut fit_mod = unbound_with_inst.clone();
        fit_mod.fit_instance = true;
        assert_eq!(
            build_catalog_facets(&fit_mod).unwrap(),
            r#"[["project_type:mod"],["versions:1.21.11"],["categories:fabric"]]"#
        );

        // Opt-in fit_instance for ResourcePack and Shader MUST NOT force fabric/neoforge loader
        let mut fit_rp = fit_mod.clone();
        fit_rp.kind = Some(ContentKind::ResourcePack);
        assert_eq!(
            build_catalog_facets(&fit_rp).unwrap(),
            r#"[["project_type:resourcepack"],["versions:1.21.11"]]"#
        );
        let mut fit_shader = fit_mod.clone();
        fit_shader.kind = Some(ContentKind::Shader);
        assert_eq!(
            build_catalog_facets(&fit_shader).unwrap(),
            r#"[["project_type:shader"],["versions:1.21.11"]]"#
        );

        // Page math
        let p1 = CatalogSearchPage {
            hits: vec![CatalogProjectHit::default(); 20],
            offset: 0,
            limit: 20,
            total_hits: 45,
        };
        assert!(!p1.has_prev_page());
        assert!(p1.has_next_page());
        assert_eq!(p1.current_page(), 1);
        assert_eq!(p1.total_pages(), 3);

        let p3 = CatalogSearchPage {
            hits: vec![CatalogProjectHit::default(); 5],
            offset: 40,
            limit: 20,
            total_hits: 45,
        };
        assert!(p3.has_prev_page());
        assert!(!p3.has_next_page());
        assert_eq!(p3.current_page(), 3);
    }

    #[test]
    fn test_catalog_api_pagination_retry_429_cancel_detail_and_versions_mock() {
        use std::io::Read as _;
        use std::net::TcpListener;
        use std::sync::atomic::AtomicUsize;

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let search_calls = Arc::new(AtomicUsize::new(0));
        let search_calls_bg = Arc::clone(&search_calls);

        listener.set_nonblocking(true).unwrap();
        let srv = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let first_line = req.lines().next().unwrap_or("");
                let path_q = first_line.split_whitespace().nth(1).unwrap_or("");

                let (status_line, extra_hdr, body) = if path_q.starts_with("/search") {
                    let c = search_calls_bg.fetch_add(1, Ordering::SeqCst);
                    if c == 0 {
                        (
                            "429 Too Many Requests",
                            "Retry-After: 0\r\n",
                            r#"{"error":"rate_limit"}"#.to_string(),
                        )
                    } else if path_q.contains("offset=2") {
                        (
                            "200 OK",
                            "",
                            serde_json::json!({
                                "offset": 2,
                                "limit": 2,
                                "total_hits": 4,
                                "hits": [
                                    {"project_id":"P3","project_type":"mod","slug":"mod-c","title":"Mod C","description":"Desc C","author":"alice","downloads":30,"follows":3,"categories":["fabric","utility"],"display_categories":["utility"],"versions":["26.3"],"client_side":"required","server_side":"optional"},
                                    {"project_id":"P4","project_type":"mod","slug":"mod-d","title":"Mod D","description":"Desc D","author":"bob","downloads":20,"follows":2,"categories":["neoforge"],"display_categories":[],"versions":["26.3"],"client_side":"required","server_side":"required"}
                                ]
                            })
                            .to_string(),
                        )
                    } else {
                        (
                            "200 OK",
                            "",
                            serde_json::json!({
                                "offset": 0,
                                "limit": 2,
                                "total_hits": 4,
                                "hits": [
                                    {"project_id":"P1","project_type":"mod","slug":"mod-a","title":"Mod A","description":"Desc A","author":"alice","downloads":100,"follows":10,"icon_url":"https://cdn.modrinth.com/a.png","categories":["fabric","optimization"],"display_categories":["optimization"],"versions":["26.3"],"client_side":"required","server_side":"unsupported"},
                                    {"project_id":"P2","project_type":"mod","slug":"mod-b","title":"Mod B","description":"Desc B","author":"bob","downloads":50,"follows":5,"categories":["fabric"],"display_categories":[],"versions":["26.3"],"client_side":"optional","server_side":"optional"}
                                ]
                            })
                            .to_string(),
                        )
                    }
                } else if path_q == "/project/sodium" {
                    (
                        "200 OK",
                        "",
                        serde_json::json!({
                            "id": "AANobbMI",
                            "slug": "sodium",
                            "project_type": "mod",
                            "title": "Sodium",
                            "description": "Fast renderer",
                            "body": "# Full Markdown Body",
                            "icon_url": "https://cdn.modrinth.com/sodium.png",
                            "source_url": "https://github.com/CaffeineMC/sodium",
                            "issues_url": "https://github.com/CaffeineMC/sodium/issues",
                            "wiki_url": "https://wiki.caffeinemc.net",
                            "discord_url": "https://discord.gg/sodium",
                            "license": {"id": "LGPL-3.0-only", "name": "LGPL-3.0-only"},
                            "categories": ["optimization", "fabric"],
                            "additional_categories": [],
                            "loaders": ["fabric", "neoforge"],
                            "game_versions": ["1.21.11", "26.3"],
                            "gallery": [{"url":"https://cdn.modrinth.com/g1.png","featured":true,"title":"Shot","ordering":0}],
                            "downloads": 999999,
                            "followers": 4444,
                            "client_side": "required",
                            "server_side": "unsupported"
                        })
                        .to_string(),
                    )
                } else if path_q == "/project/sodium/members" {
                    (
                        "200 OK",
                        "",
                        serde_json::json!([
                            {"role":"Owner","ordering":0,"user":{"id":"U1","username":"jellysquid3","name":"jellysquid3"}},
                            {"role":"Maintainer","ordering":1,"user":{"id":"U2","username":"IMS212","name":null}}
                        ])
                        .to_string(),
                    )
                } else if path_q.starts_with("/project/sodium/version") {
                    assert!(path_q.contains("include_changelog=false"));
                    (
                        "200 OK",
                        "",
                        serde_json::json!([
                            {
                                "id": "V1",
                                "project_id": "AANobbMI",
                                "featured": true,
                                "name": "Sodium 0.9.3",
                                "version_number": "mc26.3-0.9.3-fabric",
                                "version_type": "release",
                                "date_published": "2026-01-01T00:00:00Z",
                                "downloads": 5000,
                                "game_versions": ["26.3"],
                                "loaders": ["fabric"],
                                "files": [
                                    {"url":"https://cdn.modrinth.com/sec.jar","filename":"sodium-sources.jar","primary":false,"size":100,"file_type":"sources-jar","hashes":{"sha1":"1111","sha512":"2222"}},
                                    {"url":"https://cdn.modrinth.com/prim.jar","filename":"sodium-fabric-0.9.3.jar","primary":true,"size":2048,"hashes":{"sha1":"aaaa","sha512":"bbbb"}}
                                ],
                                "dependencies": [
                                    {"project_id":"P7dR8mSH","dependency_type":"required"},
                                    {"project_id":"OPT1","dependency_type":"optional"},
                                    {"project_id":"INC1","dependency_type":"incompatible"},
                                    {"project_id":"EMB1","dependency_type":"embedded"}
                                ]
                            },
                            {
                                "id": "V2",
                                "project_id": "AANobbMI",
                                "featured": false,
                                "name": "Sodium 0.9.4-beta",
                                "version_number": "mc26.3-0.9.4-beta",
                                "version_type": "beta",
                                "date_published": "2026-01-02T00:00:00Z",
                                "downloads": 200,
                                "game_versions": ["26.3"],
                                "loaders": ["neoforge"],
                                "files": [{"url":"https://cdn.modrinth.com/neo.jar","filename":"sodium-neoforge.jar","primary":true,"size":2000,"hashes":{}}],
                                "dependencies": []
                            }
                        ])
                        .to_string(),
                    )
                } else {
                    ("404 Not Found", "", r#"{"error":"not_found"}"#.to_string())
                };

                let resp = format!(
                    "HTTP/1.1 {}\r\nContent-Type: application/json\r\n{}Content-Length: {}\r\nConnection: close\r\n\r\n{}",
                    status_line,
                    extra_hdr,
                    body.len(),
                    body
                );
                let _ = stream.write_all(resp.as_bytes());
                let _ = stream.flush();
            }
        });

        let api_base = format!("http://{}", addr);
        let client = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();

        // 1. Page 1 survives initial 429 + Retry-After and parses full hit fields
        let q1 = SearchCatalogQuery {
            limit: 2,
            offset: 0,
            ..Default::default()
        };
        let p1 = catalog_store::fetch_catalog_page_with_base(&client, &api_base, &q1, None).unwrap();
        assert_eq!(p1.total_hits, 4);
        assert_eq!(p1.hits.len(), 2);
        assert_eq!(p1.hits[0].display_categories, vec!["optimization"]);
        assert_eq!(p1.hits[0].follows, 10);

        // 2. Page 2 returns non-overlapping hits
        let q2 = SearchCatalogQuery {
            limit: 2,
            offset: 2,
            ..Default::default()
        };
        let p2 = catalog_store::fetch_catalog_page_with_base(&client, &api_base, &q2, None).unwrap();
        assert_eq!(p2.hits.len(), 2);
        assert_ne!(p1.hits[0].project_id, p2.hits[0].project_id);
        assert_ne!(p1.hits[1].project_id, p2.hits[1].project_id);

        // 3. Cancel token aborts immediately
        let cancel = Arc::new(AtomicBool::new(true));
        let cancel_err = catalog_store::fetch_catalog_page_with_base(&client, &api_base, &q1, Some(&cancel)).unwrap_err();
        assert!(cancel_err.contains("huỷ"));

        // 4. Missing project reports URL + HTTP 404 cleanly
        let err_404 = catalog_store::fetch_project_detail_with_base(&client, &api_base, "missing-slug", None).unwrap_err();
        assert!(err_404.contains("404") && err_404.contains("/project/missing-slug"), "Got: {}", err_404);

        // 5. ProjectDetail + /members
        let detail = catalog_store::fetch_project_detail_with_base(&client, &api_base, "sodium", None).unwrap();
        assert_eq!(detail.title, "Sodium");
        assert_eq!(detail.author, "jellysquid3");
        assert_eq!(detail.authors.len(), 2);
        assert_eq!(detail.license_label(), Some("LGPL-3.0-only"));
        assert!(detail.source_url.as_deref().unwrap().contains("github.com"));
        assert_eq!(detail.gallery.len(), 1);

        // 6. Versions detailed + file selection + dependencies + filtering
        let vers = catalog_store::fetch_project_versions_detailed_with_base(&client, &api_base, "sodium", None, None, None).unwrap();
        assert_eq!(vers.len(), 2);
        assert_eq!(vers[0].primary_file().unwrap().filename, "sodium-fabric-0.9.3.jar");
        assert_eq!(vers[0].files[0].file_type.as_deref(), Some("sources-jar"));
        assert_eq!(vers[0].primary_file().unwrap().sha512.as_deref(), Some("bbbb"));
        assert_eq!(vers[0].dependencies.len(), 4);
        assert_eq!(vers[0].dependencies[0].kind, DependencyKind::Required);
        assert_eq!(vers[0].dependencies[1].kind, DependencyKind::Optional);
        assert_eq!(vers[0].dependencies[2].kind, DependencyKind::Incompatible);
        assert_eq!(vers[0].dependencies[3].kind, DependencyKind::Embedded);

        let only_fab_rel = filter_catalog_versions(&vers, Some("26.3"), Some("fabric"), Some(&[ReleaseChannel::Release]));
        assert_eq!(only_fab_rel.len(), 1);
        assert_eq!(only_fab_rel[0].id, "V1");

        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
    }

    #[test]
    fn test_catalog_icon_cache_lru_disk_oversized_and_429_fallback() {
        use std::io::Read as _;
        use std::net::TcpListener;

        let base = std::env::temp_dir().join(format!("vn_icon_cache_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let disk_dir = CatalogIconCache::shared_icon_cache_dir(&base);

        // Generate real 2x2 PNG bytes
        let mut png_bytes = Vec::new();
        {
            let img = image::RgbaImage::from_pixel(2, 2, image::Rgba([34, 197, 94, 255]));
            let mut cur = std::io::Cursor::new(&mut png_bytes);
            img.write_to(&mut cur, image::ImageFormat::Png).unwrap();
        }

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        let png_clone = png_bytes.clone();
        listener.set_nonblocking(true).unwrap();

        let srv = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
                if path.starts_with("/icon-ok") {
                    let hdr = format!("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", png_clone.len());
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(&png_clone);
                } else if path == "/icon-big.png" {
                    let hdr = format!("HTTP/1.1 200 OK\r\nContent-Type: image/png\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", 3 * 1024 * 1024);
                    let _ = stream.write_all(hdr.as_bytes());
                } else if path == "/icon-bad.png" {
                    let bad = b"not-a-valid-png";
                    let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bad.len());
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(bad);
                } else if path == "/icon-429.png" {
                    let _ = stream.write_all(b"HTTP/1.1 429 Too Many Requests\r\nRetry-After: 5\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                } else {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
                let _ = stream.flush();
            }
        });

        let client = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
        let cache = CatalogIconCache::new(Some(disk_dir.clone()), 8);

        // 1. Valid PNG loads, decodes, writes to shared/icon_cache
        let ok_url = format!("http://{}/icon-ok-0.png", addr);
        let rgba = cache.get_or_fetch_rgba(&client, &ok_url).unwrap();
        assert_eq!((rgba.width, rgba.height), (2, 2));
        assert!(disk_dir.exists());
        assert_eq!(fs::read_dir(&disk_dir).unwrap().count(), 1);

        // 2. Bounded LRU evicts oldest when exceeding max_entries=8
        for i in 1..=10 {
            let u = format!("http://{}/icon-ok-{}.png", addr, i);
            assert!(fetch_icon_bytes_cached(&cache, &client, &u).is_some());
        }
        assert!(cache.memory_len() <= 8, "LRU cache must remain bounded: {}", cache.memory_len());

        // 3. Oversized > 2MB and invalid PNG return None cleanly and enter negative cache
        let big_url = format!("http://{}/icon-big.png", addr);
        assert!(cache.get_or_fetch_bytes(&client, &big_url).is_none());
        assert!(cache.is_in_negative_cache(&big_url));

        let bad_url = format!("http://{}/icon-bad.png", addr);
        assert!(cache.get_or_fetch_rgba(&client, &bad_url).is_none());
        assert!(cache.is_in_negative_cache(&bad_url));

        // 4. 429 cooldown safely falls back to None without stalling
        let rl_url = format!("http://{}/icon-429.png", addr);
        assert!(cache.get_or_fetch_bytes(&client, &rl_url).is_none());
        assert!(cache.is_in_negative_cache(&rl_url));

        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_download_exact_file_to_path_sha512_atomic_tmp_and_cancel() {
        use std::io::Read as _;
        use std::net::TcpListener;

        let base = std::env::temp_dir().join(format!("vn_exact_dl_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let exact_payload = b"EXACT_SECONDARY_JAR_PAYLOAD_BYTES_2026";
        let sha1 = sha1_hex_bytes(exact_payload);
        let sha512 = crate::mojang::sha512_bytes_hex(exact_payload);

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();

        let srv = std::thread::spawn(move || {
            while !stop_bg.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");
                if path == "/secondary.jar" {
                    let hdr = format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", exact_payload.len());
                    let _ = stream.write_all(hdr.as_bytes());
                    let _ = stream.write_all(exact_payload);
                } else if path == "/slow.jar" {
                    let _ = stream.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 100000\r\nConnection: close\r\n\r\n");
                    for _ in 0..20 {
                        if stream.write_all(&[0x41u8; 256]).is_err() {
                            break;
                        }
                        std::thread::sleep(Duration::from_millis(25));
                    }
                } else {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
                let _ = stream.flush();
            }
        });

        let client = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
        let status = Arc::new(Mutex::new(String::new()));

        let chosen = CatalogVersionFile {
            url: format!("http://{}/secondary.jar", addr),
            filename: "mod-secondary-1.0.jar".into(),
            primary: false,
            size: exact_payload.len() as u64,
            file_type: Some("sources-jar".into()),
            sha1: Some(sha1.clone()),
            sha512: Some(sha512.clone()),
        };

        // 1. Exact file download succeeds (even if incompatible with any local instance)
        let dest_ok = base.join("downloads").join("mod-secondary-1.0.jar");
        let out_path = download_exact_file_to_path(&client, &chosen, &dest_ok, None, &status).unwrap();
        assert_eq!(out_path, dest_ok);
        assert_eq!(fs::read(&dest_ok).unwrap(), exact_payload);
        assert!(
            !fs::read_dir(dest_ok.parent().unwrap())
                .unwrap()
                .flatten()
                .any(|e| e.file_name().to_string_lossy().ends_with(".tmp")),
            "No .tmp file may remain after atomic download"
        );

        // 2. Mismatched SHA-512 aborts cleanly without creating target file
        let mut bad_hash = chosen.clone();
        bad_hash.sha512 = Some("0".repeat(128));
        let dest_bad = base.join("downloads").join("bad-hash.jar");
        let err = download_exact_file_to_path(&client, &bad_hash, &dest_bad, None, &status).unwrap_err();
        assert!(err.contains("SHA-512"), "Expected SHA-512 error, got: {}", err);
        assert!(!dest_bad.exists());

        // 3. Cancellation aborts mid-download and removes .tmp
        let cancel = Arc::new(AtomicBool::new(false));
        let cancel_bg = Arc::clone(&cancel);
        std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(60));
            cancel_bg.store(true, Ordering::SeqCst);
        });
        let slow_file = CatalogVersionFile {
            url: format!("http://{}/slow.jar", addr),
            filename: "slow.jar".into(),
            primary: true,
            size: 100_000,
            file_type: None,
            sha1: None,
            sha512: None,
        };
        let dest_cancel = base.join("downloads").join("slow.jar");
        let err_cancel = download_exact_file_to_path(&client, &slow_file, &dest_cancel, Some(&cancel), &status).unwrap_err();
        assert!(err_cancel.contains("huỷ"), "Got: {}", err_cancel);
        assert!(!dest_cancel.exists());
        assert!(!fs::read_dir(dest_cancel.parent().unwrap())
            .unwrap()
            .flatten()
            .any(|e| e.file_name().to_string_lossy().ends_with(".tmp")));

        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_install_plan_version_compat_deps_non_destructive_java_and_optimize_notice() {
        use crate::config::{InstanceConfig, LauncherConfig, ModLoader};
        use std::io::Read as _;
        use std::net::TcpListener;

        let base = std::env::temp_dir().join(format!("vn_install_plan_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let mut cfg = LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let inst_fab = InstanceConfig::new("Fabric 1.21.11", "1.21.11", ModLoader::Fabric);
        let inst_van = InstanceConfig::new("Vanilla 1.21.11", "1.21.11", ModLoader::Vanilla);
        let inst_pop = InstanceConfig::new("Populated 1.21.11", "1.21.11", ModLoader::Fabric);

        let gd_fab = cfg.instance_game_dir(&inst_fab.id);
        let gd_van = cfg.instance_game_dir(&inst_van.id);
        let gd_pop = cfg.instance_game_dir(&inst_pop.id);
        fs::create_dir_all(gd_fab.join("mods")).unwrap();
        fs::create_dir_all(gd_van.join("mods")).unwrap();
        fs::create_dir_all(gd_pop.join("mods")).unwrap();
        fs::create_dir_all(gd_pop.join("saves/World1")).unwrap();

        // Real JAR payloads served by mock server
        let main_jar = make_test_zip_bytes(&[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"coolmod","version":"1.0.0","depends":{"minecraft":"1.21.11","reqdep":">=1.0.0"}}"#,
        )]);
        let req_jar = make_test_zip_bytes(&[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"reqdep","version":"1.2.0","depends":{"minecraft":"1.21.11"}}"#,
        )]);
        let opt_jar = make_test_zip_bytes(&[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"optdep","version":"1.0.0"}"#,
        )]);
        let java25_jar = make_test_zip_bytes(&[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"java25mod","version":"1.0.0","depends":{"java":">=25"}}"#,
        )]);
        let rp_zip = make_test_zip_bytes(&[("pack.mcmeta", br#"{"pack":{"pack_format":34,"description":"RP"}}"#)]);
        let shader_zip = make_test_zip_bytes(&[("shaders/gbuffers_terrain.fsh", b"void main() {}")]);

        // Existing mod already installed in `gd_fab/mods` (satisfies `fabric-api`, and conflicts with `bad-conflict-mod`)
        let existing_fapi = make_test_zip_bytes(&[(
            "fabric.mod.json",
            br#"{"schemaVersion":1,"id":"fabric-api","version":"0.141.6+1.21.11"}"#,
        )]);
        fs::write(gd_fab.join("mods/fabric-api-0.141.6.jar"), &existing_fapi).unwrap();
        // Pre-populate `.vn_optimize_manifest.json` intact so optimize_divergence_warning triggers cleanly
        let manifest = crate::optimize_pack::OptimizeManifest {
            mc_version: "1.21.11".into(),
            loader: "fabric".into(),
            java_major: 21,
            updated_at_epoch: 1,
            managed_entries: vec![crate::optimize_pack::ManifestModRecord {
                project_id: "P7dR8mSH".into(),
                version_id: "6qAuTtLR".into(),
                mod_id: "fabric-api".into(),
                version_number: "0.141.6+1.21.11".into(),
                mc_version: "1.21.11".into(),
                loader: "fabric".into(),
                java_major: 21,
                dependencies: vec![],
                sha1: sha1_hex_bytes(&existing_fapi),
                filename: "fabric-api-0.141.6.jar".into(),
            }],
            managed_files: vec!["fabric-api-0.141.6.jar".into()],
        };
        fs::write(
            gd_fab.join(".vn_optimize_manifest.json"),
            serde_json::to_string_pretty(&manifest).unwrap(),
        )
        .unwrap();

        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);
        listener.set_nonblocking(true).unwrap();

        let main_jar_c = main_jar.clone();
        let req_jar_c = req_jar.clone();
        let opt_jar_c = opt_jar.clone();
        let java25_jar_c = java25_jar.clone();
        let rp_zip_c = rp_zip.clone();
        let shader_zip_c = shader_zip.clone();

        let srv = std::thread::spawn(move || {
            let base_url = format!("http://{}", addr);
            while !stop_bg.load(Ordering::SeqCst) {
                let Ok((mut stream, _)) = listener.accept() else {
                    std::thread::sleep(Duration::from_millis(8));
                    continue;
                };
                let _ = stream.set_nonblocking(false);
                let mut buf = [0u8; 4096];
                let n = stream.read(&mut buf).unwrap_or(0);
                let req = String::from_utf8_lossy(&buf[..n]);
                let path_q = req.lines().next().and_then(|l| l.split_whitespace().nth(1)).unwrap_or("");

                if path_q == "/project/REQ1" {
                    let b = serde_json::json!({"id":"REQ1","slug":"reqdep","project_type":"mod","title":"Req Dep"}).to_string();
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b).as_bytes());
                } else if path_q.starts_with("/project/REQ1/version") {
                    let b = serde_json::json!([{
                        "id":"VREQ1","project_id":"REQ1","name":"ReqDep 1.2.0","version_number":"1.2.0","version_type":"release",
                        "game_versions":["1.21.11"],"loaders":["fabric"],
                        "files":[{"url":format!("{}/files/reqdep-1.2.0.jar", base_url),"filename":"reqdep-1.2.0.jar","primary":true,"size":req_jar_c.len(),"hashes":{"sha1":sha1_hex_bytes(&req_jar_c),"sha512":crate::mojang::sha512_bytes_hex(&req_jar_c)}}],
                        "dependencies":[]
                    }]).to_string();
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b).as_bytes());
                } else if path_q == "/project/P7dR8mSH" {
                    let b = serde_json::json!({"id":"P7dR8mSH","slug":"fabric-api","project_type":"mod","title":"Fabric API"}).to_string();
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b).as_bytes());
                } else if path_q.starts_with("/project/P7dR8mSH/version") {
                    let b = serde_json::json!([{
                        "id":"VFAPI","project_id":"P7dR8mSH","name":"Fabric API","version_number":"0.141.6","version_type":"release",
                        "game_versions":["1.21.11"],"loaders":["fabric"],
                        "files":[{"url":format!("{}/files/fapi.jar", base_url),"filename":"fabric-api-0.141.6.jar","primary":true,"size":10,"hashes":{}}],
                        "dependencies":[]
                    }]).to_string();
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b).as_bytes());
                } else if path_q == "/project/OPT1" {
                    let b = serde_json::json!({"id":"OPT1","slug":"optdep","project_type":"mod","title":"Opt Dep"}).to_string();
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b).as_bytes());
                } else if path_q.starts_with("/project/OPT1/version") {
                    let b = serde_json::json!([{
                        "id":"VOPT1","project_id":"OPT1","name":"OptDep 1.0.0","version_number":"1.0.0","version_type":"release",
                        "game_versions":["1.21.11"],"loaders":["fabric"],
                        "files":[{"url":format!("{}/files/optdep-1.0.0.jar", base_url),"filename":"optdep-1.0.0.jar","primary":true,"size":opt_jar_c.len(),"hashes":{"sha512":crate::mojang::sha512_bytes_hex(&opt_jar_c)}}],
                        "dependencies":[]
                    }]).to_string();
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b).as_bytes());
                } else if path_q == "/project/EMB1" {
                    let b = serde_json::json!({"id":"EMB1","slug":"embdep","project_type":"mod","title":"Embedded Dep"}).to_string();
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}", b.len(), b).as_bytes());
                } else if path_q == "/files/coolmod-1.0.0.jar" || path_q == "/files/coolmod-1.0.1.jar" {
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", main_jar_c.len()).as_bytes());
                    let _ = stream.write_all(&main_jar_c);
                } else if path_q == "/files/reqdep-1.2.0.jar" {
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", req_jar_c.len()).as_bytes());
                    let _ = stream.write_all(&req_jar_c);
                } else if path_q == "/files/optdep-1.0.0.jar" {
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", opt_jar_c.len()).as_bytes());
                    let _ = stream.write_all(&opt_jar_c);
                } else if path_q == "/files/java25.jar" {
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", java25_jar_c.len()).as_bytes());
                    let _ = stream.write_all(&java25_jar_c);
                } else if path_q == "/files/rp.zip" {
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", rp_zip_c.len()).as_bytes());
                    let _ = stream.write_all(&rp_zip_c);
                } else if path_q == "/files/shader.zip" {
                    let _ = stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", shader_zip_c.len()).as_bytes());
                    let _ = stream.write_all(&shader_zip_c);
                } else {
                    let _ = stream.write_all(b"HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\nConnection: close\r\n\r\n");
                }
                let _ = stream.flush();
            }
        });

        let api_base = format!("http://{}", addr);
        let client = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
        let status = Arc::new(Mutex::new(String::new()));

        let main_file = CatalogVersionFile {
            url: format!("{}/files/coolmod-1.0.0.jar", api_base),
            filename: "coolmod-1.0.0.jar".into(),
            primary: true,
            size: main_jar.len() as u64,
            file_type: None,
            sha1: Some(sha1_hex_bytes(&main_jar)),
            sha512: Some(crate::mojang::sha512_bytes_hex(&main_jar)),
        };
        let main_ver = CatalogVersion {
            id: "VMAIN".into(),
            project_id: "COOL1".into(),
            author_id: None,
            featured: true,
            name: "CoolMod 1.0.0".into(),
            version_number: "1.0.0".into(),
            version_type: "release".into(),
            date_published: "2026-01-01".into(),
            downloads: 10,
            game_versions: vec!["1.21.11".into()],
            loaders: vec!["fabric".into()],
            files: vec![main_file.clone()],
            dependencies: vec![
                CatalogDependency { project_id: Some("P7dR8mSH".into()), version_id: None, file_name: None, kind: DependencyKind::Required },
                CatalogDependency { project_id: Some("REQ1".into()), version_id: None, file_name: None, kind: DependencyKind::Required },
                CatalogDependency { project_id: Some("OPT1".into()), version_id: None, file_name: None, kind: DependencyKind::Optional },
                CatalogDependency { project_id: Some("EMB1".into()), version_id: None, file_name: None, kind: DependencyKind::Embedded },
            ],
        };

        // 1. Version-level compat blocks Vanilla and wrong MC/loader
        let van_plan = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::Mod, "coolmod", "CoolMod", &main_ver, &main_file, &cfg, &inst_van, None,
        ).unwrap();
        assert!(!van_plan.compat.compatible);
        assert!(execute_staged_install_plan(&client, &van_plan, &InstallExecutionOptions::default(), None, &status).is_err());

        // 2. Plan for Fabric 1.21.11 resolves required/satisfied/optional/embedded + Auto-Optimize divergence warning
        let plan = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::Mod, "coolmod", "CoolMod", &main_ver, &main_file, &cfg, &inst_fab, None,
        ).unwrap();
        assert!(plan.compat.compatible);
        assert_eq!(plan.already_satisfied.len(), 1);
        assert_eq!(plan.already_satisfied[0].project_id, "P7dR8mSH");
        assert_eq!(plan.required_to_install.len(), 1);
        assert_eq!(plan.required_to_install[0].project_id, "REQ1");
        assert_eq!(plan.optional_deps.len(), 1);
        assert_eq!(plan.embedded_deps.len(), 1);
        assert!(plan.optimize_divergence_warning.is_some());

        // Execute WITHOUT selecting optional -> optdep MUST NOT be installed
        let out = execute_staged_install_plan(&client, &plan, &InstallExecutionOptions::default(), None, &status).unwrap();
        assert!(gd_fab.join("mods/coolmod-1.0.0.jar").is_file());
        assert!(gd_fab.join("mods/reqdep-1.2.0.jar").is_file());
        assert!(!gd_fab.join("mods/optdep-1.0.0.jar").exists(), "Optional dep must NOT auto-install");
        assert!(out.optimize_divergence_warning.is_some());

        // 3. Non-destructive existing-mod guard: installing another file with same mod_id (`coolmod-1.0.1.jar`) blocks by default!
        let mut main_file_v2 = main_file.clone();
        main_file_v2.url = format!("{}/files/coolmod-1.0.1.jar", api_base);
        main_file_v2.filename = "coolmod-1.0.1.jar".into();
        let plan_dup = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::Mod, "coolmod", "CoolMod", &main_ver, &main_file_v2, &cfg, &inst_fab, None,
        ).unwrap();
        assert!(!plan_dup.existing_same_mod_id_files.is_empty());
        let err_nodel = execute_staged_install_plan(&client, &plan_dup, &InstallExecutionOptions::default(), None, &status).unwrap_err();
        assert!(err_nodel.contains("không tự xoá/ghi đè"), "Got: {}", err_nodel);
        assert!(gd_fab.join("mods/coolmod-1.0.0.jar").is_file(), "Existing user mod must remain intact");

        // 3b. Disabled same-mod_id with DIFFERENT filename (`coolmod-1.0.0.jar.disabled` vs `coolmod-1.0.1.jar`):
        // - blocked without confirmation
        // - succeeds when `replace_existing_same_mod_id = true` even while `replace_existing_filename = false`
        //   (matches UI checkbox behavior when `existing_same_filename` is empty!)
        fs::rename(gd_fab.join("mods/coolmod-1.0.0.jar"), gd_fab.join("mods/coolmod-1.0.0.jar.disabled")).unwrap();
        let plan_dis_diff = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::Mod, "coolmod", "CoolMod", &main_ver, &main_file_v2, &cfg, &inst_fab, None,
        ).unwrap();
        assert!(plan_dis_diff.existing_same_filename.is_empty());
        assert!(!plan_dis_diff.existing_same_mod_id_files.is_empty());
        let err_dis_default = execute_staged_install_plan(&client, &plan_dis_diff, &InstallExecutionOptions::default(), None, &status).unwrap_err();
        assert!(err_dis_default.contains("bản tắt"), "Got: {}", err_dis_default);
        assert!(gd_fab.join("mods/coolmod-1.0.0.jar.disabled").is_file());

        let out_dis_ok = execute_staged_install_plan(
            &client,
            &plan_dis_diff,
            &InstallExecutionOptions {
                replace_existing_same_mod_id: true,
                replace_existing_filename: false,
                ..Default::default()
            },
            None,
            &status,
        )
        .unwrap();
        assert!(!gd_fab.join("mods/coolmod-1.0.0.jar.disabled").exists());
        assert!(gd_fab.join("mods/coolmod-1.0.1.jar").is_file());
        assert_eq!(out_dis_ok.replaced_files, vec!["coolmod-1.0.0.jar.disabled".to_string()]);

        // 3c. Disabled same-mod_id with SAME base filename (`coolmod-1.0.1.jar.disabled` vs `coolmod-1.0.1.jar`):
        // requires `replace_existing_filename = true` as well
        fs::rename(gd_fab.join("mods/coolmod-1.0.1.jar"), gd_fab.join("mods/coolmod-1.0.1.jar.disabled")).unwrap();
        let plan_dis_same = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::Mod, "coolmod", "CoolMod", &main_ver, &main_file_v2, &cfg, &inst_fab, None,
        ).unwrap();
        assert_eq!(plan_dis_same.existing_same_filename, vec!["coolmod-1.0.1.jar.disabled".to_string()]);
        assert!(execute_staged_install_plan(
            &client,
            &plan_dis_same,
            &InstallExecutionOptions {
                replace_existing_same_mod_id: true,
                replace_existing_filename: false,
                ..Default::default()
            },
            None,
            &status,
        ).is_err());
        execute_staged_install_plan(
            &client,
            &plan_dis_same,
            &InstallExecutionOptions {
                replace_existing_same_mod_id: true,
                replace_existing_filename: true,
                ..Default::default()
            },
            None,
            &status,
        ).unwrap();
        assert!(!gd_fab.join("mods/coolmod-1.0.1.jar.disabled").exists());
        assert!(gd_fab.join("mods/coolmod-1.0.1.jar").is_file());

        // 4. Incompatible dependency declared in Modrinth JSON blocks install cleanly
        let mut inc_ver = main_ver.clone();
        inc_ver.dependencies.push(CatalogDependency {
            project_id: Some("P7dR8mSH".into()),
            version_id: None,
            file_name: None,
            kind: DependencyKind::Incompatible,
        });
        let inc_plan = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::Mod, "coolmod", "CoolMod", &inc_ver, &main_file_v2, &cfg, &inst_fab, None,
        ).unwrap();
        assert!(!inc_plan.incompatible_conflicts.is_empty());
        assert!(!inc_plan.blocking_errors.is_empty());

        // 5. Java 25 mod on MC 1.21.11 (Java 21) aborts in staging without touching mods/
        let j25_file = CatalogVersionFile {
            url: format!("{}/files/java25.jar", api_base),
            filename: "java25mod-1.0.jar".into(),
            primary: true,
            size: java25_jar.len() as u64,
            file_type: None,
            sha1: None,
            sha512: Some(crate::mojang::sha512_bytes_hex(&java25_jar)),
        };
        let j25_ver = CatalogVersion {
            id: "VJ25".into(),
            project_id: "J25".into(),
            author_id: None,
            featured: false,
            name: "Java25Mod".into(),
            version_number: "1.0.0".into(),
            version_type: "release".into(),
            date_published: "2026-01-01".into(),
            downloads: 1,
            game_versions: vec!["1.21.11".into()],
            loaders: vec!["fabric".into()],
            files: vec![j25_file.clone()],
            dependencies: vec![],
        };
        let j25_plan = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::Mod, "java25mod", "Java25Mod", &j25_ver, &j25_file, &cfg, &inst_fab, None,
        ).unwrap();
        let err_j25 = execute_staged_install_plan(&client, &j25_plan, &InstallExecutionOptions::default(), None, &status).unwrap_err();
        assert!(err_j25.contains("Java 25"), "Got: {}", err_j25);
        assert!(!gd_fab.join("mods/java25mod-1.0.jar").exists());

        // 6. ResourcePack & Shader work on Vanilla without loader requirement; Shader warns missing Iris/Oculus
        let rp_file = CatalogVersionFile {
            url: format!("{}/files/rp.zip", api_base),
            filename: "rp.zip".into(),
            primary: true,
            size: rp_zip.len() as u64,
            file_type: None,
            sha1: None,
            sha512: Some(crate::mojang::sha512_bytes_hex(&rp_zip)),
        };
        let rp_ver = CatalogVersion {
            id: "VRP".into(),
            project_id: "RP1".into(),
            author_id: None,
            featured: true,
            name: "Pack".into(),
            version_number: "1.0".into(),
            version_type: "release".into(),
            date_published: "2026-01-01".into(),
            downloads: 1,
            game_versions: vec!["1.20.1".into()],
            loaders: vec!["minecraft".into()],
            files: vec![rp_file.clone()],
            dependencies: vec![],
        };
        let rp_plan = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::ResourcePack, "rp", "RP", &rp_ver, &rp_file, &cfg, &inst_van, None,
        ).unwrap();
        assert!(rp_plan.compat.compatible);
        execute_staged_install_plan(&client, &rp_plan, &InstallExecutionOptions::default(), None, &status).unwrap();
        assert!(gd_van.join("resourcepacks/rp.zip").is_file());

        let sh_file = CatalogVersionFile {
            url: format!("{}/files/shader.zip", api_base),
            filename: "shader.zip".into(),
            primary: true,
            size: shader_zip.len() as u64,
            file_type: None,
            sha1: None,
            sha512: Some(crate::mojang::sha512_bytes_hex(&shader_zip)),
        };
        let sh_ver = CatalogVersion {
            id: "VSH".into(),
            project_id: "SH1".into(),
            author_id: None,
            featured: true,
            name: "Shader".into(),
            version_number: "1.0".into(),
            version_type: "release".into(),
            date_published: "2026-01-01".into(),
            downloads: 1,
            game_versions: vec!["1.21.11".into()],
            loaders: vec!["iris".into()],
            files: vec![sh_file.clone()],
            dependencies: vec![],
        };
        let sh_plan = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::Shader, "shader", "Shader", &sh_ver, &sh_file, &cfg, &inst_van, None,
        ).unwrap();
        assert!(sh_plan.compat.compatible);
        assert!(sh_plan.warnings.iter().any(|w| w.contains("Iris") && w.contains("KHÔNG tự đổi loader")));
        execute_staged_install_plan(&client, &sh_plan, &InstallExecutionOptions::default(), None, &status).unwrap();
        assert!(gd_van.join("shaderpacks/shader.zip").is_file());

        // 7. Modpack into populated instance warns and requires confirmation
        let mp_file = CatalogVersionFile {
            url: format!("{}/files/pack.mrpack", api_base),
            filename: "pack.mrpack".into(),
            primary: true,
            size: 0,
            file_type: None,
            sha1: None,
            sha512: None,
        };
        let mp_ver = CatalogVersion {
            id: "VMP".into(),
            project_id: "MP1".into(),
            author_id: None,
            featured: true,
            name: "Modpack".into(),
            version_number: "1.0".into(),
            version_type: "release".into(),
            date_published: "2026-01-01".into(),
            downloads: 1,
            game_versions: vec!["1.21.11".into()],
            loaders: vec!["fabric".into()],
            files: vec![mp_file.clone()],
            dependencies: vec![],
        };
        let mp_plan = catalog_store::build_install_plan_for_version_with_base(
            &client, &api_base, ContentKind::Modpack, "pack", "Modpack", &mp_ver, &mp_file, &cfg, &inst_pop, None,
        ).unwrap();
        assert!(mp_plan.requires_new_instance_or_confirm);
        assert!(mp_plan.modpack_populated_warning.as_deref().unwrap().contains("saves/"));
        assert!(execute_staged_install_plan(&client, &mp_plan, &InstallExecutionOptions::default(), None, &status).is_err());

        stop.store(true, Ordering::SeqCst);
        let _ = srv.join();
        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    #[ignore]
    fn live_modrinth_catalog_search_pagination_and_sodium_versions() {
        let base = std::env::temp_dir().join(format!("vn_live_modrinth_store_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let client = crate::mojang::build_http_client(20).unwrap();

        // 1. Live /v2/search with empty query, default unbound browse, pagination page 1 & page 2
        let q_p1 = SearchCatalogQuery {
            query: String::new(),
            kind: Some(ContentKind::Mod),
            sort: CatalogSort::Downloads,
            limit: 10,
            offset: 0,
            ..Default::default()
        };
        let q_p2 = SearchCatalogQuery {
            offset: 10,
            ..q_p1.clone()
        };
        let p1 = fetch_catalog_page(&client, &q_p1, None).expect("live search page 1");
        let p2 = fetch_catalog_page(&client, &q_p2, None).expect("live search page 2");
        assert!(p1.total_hits > 1000, "Expected large public Modrinth catalog, got total_hits={}", p1.total_hits);
        assert_eq!(p1.hits.len(), 10);
        assert_eq!(p2.hits.len(), 10);
        let ids1: HashSet<String> = p1.hits.iter().map(|h| h.project_id.clone()).collect();
        let ids2: HashSet<String> = p2.hits.iter().map(|h| h.project_id.clone()).collect();
        assert!(ids1.is_disjoint(&ids2), "Page 1 and Page 2 must not overlap: {:?} vs {:?}", ids1, ids2);
        println!(
            "[LIVE] /v2/search total_hits={} page1_first={} page2_first={}",
            p1.total_hits, p1.hits[0].slug, p2.hits[0].slug
        );

        // 2. Live /v2/project/sodium + /members
        let detail = fetch_project_detail(&client, "sodium", None).expect("live sodium detail");
        assert_eq!(detail.slug, "sodium");
        assert!(!detail.body.is_empty());
        assert!(!detail.authors.is_empty());
        println!(
            "[LIVE] /v2/project/sodium title='{}' authors={} downloads={} icon={:?}",
            detail.title,
            detail.authors.len(),
            detail.downloads,
            detail.icon_url
        );

        // 3. Live /v2/project/sodium/version?include_changelog=false + file/dependency inspection
        let versions = fetch_project_versions_detailed(
            &client,
            "sodium",
            Some(&["fabric".to_string()]),
            Some(&["1.21.11".to_string()]),
            None,
        )
        .expect("live sodium versions");
        assert!(!versions.is_empty());
        let first_ver = &versions[0];
        let prim = first_ver.primary_file().expect("sodium primary file");
        assert!(prim.size > 0);
        assert!(prim.sha512.is_some() && prim.sha1.is_some());
        println!(
            "[LIVE] /v2/project/sodium/version count={} first='{}' file='{}' size={} deps={}",
            versions.len(),
            first_ver.version_number,
            prim.filename,
            prim.size,
            first_ver.dependencies.len()
        );

        // 4. Live tags + icon cache + build_install_plan_for_version
        let tags = fetch_modrinth_tags(&client, Some(&base), None);
        assert!(!tags.from_fallback);
        assert!(!tags.categories_for(ContentKind::Mod).is_empty());
        assert!(!tags.release_game_versions().is_empty());

        if let Some(ref icon_url) = detail.icon_url {
            let icon_cache = CatalogIconCache::new(Some(CatalogIconCache::shared_icon_cache_dir(&base)), 32);
            let bytes = icon_cache.get_or_fetch_bytes(&client, icon_url);
            assert!(bytes.is_some(), "Expected live icon bytes from {}", icon_url);
            let rgba = icon_cache
                .get_or_fetch_rgba(&client, icon_url)
                .unwrap_or_else(|| panic!("Expected live RGBA decode (including .webp/.jpg/.png) for {}", icon_url));
            assert!(rgba.width > 0 && rgba.height > 0);
            assert_eq!(rgba.rgba.len(), (rgba.width * rgba.height * 4) as usize);
            println!("[LIVE] icon decoded RGBA {}x{} from {}", rgba.width, rgba.height, icon_url);
        }

        let mut cfg = crate::config::LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let inst = crate::config::InstanceConfig::new("LiveTest", "1.21.11", crate::config::ModLoader::Fabric);
        let plan = build_install_plan_for_version(
            &client,
            ContentKind::Mod,
            &detail.slug,
            &detail.title,
            first_ver,
            prim,
            &cfg,
            &inst,
            None,
        )
        .expect("live build_install_plan_for_version");
        assert!(plan.compat.compatible);
        assert!(plan.blocking_errors.is_empty());
        println!(
            "[LIVE] sodium plan ok: required_deps={} optional_deps={} incompatible={}",
            plan.required_to_install.len(),
            plan.optional_deps.len(),
            plan.incompatible_conflicts.len()
        );

        // 5. Live /v2/project/iris/version?include_changelog=false to verify non-empty Required dependency plan (sodium)
        let iris_versions = fetch_project_versions_detailed(
            &client,
            "iris",
            Some(&["fabric".to_string()]),
            Some(&["1.21.11".to_string()]),
            None,
        )
        .expect("live iris versions");
        assert!(!iris_versions.is_empty());
        let iris_rel = filter_catalog_versions(&iris_versions, Some("1.21.11"), Some("fabric"), Some(&[ReleaseChannel::Release]))
            .into_iter()
            .next()
            .unwrap_or(&iris_versions[0]);
        let iris_prim = iris_rel.primary_file().expect("iris primary file");
        let iris_plan = build_install_plan_for_version(
            &client,
            ContentKind::Mod,
            "iris",
            "Iris Shaders",
            iris_rel,
            iris_prim,
            &cfg,
            &inst,
            None,
        )
        .expect("live iris install plan");
        assert!(iris_plan.compat.compatible);
        assert!(!iris_plan.required_to_install.is_empty(), "Iris must resolve required dependency (Sodium/Fabric API)");
        println!(
            "[LIVE] iris '{}' file='{}' resolved required_deps={:?}",
            iris_rel.version_number,
            iris_prim.filename,
            iris_plan.required_to_install.iter().map(|d| (&d.project_id, d.slug.as_deref(), d.resolved_version_number.as_deref())).collect::<Vec<_>>()
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn test_mod_install_matrix_client_side_gameplay_library_missing_dep_wrong_loader_dup_and_unknown_meta() {
        let base = std::env::temp_dir().join(format!("vn_mod_matrix_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let gd_fab = base.join("inst_fabric");
        fs::create_dir_all(gd_fab.join("mods")).unwrap();

        let mut cfg = crate::config::LauncherConfig::default();
        cfg.custom_data_dir = base.to_string_lossy().to_string();
        let inst_fab = crate::config::InstanceConfig::new("Fabric Test", "1.21.11", crate::config::ModLoader::Fabric);
        let inst_van = crate::config::InstanceConfig::new("Vanilla Test", "1.21.11", crate::config::ModLoader::Vanilla);

        // Helper to build minimal JARs
        let make_jar = |name: &str, entry_name: Option<&str>, entry_body: Option<&str>| -> PathBuf {
            let p = base.join("src_jars").join(name);
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            let f = fs::File::create(&p).unwrap();
            let mut zw = zip::ZipWriter::new(f);
            let opts = zip::write::SimpleFileOptions::default();
            if let (Some(en), Some(eb)) = (entry_name, entry_body) {
                zw.start_file(en, opts).unwrap();
                zw.write_all(eb.as_bytes()).unwrap();
            } else {
                zw.start_file("META-INF/MANIFEST.MF", opts).unwrap();
                zw.write_all(b"Manifest-Version: 1.0\r\n").unwrap();
            }
            zw.finish().unwrap();
            p
        };

        // 1. Client-side mod (minimap/HUD), 2. Gameplay mod, 3. Library mod, 4. Unknown-metadata JAR, 5. Wrong-loader Forge JAR
        let client_jar = make_jar(
            "xaeros-minimap-client.jar",
            Some("fabric.mod.json"),
            Some(r#"{"schemaVersion":1,"id":"xaerominimap","version":"25.0.0","environment":"client"}"#),
        );
        let gameplay_jar = make_jar(
            "waystones-gameplay.jar",
            Some("fabric.mod.json"),
            Some(r#"{"schemaVersion":1,"id":"waystones","version":"1.0.0"}"#),
        );
        let lib_jar = make_jar(
            "cloth-config-lib.jar",
            Some("fabric.mod.json"),
            Some(r#"{"schemaVersion":1,"id":"cloth-config","version":"15.0.0"}"#),
        );
        let unknown_meta_jar = make_jar("custom-untagged.jar", None, None);
        let forge_jar = make_jar(
            "forge-only-mod.jar",
            Some("META-INF/mods.toml"),
            Some("modLoader=\"javafml\"\n[[mods]]\nmodId=\"forgeonly\"\nversion=\"1.0.0\"\n"),
        );
        let installer_jar = make_jar(
            "fabric-installer-1.0.1.jar",
            Some("install_profile.json"),
            Some("{}"),
        );

        let rep = import_local_files(
            ContentKind::Mod,
            &[client_jar.clone(), gameplay_jar, lib_jar, unknown_meta_jar, forge_jar, installer_jar],
            &gd_fab,
            &inst_fab,
        );
        // Client-side, gameplay, library, and unknown-metadata JAR are all imported cleanly; Forge mod warns/skips/reports clearly without changing loader
        assert!(rep.added.iter().any(|a| a == "xaeros-minimap-client.jar"));
        assert!(rep.added.iter().any(|a| a == "waystones-gameplay.jar"));
        assert!(rep.added.iter().any(|a| a == "cloth-config-lib.jar"));
        assert!(rep.added.iter().any(|a| a == "custom-untagged.jar"));
        assert!(!rep.added.iter().any(|a| a == "fabric-installer-1.0.1.jar"));
        assert!(rep.errors.iter().any(|e| e.contains("bộ cài đặt/client riêng")));

        // 6. Duplicate re-import must be skipped without overwriting
        let dup_rep = import_local_files(ContentKind::Mod, &[client_jar.clone()], &gd_fab, &inst_fab);
        assert!(dup_rep.added.is_empty());
        assert_eq!(dup_rep.skipped.len(), 1);

        // 7. Vanilla instance must skip .jar and never auto-switch loader
        let van_rep = import_local_files(ContentKind::Mod, &[client_jar], &base.join("inst_vanilla"), &inst_van);
        assert!(van_rep.added.is_empty());
        assert_eq!(van_rep.skipped.len(), 1);

        // 8. Modrinth version with missing metadata (empty loaders + empty game_versions) must warn, NOT block download
        let unknown_ver = CatalogVersion {
            id: "v_unk".into(),
            project_id: "proj_unk".into(),
            author_id: Some("u1".into()),
            version_number: "1.0.0".into(),
            name: "Unknown Meta Mod".into(),
            version_type: "release".into(),
            featured: true,
            date_published: "2026-01-01T00:00:00Z".into(),
            downloads: 10,
            loaders: vec![],
            game_versions: vec![],
            dependencies: vec![],
            files: vec![CatalogVersionFile {
                url: "https://example.com/unk.jar".into(),
                filename: "unk.jar".into(),
                primary: true,
                size: 1234,
                file_type: None,
                sha512: None,
                sha1: None,
            }],
        };
        let compat_unk = evaluate_version_compat_for_instance(
            ContentKind::Mod,
            &unknown_ver,
            &unknown_ver.files[0],
            &cfg,
            &inst_fab,
        );
        assert!(compat_unk.compatible, "Missing metadata must still allow download for user check");
        assert!(!compat_unk.warnings.is_empty());

        // 9. Missing required dependency in Modrinth plan must block with clear Vietnamese reason
        let missing_dep_ver = CatalogVersion {
            id: "v_miss".into(),
            project_id: "proj_miss".into(),
            author_id: Some("u1".into()),
            version_number: "1.0.0".into(),
            name: "Needs Missing Dep".into(),
            version_type: "release".into(),
            featured: true,
            date_published: "2026-01-01T00:00:00Z".into(),
            downloads: 10,
            loaders: vec!["fabric".into()],
            game_versions: vec!["1.21.11".into()],
            dependencies: vec![CatalogDependency {
                project_id: Some("nonexistent-dep-id".into()),
                version_id: None,
                file_name: None,
                kind: DependencyKind::Required,
            }],
            files: vec![CatalogVersionFile {
                url: "https://example.com/needsdep.jar".into(),
                filename: "needsdep.jar".into(),
                primary: true,
                size: 1234,
                file_type: None,
                sha512: None,
                sha1: None,
            }],
        };
        let client = Client::builder().timeout(Duration::from_secs(2)).build().unwrap();
        let plan_miss = build_install_plan_for_version_with_base(
            &client,
            "http://127.0.0.1:9/v2",
            ContentKind::Mod,
            "needs-dep",
            "Needs Dep",
            &missing_dep_ver,
            &missing_dep_ver.files[0],
            &cfg,
            &inst_fab,
            None,
        )
        .expect("plan builds with blocking error rather than crashing");
        assert!(!plan_miss.blocking_errors.is_empty(), "Missing required dependency must surface clear blocking error");

        let _ = fs::remove_dir_all(&base);
    }
}
