//! Accounts: offline (no account) + Microsoft premium sign-in.
//!
//! Microsoft sign-in uses the official OAuth 2.0 *device code* flow:
//!   Microsoft account -> Xbox Live -> XSTS -> Minecraft Services -> profile.
//! It requires YOUR OWN Azure application (client) ID, approved by Mojang
//! for Minecraft Services (https://aka.ms/mce-reviewappid).

use crate::config::generate_offline_uuid;
use reqwest::blocking::Client;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const MS_DEVICE_CODE_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/devicecode";
const MS_TOKEN_URL: &str = "https://login.microsoftonline.com/consumers/oauth2/v2.0/token";
const MS_SCOPE: &str = "XboxLive.signin offline_access";

pub const LIVE_CLIENT_ID: &str = "00000000402b5328";
const LIVE_AUTHORIZE_URL: &str = "https://login.live.com/oauth20_authorize.srf";
const LIVE_TOKEN_URL: &str = "https://login.live.com/oauth20_token.srf";
const LIVE_REDIRECT_URI: &str = "https://login.live.com/oauth20_desktop.srf";
const LIVE_SCOPE: &str = "service::user.auth.xboxlive.com::MBI_SSL";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum AccountKind {
    Offline,
    Microsoft,
    ElyBy,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Account {
    pub id: String,
    pub kind: AccountKind,
    pub username: String,
    pub uuid: String,
    #[serde(default)]
    pub refresh_token: String,
    #[serde(default)]
    pub access_token: String,
    #[serde(default)]
    pub expires_at: u64,
    #[serde(default)]
    pub offline_skin: String,
    #[serde(default)]
    pub auth_provider: String,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("id", &self.id)
            .field("kind", &self.kind)
            .field("username", &self.username)
            .field("uuid", &self.uuid)
            .field("refresh_token", &if self.refresh_token.is_empty() { "" } else { "[REDACTED]" })
            .field("access_token", &if self.access_token.is_empty() { "" } else { "[REDACTED]" })
            .field("expires_at", &self.expires_at)
            .field("auth_provider", &self.auth_provider)
            .finish()
    }
}

impl Account {
    pub fn offline(name: &str) -> Self {
        Self {
            id: format!("offline:{}", name.to_lowercase()),
            kind: AccountKind::Offline,
            username: name.to_string(),
            uuid: generate_offline_uuid(name),
            refresh_token: String::new(),
            access_token: String::new(),
            expires_at: 0,
            offline_skin: String::new(),
            auth_provider: String::new(),
        }
    }

    pub fn kind_label(&self) -> &'static str {
        match self.kind {
            AccountKind::Offline => "Offline",
            AccountKind::Microsoft => "Microsoft (Premium)",
            AccountKind::ElyBy => "Ely.by (Skin & Cape)",
        }
    }
}

/// Stored in %APPDATA%\VNLauncher\accounts.json (NOT in the portable folder,
/// so sharing the launcher folder never leaks your Microsoft login).
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct AccountStore {
    pub accounts: Vec<Account>,
    pub active_id: Option<String>,
}

impl AccountStore {
    pub fn path() -> PathBuf {
        dirs::config_dir()
            .unwrap_or_else(|| PathBuf::from("."))
            .join("VNLauncher")
            .join("accounts.json")
    }

    pub fn load() -> Self {
        fs::read_to_string(Self::path())
            .ok()
            .and_then(|c| serde_json::from_str(&c).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<(), String> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let json = serde_json::to_string_pretty(self).map_err(|e| e.to_string())?;
        fs::write(&path, json).map_err(|e| e.to_string())?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let _ = fs::set_permissions(&path, fs::Permissions::from_mode(0o600));
        }
        Ok(())
    }

    pub fn active(&self) -> Option<&Account> {
        let id = self.active_id.as_ref()?;
        self.accounts.iter().find(|a| &a.id == id)
    }

    pub fn upsert(&mut self, acc: Account, make_active: bool) {
        let id = acc.id.clone();
        if let Some(existing) = self.accounts.iter_mut().find(|a| a.id == id) {
            *existing = acc;
        } else {
            self.accounts.push(acc);
        }
        if make_active || self.active_id.is_none() {
            self.active_id = Some(id);
        }
    }

    pub fn remove(&mut self, id: &str) {
        self.accounts.retain(|a| a.id != id);
        if self.active_id.as_deref() == Some(id) {
            self.active_id = self.accounts.first().map(|a| a.id.clone());
        }
    }
}

pub fn skins_dir() -> PathBuf {
    let dir = dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("VNLauncher")
        .join("skins");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

#[derive(Debug, Clone)]
pub struct DeviceCode {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    pub interval: u64,
    pub expires_in: u64,
}

pub fn request_device_code(client: &Client, client_id: &str) -> Result<DeviceCode, String> {
    let resp = client
        .post(MS_DEVICE_CODE_URL)
        .form(&[("client_id", client_id), ("scope", MS_SCOPE)])
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Không kết nối được Microsoft: {}", e))?;
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    if let Some(err) = v.get("error_description").and_then(|e| e.as_str()) {
        return Err(format!("Microsoft từ chối Client ID: {}", err));
    }
    Ok(DeviceCode {
        device_code: str_field(&v, "device_code")?,
        user_code: str_field(&v, "user_code")?,
        verification_uri: v
            .get("verification_uri")
            .and_then(|x| x.as_str())
            .unwrap_or("https://www.microsoft.com/link")
            .to_string(),
        interval: v.get("interval").and_then(|x| x.as_u64()).unwrap_or(5),
        expires_in: v.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(900),
    })
}

pub enum PollResult {
    Pending,
    SlowDown,
    Success { access_token: String, refresh_token: String },
}

pub fn poll_device_token(client: &Client, client_id: &str, device_code: &str) -> Result<PollResult, String> {
    let resp = client
        .post(MS_TOKEN_URL)
        .form(&[
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
            ("client_id", client_id),
            ("device_code", device_code),
        ])
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Mất kết nối Microsoft: {}", e))?;
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    match v.get("error").and_then(|e| e.as_str()) {
        Some("authorization_pending") => Ok(PollResult::Pending),
        Some("slow_down") => Ok(PollResult::SlowDown),
        Some("expired_token") => Err("Mã đăng nhập đã hết hạn, hãy thử lại.".into()),
        Some("authorization_declined") => Err("Bạn đã từ chối đăng nhập.".into()),
        Some(other) => Err(format!("Lỗi đăng nhập Microsoft: {}", other)),
        None => Ok(PollResult::Success {
            access_token: str_field(&v, "access_token")?,
            refresh_token: v
                .get("refresh_token")
                .and_then(|x| x.as_str())
                .unwrap_or_default()
                .to_string(),
        }),
    }
}

fn refresh_ms_token(client: &Client, client_id: &str, refresh_token: &str) -> Result<(String, String), String> {
    let resp = client
        .post(MS_TOKEN_URL)
        .form(&[
            ("grant_type", "refresh_token"),
            ("client_id", client_id),
            ("refresh_token", refresh_token),
            ("scope", MS_SCOPE),
        ])
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Mất kết nối Microsoft: {}", e))?;
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    if v.get("error").is_some() {
        return Err("Phiên đăng nhập Microsoft đã hết hạn, hãy đăng nhập lại.".into());
    }
    Ok((
        str_field(&v, "access_token")?,
        v.get("refresh_token")
            .and_then(|x| x.as_str())
            .unwrap_or(refresh_token)
            .to_string(),
    ))
}

pub fn live_authorize_url() -> String {
    format!(
        "{}?client_id={}&response_type=code&redirect_uri=https%3A%2F%2Flogin.live.com%2Foauth20_desktop.srf&scope=service%3A%3Auser.auth.xboxlive.com%3A%3AMBI_SSL&prompt=select_account",
        LIVE_AUTHORIZE_URL, LIVE_CLIENT_ID
    )
}

fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(hex) = std::str::from_utf8(&bytes[i + 1..i + 3]) {
                if let Ok(val) = u8::from_str_radix(hex, 16) {
                    out.push(val);
                    i += 3;
                    continue;
                }
            }
        } else if bytes[i] == b'+' {
            out.push(b' ');
            i += 1;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).to_string()
}

pub fn extract_live_code(input: &str) -> Result<String, String> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err("Hãy dán đường link hoặc mã xác thực từ trình duyệt vào ô trên.".into());
    }
    if let Some(q_idx) = trimmed.find('?') {
        let query = &trimmed[q_idx + 1..];
        let query = query.split('#').next().unwrap_or(query);
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "code" && !v.is_empty() {
                    return Ok(percent_decode(v));
                }
            }
        }
        for pair in query.split('&') {
            if let Some((k, v)) = pair.split_once('=') {
                if k == "error_description" || k == "error" {
                    return Err(format!("Microsoft từ chối đăng nhập: {}", percent_decode(v)));
                }
            }
        }
        return Err("Link bạn dán không chứa mã `code=`. Hãy copy toàn bộ link sau khi đăng nhập xong.".into());
    }
    if trimmed.starts_with("http://") || trimmed.starts_with("https://") {
        return Err("Link chưa có mã `code=`. Hãy hoàn tất đăng nhập Microsoft trên trình duyệt trước.".into());
    }
    Ok(trimmed.to_string())
}

pub fn exchange_live_code(client: &Client, input: &str) -> Result<(String, String), String> {
    let code = extract_live_code(input)?;
    let resp = client
        .post(LIVE_TOKEN_URL)
        .form(&[
            ("client_id", LIVE_CLIENT_ID),
            ("code", code.as_str()),
            ("grant_type", "authorization_code"),
            ("redirect_uri", LIVE_REDIRECT_URI),
            ("scope", LIVE_SCOPE),
        ])
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Không kết nối được Microsoft: {}", e))?;
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    if let Some(err) = v.get("error_description").and_then(|e| e.as_str()) {
        return Err(format!("Đăng nhập Microsoft thất bại: {}", err));
    }
    if let Some(err) = v.get("error").and_then(|e| e.as_str()) {
        return Err(format!("Đăng nhập Microsoft thất bại: {}", err));
    }
    Ok((
        str_field(&v, "access_token")?,
        v.get("refresh_token")
            .and_then(|x| x.as_str())
            .unwrap_or_default()
            .to_string(),
    ))
}

fn refresh_live_token(client: &Client, refresh_token: &str) -> Result<(String, String), String> {
    let resp = client
        .post(LIVE_TOKEN_URL)
        .form(&[
            ("client_id", LIVE_CLIENT_ID),
            ("refresh_token", refresh_token),
            ("grant_type", "refresh_token"),
            ("redirect_uri", LIVE_REDIRECT_URI),
            ("scope", LIVE_SCOPE),
        ])
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Mất kết nối Microsoft: {}", e))?;
    let v: Value = resp.json().map_err(|e| e.to_string())?;
    if v.get("error").is_some() {
        return Err("Phiên đăng nhập Microsoft đã hết hạn, hãy đăng nhập lại.".into());
    }
    Ok((
        str_field(&v, "access_token")?,
        v.get("refresh_token")
            .and_then(|x| x.as_str())
            .unwrap_or(refresh_token)
            .to_string(),
    ))
}

/// Microsoft token -> Xbox Live -> XSTS -> Minecraft token -> Minecraft profile
pub fn minecraft_login(client: &Client, ms_access: &str, ms_refresh: &str) -> Result<Account, String> {
    let rps = format!("d={}", ms_access);
    minecraft_login_with_rps(client, &rps, ms_refresh, "azure")
}

pub fn minecraft_login_live(client: &Client, ms_access: &str, ms_refresh: &str) -> Result<Account, String> {
    minecraft_login_with_rps(client, ms_access, ms_refresh, "live")
}

fn minecraft_login_with_rps(
    client: &Client,
    rps_ticket: &str,
    ms_refresh: &str,
    auth_provider: &str,
) -> Result<Account, String> {
    // 1. Xbox Live
    let xbl: Value = client
        .post("https://user.auth.xboxlive.com/user/authenticate")
        .header("Accept", "application/json")
        .json(&json!({
            "Properties": {
                "AuthMethod": "RPS",
                "SiteName": "user.auth.xboxlive.com",
                "RpsTicket": rps_ticket
            },
            "RelyingParty": "http://auth.xboxlive.com",
            "TokenType": "JWT"
        }))
        .send()
        .map_err(|e| format!("Lỗi Xbox Live: {}", e))?
        .json()
        .map_err(|e| format!("Lỗi Xbox Live: {}", e))?;
    let xbl_token = str_field(&xbl, "Token")?;

    // 2. XSTS
    let xsts_resp = client
        .post("https://xsts.auth.xboxlive.com/xsts/authorize")
        .header("Accept", "application/json")
        .json(&json!({
            "Properties": { "SandboxId": "RETAIL", "UserTokens": [xbl_token] },
            "RelyingParty": "rp://api.minecraftservices.com/",
            "TokenType": "JWT"
        }))
        .send()
        .map_err(|e| format!("Lỗi XSTS: {}", e))?;
    let xsts_status = xsts_resp.status();
    let xsts: Value = xsts_resp.json().unwrap_or(Value::Null);
    if !xsts_status.is_success() {
        let code = xsts.get("XErr").and_then(|x| x.as_u64()).unwrap_or(0);
        return Err(match code {
            2148916233 => "Tài khoản Microsoft này chưa có hồ sơ Xbox. Hãy vào xbox.com tạo hồ sơ rồi thử lại.".into(),
            2148916235 => "Xbox Live không hỗ trợ ở khu vực của tài khoản này.".into(),
            2148916236 | 2148916237 => "Tài khoản cần xác minh tuổi trên xbox.com.".into(),
            2148916238 => "Tài khoản trẻ em cần được thêm vào Gia đình Microsoft.".into(),
            _ => format!("Xbox từ chối đăng nhập (mã {}).", code),
        });
    }
    let xsts_token = str_field(&xsts, "Token")?;
    let uhs = xsts
        .pointer("/DisplayClaims/xui/0/uhs")
        .and_then(|x| x.as_str())
        .ok_or("Thiếu thông tin Xbox (uhs)")?
        .to_string();

    // 3. Minecraft Services
    let mc_resp = client
        .post("https://api.minecraftservices.com/authentication/login_with_xbox")
        .json(&json!({ "identityToken": format!("XBL3.0 x={};{}", uhs, xsts_token) }))
        .send()
        .map_err(|e| format!("Lỗi Minecraft Services: {}", e))?;
    if mc_resp.status().as_u16() == 403 {
        return Err("Minecraft Services từ chối Client ID này (403). Client ID của bạn cần được Mojang duyệt tại https://aka.ms/mce-reviewappid".into());
    }
    if !mc_resp.status().is_success() {
        return Err(format!("Minecraft Services lỗi HTTP {}", mc_resp.status()));
    }
    let mc: Value = mc_resp.json().map_err(|e| e.to_string())?;
    let mc_token = str_field(&mc, "access_token")?;
    let expires_in = mc.get("expires_in").and_then(|x| x.as_u64()).unwrap_or(86_400);

    // 4. Profile (also verifies game ownership)
    let prof_resp = client
        .get("https://api.minecraftservices.com/minecraft/profile")
        .bearer_auth(&mc_token)
        .send()
        .map_err(|e| format!("Lỗi lấy hồ sơ Minecraft: {}", e))?;
    if prof_resp.status().as_u16() == 404 {
        return Err("Tài khoản này chưa mua Minecraft: Java Edition.".into());
    }
    let prof: Value = prof_resp.json().map_err(|e| e.to_string())?;
    let uuid = str_field(&prof, "id")?;
    let name = str_field(&prof, "name")?;

    Ok(Account {
        id: format!("ms:{}", uuid),
        kind: AccountKind::Microsoft,
        username: name,
        uuid,
        refresh_token: ms_refresh.to_string(),
        access_token: mc_token,
        expires_at: now_secs() + expires_in,
        offline_skin: String::new(),
        auth_provider: auth_provider.to_string(),
    })
}

/// Refreshes the Minecraft / Ely.by token if needed. Returns true if updated.
pub fn ensure_fresh(client: &Client, client_id: &str, acc: &mut Account) -> Result<bool, String> {
    if acc.kind == AccountKind::Offline {
        return Ok(false);
    }
    if acc.kind == AccountKind::ElyBy {
        return elyby_validate_or_refresh(client, acc);
    }
    if acc.expires_at > now_secs() + 600 && !acc.access_token.is_empty() {
        return Ok(false);
    }
    if acc.auth_provider == "live" || (acc.auth_provider.is_empty() && client_id.trim().is_empty()) {
        let (ms_access, ms_refresh) = refresh_live_token(client, &acc.refresh_token)?;
        *acc = minecraft_login_live(client, &ms_access, &ms_refresh)?;
        return Ok(true);
    }
    if client_id.trim().is_empty() {
        return Err("Thiếu Azure Client ID để làm mới đăng nhập Microsoft (xem tab Tài khoản).".into());
    }
    let (ms_access, ms_refresh) = refresh_ms_token(client, client_id.trim(), &acc.refresh_token)?;
    *acc = minecraft_login(client, &ms_access, &ms_refresh)?;
    Ok(true)
}

pub fn elyby_login(client: &Client, login: &str, password: &str) -> Result<Account, String> {
    let user = login.trim();
    if user.is_empty() || password.is_empty() {
        return Err("Hãy nhập đầy đủ Email/Tên đăng nhập và Mật khẩu Ely.by.".into());
    }
    let client_token = format!("vnlauncher-{}", now_secs());
    let resp = client
        .post("https://authserver.ely.by/auth/authenticate")
        .header("Accept", "application/json")
        .json(&json!({
            "username": user,
            "password": password,
            "clientToken": client_token,
            "requestUser": false
        }))
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Không kết nối được Ely.by: {}", e))?;

    let status = resp.status();
    let v: Value = resp.json().unwrap_or(Value::Null);
    if !status.is_success() {
        let msg = v
            .get("errorMessage")
            .and_then(|x| x.as_str())
            .unwrap_or("Sai tài khoản hoặc mật khẩu Ely.by.");
        if msg.to_lowercase().contains("two factor") {
            return Err("Tài khoản Ely.by này đang bật xác thực 2 lớp (2FA). Hãy nhập mật khẩu kèm mã 2FA (nếu có) hoặc tắt 2FA tạm thời.".into());
        }
        return Err(format!("Đăng nhập Ely.by thất bại: {}", msg));
    }

    let access_token = str_field(&v, "accessToken")?;
    let ret_client_token = v
        .get("clientToken")
        .and_then(|x| x.as_str())
        .unwrap_or(&client_token)
        .to_string();
    let uuid = v
        .pointer("/selectedProfile/id")
        .and_then(|x| x.as_str())
        .ok_or("Ely.by không trả về hồ sơ nhân vật.")?
        .to_string();
    let name = v
        .pointer("/selectedProfile/name")
        .and_then(|x| x.as_str())
        .ok_or("Ely.by không trả về tên nhân vật.")?
        .to_string();

    let cached_skin = fetch_elyby_skin_png(client, &name)
        .map(|p| p.to_string_lossy().to_string())
        .unwrap_or_default();

    Ok(Account {
        id: format!("elyby:{}", uuid),
        kind: AccountKind::ElyBy,
        username: name,
        uuid,
        refresh_token: ret_client_token,
        access_token,
        expires_at: 0,
        offline_skin: cached_skin,
        auth_provider: "elyby".into(),
    })
}

/// Fetches the user's active Ely.by skin PNG (`skinsystem.ely.by`) and caches it locally
/// so both the launcher avatar preview and offline/cracked server fallback render their skin.
pub fn fetch_elyby_skin_png(client: &Client, username: &str) -> Option<PathBuf> {
    let uname = username.trim();
    if uname.is_empty() {
        return None;
    }
    let mut candidate_urls: Vec<String> = Vec::new();
    for meta_url in [
        format!("https://skinsystem.ely.by/textures/{}", uname),
        format!("http://skinsystem.ely.by/textures/{}", uname),
    ] {
        if let Ok(r) = client.get(&meta_url).timeout(Duration::from_secs(8)).send() {
            if r.status().is_success() {
                if let Ok(v) = r.json::<Value>() {
                    if let Some(u) = v.pointer("/SKIN/url").and_then(|x| x.as_str()) {
                        let https_u = if u.starts_with("http://skinsystem.ely.by/") {
                            u.replacen("http://", "https://", 1)
                        } else {
                            u.to_string()
                        };
                        candidate_urls.push(https_u);
                        candidate_urls.push(u.to_string());
                        break;
                    }
                }
            }
        }
    }
    candidate_urls.push(format!("https://skinsystem.ely.by/skins/{}.png", uname));
    candidate_urls.push(format!("http://skinsystem.ely.by/skins/{}.png", uname));

    for url in candidate_urls {
        if let Ok(r) = client.get(&url).timeout(Duration::from_secs(10)).send() {
            if r.status().is_success() {
                if let Ok(bytes) = r.bytes() {
                    if bytes.len() > 100 && bytes.starts_with(b"\x89PNG") {
                        let dest = skins_dir().join(format!("elyby_{}.png", uname));
                        if fs::write(&dest, &bytes).is_ok() {
                            return Some(dest);
                        }
                    }
                }
            }
        }
    }
    None
}

fn elyby_validate_or_refresh(client: &Client, acc: &mut Account) -> Result<bool, String> {
    let mut updated = false;
    if acc.offline_skin.trim().is_empty() || !Path::new(acc.offline_skin.trim()).exists() {
        if let Some(skin_path) = fetch_elyby_skin_png(client, &acc.username) {
            acc.offline_skin = skin_path.to_string_lossy().to_string();
            updated = true;
        }
    }
    if !acc.access_token.is_empty() {
        let val_resp = client
            .post("https://authserver.ely.by/auth/validate")
            .json(&json!({
                "accessToken": acc.access_token,
                "clientToken": acc.refresh_token
            }))
            .timeout(Duration::from_secs(15))
            .send();
        if let Ok(r) = val_resp {
            if r.status().is_success() {
                return Ok(updated);
            }
        }
    }

    let ref_resp = client
        .post("https://authserver.ely.by/auth/refresh")
        .json(&json!({
            "accessToken": acc.access_token,
            "clientToken": acc.refresh_token,
            "requestUser": false
        }))
        .timeout(Duration::from_secs(20))
        .send()
        .map_err(|e| format!("Mất kết nối Ely.by: {}", e))?;
    if !ref_resp.status().is_success() {
        return Err("Phiên đăng nhập Ely.by đã hết hạn, hãy đăng nhập lại ở tab Tài khoản.".into());
    }
    let v: Value = ref_resp.json().map_err(|e| e.to_string())?;
    acc.access_token = str_field(&v, "accessToken")?;
    if let Some(name) = v.pointer("/selectedProfile/name").and_then(|x| x.as_str()) {
        acc.username = name.to_string();
    }
    if let Some(uuid) = v.pointer("/selectedProfile/id").and_then(|x| x.as_str()) {
        acc.uuid = uuid.to_string();
    }
    if let Some(skin_path) = fetch_elyby_skin_png(client, &acc.username) {
        acc.offline_skin = skin_path.to_string_lossy().to_string();
    }
    Ok(true)
}

const AUTHLIB_INJECTOR_1_2_8_SHA256: &str = "9c7f4343e6c82034958ffb48c14a2cb0c85928be7283103ce17da00c6d5a7b10";

fn authlib_injector_candidate_urls(mut dynamic_urls: Vec<String>) -> Vec<String> {
    let fallbacks = [
        "https://authlib-injector.yushi.moe/artifact/56/authlib-injector-1.2.8.jar",
        "https://bmclapi2.bangbang93.com/mirrors/authlib-injector/artifact/56/authlib-injector-1.2.8.jar",
        "https://github.com/yushijinhun/authlib-injector/releases/download/v1.2.8/authlib-injector-1.2.8.jar",
    ];
    for fb in fallbacks {
        dynamic_urls.push(fb.to_string());
    }
    let mut deduped = Vec::new();
    for u in dynamic_urls {
        let t = u.trim().to_string();
        if !t.is_empty() && !deduped.contains(&t) {
            deduped.push(t);
        }
    }
    deduped
}

fn verify_authlib_injector_payload(bytes: &[u8], expected_sha256: Option<&str>) -> Result<String, String> {
    if bytes.len() <= 10_000 || !bytes.starts_with(b"PK\x03\x04") {
        return Err(format!(
            "tệp tải về không phải JAR hợp lệ ({} bytes)",
            bytes.len()
        ));
    }
    let actual_sha = crate::mojang::sha256_bytes_hex(bytes);
    if let Some(exp) = expected_sha256.map(str::trim).filter(|s| !s.is_empty()) {
        if !actual_sha.eq_ignore_ascii_case(exp) {
            return Err(format!("sai SHA-256 ({} != {})", actual_sha, exp));
        }
    }
    Ok(actual_sha)
}

pub fn ensure_authlib_injector(client: &Client, runtimes_dir: &Path) -> Result<PathBuf, String> {
    if let Err(e) = fs::create_dir_all(runtimes_dir) {
        return Err(format!(
            "Không tạo được thư mục lưu authlib-injector ({}): {}",
            runtimes_dir.display(),
            e
        ));
    }
    let jar_path = runtimes_dir.join("authlib-injector.jar");
    let ver_marker_path = runtimes_dir.join("authlib-injector.sha256");
    let has_cached_jar = fs::read(&jar_path)
        .map(|b| verify_authlib_injector_payload(&b, None).is_ok())
        .unwrap_or(false);
    let cached_sha = fs::read_to_string(&ver_marker_path).unwrap_or_default().trim().to_string();

    let mut dynamic_urls = Vec::new();
    let mut remote_sha = String::new();
    let mut meta_errors = Vec::new();
    for meta_url in [
        "https://authlib-injector.yushi.moe/artifact/latest.json",
        "https://bmclapi2.bangbang93.com/mirrors/authlib-injector/artifact/latest.json",
    ] {
        match client
            .get(meta_url)
            .header("User-Agent", crate::updater::app_user_agent())
            .timeout(Duration::from_secs(10))
            .send()
        {
            Ok(resp) if resp.status().is_success() => {
                if let Ok(v) = resp.json::<Value>() {
                    if remote_sha.is_empty() {
                        if let Some(sha) = v.pointer("/checksums/sha256").and_then(|x| x.as_str()) {
                            remote_sha = sha.trim().to_string();
                        }
                    }
                    if let Some(u) = v.get("download_url").and_then(|x| x.as_str()) {
                        dynamic_urls.push(u.to_string());
                    }
                }
            }
            Ok(resp) => meta_errors.push(format!("{}: HTTP {}", meta_url, resp.status())),
            Err(e) => meta_errors.push(format!("{}: {}", meta_url, e)),
        }
    }

    // Reuse existing jar when SHA-256 already matches latest, or when offline with a valid cached jar
    if has_cached_jar
        && ((!cached_sha.is_empty() && cached_sha.eq_ignore_ascii_case(&remote_sha))
            || (remote_sha.is_empty() && !cached_sha.is_empty()))
    {
        return Ok(jar_path);
    }

    let urls = authlib_injector_candidate_urls(dynamic_urls);
    let mut last_err = meta_errors
        .last()
        .cloned()
        .unwrap_or_else(|| "không nhận được phản hồi".to_string());

    for url in &urls {
        let expected_sha = if url.contains("authlib-injector-1.2.8.jar") && remote_sha.is_empty() {
            Some(AUTHLIB_INJECTOR_1_2_8_SHA256)
        } else if !remote_sha.is_empty() && !url.contains("authlib-injector-1.2.8.jar") {
            Some(remote_sha.as_str())
        } else if !remote_sha.is_empty() && remote_sha.eq_ignore_ascii_case(AUTHLIB_INJECTOR_1_2_8_SHA256) {
            Some(remote_sha.as_str())
        } else {
            None
        };

        for attempt in 1..=2 {
            match client
                .get(url)
                .header("User-Agent", crate::updater::app_user_agent())
                .timeout(Duration::from_secs(30))
                .send()
            {
                Ok(resp) if resp.status().is_success() => match resp.bytes() {
                    Ok(bytes) => match verify_authlib_injector_payload(&bytes, expected_sha) {
                        Ok(actual_sha) => {
                            let tmp_path = runtimes_dir.join(format!("authlib-injector.jar.tmp.{}", std::process::id()));
                            fs::write(&tmp_path, &bytes)
                                .map_err(|e| format!("Không lưu được authlib-injector.jar ({}): {}", tmp_path.display(), e))?;
                            if jar_path.exists() {
                                let _ = fs::remove_file(&jar_path);
                            }
                            if let Err(e) = fs::rename(&tmp_path, &jar_path) {
                                let _ = fs::remove_file(&tmp_path);
                                return Err(format!("Không ghi được authlib-injector.jar ({}): {}", jar_path.display(), e));
                            }
                            let _ = fs::write(&ver_marker_path, actual_sha);
                            return Ok(jar_path);
                        }
                        Err(e) => last_err = format!("{} ({})", url, e),
                    },
                    Err(e) => last_err = format!("{} (lỗi đọc stream: {})", url, e),
                },
                Ok(resp) => last_err = format!("{} (HTTP {})", url, resp.status()),
                Err(e) => last_err = format!("{} ({})", url, e),
            }
            if attempt == 1 {
                std::thread::sleep(Duration::from_millis(300));
            }
        }
    }
    if has_cached_jar {
        return Ok(jar_path);
    }
    Err(format!(
        "Không tải được authlib-injector.jar để hỗ trợ skin Ely.by (Chi tiết: {}). Hãy kiểm tra mạng/DNS hoặc tắt VPN/tường lửa rồi thử lại.",
        last_err
    ))
}

fn str_field(v: &Value, key: &str) -> Result<String, String> {
    v.get(key)
        .and_then(|x| x.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| format!("Phản hồi thiếu trường '{}'", key))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_account_debug_redacts_tokens() {
        let mut acc = Account::offline("PlayerOne");
        acc.access_token = "SECRET_ACCESS_TOKEN_123".into();
        acc.refresh_token = "SECRET_REFRESH_TOKEN_456".into();
        let dbg = format!("{:?}", acc);
        assert!(!dbg.contains("SECRET_ACCESS_TOKEN_123"));
        assert!(!dbg.contains("SECRET_REFRESH_TOKEN_456"));
        assert!(dbg.contains("[REDACTED]"));
    }

    #[test]
    fn test_authlib_injector_mirror_plan_and_payload_validation() {
        let plan = authlib_injector_candidate_urls(vec![
            "https://authlib-injector.yushi.moe/artifact/56/authlib-injector-1.2.8.jar".into(),
            "https://bmclapi2.bangbang93.com/mirrors/authlib-injector/artifact/56/authlib-injector-1.2.8.jar".into(),
        ]);
        assert_eq!(plan.len(), 3, "duplicates must be removed while keeping 3 distinct hosts");
        assert!(plan.iter().any(|u| u.contains("yushi.moe")));
        assert!(plan.iter().any(|u| u.contains("bmclapi2.bangbang93.com")));
        assert!(plan.iter().any(|u| u.contains("github.com")));

        // HTML error page > 10KB must be rejected (requires PK\x03\x04 ZIP/JAR signature)
        let fake_html = vec![b'<'; 15_000];
        assert!(verify_authlib_injector_payload(&fake_html, None).is_err());

        let mut valid_jar = b"PK\x03\x04".to_vec();
        valid_jar.resize(12_000, b'A');
        let sha = crate::mojang::sha256_bytes_hex(&valid_jar);
        assert_eq!(verify_authlib_injector_payload(&valid_jar, Some(&sha)).unwrap(), sha);
        assert!(verify_authlib_injector_payload(&valid_jar, Some(&"0".repeat(64))).is_err());
    }
}
