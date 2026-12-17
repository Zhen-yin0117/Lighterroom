//! Byte-bounded LRU of rendered previews, with in-flight de-duplication and
//! a bounded worker pool for read-ahead (RFC §5.4).
//!
//! The cache keeps display JPEGs (≈0.3–1 MB each) rather than RGBA bitmaps:
//! the web view holds the decoded bitmaps of the few images around the
//! cursor, Rust keeps many more encoded ones cheaply.

use super::render::{render, Rendered, Variant};
use super::PreviewError;
use lru::LruCache;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex};
use std::time::SystemTime;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Key {
    pub path: PathBuf,
    pub len: u64,
    pub modified: Option<SystemTime>,
    pub variant: Variant,
}

impl Key {
    /// Keyed on size and mtime, so a rewritten file is rendered again.
    pub fn for_path(path: &Path, variant: Variant) -> Key {
        let meta = std::fs::metadata(path).ok();
        Key {
            path: path.to_path_buf(),
            len: meta.as_ref().map(|m| m.len()).unwrap_or(0),
            modified: meta.and_then(|m| m.modified().ok()),
            variant,
        }
    }
}

pub type Entry = Arc<Result<Rendered, PreviewError>>;

fn cost(e: &Entry) -> usize {
    match e.as_ref() {
        Ok(r) => r.jpeg.len() + 256,
        Err(_) => 256,
    }
}

struct Lru {
    map: LruCache<Key, Entry>,
    bytes: usize,
}

type Slot = Arc<(Mutex<Option<Entry>>, Condvar)>;

pub struct PreviewCache {
    lru: Mutex<Lru>,
    cap_bytes: usize,
    inflight: Mutex<HashMap<Key, Slot>>,
    pool: rayon::ThreadPool,
}

impl PreviewCache {
    /// `cap_bytes`: total size of cached JPEGs.
    pub fn new(cap_bytes: usize) -> Arc<PreviewCache> {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(2);
        let threads = (cores.saturating_sub(1)).clamp(1, 4);
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(threads)
            .thread_name(|i| format!("preview-{i}"))
            .build()
            .expect("thread pool");
        Arc::new(PreviewCache {
            lru: Mutex::new(Lru { map: LruCache::unbounded(), bytes: 0 }),
            cap_bytes,
            inflight: Mutex::new(HashMap::new()),
            pool,
        })
    }

    pub fn cached(&self, key: &Key) -> Option<Entry> {
        self.lru.lock().unwrap().map.get(key).cloned()
    }

    fn insert(&self, key: Key, e: Entry) {
        let mut lru = self.lru.lock().unwrap();
        lru.bytes += cost(&e);
        if let Some(old) = lru.map.put(key, e) {
            lru.bytes -= cost(&old);
        }
        while lru.bytes > self.cap_bytes && lru.map.len() > 1 {
            if let Some((_, old)) = lru.map.pop_lru() {
                lru.bytes -= cost(&old);
            }
        }
    }

    /// Cached result, or render now on this thread. Concurrent requests for
    /// the same key wait for the first render instead of repeating it.
    pub fn get(&self, key: &Key) -> Entry {
        if let Some(e) = self.cached(key) {
            return e;
        }
        let (slot, owner) = {
            let mut inflight = self.inflight.lock().unwrap();
            match inflight.get(key) {
                Some(s) => (s.clone(), false),
                None => {
                    let s: Slot = Arc::new((Mutex::new(None), Condvar::new()));
                    inflight.insert(key.clone(), s.clone());
                    (s, true)
                }
            }
        };
        if !owner {
            let (m, cv) = &*slot;
            let mut g = m.lock().unwrap();
            while g.is_none() {
                g = cv.wait(g).unwrap();
            }
            return g.clone().expect("set");
        }
        let entry: Entry = Arc::new(render(&key.path, key.variant));
        self.insert(key.clone(), entry.clone());
        self.inflight.lock().unwrap().remove(key);
        let (m, cv) = &*slot;
        *m.lock().unwrap() = Some(entry.clone());
        cv.notify_all();
        entry
    }

    /// Run `f` on the bounded preview pool.
    pub fn spawn(self: &Arc<Self>, f: impl FnOnce(&PreviewCache) + Send + 'static) {
        let me = self.clone();
        self.pool.spawn(move || f(&me));
    }

    pub fn stats(&self) -> (usize, usize) {
        let lru = self.lru.lock().unwrap();
        (lru.map.len(), lru.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::super::jpeg::testutil::jpeg;
    use super::*;

    #[test]
    fn caches_dedupes_and_evicts_by_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let paths: Vec<PathBuf> = (0..4)
            .map(|i| {
                let p = dir.path().join(format!("{i}.jpg"));
                std::fs::write(&p, jpeg(400, 300, None)).unwrap();
                p
            })
            .collect();
        let one = {
            let c = PreviewCache::new(usize::MAX);
            let e = c.get(&Key::for_path(&paths[0], Variant::Thumb));
            cost(&e)
        };
        // room for about two entries
        let cache = PreviewCache::new(one * 2 + 10);
        let k0 = Key::for_path(&paths[0], Variant::Thumb);
        let a = cache.get(&k0);
        let b = cache.get(&k0);
        assert!(Arc::ptr_eq(&a, &b), "second get is a cache hit");

        // concurrent gets of one key share one render
        let k1 = Key::for_path(&paths[1], Variant::Thumb);
        let results: Vec<Entry> = std::thread::scope(|s| {
            let hs: Vec<_> = (0..8).map(|_| s.spawn(|| cache.get(&k1))).collect();
            hs.into_iter().map(|h| h.join().unwrap()).collect()
        });
        assert!(results.windows(2).all(|w| Arc::ptr_eq(&w[0], &w[1])));

        cache.get(&Key::for_path(&paths[2], Variant::Thumb));
        cache.get(&Key::for_path(&paths[3], Variant::Thumb));
        let (n, bytes) = cache.stats();
        assert!(n <= 2 && bytes <= one * 2 + 10, "{n} entries, {bytes} bytes");
        assert!(cache.cached(&k0).is_none(), "oldest evicted");

        // a rewritten file has a new key
        std::fs::write(&paths[3], jpeg(200, 100, None)).unwrap();
        let k3b = Key::for_path(&paths[3], Variant::Thumb);
        assert_eq!(cache.get(&k3b).as_ref().as_ref().unwrap().width, 200);
    }
}
