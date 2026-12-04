//! Account avatars: public Microsoft skin, or the selected local/Ely.by skin.
//! Network and PNG decoding stay off the UI thread. Never use account tokens.
use crate::auth::{Account, AccountKind};
use base64::Engine;
use eframe::egui;
use std::collections::HashMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::{Duration, Instant};

type Face = [u8; 256];
#[derive(Default)]
struct Entry {
    pixels: Option<Face>,
    checked: Option<Instant>,
    loading: bool,
}
static HUB: OnceLock<Mutex<HashMap<String, Entry>>> = OnceLock::new();
const REFRESH: Duration = Duration::from_secs(600);

fn avatar_key(acc: &Account) -> String {
    let file = fs::metadata(acc.offline_skin.trim()).ok();
    format!(
        "avatar:{}:{:?}:{}:{}:{:?}:{:?}",
        acc.id,
        acc.kind,
        acc.uuid,
        acc.offline_skin,
        file.as_ref().map(|f| f.len()),
        file.and_then(|f| f.modified().ok())
    )
}

fn decode_face(path: &Path) -> Option<Face> {
    if fs::metadata(path).ok()?.len() > 2 * 1024 * 1024 {
        return None;
    }
    let dimensions = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .into_dimensions()
        .ok()?;
    let (w, h) = dimensions;
    if w < 64 || w > 1024 || w % 64 != 0 || !(h == w || h * 2 == w) {
        return None;
    }
    let skin = image::ImageReader::open(path)
        .ok()?
        .with_guessed_format()
        .ok()?
        .decode()
        .ok()?
        .to_rgba8();
    let scale = w / 64;
    let mut face = [0u8; 256];
    for y in 0..8u32 {
        for x in 0..8u32 {
            let base = skin
                .get_pixel((8 + x) * scale + scale / 2, (8 + y) * scale + scale / 2)
                .0;
            let hat = skin
                .get_pixel((40 + x) * scale + scale / 2, (8 + y) * scale + scale / 2)
                .0;
            let index = ((y * 8 + x) * 4) as usize;
            for c in 0..3 {
                face[index + c] =
                    ((hat[c] as u32 * hat[3] as u32 + base[c] as u32 * (255 - hat[3] as u32) + 127)
                        / 255) as u8;
            }
            face[index + 3] = 255;
        }
    }
    Some(face)
}

fn microsoft_skin_url(profile: &serde_json::Value) -> Option<String> {
    let encoded = profile
        .get("properties")?
        .as_array()?
        .iter()
        .find(|p| p.get("name").and_then(|v| v.as_str()) == Some("textures"))?
        .get("value")?
        .as_str()?;
    if encoded.len() > 65536 {
        return None;
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .ok()?;
    let textures: serde_json::Value = serde_json::from_slice(&bytes).ok()?;
    let url = textures.pointer("/textures/SKIN/url")?.as_str()?;
    let mut parsed = reqwest::Url::parse(url).ok()?;
    if parsed.host_str() != Some("textures.minecraft.net")
        || !matches!(parsed.scheme(), "http" | "https")
        || !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.port().is_some()
    {
        return None;
    }
    parsed.set_scheme("https").ok()?;
    Some(parsed.to_string())
}

fn resolve_face(acc: &Account) -> Option<Face> {
    if acc.kind != AccountKind::Microsoft {
        return decode_face(Path::new(acc.offline_skin.trim()));
    }
    let uuid = acc.uuid.replace('-', "");
    if uuid.len() != 32 || !uuid.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let cached =
        crate::auth::skins_dir().join(format!("avatar_ms_{}.png", uuid.to_ascii_lowercase()));
    let previous = decode_face(&cached);
    let fresh = fs::metadata(&cached)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.elapsed().ok())
        .is_some_and(|age| age < REFRESH);
    if previous.is_some() && fresh {
        return previous;
    }
    // Restrict downloads to public Mojang endpoints, without credentials or redirects.
    let fetched = (|| {
        let client = reqwest::blocking::Client::builder()
            .connect_timeout(Duration::from_secs(3))
            .timeout(Duration::from_secs(8))
            .redirect(reqwest::redirect::Policy::none())
            .build()
            .ok()?;
        let response = client
            .get(format!(
                "https://sessionserver.mojang.com/session/minecraft/profile/{uuid}"
            ))
            .send()
            .ok()?
            .error_for_status()
            .ok()?;
        use std::io::Read;
        let mut metadata = Vec::new();
        response.take(65537).read_to_end(&mut metadata).ok()?;
        if metadata.len() > 65536 {
            return None;
        }
        let profile = serde_json::from_slice(&metadata).ok()?;
        let url = microsoft_skin_url(&profile)?;
        let mut png = Vec::new();
        client
            .get(url)
            .send()
            .ok()?
            .error_for_status()
            .ok()?
            .take(2 * 1024 * 1024 + 1)
            .read_to_end(&mut png)
            .ok()?;
        if png.len() > 2 * 1024 * 1024 || !png.starts_with(b"\x89PNG\r\n\x1a\n") {
            return None;
        }
        let staged = PathBuf::from(format!("{}.tmp", cached.display()));
        fs::write(&staged, &png).ok()?;
        let face = decode_face(&staged);
        if face.is_some() {
            let _ = fs::rename(&staged, &cached);
        }
        let _ = fs::remove_file(staged);
        face
    })();
    fetched.or(previous)
}

pub fn ensure_avatar_texture(
    cache: &mut HashMap<String, egui::TextureHandle>,
    ctx: &egui::Context,
    acc: &Account,
) -> egui::TextureId {
    let key = avatar_key(acc);
    let hub = HUB.get_or_init(|| Mutex::new(HashMap::new()));
    let (face, start) = if let Ok(mut all) = hub.lock() {
        // Bound CPU-side caches as well as GPU textures, without evicting active work.
        if all.len() > 64 {
            all.retain(|_, e| e.loading);
        }
        let entry = all.entry(key.clone()).or_default();
        let refresh = entry.checked.is_none_or(|at| at.elapsed() > REFRESH);
        let start = !entry.loading && refresh;
        if start {
            entry.loading = true;
        }
        (entry.pixels, start)
    } else {
        (None, false)
    };
    if start {
        let account = acc.clone();
        let key = key.clone();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let pixels = resolve_face(&account);
            if let Ok(mut all) = HUB.get_or_init(|| Mutex::new(HashMap::new())).lock() {
                let entry = all.entry(key).or_default();
                if pixels.is_some() {
                    entry.pixels = pixels;
                }
                entry.checked = Some(Instant::now());
                entry.loading = false;
            }
            ctx.request_repaint();
        });
    }
    use std::hash::{Hash, Hasher};
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    face.hash(&mut hash);
    let texture_key = format!("{}:{}", key, hash.finish());
    if let Some(texture) = cache.get(&texture_key) {
        return texture.id();
    }
    let account_prefix = format!("avatar:{}:", acc.id);
    cache.retain(|k, _| !k.starts_with(&account_prefix));
    if cache.len() > 64 {
        cache.clear();
    }
    let pixels = face.unwrap_or_else(super::default_avatar_pixels);
    let image = egui::ColorImage::from_rgba_unmultiplied([8, 8], &pixels);
    let texture = ctx.load_texture(&texture_key, image, egui::TextureOptions::NEAREST);
    let id = texture.id();
    cache.insert(texture_key, texture);
    id
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn public_texture_url_rejects_other_hosts_and_upgrades_https() {
        let profile = |url: &str| serde_json::json!({"properties":[{"name":"textures","value":base64::engine::general_purpose::STANDARD.encode(serde_json::json!({"textures":{"SKIN":{"url":url}}}).to_string())}]});
        assert_eq!(
            microsoft_skin_url(&profile("http://textures.minecraft.net/texture/abc")).as_deref(),
            Some("https://textures.minecraft.net/texture/abc")
        );
        for url in [
            "https://evil.test/a",
            "file:///skin.png",
            "https://textures.minecraft.net.evil.test/a",
            "https://x@textures.minecraft.net/a",
        ] {
            assert!(microsoft_skin_url(&profile(url)).is_none());
        }
    }
    #[test]
    fn skin_face_includes_hat_and_accepts_legacy_and_hd_skins() {
        let root = std::env::temp_dir().join(format!("vn-avatar-fixture-{}", std::process::id()));
        fs::create_dir_all(&root).unwrap();
        for (w, h) in [(64, 64), (64, 32), (128, 128)] {
            let mut skin = image::RgbaImage::new(w, h);
            let scale = w / 64;
            for y in 8 * scale..16 * scale {
                for x in 8 * scale..16 * scale {
                    skin.put_pixel(x, y, image::Rgba([200, 80, 40, 255]));
                }
            }
            for y in 8 * scale..16 * scale {
                for x in 40 * scale..48 * scale {
                    skin.put_pixel(x, y, image::Rgba([0, 160, 80, 128]));
                }
            }
            let p = root.join(format!("{w}-{h}.png"));
            skin.save(&p).unwrap();
            assert_eq!(&decode_face(&p).unwrap()[..4], &[100, 120, 60, 255]);
        }
        let p = root.join("invalid.png");
        image::RgbaImage::new(8, 8).save(&p).unwrap();
        assert!(decode_face(&p).is_none());
        let mut acc = Account::offline("avatar-test");
        acc.offline_skin = p.to_string_lossy().into();
        let a = avatar_key(&acc);
        acc.offline_skin = root.join("64-64.png").to_string_lossy().into();
        assert_ne!(a, avatar_key(&acc));
        fs::remove_dir_all(root).unwrap();
    }
}
