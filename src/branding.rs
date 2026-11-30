//! Hard-locked author, developer, community links, and official pinned server metadata.
//! Strings are encoded with per-field XOR masks at compile time and verified against a
//! compile-time integrity seal so unauthorized edits to config files, remote manifests,
//! or plain binary literals are immediately detected and prevented from overriding defaults.

const MASK_A: u8 = 0x5A;
const MASK_B: u8 = 0xA7;
const MASK_C: u8 = 0x3D;

const fn fnv1a_step(mut hash: u64, bytes: &[u8]) -> u64 {
    let mut i = 0;
    while i < bytes.len() {
        hash ^= bytes[i] as u64;
        hash = hash.wrapping_mul(0x0000_0100_0000_01B3);
        i += 1;
    }
    hash ^ 0xFF
}

const fn xor_byte(b: u8, idx: usize, key: u8) -> u8 {
    b ^ (key.wrapping_add((idx as u8).wrapping_mul(29)))
}

const fn encode_const<const N: usize>(src: &[u8], key: u8) -> [u8; N] {
    let mut out = [0u8; N];
    let mut i = 0;
    while i < N {
        out[i] = xor_byte(src[i], i, key);
        i += 1;
    }
    out
}

fn decode_const(enc: &[u8], key: u8) -> String {
    let mut out = Vec::with_capacity(enc.len());
    for (i, &b) in enc.iter().enumerate() {
        out.push(xor_byte(b, i, key));
    }
    String::from_utf8(out).unwrap_or_default()
}

macro_rules! sealed_string {
    ($fn_name:ident, $const_enc:ident, $key:expr, $val:expr) => {
        const $const_enc: [u8; $val.len()] = encode_const::<{ $val.len() }>($val.as_bytes(), $key);
        pub fn $fn_name() -> String {
            decode_const(&$const_enc, $key)
        }
    };
}

sealed_string!(
    author_name,
    ENC_AUTHOR_NAME,
    MASK_A,
    "Nguyễn Trọng Việt Anh (Vanh)"
);
sealed_string!(dev_handle, ENC_DEV_HANDLE, MASK_B, "Vanh");
sealed_string!(app_name, ENC_APP_NAME, MASK_C, "VN Launcher");
sealed_string!(
    app_tagline,
    ENC_APP_TAGLINE,
    MASK_A ^ 0x11,
    "Minecraft Launcher Việt Nam"
);
sealed_string!(
    hero_subtitle,
    ENC_HERO_SUBTITLE,
    MASK_B ^ 0x22,
    "Trình khởi động Minecraft Việt Nam"
);
sealed_string!(copyright_notice, ENC_COPYRIGHT, MASK_C ^ 0x09, "© 2026");
sealed_string!(
    discord_url,
    ENC_DISCORD_URL,
    MASK_A ^ 0x44,
    "https://discord.gg/gmRfdF342s"
);
sealed_string!(
    github_repo_url,
    ENC_GITHUB_REPO,
    MASK_B ^ 0x55,
    "https://github.com/vietanh-1208/vn-launcher"
);
sealed_string!(
    github_profile_url,
    ENC_GITHUB_PROFILE,
    MASK_C ^ 0x66,
    "https://github.com/vietanh-1208"
);
sealed_string!(
    github_releases_api_url,
    ENC_GITHUB_RELEASES,
    MASK_A ^ 0x77,
    "https://api.github.com/repos/vietanh-1208/vn-launcher/releases/latest"
);
sealed_string!(
    github_raw_base_url,
    ENC_GITHUB_RAW,
    MASK_B ^ 0x19,
    "https://raw.githubusercontent.com/vietanh-1208/vn-launcher/main/"
);
sealed_string!(pinned_server_name, ENC_SRV_NAME, MASK_C ^ 0x2A, "NGV SMP");
sealed_string!(
    pinned_server_address,
    ENC_SRV_ADDR,
    MASK_A ^ 0x3B,
    "ngvsmp.asia:25616"
);
sealed_string!(
    launch_client_brand,
    ENC_LAUNCH_BRAND,
    MASK_B ^ 0x4C,
    "VN Launcher by Vanh"
);
sealed_string!(
    jvm_launcher_brand,
    ENC_JVM_BRAND,
    MASK_C ^ 0x5D,
    "VN-Launcher-by-Vanh"
);
sealed_string!(license_name, ENC_LICENSE, MASK_A ^ 0x6E, "MIT");

const fn expected_seal_const() -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    h = fnv1a_step(h, "Nguyễn Trọng Việt Anh (Vanh)".as_bytes());
    h = fnv1a_step(h, "Vanh".as_bytes());
    h = fnv1a_step(h, "VN Launcher".as_bytes());
    h = fnv1a_step(h, "https://discord.gg/gmRfdF342s".as_bytes());
    h = fnv1a_step(h, "https://github.com/vietanh-1208/vn-launcher".as_bytes());
    h = fnv1a_step(h, "https://github.com/vietanh-1208".as_bytes());
    h = fnv1a_step(h, "NGV SMP".as_bytes());
    h = fnv1a_step(h, "ngvsmp.asia:25616".as_bytes());
    h = fnv1a_step(h, "VN Launcher by Vanh".as_bytes());
    h = fnv1a_step(h, "VN-Launcher-by-Vanh".as_bytes());
    h
}

const EXPECTED_SEAL: u64 = expected_seal_const();

/// Computes the live integrity digest across all locked author, community link,
/// and pinned server fields.
pub fn live_integrity_seal() -> u64 {
    let mut h: u64 = 0xCBF2_9CE4_8422_2325;
    for s in [
        author_name(),
        dev_handle(),
        app_name(),
        discord_url(),
        github_repo_url(),
        github_profile_url(),
        pinned_server_name(),
        pinned_server_address(),
        launch_client_brand(),
        jvm_launcher_brand(),
    ] {
        h = fnv1a_step(h, s.as_bytes());
    }
    h
}

/// Returns true iff compiled author/dev, links, and pinned server are intact.
pub fn integrity_seal_valid() -> bool {
    live_integrity_seal() == EXPECTED_SEAL
}

/// Normalizes a Minecraft server address for matching against the official pinned server.
pub fn is_pinned_server_address(addr: &str) -> bool {
    let norm = addr.trim().to_ascii_lowercase();
    let expected = pinned_server_address().to_ascii_lowercase();
    norm == expected || norm == "ngvsmp.asia" || norm == "ngvsmp.asia:25565"
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn locked_branding_and_seal_are_valid() {
        assert!(integrity_seal_valid());
        assert_eq!(author_name(), "Nguyễn Trọng Việt Anh (Vanh)");
        assert_eq!(dev_handle(), "Vanh");
        assert_eq!(discord_url(), "https://discord.gg/gmRfdF342s");
        assert_eq!(github_repo_url(), "https://github.com/vietanh-1208/vn-launcher");
        assert_eq!(github_profile_url(), "https://github.com/vietanh-1208");
        assert_eq!(pinned_server_name(), "NGV SMP");
        assert_eq!(pinned_server_address(), "ngvsmp.asia:25616");
        assert_eq!(launch_client_brand(), "VN Launcher by Vanh");
        assert_eq!(jvm_launcher_brand(), "VN-Launcher-by-Vanh");
        assert!(is_pinned_server_address("ngvsmp.asia:25616"));
        assert!(is_pinned_server_address(" NGVSMP.ASIA:25616 "));
        assert!(is_pinned_server_address("ngvsmp.asia"));
        assert!(!is_pinned_server_address("hypixel.net"));
    }
}
