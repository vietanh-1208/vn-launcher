use crate::config::{InstanceConfig, LauncherConfig};
use crate::modrinth::{
    build_local_mod_index, check_filename_collision_in_dir, evaluate_version_compat_for_instance,
    is_safe_flat_filename, CatalogDependency, CatalogProjectHit, CatalogSearchPage, CatalogSort,
    CatalogVersion, CatalogVersionFile, ContentKind, DependencyKind, InstallPlan,
    PlannedDependencyItem, ProjectDetail, SearchCatalogQuery,
};
use reqwest::blocking::Client;
use serde::Deserialize;
use std::collections::{HashSet, VecDeque};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, OnceLock};
use std::time::Duration;

fn cf_live_client(fallback: &Client) -> &Client {
    static CF_HTTP1_CLIENT: OnceLock<Option<Client>> = OnceLock::new();
    CF_HTTP1_CLIENT
        .get_or_init(|| {
            Client::builder()
                .http1_only()
                .timeout(Duration::from_secs(15))
                .build()
                .ok()
        })
        .as_ref()
        .unwrap_or(fallback)
}

pub const CURSEFORGE_API_BASE: &str = "https://api.curseforge.com/v1";
pub const CURSEFORGE_GAME_MINECRAFT: u32 = 432;
pub const DEFAULT_CURSEFORGE_API_KEY: &str =
    "$2a$10$.oHBnwLdyw9hY4Kwwrprs.IufeQEqfJ66QUyY.uA8Gau/sp.IYzQu";

pub fn resolve_curseforge_api_key() -> String {
    if let Ok(env_key) = std::env::var("VN_CURSEFORGE_API_KEY") {
        let trimmed = env_key.trim();
        if !trimmed.is_empty() {
            return trimmed.to_string();
        }
    }
    DEFAULT_CURSEFORGE_API_KEY.to_string()
}

pub fn class_id_for_kind(kind: ContentKind) -> u32 {
    match kind {
        ContentKind::Mod => 6,
        ContentKind::ResourcePack => 12,
        ContentKind::Modpack => 4471,
        ContentKind::Shader => 6552,
    }
}

pub fn mod_loader_type_for_slug(loader: &str) -> Option<u32> {
    match loader.trim().to_ascii_lowercase().as_str() {
        "forge" => Some(1),
        "fabric" => Some(4),
        "quilt" => Some(5),
        "neoforge" => Some(6),
        _ => None,
    }
}

fn sort_field_for_catalog(sort: CatalogSort) -> u32 {
    match sort {
        CatalogSort::Relevance => 1, // Featured
        CatalogSort::Downloads => 6, // TotalDownloads
        CatalogSort::Follows => 2,   // Popularity
        CatalogSort::Updated => 3,   // LastUpdated
        CatalogSort::Newest => 11,   // ReleasedDate
    }
}

fn percent_encode_component(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    for b in raw.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(b as char);
            }
            b' ' => out.push_str("%20"),
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

fn de_null_default<'de, D, T>(deserializer: D) -> Result<T, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Default + serde::Deserialize<'de>,
{
    Ok(Option::<T>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Debug, Deserialize)]
struct CfSearchResponse {
    #[serde(default, deserialize_with = "de_null_default")]
    data: Vec<CfMod>,
    #[serde(default, deserialize_with = "de_null_default")]
    pagination: CfPagination,
}

#[derive(Debug, Default, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfPagination {
    #[serde(default, deserialize_with = "de_null_default")]
    index: u32,
    #[serde(default, deserialize_with = "de_null_default")]
    page_size: u32,
    #[serde(default, deserialize_with = "de_null_default")]
    total_count: u32,
}

#[derive(Debug, Deserialize)]
struct CfSingleModResponse {
    data: CfMod,
}

#[derive(Debug, Deserialize)]
struct CfDescriptionResponse {
    #[serde(default, deserialize_with = "de_null_default")]
    data: String,
}

#[derive(Debug, Deserialize)]
struct CfFilesResponse {
    #[serde(default, deserialize_with = "de_null_default")]
    data: Vec<CfFile>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfMod {
    id: u64,
    #[serde(default, deserialize_with = "de_null_default")]
    slug: String,
    #[serde(default, deserialize_with = "de_null_default")]
    name: String,
    #[serde(default, deserialize_with = "de_null_default")]
    summary: String,
    #[serde(default, deserialize_with = "de_null_default")]
    download_count: u64,
    #[serde(default, deserialize_with = "de_null_default")]
    thumbs_up_count: u64,
    #[serde(default)]
    logo: Option<CfLogo>,
    #[serde(default, deserialize_with = "de_null_default")]
    authors: Vec<CfAuthor>,
    #[serde(default, deserialize_with = "de_null_default")]
    categories: Vec<CfCategory>,
    #[serde(default, deserialize_with = "de_null_default")]
    latest_files_indexes: Vec<CfFileIndex>,
    #[serde(default)]
    links: Option<CfLinks>,
    #[serde(default, deserialize_with = "de_null_default")]
    date_modified: String,
}

#[derive(Debug, Deserialize)]
struct CfLogo {
    #[serde(default, deserialize_with = "de_null_default")]
    url: String,
    #[serde(default, rename = "thumbnailUrl", deserialize_with = "de_null_default")]
    thumbnail_url: String,
}

#[derive(Debug, Deserialize)]
struct CfAuthor {
    #[serde(default, deserialize_with = "de_null_default")]
    name: String,
}

#[derive(Debug, Deserialize)]
struct CfCategory {
    #[serde(default, deserialize_with = "de_null_default")]
    name: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfFileIndex {
    #[serde(default, deserialize_with = "de_null_default")]
    game_version: String,
    #[serde(default)]
    mod_loader: Option<u32>,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfLinks {
    #[serde(default, deserialize_with = "de_null_default")]
    website_url: String,
    #[serde(default, deserialize_with = "de_null_default")]
    source_url: String,
    #[serde(default, deserialize_with = "de_null_default")]
    issues_url: String,
    #[serde(default, deserialize_with = "de_null_default")]
    wiki_url: String,
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfFile {
    id: u64,
    #[serde(default, deserialize_with = "de_null_default")]
    mod_id: u64,
    #[serde(default, deserialize_with = "de_null_default")]
    display_name: String,
    #[serde(default, deserialize_with = "de_null_default")]
    file_name: String,
    #[serde(default, deserialize_with = "de_null_default")]
    release_type: u32,
    #[serde(default, deserialize_with = "de_null_default")]
    file_date: String,
    #[serde(default, deserialize_with = "de_null_default")]
    file_length: u64,
    #[serde(default, deserialize_with = "de_null_default")]
    download_count: u64,
    #[serde(default)]
    download_url: Option<String>,
    #[serde(default, deserialize_with = "de_null_default")]
    game_versions: Vec<String>,
    #[serde(default, deserialize_with = "de_null_default")]
    hashes: Vec<CfHash>,
    #[serde(default, deserialize_with = "de_null_default")]
    dependencies: Vec<CfDependency>,
}

#[derive(Debug, Deserialize)]
struct CfHash {
    #[serde(default, deserialize_with = "de_null_default")]
    value: String,
    #[serde(default, deserialize_with = "de_null_default")]
    algo: u32, // 1 = Sha1, 2 = Md5
}

#[derive(Debug, Deserialize)]
#[serde(rename_all = "camelCase")]
struct CfDependency {
    #[serde(default, deserialize_with = "de_null_default")]
    mod_id: u64,
    #[serde(default, deserialize_with = "de_null_default")]
    relation_type: u32, // 1 EmbeddedLibrary, 2 Optional, 3 Required, 4 Tool, 5 Incompatible, 6 Include
}

fn loader_name_from_id(id: u32) -> Option<&'static str> {
    match id {
        1 => Some("forge"),
        4 => Some("fabric"),
        5 => Some("quilt"),
        6 => Some("neoforge"),
        _ => None,
    }
}

fn strip_simple_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => {
                in_tag = false;
                if !out.ends_with(' ') && !out.ends_with('\n') {
                    out.push(' ');
                }
            }
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    out.replace("&nbsp;", " ")
        .replace("&amp;", "&")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&quot;", "\"")
        .trim()
        .to_string()
}

fn check_cancel(cancel: Option<&Arc<AtomicBool>>) -> Result<(), String> {
    if cancel.is_some_and(|c| c.load(Ordering::SeqCst)) {
        Err("Đã huỷ yêu cầu tải từ CurseForge.".to_string())
    } else {
        Ok(())
    }
}

fn cf_get_json<T: for<'de> Deserialize<'de>>(
    client: &Client,
    api_key: &str,
    url: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<T, String> {
    check_cancel(cancel)?;
    let resp = client
        .get(url)
        .header("x-api-key", api_key)
        .header("Accept", "application/json")
        .header("User-Agent", "VN-Launcher/2.6.1")
        .timeout(Duration::from_secs(15))
        .send()
        .map_err(|e| format!("Không thể kết nối CurseForge API: {}", e))?;
    check_cancel(cancel)?;
    let status = resp.status();
    if status.as_u16() == 403 {
        return Err("CurseForge API từ chối khoá API (HTTP 403).".to_string());
    }
    if status.as_u16() == 429 {
        return Err(
            "CurseForge API đang giới hạn tần suất (HTTP 429) — thử lại sau ít giây.".to_string(),
        );
    }
    if !status.is_success() {
        let snippet = resp.text().unwrap_or_default();
        let trimmed = snippet.trim();
        if trimmed.is_empty() {
            return Err(format!("CurseForge API trả về HTTP {}", status.as_u16()));
        } else {
            let short: String = trimmed.chars().take(180).collect();
            return Err(format!(
                "CurseForge API trả về HTTP {}: {}",
                status.as_u16(),
                short
            ));
        }
    }
    let body = resp
        .text()
        .map_err(|e| format!("Lỗi đọc phản hồi từ CurseForge: {}", e))?;
    serde_json::from_str::<T>(&body)
        .map_err(|e| format!("Lỗi đọc dữ liệu JSON từ CurseForge: {}", e))
}

fn cf_mod_to_hit(m: CfMod, kind: ContentKind) -> CatalogProjectHit {
    let icon_url = m
        .logo
        .as_ref()
        .map(|l| {
            if !l.thumbnail_url.trim().is_empty() {
                l.thumbnail_url.clone()
            } else {
                l.url.clone()
            }
        })
        .filter(|s| !s.trim().is_empty());
    let author = m
        .authors
        .first()
        .map(|a| a.name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "CurseForge".to_string());
    let mut loaders: Vec<String> = Vec::new();
    let mut versions: Vec<String> = Vec::new();
    for idx in &m.latest_files_indexes {
        if !idx.game_version.trim().is_empty() && !versions.contains(&idx.game_version) {
            versions.push(idx.game_version.clone());
        }
        if let Some(lid) = idx.mod_loader {
            if let Some(lname) = loader_name_from_id(lid) {
                let s = lname.to_string();
                if !loaders.contains(&s) {
                    loaders.push(s);
                }
            }
        }
    }
    let mut categories: Vec<String> = m
        .categories
        .into_iter()
        .map(|c| c.name)
        .filter(|s| !s.trim().is_empty())
        .collect();
    for l in loaders {
        if !categories.iter().any(|c| c.eq_ignore_ascii_case(&l)) {
            categories.push(l);
        }
    }
    let slug = if m.slug.trim().is_empty() {
        m.id.to_string()
    } else {
        m.slug
    };
    CatalogProjectHit {
        project_id: m.id.to_string(),
        project_type: kind.project_type().to_string(),
        slug,
        title: m.name,
        description: m.summary,
        author,
        downloads: m.download_count,
        follows: m.thumbs_up_count,
        icon_url,
        categories: categories.clone(),
        display_categories: categories,
        versions,
        client_side: "unknown".to_string(),
        server_side: "unknown".to_string(),
        date_modified: m.date_modified,
        ..Default::default()
    }
}

pub fn search_curseforge_mods_with_base(
    client: &Client,
    api_base: &str,
    api_key: &str,
    query: &SearchCatalogQuery,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<CatalogSearchPage, String> {
    let kind = query.kind.unwrap_or(ContentKind::Mod);
    let class_id = class_id_for_kind(kind);
    let page_size = query.limit.clamp(1, 50);
    let sort_field = sort_field_for_catalog(query.sort);
    let mut req_url = format!(
        "{}/mods/search?gameId={}&classId={}&sortField={}&sortOrder=desc&index={}&pageSize={}",
        api_base.trim_end_matches('/'),
        CURSEFORGE_GAME_MINECRAFT,
        class_id,
        sort_field,
        query.offset,
        page_size
    );
    if !query.query.trim().is_empty() {
        req_url.push_str("&searchFilter=");
        req_url.push_str(&percent_encode_component(query.query.trim()));
    }
    let mc_ver = if query.fit_instance {
        query.instance_mc_version.as_deref().or(query.mc_version.as_deref())
    } else {
        query.mc_version.as_deref()
    };
    if let Some(gv) = mc_ver {
        if !gv.trim().is_empty() {
            req_url.push_str("&gameVersion=");
            req_url.push_str(&percent_encode_component(gv.trim()));
        }
    }
    if kind == ContentKind::Mod {
        let ldr_opt = if query.fit_instance {
            query.instance_loader.as_deref().or(query.loader.as_deref())
        } else {
            query.loader.as_deref()
        };
        if let Some(ldr) = ldr_opt {
            if let Some(lid) = mod_loader_type_for_slug(ldr) {
                req_url.push_str(&format!("&modLoaderType={}", lid));
            }
        }
    }

    let parsed: CfSearchResponse = cf_get_json(client, api_key, &req_url, cancel)?;
    let hits = parsed
        .data
        .into_iter()
        .map(|m| cf_mod_to_hit(m, kind))
        .collect();
    Ok(CatalogSearchPage {
        hits,
        offset: parsed.pagination.index,
        limit: if parsed.pagination.page_size > 0 {
            parsed.pagination.page_size
        } else {
            page_size
        },
        total_hits: parsed.pagination.total_count,
    })
}

pub fn search_curseforge_mods(
    client: &Client,
    query: &SearchCatalogQuery,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<CatalogSearchPage, String> {
    let key = resolve_curseforge_api_key();
    search_curseforge_mods_with_base(cf_live_client(client), CURSEFORGE_API_BASE, &key, query, cancel)
}

pub fn fetch_curseforge_mod_detail_with_base(
    client: &Client,
    api_base: &str,
    api_key: &str,
    mod_id: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<ProjectDetail, String> {
    let mod_url = format!("{}/mods/{}", api_base.trim_end_matches('/'), mod_id.trim());
    let single: CfSingleModResponse = cf_get_json(client, api_key, &mod_url, cancel)?;
    let m = single.data;

    let desc_url = format!(
        "{}/mods/{}/description",
        api_base.trim_end_matches('/'),
        mod_id.trim()
    );
    let body = cf_get_json::<CfDescriptionResponse>(client, api_key, &desc_url, cancel)
        .map(|d| strip_simple_html(&d.data))
        .unwrap_or_else(|_| m.summary.clone());

    let icon_url = m
        .logo
        .as_ref()
        .map(|l| {
            if !l.thumbnail_url.trim().is_empty() {
                l.thumbnail_url.clone()
            } else {
                l.url.clone()
            }
        })
        .filter(|s| !s.trim().is_empty());
    let author = m
        .authors
        .first()
        .map(|a| a.name.clone())
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "CurseForge".to_string());
    let categories: Vec<String> = m.categories.into_iter().map(|c| c.name).collect();
    let links = m.links.as_ref();

    Ok(ProjectDetail {
        id: m.id.to_string(),
        slug: if m.slug.is_empty() {
            m.id.to_string()
        } else {
            m.slug
        },
        project_type: "mod".to_string(),
        title: m.name,
        author,
        authors: Vec::new(),
        description: m.summary,
        body,
        icon_url,
        source_url: links.map(|l| l.source_url.clone()).filter(|s| !s.is_empty()),
        issues_url: links.map(|l| l.issues_url.clone()).filter(|s| !s.is_empty()),
        wiki_url: links.map(|l| l.wiki_url.clone()).filter(|s| !s.is_empty()),
        discord_url: None,
        modrinth_url: links
            .map(|l| l.website_url.clone())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| format!("https://www.curseforge.com/projects/{}", m.id)),
        license: None,
        categories,
        additional_categories: Vec::new(),
        loaders: Vec::new(),
        game_versions: Vec::new(),
        gallery: Vec::new(),
        downloads: m.download_count,
        followers: m.thumbs_up_count,
        client_side: "unknown".to_string(),
        server_side: "unknown".to_string(),
        published: String::new(),
        updated: m.date_modified,
    })
}

pub fn fetch_curseforge_mod_detail(
    client: &Client,
    mod_id: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<ProjectDetail, String> {
    let key = resolve_curseforge_api_key();
    fetch_curseforge_mod_detail_with_base(cf_live_client(client), CURSEFORGE_API_BASE, &key, mod_id, cancel)
}

fn cf_file_to_catalog_version(f: CfFile) -> CatalogVersion {
    let mut loaders: Vec<String> = Vec::new();
    let mut game_versions: Vec<String> = Vec::new();
    for gv in f.game_versions {
        let low = gv.trim().to_ascii_lowercase();
        if matches!(low.as_str(), "fabric" | "forge" | "neoforge" | "quilt") {
            if !loaders.contains(&low) {
                loaders.push(low);
            }
        } else if !gv.trim().is_empty() && !game_versions.contains(&gv) {
            game_versions.push(gv);
        }
    }

    let version_type = match f.release_type {
        1 => "release",
        2 => "beta",
        _ => "alpha",
    }
    .to_string();

    let sha1 = f
        .hashes
        .iter()
        .find(|h| h.algo == 1 && !h.value.trim().is_empty())
        .map(|h| h.value.clone());

    let dependencies = f
        .dependencies
        .into_iter()
        .filter_map(|d| {
            let kind = match d.relation_type {
                3 => DependencyKind::Required,
                2 => DependencyKind::Optional,
                5 => DependencyKind::Incompatible,
                1 | 6 => DependencyKind::Embedded,
                _ => return None,
            };
            Some(CatalogDependency {
                project_id: Some(d.mod_id.to_string()),
                version_id: None,
                file_name: None,
                kind,
            })
        })
        .collect();

    let files = if let Some(url) = f.download_url.filter(|u| !u.trim().is_empty()) {
        vec![CatalogVersionFile {
            url,
            filename: f.file_name.clone(),
            primary: true,
            size: f.file_length,
            file_type: None,
            sha512: None,
            sha1,
        }]
    } else {
        Vec::new()
    };

    let version_number = if !f.display_name.trim().is_empty() {
        f.display_name.clone()
    } else {
        f.file_name.clone()
    };

    CatalogVersion {
        id: f.id.to_string(),
        project_id: f.mod_id.to_string(),
        author_id: None,
        version_number,
        name: f.display_name,
        version_type,
        featured: false,
        date_published: f.file_date,
        downloads: f.download_count,
        loaders,
        game_versions,
        dependencies,
        files,
    }
}

pub fn fetch_curseforge_mod_files_with_base(
    client: &Client,
    api_base: &str,
    api_key: &str,
    mod_id: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<CatalogVersion>, String> {
    let url = format!(
        "{}/mods/{}/files?pageSize=50",
        api_base.trim_end_matches('/'),
        mod_id.trim()
    );
    let resp: CfFilesResponse = cf_get_json(client, api_key, &url, cancel)?;
    Ok(resp.data.into_iter().map(cf_file_to_catalog_version).collect())
}

pub fn fetch_curseforge_mod_files(
    client: &Client,
    mod_id: &str,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<Vec<CatalogVersion>, String> {
    let key = resolve_curseforge_api_key();
    fetch_curseforge_mod_files_with_base(cf_live_client(client), CURSEFORGE_API_BASE, &key, mod_id, cancel)
}

pub fn build_curseforge_install_plan_with_base(
    client: &Client,
    api_base: &str,
    api_key: &str,
    kind: ContentKind,
    project_slug: &str,
    project_title: &str,
    version: &CatalogVersion,
    file: &CatalogVersionFile,
    config: &LauncherConfig,
    instance: &InstanceConfig,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<InstallPlan, String> {
    check_cancel(cancel)?;
    if !is_safe_flat_filename(&file.filename) {
        return Err(format!("Tên file tải về không hợp lệ: '{}'", file.filename));
    }
    if file.url.trim().is_empty() {
        return Err(
            "Tác giả trên CurseForge đã khoá tải trực tiếp qua API cho tệp này — hãy tải thủ công trên website CurseForge rồi dùng '+ Thêm file từ máy'.".to_string(),
        );
    }

    let game_dir = config.instance_game_dir(&instance.id);
    let shared_dir = config.shared_dir();
    let compat = evaluate_version_compat_for_instance(kind, version, file, config, instance);
    let mut warnings = compat.warnings.clone();
    let mut blocking_errors = compat.blocking_reasons.clone();

    let target_dir = game_dir.join(kind.folder());
    let mut existing_same_filename = Vec::new();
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
        Default::default()
    };

    let mut required_to_install = Vec::new();
    let mut already_satisfied = Vec::new();
    let mut optional_deps = Vec::new();
    let mut embedded_deps = Vec::new();
    let mut visited: HashSet<String> = HashSet::new();
    visited.insert(version.project_id.clone());

    if kind == ContentKind::Mod && compat.compatible {
        let mut queue: VecDeque<CatalogDependency> = version.dependencies.iter().cloned().collect();
        while let Some(dep) = queue.pop_front() {
            let Some(ref pid) = dep.project_id else { continue };
            match dep.kind {
                DependencyKind::Required => {
                    if !visited.insert(pid.clone()) {
                        continue;
                    }
                    if let Some(m) = local_mods.find_enabled_match(pid, None) {
                        already_satisfied.push(PlannedDependencyItem {
                            project_id: pid.clone(),
                            slug: None,
                            title: format!("CurseForge #{}", pid),
                            kind: DependencyKind::Required,
                            requested_version_id: None,
                            resolved_version_id: None,
                            resolved_version_number: None,
                            resolved_file: None,
                            already_installed_filename: Some(m.filename.clone()),
                            satisfied: true,
                            note: format!("Đã có sẵn trong mods/: {}", m.filename),
                        });
                        continue;
                    }
                    match fetch_curseforge_mod_files_with_base(client, api_base, api_key, pid, cancel) {
                        Ok(vers) => {
                            let target_ldr = instance.loader.modrinth_slug();
                            let matched = vers.into_iter().find(|v| {
                                !v.files.is_empty()
                                    && (v.game_versions.is_empty()
                                        || v.game_versions.iter().any(|g| g == &instance.mc_version))
                                    && (v.loaders.is_empty()
                                        || v.loaders.iter().any(|l| l.eq_ignore_ascii_case(target_ldr)))
                            });
                            if let Some(mv) = matched {
                                let pf = mv.primary_file().cloned();
                                for sub in &mv.dependencies {
                                    if sub.kind == DependencyKind::Required {
                                        queue.push_back(sub.clone());
                                    }
                                }
                                required_to_install.push(PlannedDependencyItem {
                                    project_id: pid.clone(),
                                    slug: Some(mv.project_id.clone()),
                                    title: format!("CurseForge #{} ({})", pid, mv.version_number),
                                    kind: DependencyKind::Required,
                                    requested_version_id: None,
                                    resolved_version_id: Some(mv.id.clone()),
                                    resolved_version_number: Some(mv.version_number.clone()),
                                    resolved_file: pf,
                                    already_installed_filename: None,
                                    satisfied: false,
                                    note: "Bắt buộc — sẽ tự động tải kèm.".to_string(),
                                });
                            } else {
                                blocking_errors.push(format!(
                                    "Không tìm thấy tệp dependency CurseForge #{} tương thích {} / MC {} (hoặc tác giả khoá tải API).",
                                    pid,
                                    instance.loader.label(),
                                    instance.mc_version
                                ));
                            }
                        }
                        Err(e) => {
                            blocking_errors.push(format!(
                                "Không kiểm tra được dependency CurseForge #{}: {}",
                                pid, e
                            ));
                        }
                    }
                }
                DependencyKind::Optional => {
                    optional_deps.push(PlannedDependencyItem {
                        project_id: pid.clone(),
                        slug: None,
                        title: format!("CurseForge #{}", pid),
                        kind: DependencyKind::Optional,
                        requested_version_id: None,
                        resolved_version_id: None,
                        resolved_version_number: None,
                        resolved_file: None,
                        already_installed_filename: None,
                        satisfied: false,
                        note: "Tuỳ chọn — KHÔNG tự cài.".to_string(),
                    });
                }
                DependencyKind::Embedded => {
                    embedded_deps.push(PlannedDependencyItem {
                        project_id: pid.clone(),
                        slug: None,
                        title: format!("CurseForge #{}", pid),
                        kind: DependencyKind::Embedded,
                        requested_version_id: None,
                        resolved_version_id: None,
                        resolved_version_number: None,
                        resolved_file: None,
                        already_installed_filename: None,
                        satisfied: true,
                        note: "Đã tích hợp sẵn bên trong gói mod.".to_string(),
                    });
                }
                DependencyKind::Incompatible => {}
            }
        }
    }

    let instance_java_major = crate::java::recommended_java_major(&instance.mc_version, None);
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
        incompatible_conflicts: Vec::new(),
        existing_same_filename,
        existing_same_mod_id_files: Vec::new(),
        required_java_major: None,
        instance_java_major,
        java_compatible: true,
        optimize_divergence_warning: None,
        modpack_populated_warning: None,
        requires_new_instance_or_confirm: false,
        warnings,
        blocking_errors,
    })
}

pub fn build_curseforge_install_plan(
    client: &Client,
    kind: ContentKind,
    project_slug: &str,
    project_title: &str,
    version: &CatalogVersion,
    file: &CatalogVersionFile,
    config: &LauncherConfig,
    instance: &InstanceConfig,
    cancel: Option<&Arc<AtomicBool>>,
) -> Result<InstallPlan, String> {
    let key = resolve_curseforge_api_key();
    build_curseforge_install_plan_with_base(
        cf_live_client(client),
        CURSEFORGE_API_BASE,
        &key,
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

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{Read, Write};
    use std::net::TcpListener;
    use std::thread;

    #[test]
    fn test_curseforge_search_and_files_mock_with_api_key() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let base = format!("http://127.0.0.1:{}/v1", port);

        let srv = thread::spawn(move || {
            for _ in 0..2 {
                if let Ok((mut stream, _)) = listener.accept() {
                    let mut buf = [0u8; 4096];
                    let n = stream.read(&mut buf).unwrap_or(0);
                    let req = String::from_utf8_lossy(&buf[..n]).to_string();
                    assert!(
                        req.to_ascii_lowercase().contains("x-api-key: test_cf_key"),
                        "Missing x-api-key header: {}",
                        req
                    );
                    let body = if req.contains("/mods/search") {
                        r#"{"data":[{"id":238222,"slug":"jei","name":"Just Enough Items (JEI)","summary":"Item & recipe viewer","downloadCount":250000000,"thumbsUpCount":5000,"authors":[{"name":"mezz"}],"categories":[{"name":"Utility"}],"latestFilesIndexes":[{"gameVersion":"1.21.11","modLoader":4}]}],"pagination":{"index":0,"pageSize":20,"totalCount":1}}"#
                    } else {
                        r#"{"data":[{"id":555001,"modId":238222,"displayName":"jei-1.21.11-fabric.jar","fileName":"jei-1.21.11-fabric.jar","releaseType":1,"fileDate":"2026-02-01T00:00:00Z","fileLength":1200000,"downloadCount":1000,"downloadUrl":"https://edge.forgecdn.net/files/555/1/jei.jar","gameVersions":["1.21.11","Fabric"],"hashes":[{"value":"abc123","algo":1}],"dependencies":[{"modId":306612,"relationType":3}]},{"id":555002,"modId":238222,"displayName":"jei-no-api-dl.jar","fileName":"jei-no-api-dl.jar","releaseType":2,"fileDate":"2026-02-01T00:00:00Z","fileLength":1200000,"downloadCount":10,"downloadUrl":null,"gameVersions":["1.21.11","Fabric"],"hashes":[],"dependencies":[]}]}"#
                    };
                    let resp = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                        body.len(),
                        body
                    );
                    let _ = stream.write_all(resp.as_bytes());
                }
            }
        });

        let client = Client::builder().timeout(Duration::from_secs(5)).build().unwrap();
        let q = SearchCatalogQuery {
            kind: Some(ContentKind::Mod),
            query: "jei".into(),
            mc_version: Some("1.21.11".into()),
            loader: Some("fabric".into()),
            sort: CatalogSort::Downloads,
            offset: 0,
            limit: 20,
            ..Default::default()
        };
        let page = search_curseforge_mods_with_base(&client, &base, "test_cf_key", &q, None).unwrap();
        assert_eq!(page.hits.len(), 1);
        assert_eq!(page.hits[0].project_id, "238222");
        assert_eq!(page.hits[0].title, "Just Enough Items (JEI)");

        let files = fetch_curseforge_mod_files_with_base(&client, &base, "test_cf_key", "238222", None).unwrap();
        assert_eq!(files.len(), 2);
        assert_eq!(files[0].loaders, vec!["fabric".to_string()]);
        assert_eq!(files[0].dependencies.len(), 1);
        assert_eq!(files[0].dependencies[0].kind, DependencyKind::Required);
        assert!(files[1].files.is_empty(), "Null downloadUrl handled cleanly without panic");

        let _ = srv.join();
    }

    #[test]
    fn test_curseforge_null_fields_deserialize_cleanly() {
        let json = r#"{
            "data": [{
                "id": 32274,
                "slug": "journeymap",
                "name": "JourneyMap",
                "summary": null,
                "downloadCount": 200000000,
                "thumbsUpCount": null,
                "logo": {"url": null, "thumbnailUrl": null},
                "authors": [{"name": null}],
                "categories": [{"name": null}],
                "latestFilesIndexes": [{"gameVersion": null, "modLoader": null}],
                "links": {"websiteUrl": "https://www.curseforge.com/minecraft/mc-mods/journeymap", "sourceUrl": null, "issuesUrl": null, "wikiUrl": null},
                "dateModified": null
            }],
            "pagination": {"index": 0, "pageSize": 20, "totalCount": 1}
        }"#;
        let parsed: CfSearchResponse = serde_json::from_str(json).expect("must decode null fields");
        assert_eq!(parsed.data.len(), 1);
        assert_eq!(parsed.data[0].id, 32274);
        assert_eq!(
            parsed.data[0].links.as_ref().unwrap().source_url,
            ""
        );
    }

    #[test]
    #[ignore]
    fn live_curseforge_search_and_detail() {
        let client = Client::builder().timeout(Duration::from_secs(15)).build().unwrap();
        let q = SearchCatalogQuery {
            kind: Some(ContentKind::Mod),
            sort: CatalogSort::Downloads,
            offset: 0,
            limit: 20,
            ..Default::default()
        };
        let page = search_curseforge_mods(&client, &q, None).expect("live search");
        assert!(!page.hits.is_empty());
        let first_id = &page.hits[0].project_id;
        let detail = fetch_curseforge_mod_detail(&client, first_id, None).expect("live detail");
        assert!(!detail.title.is_empty());
        let files = fetch_curseforge_mod_files(&client, first_id, None).expect("live files");
        assert!(!files.is_empty());
    }
}
