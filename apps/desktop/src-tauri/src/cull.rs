//! Cull workspace (M3): one folder at a time, marks kept locally until the
//! user sends them to Lightroom Classic with `import_with_metadata`.

use crate::ipc::protocol::{self, Batch, Command, ImportWithMetadata, MetadataItem, Module, SelectPolicy};
use crate::raw_preview::cache::{Key, PreviewCache};
use crate::raw_preview::render::Variant;
use crate::sync::{self, SyncError};
use crate::watcher::filter;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

/// How far from the current image a read-ahead request may be before it is
/// dropped as stale (the user has moved on).
pub const PREFETCH_RADIUS: usize = 6;
/// `import_with_metadata` allows at most 300 items per command.
const MAX_ITEMS_PER_SLICE: usize = 300;

#[derive(Debug, Clone, Copy, Default, Serialize, Deserialize, PartialEq, Eq)]
pub struct Mark {
    /// 0–5
    #[serde(default)]
    pub rating: u8,
    /// -1 rejected, 0 none, 1 picked
    #[serde(default)]
    pub pick: i8,
    /// Index into the user's five color label names.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<u8>,
}

impl Mark {
    fn is_empty(&self) -> bool {
        *self == Mark::default()
    }

    fn clamp(self) -> Mark {
        Mark { rating: self.rating.min(5), pick: self.pick.clamp(-1, 1), label: self.label.filter(|l| *l < 5) }
    }
}

#[derive(Debug, Clone, Serialize)]
pub struct CullItem {
    pub name: String,
    #[serde(skip)]
    pub path: String,
}

#[derive(Debug, Clone, Serialize)]
pub struct CullOpened {
    pub session: u32,
    pub folder: String,
    pub items: Vec<CullItem>,
    pub marks: BTreeMap<String, Mark>,
}

#[derive(Debug, Clone, Copy, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SendScope {
    /// Picked or starred, never rejected (SPEC "仅将留用/标星照片送入 LrC").
    Picked,
    /// Every image in the folder, rejects carry their reject flag.
    All,
}

#[derive(Debug, thiserror::Error, Serialize)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum CullError {
    #[error(transparent)]
    Sync(#[from] SyncError),
    #[error("the Cull session changed")]
    StaleSession,
    #[error("nothing to send")]
    NothingToSend,
}

#[derive(Debug, Serialize, Deserialize, Default)]
struct Stored {
    folder: String,
    marks: BTreeMap<String, Mark>,
}

struct Session {
    id: u32,
    folder: String,
    items: Vec<CullItem>,
    marks: BTreeMap<String, Mark>,
    store: PathBuf,
}

pub struct CullManager {
    dir: PathBuf,
    session: Mutex<Option<Session>>,
    next_id: AtomicU32,
    focus: AtomicUsize,
    pub cache: Arc<PreviewCache>,
}

/// Stable file name for a folder's marks (FNV-1a, no extra dependency).
fn store_name(folder: &str) -> String {
    let mut h: u64 = 0xcbf29ce484222325;
    for b in folder.to_lowercase().bytes() {
        h ^= b as u64;
        h = h.wrapping_mul(0x100000001b3);
    }
    format!("{h:016x}.json")
}

impl CullManager {
    /// `dir`: where marks are kept (`~/.lighterroom/cull`).
    pub fn new(dir: PathBuf, cache_bytes: usize) -> CullManager {
        CullManager {
            dir,
            session: Mutex::new(None),
            next_id: AtomicU32::new(1),
            focus: AtomicUsize::new(0),
            cache: PreviewCache::new(cache_bytes),
        }
    }

    pub fn open(&self, path: &Path) -> Result<CullOpened, CullError> {
        let folder_path = sync::resolve_folder(path)?;
        let folder = filter::normalize_folder(folder_path.to_str().ok_or(SyncError::NonUtf8Path)?);
        let items: Vec<CullItem> = filter::scan_folder(&folder_path)
            .map_err(|e| SyncError::Io(e.to_string()))?
            .into_iter()
            .filter_map(|p| {
                Some(CullItem { name: p.file_name()?.to_str()?.to_string(), path: p.to_str()?.to_string() })
            })
            .collect();
        if items.is_empty() {
            return Err(SyncError::NoSupportedImages(folder).into());
        }
        let store = self.dir.join(store_name(&folder));
        let stored: Stored = std::fs::read(&store).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default();
        // Keep only marks for files that are still there.
        let marks: BTreeMap<String, Mark> =
            stored.marks.into_iter().filter(|(n, _)| items.iter().any(|i| &i.name == n)).collect();
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        self.focus.store(0, Ordering::Relaxed);
        let opened = CullOpened { session: id, folder: folder.clone(), items: items.clone(), marks: marks.clone() };
        *self.session.lock().unwrap() = Some(Session { id, folder, items, marks, store });
        Ok(opened)
    }

    fn with_session<T>(&self, id: u32, f: impl FnOnce(&mut Session) -> T) -> Result<T, CullError> {
        let mut g = self.session.lock().unwrap();
        match g.as_mut() {
            Some(s) if s.id == id => Ok(f(s)),
            _ => Err(CullError::StaleSession),
        }
    }

    /// Save one mark (atomic write of the folder's mark file).
    pub fn set_mark(&self, id: u32, name: &str, mark: Mark) -> Result<(), CullError> {
        let mark = mark.clamp();
        let (store, stored) = self.with_session(id, |s| {
            if mark.is_empty() {
                s.marks.remove(name);
            } else if s.items.iter().any(|i| i.name == name) {
                s.marks.insert(name.to_string(), mark);
            }
            (s.store.clone(), Stored { folder: s.folder.clone(), marks: s.marks.clone() })
        })?;
        let write = || -> std::io::Result<()> {
            std::fs::create_dir_all(&self.dir)?;
            let tmp = store.with_extension("json.tmp");
            std::fs::write(&tmp, serde_json::to_vec(&stored)?)?;
            std::fs::rename(&tmp, &store)
        };
        if let Err(e) = write() {
            tracing::warn!(error = %e, "could not save Cull marks");
        }
        Ok(())
    }

    pub fn set_focus(&self, id: u32, index: usize) {
        if self.with_session(id, |_| ()).is_ok() {
            self.focus.store(index, Ordering::Relaxed);
        }
    }

    /// A read-ahead request this far from the cursor is no longer useful.
    pub fn is_stale(&self, id: u32, index: usize) -> bool {
        let current = self.with_session(id, |_| ()).is_ok();
        !current || self.focus.load(Ordering::Relaxed).abs_diff(index) > PREFETCH_RADIUS
    }

    pub fn key(&self, id: u32, index: usize, variant: Variant) -> Option<Key> {
        let path = self.with_session(id, |s| s.items.get(index).map(|i| PathBuf::from(&i.path))).ok()??;
        Some(Key::for_path(&path, variant))
    }

    /// Build `import_with_metadata` commands for the current marks.
    pub fn plan_send(&self, id: u32, scope: SendScope, labels: &[String]) -> Result<(String, String, Vec<Command>, usize), CullError> {
        let (folder, items) = self.with_session(id, |s| {
            let items: Vec<MetadataItem> = s
                .items
                .iter()
                .filter_map(|i| {
                    let m = s.marks.get(&i.name).copied().unwrap_or_default();
                    let wanted = match scope {
                        SendScope::Picked => m.pick != -1 && (m.pick == 1 || m.rating > 0),
                        SendScope::All => true,
                    };
                    // Rating and flag are always sent as they are in Cull, so
                    // a cleared star or flag also clears the catalog's.
                    wanted.then(|| MetadataItem {
                        path: i.path.clone(),
                        rating: Some(m.rating),
                        pick: Some(m.pick),
                        label: m.label.and_then(|l| labels.get(l as usize)).filter(|n| !n.trim().is_empty()).cloned(),
                    })
                })
                .collect();
            (s.folder.clone(), items)
        })?;
        if items.is_empty() {
            return Err(CullError::NothingToSend);
        }
        let count = items.len();
        let group = protocol::new_id();
        let budget = protocol::MAX_LINE_BYTES - 4096 - folder.len() * 2;
        let mut chunks: Vec<Vec<MetadataItem>> = vec![Vec::new()];
        let mut bytes = 0usize;
        for item in items {
            let cost = item.path.len() * 2 + 96 + item.label.as_ref().map_or(0, |l| l.len() * 6);
            let cur = chunks.last_mut().expect("never empty");
            if !cur.is_empty() && (cur.len() >= MAX_ITEMS_PER_SLICE || bytes + cost > budget) {
                chunks.push(Vec::new());
                bytes = 0;
            }
            chunks.last_mut().expect("never empty").push(item);
            bytes += cost;
        }
        let total = chunks.len() as u32;
        let commands = chunks
            .into_iter()
            .enumerate()
            .map(|(i, items)| {
                Command::ImportWithMetadata(ImportWithMetadata {
                    folder_path: folder.clone(),
                    items,
                    // The user set these marks on purpose in Cull: they win
                    // over whatever the catalog had.
                    overwrite_existing_metadata: true,
                    lock_folder: true,
                    switch_to: Some(Module::Library),
                    select: Some(SelectPolicy::None),
                    batch: Some(Batch { seq: i as u32 + 1, total, group: Some(group.clone()) }),
                })
            })
            .collect();
        Ok((group, folder, commands, count))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(names: &[&str]) -> (tempfile::TempDir, tempfile::TempDir, CullManager) {
        let photos = tempfile::tempdir().unwrap();
        for n in names {
            std::fs::write(photos.path().join(n), b"x").unwrap();
        }
        let state = tempfile::tempdir().unwrap();
        let m = CullManager::new(state.path().join("cull"), 1 << 20);
        (photos, state, m)
    }

    #[test]
    fn marks_persist_per_folder_and_drop_missing_files() {
        let (photos, _state, m) = setup(&["A.ARW", "B.ARW", "C.ARW"]);
        let s = m.open(photos.path()).unwrap();
        assert_eq!(s.items.len(), 3);
        m.set_mark(s.session, "A.ARW", Mark { rating: 9, pick: 5, label: Some(9) }).unwrap();
        m.set_mark(s.session, "C.ARW", Mark { rating: 2, pick: 0, label: None }).unwrap();
        m.set_mark(s.session, "C.ARW", Mark::default()).unwrap(); // cleared
        std::fs::remove_file(photos.path().join("B.ARW")).unwrap();

        let again = m.open(photos.path()).unwrap();
        assert_ne!(again.session, s.session);
        assert_eq!(again.marks.len(), 1);
        assert_eq!(again.marks["A.ARW"], Mark { rating: 5, pick: 1, label: None }, "clamped");
        assert!(matches!(m.set_mark(s.session, "A.ARW", Mark::default()), Err(CullError::StaleSession)));
    }

    #[test]
    fn send_scope_picked_skips_rejects_and_unmarked() {
        let (photos, _state, m) = setup(&["1.jpg", "2.jpg", "3.jpg", "4.jpg", "5.jpg"]);
        let s = m.open(photos.path()).unwrap();
        let id = s.session;
        m.set_mark(id, "1.jpg", Mark { rating: 0, pick: 1, label: None }).unwrap();
        m.set_mark(id, "2.jpg", Mark { rating: 3, pick: 0, label: Some(0) }).unwrap();
        m.set_mark(id, "3.jpg", Mark { rating: 4, pick: -1, label: None }).unwrap();
        m.set_mark(id, "4.jpg", Mark { rating: 0, pick: -1, label: None }).unwrap();
        let labels = vec!["红色".to_string(), "".into(), "".into(), "".into(), "".into()];

        let (_, _, cmds, n) = m.plan_send(id, SendScope::Picked, &labels).unwrap();
        assert_eq!(n, 2);
        let Command::ImportWithMetadata(p) = &cmds[0] else { panic!() };
        assert!(p.overwrite_existing_metadata && p.lock_folder);
        let got: Vec<_> = p.items.iter().map(|i| (Path::new(&i.path).file_name().unwrap().to_str().unwrap(), i.rating, i.pick, i.label.as_deref())).collect();
        assert_eq!(got, vec![("1.jpg", Some(0), Some(1), None), ("2.jpg", Some(3), Some(0), Some("红色"))]);

        let (_, _, cmds, n) = m.plan_send(id, SendScope::All, &labels).unwrap();
        assert_eq!(n, 5);
        let Command::ImportWithMetadata(p) = &cmds[0] else { panic!() };
        assert_eq!(p.items[2].pick, Some(-1));
        assert_eq!(p.items[2].rating, Some(4));
        assert_eq!((p.items[4].rating, p.items[4].pick), (Some(0), Some(0)));
    }

    #[test]
    fn large_sends_are_sliced_into_one_group() {
        let names: Vec<String> = (0..650).map(|i| format!("IMG_{i:04}.CR3")).collect();
        let refs: Vec<&str> = names.iter().map(String::as_str).collect();
        let (photos, _state, m) = setup(&refs);
        let s = m.open(photos.path()).unwrap();
        let (group, _, cmds, n) = m.plan_send(s.session, SendScope::All, &[]).unwrap();
        assert_eq!(n, 650);
        assert_eq!(cmds.len(), 3);
        for c in &cmds {
            let Command::ImportWithMetadata(p) = c else { panic!() };
            assert!(p.items.len() <= 300);
            assert_eq!(p.batch.as_ref().unwrap().group.as_deref(), Some(group.as_str()));
            let line = serde_json::to_vec(&c.clone().into_envelope(&"t".repeat(43))).unwrap();
            assert!(line.len() < protocol::MAX_LINE_BYTES);
        }
    }

    #[test]
    fn prefetch_far_from_focus_is_stale() {
        let (photos, _state, m) = setup(&["a.jpg"]);
        let s = m.open(photos.path()).unwrap();
        m.set_focus(s.session, 50);
        assert!(!m.is_stale(s.session, 46));
        assert!(m.is_stale(s.session, 40));
        assert!(m.is_stale(s.session + 1, 50), "other session");
    }
}
