//! Export sessions, their journal and cleanup (RFC §4.3, §4.4).
//!
//! Every state change is written atomically to
//! `~/.lighterroom/jobs/<export_session_id>.json`. Outputs are written to a
//! hidden `.partial` file, fsynced, then renamed. A master is moved to the
//! Trash only when the user chose that, LrC has sent `export_end`, every
//! output is done and the file is unchanged since the trigger.

use super::frame::{Fields, FrameLibrary};
use super::preset::{write_atomic, OutputKind, Preset, PresetStore};
use super::{image, render_output};
use crate::ipc::protocol::{new_id, now_ms, ExportBegin, ExportEnd, ExportPhotoMeta, ExportTrigger, MasterDisposition};
use crate::ipc::{ExportHandler, ExportRejection};
use rayon::prelude::*;
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast;

/// A session with no message for this long counts as ended (RFC §4.4.3).
pub const SESSION_TIMEOUT: Duration = Duration::from_secs(10 * 60);
/// Finished journals are removed after this long (RFC §4.4.4).
const JOURNAL_RETENTION_MS: i64 = 7 * 24 * 3600 * 1000;
/// Seconds between 1970-01-01 and 2001-01-01 (Cocoa reference date).
const COCOA_EPOCH_OFFSET: f64 = 978_307_200.0;

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum OutputState {
    Pending,
    Writing,
    Done,
    Failed,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MasterState {
    Kept,
    DeletePending,
    Deleted,
    KeptDueToFailure,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SessionState {
    Open,
    Ended,
    Done,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct OutputRecord {
    pub id: String,
    pub label: String,
    #[serde(rename = "final")]
    pub final_path: String,
    pub state: OutputState,
    #[serde(default)]
    pub error: Option<String>,
    #[serde(default)]
    pub bytes: Option<u64>,
    #[serde(default)]
    pub quality: Option<u8>,
    #[serde(default)]
    pub width: Option<u32>,
    #[serde(default)]
    pub height: Option<u32>,
    #[serde(default)]
    pub max_bytes: Option<u64>,
    #[serde(default)]
    pub ms: Option<u64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Item {
    pub index: u32,
    pub job_id: String,
    pub master_path: String,
    pub master_size: u64,
    pub master_mtime: f64,
    pub photo: ExportPhotoMeta,
    pub outputs: Vec<OutputRecord>,
    pub master_state: MasterState,
}

impl Item {
    fn outputs_finished(&self) -> bool {
        self.outputs.iter().all(|o| matches!(o.state, OutputState::Done | OutputState::Failed))
    }
    fn settled(&self) -> bool {
        self.outputs_finished() && self.master_state != MasterState::DeletePending
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Journal {
    pub session: String,
    pub preset_id: String,
    pub preset: Preset,
    pub disposition: MasterDisposition,
    pub state: SessionState,
    pub created_ms: i64,
    #[serde(default)]
    pub ended_at: Option<i64>,
    #[serde(default)]
    pub finished_ms: Option<i64>,
    #[serde(default)]
    pub timed_out: bool,
    pub expected: u32,
    #[serde(default)]
    pub lrc_failed: u32,
    #[serde(default)]
    pub cancelled: bool,
    pub items: Vec<Item>,
}

/// What the UI lists.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct SessionSummary {
    pub session: String,
    pub preset_name: String,
    pub state: SessionState,
    pub created_ms: i64,
    pub finished_ms: Option<i64>,
    pub timed_out: bool,
    pub cancelled: bool,
    pub expected: u32,
    pub photos: u32,
    pub outputs_total: u32,
    pub outputs_done: u32,
    pub outputs_failed: u32,
    pub masters_deleted: u32,
    pub masters_kept_after_failure: u32,
    /// Folder of the first master, to reveal in Finder / Explorer.
    pub folder: Option<String>,
    pub errors: Vec<String>,
}

impl Journal {
    pub fn summary(&self) -> SessionSummary {
        let outs = self.items.iter().flat_map(|i| i.outputs.iter());
        let count = |s: OutputState| outs.clone().filter(|o| o.state == s).count() as u32;
        let mut errors: Vec<String> = self
            .items
            .iter()
            .flat_map(|i| i.outputs.iter().filter_map(move |o| o.error.as_ref().map(|e| format!("{} · {}: {e}", i.photo.file_name, o.label))))
            .collect();
        errors.truncate(5);
        SessionSummary {
            session: self.session.clone(),
            preset_name: self.preset.name.clone(),
            state: self.state,
            created_ms: self.created_ms,
            finished_ms: self.finished_ms,
            timed_out: self.timed_out,
            cancelled: self.cancelled,
            expected: self.expected,
            photos: self.items.len() as u32,
            outputs_total: outs.clone().count() as u32,
            outputs_done: count(OutputState::Done),
            outputs_failed: count(OutputState::Failed),
            masters_deleted: self.items.iter().filter(|i| i.master_state == MasterState::Deleted).count() as u32,
            masters_kept_after_failure: self.items.iter().filter(|i| i.master_state == MasterState::KeptDueToFailure).count() as u32,
            folder: self.items.first().and_then(|i| Path::new(&i.master_path).parent()).map(|p| p.display().to_string()),
            errors,
        }
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum ExportEvent {
    Updated { summary: SessionSummary },
    Finished { summary: SessionSummary },
}

struct Live {
    journal: Journal,
    last_activity: Instant,
}

struct Inner {
    dir: PathBuf,
    presets: Arc<PresetStore>,
    frames: Arc<FrameLibrary>,
    sessions: Mutex<HashMap<String, Live>>,
    events: broadcast::Sender<ExportEvent>,
    /// Photos in flight (each holds a decoded master in memory).
    item_pool: rayon::ThreadPool,
    /// Outputs of one photo, in parallel.
    output_pool: rayon::ThreadPool,
    /// Moves a master away: the Trash in the app, a plain delete in tests.
    remove: fn(&Path) -> Result<(), String>,
}

fn to_trash(path: &Path) -> Result<(), String> {
    trash::delete(path).map_err(|e| e.to_string())
}

#[derive(Clone)]
pub struct ExportManager {
    inner: Arc<Inner>,
}

/// `IMG_0001.jpg` + `ig45` → `IMG_0001_ig45.jpg`; originals keep their extension.
fn final_path(master: &Path, suffix: &str, kind: OutputKind) -> PathBuf {
    let stem = master.file_stem().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    let ext = match kind {
        OutputKind::Original => master.extension().map(|e| e.to_string_lossy().to_lowercase()).unwrap_or_else(|| "jpg".into()),
        OutputKind::Derived => "jpg".into(),
    };
    master.with_file_name(format!("{stem}_{suffix}.{ext}"))
}

fn partial_path(final_path: &Path) -> PathBuf {
    let name = final_path.file_name().map(|s| s.to_string_lossy().to_string()).unwrap_or_default();
    final_path.with_file_name(format!(".{name}.partial"))
}

fn write_output(final_path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let partial = partial_path(final_path);
    let res = (|| {
        let mut f = std::fs::File::create(&partial)?;
        f.write_all(bytes)?;
        f.sync_all()?;
        std::fs::rename(&partial, final_path)
    })();
    if res.is_err() {
        let _ = std::fs::remove_file(&partial);
    }
    res
}

/// Size and modification time still match what LrC reported.
pub fn master_unchanged(path: &Path, size: u64, cocoa_mtime: f64) -> bool {
    let Ok(md) = std::fs::metadata(path) else { return false };
    if md.len() != size {
        return false;
    }
    let Ok(modified) = md.modified() else { return false };
    let Ok(unix) = modified.duration_since(std::time::UNIX_EPOCH) else { return false };
    (unix.as_secs_f64() - (cocoa_mtime + COCOA_EPOCH_OFFSET)).abs() < 2.0
}

/// Bytes written, JPEG quality and pixel size of one output.
type Written = (u64, Option<u8>, Option<(u32, u32)>);

fn reject(status: u16, message: impl Into<String>) -> ExportRejection {
    ExportRejection { status, message: message.into() }
}

impl ExportManager {
    /// Load journals and run the startup sweep (RFC §4.4.4).
    pub fn open(dir: PathBuf, presets: Arc<PresetStore>, frames: Arc<FrameLibrary>) -> ExportManager {
        Self::open_with(dir, presets, frames, to_trash)
    }

    fn open_with(dir: PathBuf, presets: Arc<PresetStore>, frames: Arc<FrameLibrary>, remove: fn(&Path) -> Result<(), String>) -> ExportManager {
        let cores = std::thread::available_parallelism().map(|n| n.get()).unwrap_or(4);
        let pool = |n: usize, name: &'static str| {
            rayon::ThreadPoolBuilder::new()
                .num_threads(n)
                .thread_name(move |i| format!("{name}-{i}"))
                .build()
                .expect("thread pool")
        };
        let (events, _) = broadcast::channel(256);
        let m = ExportManager {
            inner: Arc::new(Inner {
                dir,
                presets,
                frames,
                sessions: Mutex::new(HashMap::new()),
                events,
                item_pool: pool(2, "export-photo"),
                output_pool: pool(cores.saturating_sub(1).max(2), "export-out"),
                remove,
            }),
        };
        m.sweep();
        m
    }

    pub fn subscribe(&self) -> broadcast::Receiver<ExportEvent> {
        self.inner.events.subscribe()
    }

    pub fn presets(&self) -> &PresetStore {
        &self.inner.presets
    }

    pub fn frames(&self) -> &FrameLibrary {
        &self.inner.frames
    }

    pub fn list(&self) -> Vec<SessionSummary> {
        let mut v: Vec<SessionSummary> = self.inner.sessions.lock().unwrap().values().map(|l| l.journal.summary()).collect();
        v.sort_by_key(|s| std::cmp::Reverse(s.created_ms));
        v
    }

    pub fn journal(&self, session: &str) -> Option<Journal> {
        self.inner.sessions.lock().unwrap().get(session).map(|l| l.journal.clone())
    }

    fn journal_path(&self, session: &str) -> PathBuf {
        self.inner.dir.join(format!("{session}.json"))
    }

    fn persist(&self, j: &Journal) {
        match serde_json::to_vec_pretty(j) {
            Ok(b) => {
                if let Err(e) = write_atomic(&self.journal_path(&j.session), &b) {
                    tracing::warn!("journal {} not written: {e}", j.session);
                }
            }
            Err(e) => tracing::warn!("journal {} not serialised: {e}", j.session),
        }
    }

    fn emit(&self, j: &Journal) {
        let summary = j.summary();
        let ev = if j.state == SessionState::Done { ExportEvent::Finished { summary } } else { ExportEvent::Updated { summary } };
        let _ = self.inner.events.send(ev);
    }

    /// Run `f` on a live session, then persist and notify.
    fn update<T>(&self, session: &str, f: impl FnOnce(&mut Journal) -> T) -> Option<T> {
        let mut sessions = self.inner.sessions.lock().unwrap();
        let live = sessions.get_mut(session)?;
        let out = f(&mut live.journal);
        self.persist(&live.journal);
        self.emit(&live.journal);
        Some(out)
    }

    pub fn begin(&self, b: ExportBegin) -> Result<(), ExportRejection> {
        let preset = self.inner.presets.get(&b.preset_id).ok_or_else(|| reject(422, format!("unknown preset {}", b.preset_id)))?;
        let mut sessions = self.inner.sessions.lock().unwrap();
        if sessions.contains_key(&b.export_session_id) {
            return Ok(()); // retried begin
        }
        let disposition = if b.reimport_enabled { MasterDisposition::Keep } else { b.master_disposition };
        let journal = Journal {
            session: b.export_session_id.clone(),
            preset_id: preset.id.clone(),
            preset,
            disposition,
            state: SessionState::Open,
            created_ms: now_ms(),
            ended_at: None,
            finished_ms: None,
            timed_out: false,
            expected: b.count,
            lrc_failed: 0,
            cancelled: false,
            items: Vec::new(),
        };
        self.persist(&journal);
        self.emit(&journal);
        sessions.insert(b.export_session_id, Live { journal, last_activity: Instant::now() });
        Ok(())
    }

    pub fn trigger(&self, t: ExportTrigger) -> Result<String, ExportRejection> {
        let master = PathBuf::from(&t.master_path);
        if !master.is_absolute() {
            return Err(reject(400, "master_path must be absolute"));
        }
        let job_id;
        {
            let mut sessions = self.inner.sessions.lock().unwrap();
            let live = sessions.get_mut(&t.export_session_id).ok_or_else(|| reject(404, "unknown export session"))?;
            live.last_activity = Instant::now();
            let j = &mut live.journal;
            if let Some(existing) = j.items.iter().find(|i| i.index == t.index) {
                return Ok(existing.job_id.clone()); // retried trigger
            }
            if j.state != SessionState::Open {
                return Err(reject(409, "export session already ended"));
            }
            job_id = new_id();
            let outputs = j
                .preset
                .outputs
                .iter()
                .map(|o| OutputRecord {
                    id: o.id.clone(),
                    label: o.label.clone(),
                    final_path: final_path(&master, &o.suffix, o.kind).display().to_string(),
                    state: OutputState::Pending,
                    error: None,
                    bytes: None,
                    quality: None,
                    width: None,
                    height: None,
                    max_bytes: o.max_kb.map(|k| k as u64 * 1000),
                    ms: None,
                })
                .collect();
            let master_state = match j.disposition {
                MasterDisposition::Keep => MasterState::Kept,
                MasterDisposition::DeleteAfterSuccess => MasterState::DeletePending,
            };
            j.items.push(Item {
                index: t.index,
                job_id: job_id.clone(),
                master_path: t.master_path.clone(),
                master_size: t.master_size,
                master_mtime: t.master_mtime,
                photo: t.photo,
                outputs,
                master_state,
            });
            self.persist(j);
            self.emit(j);
        }
        self.spawn_item(t.export_session_id, t.index);
        Ok(job_id)
    }

    pub fn end(&self, e: ExportEnd) -> Result<(), ExportRejection> {
        let found = self.update(&e.export_session_id, |j| {
            if j.ended_at.is_none() {
                j.ended_at = Some(now_ms());
            }
            if j.state == SessionState::Open {
                j.state = SessionState::Ended;
            }
            j.lrc_failed = e.failed;
            j.cancelled = e.cancelled;
        });
        if found.is_none() {
            return Err(reject(404, "unknown export session"));
        }
        self.settle(&e.export_session_id);
        Ok(())
    }

    fn spawn_item(&self, session: String, index: u32) {
        let me = self.clone();
        self.inner.item_pool.spawn(move || me.process_item(&session, index));
    }

    fn process_item(&self, session: &str, index: u32) {
        let Some((item, preset)) = self.update(session, |j| {
            let preset = j.preset.clone();
            j.items.iter().find(|i| i.index == index).cloned().map(|i| (i, preset))
        })
        .flatten() else {
            return;
        };
        let pending: Vec<usize> = item.outputs.iter().enumerate().filter(|(_, o)| o.state == OutputState::Pending).map(|(i, _)| i).collect();
        if pending.is_empty() {
            self.settle(session);
            return;
        }
        let set = |oi: usize, f: &dyn Fn(&mut OutputRecord)| {
            self.update(session, |j| {
                if let Some(o) = j.items.iter_mut().find(|i| i.index == index).and_then(|i| i.outputs.get_mut(oi)) {
                    f(o);
                }
            });
        };
        let started = Instant::now();
        let data = match std::fs::read(&item.master_path) {
            Ok(d) => d,
            Err(e) => {
                for &oi in &pending {
                    set(oi, &|o| {
                        o.state = OutputState::Failed;
                        o.error = Some(format!("master unreadable: {e}"));
                    });
                }
                self.settle(session);
                return;
            }
        };
        let needs_pixels = pending.iter().any(|&oi| preset.outputs.get(oi).is_some_and(|o| o.kind == OutputKind::Derived));
        let decoded = if needs_pixels { Some(image::decode_master(&data)) } else { None };
        let fields = Fields::from_meta(&item.photo, &preset.frame_options);
        self.inner.output_pool.install(|| {
            pending.par_iter().for_each(|&oi| {
                let Some(spec) = preset.outputs.get(oi) else { return };
                let target = PathBuf::from(&item.outputs[oi].final_path);
                set(oi, &|o| o.state = OutputState::Writing);
                let t0 = Instant::now();
                let result: Result<Written, String> = match spec.kind {
                    OutputKind::Original => write_output(&target, &data).map(|_| (data.len() as u64, None, None)).map_err(|e| e.to_string()),
                    OutputKind::Derived => match &decoded {
                        Some(Ok((img, carry))) => {
                            let frame = match &spec.frame {
                                Some(id) => self.inner.frames.get(id).map(Some).map_err(|e| e.to_string()),
                                None => Ok(None),
                            };
                            frame.and_then(|frame| {
                                render_output(img, carry, spec, frame.as_ref(), &fields).map_err(|e| e.to_string()).and_then(|enc| {
                                    write_output(&target, &enc.bytes)
                                        .map(|_| (enc.bytes.len() as u64, Some(enc.quality), Some((enc.width, enc.height))))
                                        .map_err(|e| e.to_string())
                                })
                            })
                        }
                        Some(Err(e)) => Err(e.to_string()),
                        None => Err("master not decoded".into()),
                    },
                };
                let ms = t0.elapsed().as_millis() as u64;
                set(oi, &|o| match &result {
                    Ok((bytes, q, size)) => {
                        o.state = OutputState::Done;
                        o.bytes = Some(*bytes);
                        o.quality = *q;
                        o.width = size.map(|s| s.0);
                        o.height = size.map(|s| s.1);
                        o.ms = Some(ms);
                        o.error = None;
                    }
                    Err(e) => {
                        o.state = OutputState::Failed;
                        o.error = Some(e.clone());
                        o.ms = Some(ms);
                    }
                });
            });
        });
        tracing::info!(session, index, ms = started.elapsed().as_millis() as u64, "export item finished");
        self.settle(session);
    }

    /// Resolve masters whose outputs are finished, and close the session
    /// when every item is settled (RFC §4.4.2).
    fn settle(&self, session: &str) {
        self.update(session, |j| {
            let ended = j.state != SessionState::Open && j.ended_at.is_some();
            let lost = j.state != SessionState::Open && j.ended_at.is_none(); // timed out
            for item in j.items.iter_mut() {
                if item.master_state != MasterState::DeletePending || !item.outputs_finished() {
                    continue;
                }
                if lost {
                    item.master_state = MasterState::KeptDueToFailure;
                    continue;
                }
                if !ended {
                    continue;
                }
                let all_done = item.outputs.iter().all(|o| o.state == OutputState::Done);
                let path = Path::new(&item.master_path);
                // An original output with the same path as the master is the master itself.
                let overwritten = item.outputs.iter().any(|o| Path::new(&o.final_path) == path);
                if all_done && !overwritten && master_unchanged(path, item.master_size, item.master_mtime) {
                    match (self.inner.remove)(path) {
                        Ok(()) => item.master_state = MasterState::Deleted,
                        Err(e) => {
                            tracing::warn!("could not move master to Trash: {e}");
                            item.master_state = MasterState::KeptDueToFailure;
                        }
                    }
                } else {
                    item.master_state = MasterState::KeptDueToFailure;
                }
            }
            if j.state == SessionState::Ended && j.items.iter().all(Item::settled) {
                j.state = SessionState::Done;
                j.finished_ms = Some(now_ms());
            }
        });
    }

    /// Sessions silent for [`SESSION_TIMEOUT`] without `export_end`
    /// end without touching their masters (RFC §4.4.3).
    pub fn expire_idle(&self, timeout: Duration) {
        let idle: Vec<String> = self
            .inner
            .sessions
            .lock()
            .unwrap()
            .iter()
            .filter(|(_, l)| l.journal.state == SessionState::Open && l.last_activity.elapsed() >= timeout)
            .map(|(k, _)| k.clone())
            .collect();
        for s in idle {
            tracing::warn!(session = s, "export session timed out");
            self.update(&s, |j| {
                j.state = SessionState::Ended;
                j.timed_out = true;
            });
            self.settle(&s);
        }
    }

    /// Move a kept master to the Trash by hand (UI "clean up" button).
    pub fn trash_master(&self, session: &str, index: u32) -> Result<(), String> {
        self.update(session, |j| {
            let item = j.items.iter_mut().find(|i| i.index == index).ok_or("unknown item")?;
            if item.master_state == MasterState::Deleted {
                return Ok(());
            }
            if !item.outputs_finished() || item.outputs.iter().any(|o| o.state != OutputState::Done) {
                return Err("not every output finished".to_string());
            }
            let path = Path::new(&item.master_path);
            if !master_unchanged(path, item.master_size, item.master_mtime) {
                return Err("the master changed since the export; not touching it".to_string());
            }
            (self.inner.remove)(path)?;
            item.master_state = MasterState::Deleted;
            Ok(())
        })
        .unwrap_or_else(|| Err("unknown export session".into()))
    }

    /// Startup sweep (RFC §4.4.4).
    fn sweep(&self) {
        let Ok(rd) = std::fs::read_dir(&self.inner.dir) else { return };
        let now = now_ms();
        let mut requeue = Vec::new();
        for entry in rd.flatten() {
            let path = entry.path();
            if path.extension().is_none_or(|e| e != "json") {
                continue;
            }
            let Some(mut j) = std::fs::read(&path).ok().and_then(|b| serde_json::from_slice::<Journal>(&b).ok()) else {
                continue;
            };
            if j.state == SessionState::Done {
                if now - j.finished_ms.unwrap_or(j.created_ms) > JOURNAL_RETENTION_MS {
                    let _ = std::fs::remove_file(&path);
                    continue;
                }
            } else {
                if j.state == SessionState::Open {
                    // The app quit mid-export; LrC has long moved on.
                    j.state = SessionState::Ended;
                    j.timed_out = j.ended_at.is_none();
                }
                for item in j.items.iter_mut() {
                    let master_ok = Path::new(&item.master_path).is_file();
                    let mut again = false;
                    for o in item.outputs.iter_mut() {
                        if matches!(o.state, OutputState::Writing | OutputState::Pending) {
                            let _ = std::fs::remove_file(partial_path(Path::new(&o.final_path)));
                            if master_ok {
                                o.state = OutputState::Pending;
                                again = true;
                            } else {
                                o.state = OutputState::Failed;
                                o.error = Some("master gone after restart".into());
                            }
                        }
                    }
                    if again {
                        requeue.push((j.session.clone(), item.index));
                    }
                }
                self.persist(&j);
            }
            let session = j.session.clone();
            self.inner.sessions.lock().unwrap().insert(session.clone(), Live { journal: j, last_activity: Instant::now() });
            if !requeue.iter().any(|(s, _)| *s == session) {
                self.settle(&session);
            }
        }
        for (s, i) in requeue {
            self.spawn_item(s, i);
        }
    }
}

impl ExportHandler for ExportManager {
    fn presets(&self) -> serde_json::Value {
        let list: Vec<serde_json::Value> = self
            .inner
            .presets
            .list()
            .into_iter()
            .map(|p| {
                let outputs: Vec<&str> = p.outputs.iter().map(|o| o.label.as_str()).collect();
                serde_json::json!({ "id": p.id, "name": p.name, "outputs": outputs })
            })
            .collect();
        serde_json::json!({ "presets": list })
    }
    fn begin(&self, begin: ExportBegin) -> Result<(), ExportRejection> {
        ExportManager::begin(self, begin)
    }
    fn trigger(&self, trigger: ExportTrigger) -> Result<String, ExportRejection> {
        ExportManager::trigger(self, trigger)
    }
    fn end(&self, end: ExportEnd) -> Result<(), ExportRejection> {
        ExportManager::end(self, end)
    }
}

/// Unix seconds → Cocoa seconds, as LrFileUtils reports them.
pub fn to_cocoa(t: std::time::SystemTime) -> f64 {
    t.duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs_f64()).unwrap_or(0.0) - COCOA_EPOCH_OFFSET
}

#[cfg(test)]
mod tests {
    use super::super::image::{encode, testutil::noisy, Carry};
    use super::super::preset::{defaults, PresetStore};
    use super::*;

    struct Env {
        _tmp: tempfile::TempDir,
        out: PathBuf,
        jobs: PathBuf,
        presets: Arc<PresetStore>,
        frames: Arc<FrameLibrary>,
    }

    fn env() -> Env {
        let tmp = tempfile::tempdir().unwrap();
        let out = tmp.path().join("export");
        std::fs::create_dir_all(&out).unwrap();
        Env {
            out,
            jobs: tmp.path().join("jobs"),
            presets: Arc::new(PresetStore::open(tmp.path().join("pipelines.json"))),
            frames: Arc::new(FrameLibrary::new(tmp.path().join("frames"))),
            _tmp: tmp,
        }
    }

    fn master(dir: &Path, name: &str) -> ExportTrigger {
        let p = dir.join(name);
        std::fs::write(&p, encode(&noisy(1200, 800), 95, &Carry { icc: Some(b"srgb".to_vec()), exif: None }, false).unwrap()).unwrap();
        let md = std::fs::metadata(&p).unwrap();
        ExportTrigger {
            export_session_id: String::new(),
            index: 0,
            master_path: p.display().to_string(),
            master_size: md.len(),
            master_mtime: to_cocoa(md.modified().unwrap()),
            photo: ExportPhotoMeta { file_name: name.into(), make: Some("SONY".into()), model: Some("ILCE-7RM5".into()), iso: Some(100), ..Default::default() },
        }
    }

    fn wait_done(m: &ExportManager, s: &str) -> Journal {
        for _ in 0..600 {
            if let Some(j) = m.journal(s) {
                if j.state == SessionState::Done {
                    return j;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        panic!("session {s} did not finish: {:?}", m.journal(s).map(|j| j.summary()));
    }

    #[test]
    fn full_session_makes_every_output_and_trashes_master() {
        let e = env();
        let m = ExportManager::open_with(e.jobs.clone(), e.presets.clone(), e.frames.clone(), |p| std::fs::remove_file(p).map_err(|e| e.to_string()));
        let s = new_id();
        m.begin(ExportBegin { export_session_id: s.clone(), preset_id: "social".into(), count: 2, master_disposition: MasterDisposition::DeleteAfterSuccess, reimport_enabled: false }).unwrap();
        let mut ids = Vec::new();
        for (i, name) in ["A.jpg", "B.jpg"].iter().enumerate() {
            let mut t = master(&e.out, name);
            t.export_session_id = s.clone();
            t.index = i as u32;
            ids.push(m.trigger(t.clone()).unwrap());
            assert_eq!(m.trigger(t).unwrap(), ids[i], "retried trigger is idempotent");
        }
        m.end(ExportEnd { export_session_id: s.clone(), rendered: 2, failed: 0, cancelled: false }).unwrap();
        let j = wait_done(&m, &s);
        let sum = j.summary();
        assert_eq!(sum.outputs_total, 10);
        assert_eq!(sum.outputs_done, 10, "{:?}", sum.errors);
        for item in &j.items {
            assert_eq!(item.master_state, MasterState::Deleted);
            for o in &item.outputs {
                let p = Path::new(&o.final_path);
                assert!(p.is_file(), "{}", o.final_path);
                if let Some(max) = o.max_bytes {
                    assert!(o.bytes.unwrap() < max);
                }
                assert!(!partial_path(p).exists());
            }
        }
        assert!(!e.out.join("A.jpg").exists(), "master moved to Trash");
        assert!(e.out.join("A_orig.jpg").is_file());
        assert!(e.out.join("A_xhs34.jpg").is_file());
        // journal on disk matches
        let disk: Journal = serde_json::from_slice(&std::fs::read(e.jobs.join(format!("{s}.json"))).unwrap()).unwrap();
        assert_eq!(disk.state, SessionState::Done);
    }

    #[test]
    fn master_kept_without_end_or_when_changed() {
        let e = env();
        let m = ExportManager::open_with(e.jobs.clone(), e.presets.clone(), e.frames.clone(), |p| std::fs::remove_file(p).map_err(|e| e.to_string()));
        // changed master: kept
        let s = new_id();
        m.begin(ExportBegin { export_session_id: s.clone(), preset_id: "polaroid".into(), count: 1, master_disposition: MasterDisposition::DeleteAfterSuccess, reimport_enabled: false }).unwrap();
        let mut t = master(&e.out, "C.jpg");
        t.export_session_id = s.clone();
        t.master_size += 1; // pretend the file changed since the trigger
        m.trigger(t).unwrap();
        m.end(ExportEnd { export_session_id: s.clone(), rendered: 1, failed: 0, cancelled: false }).unwrap();
        let j = wait_done(&m, &s);
        assert_eq!(j.items[0].master_state, MasterState::KeptDueToFailure);
        assert!(e.out.join("C.jpg").is_file());

        // no export_end: timeout keeps the master
        let s = new_id();
        m.begin(ExportBegin { export_session_id: s.clone(), preset_id: "polaroid".into(), count: 1, master_disposition: MasterDisposition::DeleteAfterSuccess, reimport_enabled: false }).unwrap();
        let mut t = master(&e.out, "D.jpg");
        t.export_session_id = s.clone();
        m.trigger(t).unwrap();
        for _ in 0..300 {
            if m.journal(&s).unwrap().items[0].outputs_finished() {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        m.expire_idle(Duration::ZERO);
        let j = wait_done(&m, &s);
        assert!(j.timed_out);
        assert_eq!(j.items[0].master_state, MasterState::KeptDueToFailure);
        assert!(e.out.join("D.jpg").is_file());

        // reimport forces keep
        let s = new_id();
        m.begin(ExportBegin { export_session_id: s.clone(), preset_id: "polaroid".into(), count: 1, master_disposition: MasterDisposition::DeleteAfterSuccess, reimport_enabled: true }).unwrap();
        assert_eq!(m.journal(&s).unwrap().disposition, MasterDisposition::Keep);
    }

    #[test]
    fn rejects_unknown_preset_and_session() {
        let e = env();
        let m = ExportManager::open_with(e.jobs.clone(), e.presets.clone(), e.frames.clone(), |p| std::fs::remove_file(p).map_err(|e| e.to_string()));
        let r = m.begin(ExportBegin { export_session_id: new_id(), preset_id: "nope".into(), count: 1, master_disposition: MasterDisposition::Keep, reimport_enabled: false });
        assert_eq!(r.unwrap_err().status, 422);
        let mut t = master(&e.out, "E.jpg");
        t.export_session_id = new_id();
        assert_eq!(m.trigger(t).unwrap_err().status, 404);
        assert!(defaults().iter().any(|p| p.id == "social"));
    }

    #[test]
    fn startup_sweep_removes_partials_and_requeues() {
        let e = env();
        let t0 = master(&e.out, "F.jpg");
        let s = new_id();
        let preset = e.presets.get("polaroid").unwrap();
        let fin = final_path(Path::new(&t0.master_path), "polaroid", OutputKind::Derived);
        std::fs::write(partial_path(&fin), b"half").unwrap();
        let j = Journal {
            session: s.clone(),
            preset_id: preset.id.clone(),
            preset,
            disposition: MasterDisposition::Keep,
            state: SessionState::Ended,
            created_ms: now_ms(),
            ended_at: Some(now_ms()),
            finished_ms: None,
            timed_out: false,
            expected: 1,
            lrc_failed: 0,
            cancelled: false,
            items: vec![Item {
                index: 0,
                job_id: new_id(),
                master_path: t0.master_path.clone(),
                master_size: t0.master_size,
                master_mtime: t0.master_mtime,
                photo: t0.photo.clone(),
                outputs: vec![OutputRecord {
                    id: "polaroid".into(),
                    label: "p".into(),
                    final_path: fin.display().to_string(),
                    state: OutputState::Writing,
                    error: None,
                    bytes: None,
                    quality: None,
                    width: None,
                    height: None,
                    max_bytes: Some(5_000_000),
                    ms: None,
                }],
                master_state: MasterState::Kept,
            }],
        };
        std::fs::create_dir_all(&e.jobs).unwrap();
        std::fs::write(e.jobs.join(format!("{s}.json")), serde_json::to_vec(&j).unwrap()).unwrap();
        let m = ExportManager::open_with(e.jobs.clone(), e.presets.clone(), e.frames.clone(), |p| std::fs::remove_file(p).map_err(|e| e.to_string()));
        let j = wait_done(&m, &s);
        assert_eq!(j.items[0].outputs[0].state, OutputState::Done);
        assert!(fin.is_file());
        assert!(!partial_path(&fin).exists());
        assert!(e.out.join("F.jpg").is_file(), "keep means keep");
    }
}
