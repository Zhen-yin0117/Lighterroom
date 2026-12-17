//! Watch sessions (M2): keep a folder on disk and its Lightroom Classic
//! folder in step. New images are imported silently with `import_only`,
//! which never moves the user's view (RFC §3.3).
//!
//! One tokio task per enabled session:
//!   notify events ─┐
//!   200 ms tick  ──┼─> Tracker (debounce + write stability) ─> outbox
//!   failed acks  ──┘                                            │
//!                       sync_folder(import_only) <── when LrC is online

use super::filter;
use super::stability::{self, Timing, Tracker};
use crate::ipc::protocol::{Command, SelectPolicy, SyncMode};
use crate::ipc::{Bridge, CommandOutcome};
use crate::sync::{self, SyncError, SyncOptions};
use notify::{EventKind, RecursiveMode, Watcher};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, watch};

const STORE_FILE: &str = "sessions.json";
/// How often an unavailable folder (unplugged drive) is retried.
const RETRY_UNAVAILABLE: Duration = Duration::from_secs(5);
/// How often the folder itself is checked for existence.
const FOLDER_CHECK_EVERY: u32 = 5; // ticks

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SessionConfig {
    pub id: String,
    pub folder: String,
    pub enabled: bool,
    pub added_at_ms: u64,
}

#[derive(Debug, Clone, Copy, Serialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionStatus {
    Paused,
    Starting,
    Watching,
    /// Folder missing or not watchable (drive unplugged); retried every 5 s.
    Unavailable,
}

#[derive(Debug, Clone, Serialize)]
pub struct SessionView {
    pub id: String,
    pub folder: String,
    pub enabled: bool,
    pub status: SessionStatus,
    /// Files seen but not yet stable (still being written).
    pub pending_files: usize,
    /// Stable files waiting for Lightroom Classic to come online.
    pub queued_files: usize,
    pub last_sync_ms: Option<u64>,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum WatchEvent {
    SessionsChanged { sessions: Vec<SessionView> },
    SyncStarted { session_id: String, folder: String, group: String, file_count: usize, command_ids: Vec<String> },
}

#[derive(Debug, thiserror::Error, Serialize)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum WatchError {
    #[error(transparent)]
    Sync(#[from] SyncError),
    #[error("unknown session")]
    UnknownSession,
    #[error("cannot save sessions: {0}")]
    Store(String),
}

struct Entry {
    view: SessionView,
    added_at_ms: u64,
    stop: Option<watch::Sender<bool>>,
}

struct Inner {
    bridge: Bridge,
    store: PathBuf,
    timing: Timing,
    sessions: Mutex<BTreeMap<String, Entry>>,
    events: broadcast::Sender<WatchEvent>,
}

#[derive(Clone)]
pub struct WatchManager {
    inner: Arc<Inner>,
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

impl WatchManager {
    /// Load saved sessions from `dir` and start the enabled ones.
    /// Must be called inside a tokio runtime.
    pub fn start(bridge: Bridge, dir: &Path) -> WatchManager {
        Self::start_with(bridge, dir, Timing::default())
    }

    pub fn start_with(bridge: Bridge, dir: &Path, timing: Timing) -> WatchManager {
        let (events, _) = broadcast::channel(64);
        let mgr = WatchManager {
            inner: Arc::new(Inner {
                bridge,
                store: dir.join(STORE_FILE),
                timing,
                sessions: Mutex::new(BTreeMap::new()),
                events,
            }),
        };
        for cfg in load(&mgr.inner.store) {
            let enabled = cfg.enabled;
            let id = cfg.id.clone();
            mgr.inner.sessions.lock().unwrap().insert(
                cfg.id.clone(),
                Entry {
                    view: SessionView {
                        id: cfg.id,
                        folder: cfg.folder,
                        enabled,
                        status: SessionStatus::Paused,
                        pending_files: 0,
                        queued_files: 0,
                        last_sync_ms: None,
                        error: None,
                    },
                    added_at_ms: cfg.added_at_ms,
                    stop: None,
                },
            );
            if enabled {
                mgr.spawn(&id);
            }
        }
        mgr
    }

    pub fn subscribe(&self) -> broadcast::Receiver<WatchEvent> {
        self.inner.events.subscribe()
    }

    pub fn list(&self) -> Vec<SessionView> {
        self.inner.sessions.lock().unwrap().values().map(|e| e.view.clone()).collect()
    }

    /// Watch a folder (a dropped file means its folder). Adding a folder that
    /// is already listed enables that session instead of adding a second one.
    pub fn add(&self, path: &Path) -> Result<SessionView, WatchError> {
        let folder_path = sync::resolve_folder(path)?;
        let folder = filter::normalize_folder(folder_path.to_str().ok_or(SyncError::NonUtf8Path)?);
        let existing = {
            let sessions = self.inner.sessions.lock().unwrap();
            sessions.values().find(|e| same_folder(&e.view.folder, &folder)).map(|e| e.view.id.clone())
        };
        let id = match existing {
            Some(id) => id,
            None => {
                let id = ulid::Ulid::generate().to_string();
                self.inner.sessions.lock().unwrap().insert(
                    id.clone(),
                    Entry {
                        view: SessionView {
                            id: id.clone(),
                            folder,
                            enabled: false,
                            status: SessionStatus::Paused,
                            pending_files: 0,
                            queued_files: 0,
                            last_sync_ms: None,
                            error: None,
                        },
                        added_at_ms: now_ms(),
                        stop: None,
                    },
                );
                id
            }
        };
        self.set_enabled(&id, true)?;
        self.view(&id).ok_or(WatchError::UnknownSession)
    }

    pub fn set_enabled(&self, id: &str, enabled: bool) -> Result<(), WatchError> {
        let start = {
            let mut sessions = self.inner.sessions.lock().unwrap();
            let e = sessions.get_mut(id).ok_or(WatchError::UnknownSession)?;
            e.view.enabled = enabled;
            if !enabled {
                if let Some(stop) = e.stop.take() {
                    let _ = stop.send(true);
                }
                e.view.status = SessionStatus::Paused;
                e.view.pending_files = 0;
                e.view.queued_files = 0;
                e.view.error = None;
            }
            enabled && e.stop.is_none()
        };
        if start {
            self.spawn(id);
        }
        self.save()?;
        self.inner.changed();
        Ok(())
    }

    pub fn remove(&self, id: &str) -> Result<(), WatchError> {
        {
            let mut sessions = self.inner.sessions.lock().unwrap();
            let mut e = sessions.remove(id).ok_or(WatchError::UnknownSession)?;
            if let Some(stop) = e.stop.take() {
                let _ = stop.send(true);
            }
        }
        self.save()?;
        self.inner.changed();
        Ok(())
    }

    /// Stop every session task (app exit). Saved state is unchanged.
    pub fn shutdown(&self) {
        for e in self.inner.sessions.lock().unwrap().values_mut() {
            if let Some(stop) = e.stop.take() {
                let _ = stop.send(true);
            }
        }
    }

    fn view(&self, id: &str) -> Option<SessionView> {
        self.inner.sessions.lock().unwrap().get(id).map(|e| e.view.clone())
    }

    fn spawn(&self, id: &str) {
        let (tx, rx) = watch::channel(false);
        let folder = {
            let mut sessions = self.inner.sessions.lock().unwrap();
            let Some(e) = sessions.get_mut(id) else { return };
            e.stop = Some(tx);
            e.view.status = SessionStatus::Starting;
            e.view.folder.clone()
        };
        tokio::spawn(run(self.inner.clone(), id.to_string(), PathBuf::from(folder), rx));
    }

    fn save(&self) -> Result<(), WatchError> {
        let configs: Vec<SessionConfig> = self
            .inner
            .sessions
            .lock()
            .unwrap()
            .values()
            .map(|e| SessionConfig {
                id: e.view.id.clone(),
                folder: e.view.folder.clone(),
                enabled: e.view.enabled,
                added_at_ms: e.added_at_ms,
            })
            .collect();
        store(&self.inner.store, &configs).map_err(|e| WatchError::Store(e.to_string()))
    }
}

impl Inner {
    fn changed(&self) {
        let sessions = self.sessions.lock().unwrap().values().map(|e| e.view.clone()).collect();
        let _ = self.events.send(WatchEvent::SessionsChanged { sessions });
    }

    /// Update one session's view; emits only when something changed.
    fn update(&self, id: &str, f: impl FnOnce(&mut SessionView)) {
        let changed = {
            let mut sessions = self.sessions.lock().unwrap();
            let Some(e) = sessions.get_mut(id) else { return };
            let before = serde_json::to_value(&e.view).ok();
            f(&mut e.view);
            before != serde_json::to_value(&e.view).ok()
        };
        if changed {
            self.changed();
        }
    }
}

fn same_folder(a: &str, b: &str) -> bool {
    // Both supported platforms default to case-insensitive volumes.
    a.to_lowercase() == b.to_lowercase()
}

fn load(path: &Path) -> Vec<SessionConfig> {
    std::fs::read(path).ok().and_then(|b| serde_json::from_slice(&b).ok()).unwrap_or_default()
}

fn store(path: &Path, configs: &[SessionConfig]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("json.tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(configs)?)?;
    std::fs::rename(&tmp, path)
}

enum Msg {
    Fs(notify::Result<notify::Event>),
    /// A sync was not acknowledged: send these files again later.
    Retry(Vec<PathBuf>),
}

/// Map an event path to `folder/<name>` (keeping our spelling of the folder,
/// RFC §3.4) if it is a supported image directly inside the folder.
fn own_path(event_path: &Path, folder: &Path, canonical: Option<&Path>) -> Option<PathBuf> {
    let parent = event_path.parent()?;
    let inside = parent == folder || canonical.is_some_and(|c| parent == c);
    if !inside {
        return None;
    }
    let p = folder.join(event_path.file_name()?);
    filter::is_supported_image(&p).then_some(p)
}

async fn run(inner: Arc<Inner>, id: String, folder: PathBuf, mut stop: watch::Receiver<bool>) {
    let (tx, mut rx) = mpsc::unbounded_channel::<Msg>();
    let mut tracker = Tracker::new(inner.timing);
    let mut outbox: BTreeSet<PathBuf> = BTreeSet::new();

    'session: loop {
        // (Re)start watching. notify sends from its own thread.
        let fs_tx = tx.clone();
        let watcher = notify::recommended_watcher(move |res| {
            let _ = fs_tx.send(Msg::Fs(res));
        })
        .and_then(|mut w| w.watch(&folder, RecursiveMode::NonRecursive).map(|_| w));
        let _watcher = match watcher {
            Ok(w) if folder.is_dir() => w,
            Ok(_) | Err(_) => {
                let reason = if folder.is_dir() { "watch_failed" } else { "folder_missing" };
                inner.update(&id, |v| {
                    v.status = SessionStatus::Unavailable;
                    v.error = Some(reason.into());
                });
                tokio::select! {
                    _ = stop.changed() => return,
                    _ = tokio::time::sleep(RETRY_UNAVAILABLE) => continue 'session,
                }
            }
        };
        let canonical = std::fs::canonicalize(&folder).ok();
        inner.update(&id, |v| {
            v.status = SessionStatus::Watching;
            v.error = None;
        });
        tracing::info!(folder = %folder.display(), "watch session started");

        // Catch up with files added while we were not watching. They go
        // through the stability check too, in case one is mid-copy now;
        // files already sent by this task are skipped by the tracker.
        let start = Instant::now();
        if let Ok(files) = filter::scan_folder(&folder) {
            for f in files {
                tracker.touch(f, start);
            }
        }

        let mut tick = tokio::time::interval(stability::TICK);
        tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        let mut ticks: u32 = 0;
        loop {
            tokio::select! {
                _ = stop.changed() => {
                    tracing::info!(folder = %folder.display(), "watch session stopped");
                    return;
                }
                Some(msg) = rx.recv() => match msg {
                    Msg::Fs(Ok(ev)) => {
                        let now = Instant::now();
                        for p in &ev.paths {
                            let Some(own) = own_path(p, &folder, canonical.as_deref()) else { continue };
                            match ev.kind {
                                EventKind::Remove(_) => {
                                    tracker.forget(&own);
                                    outbox.remove(&own);
                                }
                                EventKind::Access(_) => {}
                                // Create, modify, rename (either side) and
                                // "something happened": check the file.
                                _ => tracker.touch(own, now),
                            }
                        }
                    }
                    Msg::Fs(Err(e)) => tracing::warn!(error = %e, "watch error"),
                    Msg::Retry(files) => {
                        for f in files {
                            tracker.unsend(&f);
                            outbox.insert(f);
                        }
                    }
                },
                _ = tick.tick() => {
                    ticks = ticks.wrapping_add(1);
                    if ticks.is_multiple_of(FOLDER_CHECK_EVERY) && !folder.is_dir() {
                        continue 'session; // drops the watcher, then retries
                    }
                    outbox.extend(tracker.tick(Instant::now(), stability::stat));
                    // Hold files while Lightroom Classic is away; a command
                    // sent now would only time out.
                    if !outbox.is_empty() && inner.bridge.status().online {
                        let files: Vec<PathBuf> = std::mem::take(&mut outbox).into_iter().collect();
                        send(&inner, &id, &folder, files, &tx);
                    }
                    let (pending, queued) = (tracker.pending_count(), outbox.len());
                    inner.update(&id, |v| {
                        v.pending_files = pending;
                        v.queued_files = queued;
                    });
                }
            }
        }
    }
}

fn send(inner: &Arc<Inner>, id: &str, folder: &Path, files: Vec<PathBuf>, retry: &mpsc::UnboundedSender<Msg>) {
    let Some(folder_str) = folder.to_str() else { return };
    let strings: Vec<String> = files.iter().filter_map(|p| p.to_str().map(str::to_string)).collect();
    if strings.is_empty() {
        return;
    }
    let plan = sync::plan_files(
        folder_str.to_string(),
        strings,
        SyncOptions { mode: SyncMode::ImportOnly, switch_to: None, select: SelectPolicy::None },
    );
    let mut command_ids = Vec::new();
    for command in plan.commands {
        let slice: Vec<PathBuf> = match &command {
            Command::SyncFolder(s) => s.files.iter().map(PathBuf::from).collect(),
            _ => Vec::new(),
        };
        let (cid, rx) = inner.bridge.send(command);
        command_ids.push(cid);
        let retry = retry.clone();
        tokio::spawn(async move {
            match rx.await {
                Ok(CommandOutcome::Acked { .. }) => {}
                // Lost, refused or timed out: try these files again. If the
                // session has stopped, the message is simply dropped.
                _ => {
                    let _ = retry.send(Msg::Retry(slice));
                }
            }
        });
    }
    tracing::info!(folder = %plan.folder, files = plan.file_count, "watch session sync");
    inner.update(id, |v| v.last_sync_ms = Some(now_ms()));
    let _ = inner.events.send(WatchEvent::SyncStarted {
        session_id: id.to_string(),
        folder: plan.folder,
        group: plan.group,
        file_count: plan.file_count,
        command_ids,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_paths_map_to_our_folder_spelling() {
        let folder = Path::new("/Users/me/Pictures/Shoot");
        let canon = Path::new("/private/Users/me/Pictures/Shoot");
        assert_eq!(
            own_path(Path::new("/private/Users/me/Pictures/Shoot/A.ARW"), folder, Some(canon)),
            Some(PathBuf::from("/Users/me/Pictures/Shoot/A.ARW"))
        );
        assert_eq!(own_path(Path::new("/Users/me/Pictures/Shoot/sub/A.ARW"), folder, None), None);
        assert_eq!(own_path(Path::new("/Users/me/Pictures/Shoot/.A.ARW.tmp"), folder, None), None);
        assert_eq!(own_path(Path::new("/Users/me/Pictures/Shoot/A.xmp"), folder, None), None);
    }

    #[test]
    fn sessions_round_trip_through_the_store() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join(STORE_FILE);
        let cfg = vec![SessionConfig { id: "01X".into(), folder: "/p".into(), enabled: true, added_at_ms: 1 }];
        store(&path, &cfg).unwrap();
        let back = load(&path);
        assert_eq!(back.len(), 1);
        assert_eq!(back[0].folder, "/p");
        assert!(back[0].enabled);
        assert!(load(&dir.path().join("missing.json")).is_empty());
    }
}
