use crate::optimize_pack::JarMetadata;
use sha1::{Digest, Sha1};
use std::collections::{HashMap, VecDeque};
use std::fs::{self, File};
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, OnceLock};
use std::time::UNIX_EPOCH;

const MAX_JAR_CACHE_ENTRIES: usize = 1024;
const FULL_HASH_THRESHOLD_BYTES: u64 = 256 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JarFingerprint {
    pub size: u64,
    pub modified_ns: u128,
    pub created_ns: u128,
    pub content_digest: [u8; 20],
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
struct CacheKey {
    path: PathBuf,
    loader: String,
}

#[derive(Debug, Clone)]
struct CacheEntry {
    fingerprint: JarFingerprint,
    metadata: Option<JarMetadata>,
}

struct JarCacheInner {
    max_entries: usize,
    order: VecDeque<CacheKey>,
    entries: HashMap<CacheKey, CacheEntry>,
}

impl JarCacheInner {
    fn new(max_entries: usize) -> Self {
        Self {
            max_entries: max_entries.max(16),
            order: VecDeque::with_capacity(max_entries.max(16)),
            entries: HashMap::with_capacity(max_entries.max(16)),
        }
    }

    fn touch(&mut self, key: &CacheKey) {
        if let Some(pos) = self.order.iter().position(|k| k == key) {
            self.order.remove(pos);
            self.order.push_back(key.clone());
        }
    }

    fn insert(&mut self, key: CacheKey, entry: CacheEntry) {
        if self.entries.contains_key(&key) {
            self.entries.insert(key.clone(), entry);
            self.touch(&key);
            return;
        }
        while self.entries.len() >= self.max_entries {
            if let Some(oldest) = self.order.pop_front() {
                self.entries.remove(&oldest);
            } else {
                break;
            }
        }
        self.order.push_back(key.clone());
        self.entries.insert(key, entry);
    }
}

static GLOBAL_JAR_CACHE: OnceLock<Mutex<JarCacheInner>> = OnceLock::new();

fn cache_instance() -> &'static Mutex<JarCacheInner> {
    GLOBAL_JAR_CACHE.get_or_init(|| Mutex::new(JarCacheInner::new(MAX_JAR_CACHE_ENTRIES)))
}

fn normalized_key(path: &Path, target_loader: Option<&str>) -> CacheKey {
    let canonical = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    CacheKey {
        path: canonical,
        loader: target_loader
            .map(|s| s.trim().to_ascii_lowercase())
            .unwrap_or_default(),
    }
}

fn system_time_to_ns(t: std::io::Result<std::time::SystemTime>) -> u128 {
    t.ok()
        .and_then(|st| st.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_nanos())
        .unwrap_or(0)
}

/// Computes a fast, collision-resistant fingerprint for a `.jar` file.
/// - Files <= 256 KiB are hashed in full so even same-size + same-mtime replacements invalidate cleanly.
/// - Larger files hash size + timestamps + head (8 KiB) + middle (8 KiB) + tail/central-directory (16 KiB).
pub fn compute_jar_fingerprint(path: &Path) -> Option<JarFingerprint> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() {
        return None;
    }
    let size = meta.len();
    let modified_ns = system_time_to_ns(meta.modified());
    let created_ns = system_time_to_ns(meta.created());

    let mut file = File::open(path).ok()?;
    let mut hasher = Sha1::new();
    hasher.update(size.to_le_bytes());
    hasher.update(modified_ns.to_le_bytes());
    hasher.update(created_ns.to_le_bytes());

    if size <= FULL_HASH_THRESHOLD_BYTES {
        let mut buf = [0u8; 65536];
        loop {
            let n = file.read(&mut buf).ok()?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
    } else {
        let mut head = [0u8; 8192];
        let hn = file.read(&mut head).ok()?;
        hasher.update(&head[..hn]);

        let mid_off = size / 2;
        if file.seek(SeekFrom::Start(mid_off)).is_ok() {
            let mut mid = [0u8; 8192];
            let mn = file.read(&mut mid).ok()?;
            hasher.update(&mid[..mn]);
        }

        let tail_off = size.saturating_sub(16384);
        if file.seek(SeekFrom::Start(tail_off)).is_ok() {
            let mut tail = [0u8; 16384];
            let tn = file.read(&mut tail).ok()?;
            hasher.update(&tail[..tn]);
        }
    }

    let digest: [u8; 20] = hasher.finalize().into();
    Some(JarFingerprint {
        size,
        modified_ns,
        created_ns,
        content_digest: digest,
    })
}

pub fn get_or_parse_with<F>(
    jar_path: &Path,
    target_loader: Option<&str>,
    parse_fn: F,
) -> Option<JarMetadata>
where
    F: FnOnce() -> Option<JarMetadata>,
{
    let key = normalized_key(jar_path, target_loader);
    let Some(fp) = compute_jar_fingerprint(jar_path) else {
        // File missing or unreadable: invalidate any stale entry for this path
        if let Ok(mut g) = cache_instance().lock() {
            g.entries.remove(&key);
            if let Some(pos) = g.order.iter().position(|k| k == &key) {
                g.order.remove(pos);
            }
        }
        return None;
    };

    if let Ok(mut g) = cache_instance().lock() {
        if let Some(existing) = g.entries.get(&key) {
            if existing.fingerprint == fp {
                let out = existing.metadata.clone();
                g.touch(&key);
                return out;
            }
        }
    }

    let parsed = parse_fn();
    if let Ok(mut g) = cache_instance().lock() {
        g.insert(
            key,
            CacheEntry {
                fingerprint: fp,
                metadata: parsed.clone(),
            },
        );
    }
    parsed
}

#[cfg(test)]
pub fn clear_cache_for_test() {
    if let Ok(mut g) = cache_instance().lock() {
        g.entries.clear();
        g.order.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::time::SystemTime;
    use zip::write::SimpleFileOptions;

    fn write_test_jar(path: &Path, mod_id: &str, version: &str, pad: &str) {
        let f = File::create(path).unwrap();
        let mut zw = zip::ZipWriter::new(f);
        let opts = SimpleFileOptions::default();
        zw.start_file("fabric.mod.json", opts).unwrap();
        let json = format!(
            r#"{{"schemaVersion":1,"id":"{}","version":"{}","name":"{}"}}"#,
            mod_id, version, pad
        );
        zw.write_all(json.as_bytes()).unwrap();
        zw.finish().unwrap();
    }

    #[test]
    fn test_jar_cache_hits_and_invalidates_on_same_size_replacement_and_delete() {
        clear_cache_for_test();
        let dir = std::env::temp_dir().join(format!(
            "vn_jar_cache_test_{}",
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        fs::create_dir_all(&dir).unwrap();
        let jar = dir.join("sample.jar");

        write_test_jar(&jar, "mod_alpha", "1.0.0", "AAAA");
        let mtime = fs::metadata(&jar).unwrap().modified().unwrap();

        let parse_calls = AtomicUsize::new(0);
        let first = get_or_parse_with(&jar, Some("fabric"), || {
            parse_calls.fetch_add(1, Ordering::SeqCst);
            let f = File::open(&jar).unwrap();
            let mut zw = zip::ZipArchive::new(f).unwrap();
            let mut s = String::new();
            zw.by_name("fabric.mod.json")
                .unwrap()
                .read_to_string(&mut s)
                .unwrap();
            Some(JarMetadata {
                mod_id: if s.contains("mod_alpha") {
                    "mod_alpha".into()
                } else {
                    "mod_bravo".into()
                },
                version: "1.0.0".into(),
                loader_kind: Some("fabric".into()),
                ..Default::default()
            })
        })
        .unwrap();
        assert_eq!(first.mod_id, "mod_alpha");
        assert_eq!(parse_calls.load(Ordering::SeqCst), 1);

        // Second call hits cache without re-parsing
        let second = get_or_parse_with(&jar, Some("fabric"), || {
            parse_calls.fetch_add(1, Ordering::SeqCst);
            None
        })
        .unwrap();
        assert_eq!(second.mod_id, "mod_alpha");
        assert_eq!(parse_calls.load(Ordering::SeqCst), 1);

        // Replace with exact same byte length & restore exact mtime -> must invalidate!
        write_test_jar(&jar, "mod_bravo", "1.0.0", "BBBB");
        let f_handle = File::options().write(true).open(&jar).unwrap();
        let _ = f_handle.set_modified(mtime);
        drop(f_handle);

        let third = get_or_parse_with(&jar, Some("fabric"), || {
            parse_calls.fetch_add(1, Ordering::SeqCst);
            let f = File::open(&jar).unwrap();
            let mut zw = zip::ZipArchive::new(f).unwrap();
            let mut s = String::new();
            zw.by_name("fabric.mod.json")
                .unwrap()
                .read_to_string(&mut s)
                .unwrap();
            Some(JarMetadata {
                mod_id: if s.contains("mod_bravo") {
                    "mod_bravo".into()
                } else {
                    "mod_alpha".into()
                },
                version: "1.0.0".into(),
                loader_kind: Some("fabric".into()),
                ..Default::default()
            })
        })
        .unwrap();
        assert_eq!(third.mod_id, "mod_bravo");
        assert_eq!(parse_calls.load(Ordering::SeqCst), 2);

        // Deleting file must return None and not serve stale cache
        fs::remove_file(&jar).unwrap();
        assert!(get_or_parse_with(&jar, Some("fabric"), || Some(JarMetadata::default())).is_none());

        let _ = fs::remove_dir_all(&dir);
    }
}
