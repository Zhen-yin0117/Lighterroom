//! Dual-channel bridge to the Lightroom Classic plug-in (RFC-0001).
//!
//! - Command channel C: [`socket`] writes NDJSON to the plug-in's LrSocket.
//! - Return channel R: [`http`] receives heartbeats, acks and errors.
//!
//! This module has no Tauri dependency so it can be tested on its own.

pub mod http;
pub mod protocol;
pub mod runtime;
pub mod socket;

use protocol::{Ack, Command, Envelope, ErrorReport, ExportBegin, ExportEnd, ExportTrigger, Heartbeat};
use serde::Serialize;
use serde_json::Value;
use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use tokio::sync::{broadcast, mpsc, oneshot};

/// The plug-in counts as offline after this long without a heartbeat (3 missed beats).
pub const OFFLINE_AFTER: Duration = Duration::from_secs(15);
/// Max commands carried by one heartbeat response.
const FALLBACK_PER_HEARTBEAT: usize = 4;

/// A rejected export request: HTTP status and message.
#[derive(Debug, Clone, PartialEq)]
pub struct ExportRejection {
    pub status: u16,
    pub message: String,
}

/// Receives the export pipeline messages (RFC §4). Implemented by
/// `crate::pipeline`, kept as a trait so this module stays Tauri-free.
pub trait ExportHandler: Send + Sync {
    /// `GET /v1/presets`: what the LrC export dialog offers.
    fn presets(&self) -> Value;
    fn begin(&self, begin: ExportBegin) -> Result<(), ExportRejection>;
    /// Returns the job id for the 202 response.
    fn trigger(&self, trigger: ExportTrigger) -> Result<String, ExportRejection>;
    fn end(&self, end: ExportEnd) -> Result<(), ExportRejection>;
}

#[derive(Debug, Clone)]
pub struct BridgeConfig {
    /// Where runtime.json is written.
    pub runtime_dir: PathBuf,
    /// Version of the plug-in bundled with this build, for update checks.
    pub bundled_plugin_version: Option<String>,
    /// How long to wait for an ack before re-sending once (RFC §3.2: 20 s).
    pub ack_timeout: Duration,
}

impl BridgeConfig {
    pub fn new(runtime_dir: PathBuf) -> Self {
        BridgeConfig { runtime_dir, bundled_plugin_version: None, ack_timeout: Duration::from_secs(20) }
    }
}

/// How a command ended.
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "outcome", rename_all = "snake_case")]
pub enum CommandOutcome {
    Acked {
        ack: Ack,
    },
    Failed {
        error: ErrorReport,
    },
    TimedOut,
    /// Cancelled from the app before an ack came back.
    Cancelled,
}

/// Events for the UI.
#[derive(Debug, Clone, Serialize)]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum BridgeEvent {
    PluginOnline { heartbeat: Heartbeat },
    PluginOffline,
    CommandSent { id: String, command: String, via: &'static str },
    CommandResent { id: String },
    CommandProgress { id: String, done: u32, total: u32 },
    CommandFinished { id: String, command: String, result: CommandOutcome },
    PluginError { error: ErrorReport },
}

#[derive(Debug, Clone, Serialize)]
pub struct LinkStatus {
    pub online: bool,
    pub heartbeat: Option<Heartbeat>,
    pub last_heartbeat_ms_ago: Option<u64>,
    pub desktop_http_port: u16,
    pub pending_commands: usize,
}

struct PendingCommand {
    envelope: Envelope<Value>,
    sent_at: Instant,
    resent: bool,
    /// The plug-in reported progress: it is running this command now.
    running: bool,
    waiter: Option<oneshot::Sender<CommandOutcome>>,
}

#[derive(Default)]
struct PluginLink {
    last_heartbeat: Option<Instant>,
    heartbeat: Option<Heartbeat>,
    online: bool,
}

pub(crate) struct Inner {
    config: BridgeConfig,
    token: String,
    http_port: u16,
    runtime: Mutex<runtime::RuntimeInfo>,
    link: Mutex<PluginLink>,
    pending: Mutex<HashMap<String, PendingCommand>>,
    fallback: Mutex<VecDeque<Envelope<Value>>>,
    events: broadcast::Sender<BridgeEvent>,
    outbox: mpsc::UnboundedSender<Envelope<Value>>,
    /// Set when the socket connection should be dropped and re-opened.
    reconnect_socket: AtomicBool,
    export: OnceLock<Arc<dyn ExportHandler>>,
}

#[derive(Clone)]
pub struct Bridge {
    inner: Arc<Inner>,
}

impl Bridge {
    /// Bind the HTTP server on 127.0.0.1:0, write runtime.json and start
    /// the socket writer and the ack/online watchdog.
    pub async fn start(config: BridgeConfig) -> std::io::Result<Bridge> {
        let listener = tokio::net::TcpListener::bind(("127.0.0.1", 0)).await?;
        let http_port = listener.local_addr()?.port();
        let token = runtime::generate_token();
        let info = runtime::RuntimeInfo::new(http_port, token.clone());
        runtime::write(&config.runtime_dir, &info)?;

        let (events, _) = broadcast::channel(256);
        let (outbox, outbox_rx) = mpsc::unbounded_channel();
        let inner = Arc::new(Inner {
            config,
            token,
            http_port,
            runtime: Mutex::new(info),
            link: Mutex::new(PluginLink::default()),
            pending: Mutex::new(HashMap::new()),
            fallback: Mutex::new(VecDeque::new()),
            events,
            outbox,
            reconnect_socket: AtomicBool::new(false),
            export: OnceLock::new(),
        });
        let bridge = Bridge { inner };

        tokio::spawn(http::serve(listener, bridge.clone()));
        tokio::spawn(socket::writer(bridge.clone(), outbox_rx));
        tokio::spawn(watchdog(bridge.clone()));
        tracing::info!(port = http_port, "bridge started");
        Ok(bridge)
    }

    pub fn http_port(&self) -> u16 {
        self.inner.http_port
    }

    pub fn token(&self) -> &str {
        &self.inner.token
    }

    pub fn bundled_plugin_version(&self) -> Option<&str> {
        self.inner.config.bundled_plugin_version.as_deref()
    }

    /// Connect the export pipeline. Until then the export routes answer 503.
    pub fn set_export_handler(&self, handler: Arc<dyn ExportHandler>) {
        let _ = self.inner.export.set(handler);
    }

    pub(crate) fn export_handler(&self) -> Option<Arc<dyn ExportHandler>> {
        self.inner.export.get().cloned()
    }

    pub fn subscribe(&self) -> broadcast::Receiver<BridgeEvent> {
        self.inner.events.subscribe()
    }

    pub fn status(&self) -> LinkStatus {
        let link = self.inner.link.lock().unwrap();
        LinkStatus {
            online: link.online,
            heartbeat: link.heartbeat.clone(),
            last_heartbeat_ms_ago: link.last_heartbeat.map(|t| t.elapsed().as_millis() as u64),
            desktop_http_port: self.inner.http_port,
            pending_commands: self.inner.pending.lock().unwrap().len(),
        }
    }

    /// Queue a command. Returns its id and a receiver for the outcome.
    pub fn send(&self, command: Command) -> (String, oneshot::Receiver<CommandOutcome>) {
        let envelope = command.into_envelope(&self.inner.token);
        let id = envelope.id.clone();
        let (tx, rx) = oneshot::channel();
        self.inner.pending.lock().unwrap().insert(
            id.clone(),
            PendingCommand {
                envelope: envelope.clone(),
                sent_at: Instant::now(),
                resent: false,
                running: false,
                waiter: Some(tx),
            },
        );
        let _ = self.inner.outbox.send(envelope);
        (id, rx)
    }

    /// Cancels commands. Waiting ones finish as `Cancelled` right away and
    /// leave the fallback queue. One the plug-in is running stays pending:
    /// it stops after its current batch and its ack (status `cancelled`)
    /// tells how many photos were imported before. Returns how many of
    /// `ids` were still unfinished.
    pub fn cancel(&self, ids: &[String]) -> usize {
        let online = self.inner.link.lock().unwrap().online;
        let (waiting, running): (Vec<String>, Vec<String>) = {
            let pending = self.inner.pending.lock().unwrap();
            ids.iter().filter_map(|id| pending.get(id).map(|p| (id.clone(), online && p.running))).fold(
                (Vec::new(), Vec::new()),
                |(mut w, mut r), (id, is_running)| {
                    if is_running {
                        r.push(id)
                    } else {
                        w.push(id)
                    }
                    (w, r)
                },
            )
        };
        if waiting.is_empty() && running.is_empty() {
            return 0;
        }
        self.inner.fallback.lock().unwrap().retain(|e| !waiting.contains(&e.id));
        for id in &waiting {
            self.finish(id, CommandOutcome::Cancelled);
        }
        let waiting: Vec<String> = waiting.into_iter().chain(running.iter().cloned()).collect();
        if online {
            let (cancel_id, _rx) = self.send(Command::Cancel(protocol::Cancel { ids: waiting.clone() }));
            tracing::info!(id = %cancel_id, n = waiting.len(), "cancel sent to plug-in");
        }
        waiting.len()
    }

    /// Remove runtime.json on exit.
    pub fn shutdown(&self) {
        runtime::remove_if_ours(&self.inner.config.runtime_dir);
    }

    fn emit(&self, event: BridgeEvent) {
        let _ = self.inner.events.send(event);
    }

    // ----- called by the HTTP handlers -----

    pub(crate) fn on_heartbeat(&self, hb: Heartbeat) -> Vec<Envelope<Value>> {
        let became_online;
        {
            let mut link = self.inner.link.lock().unwrap();
            let port_changed = link.heartbeat.as_ref().map(|h| h.socket_port) != Some(hb.socket_port);
            if port_changed || hb.socket_state != protocol::SocketState::Connected {
                // The plug-in rebound (new port) or lost our connection.
                self.inner.reconnect_socket.store(true, Ordering::SeqCst);
            }
            became_online = !link.online;
            link.online = true;
            link.last_heartbeat = Some(Instant::now());
            link.heartbeat = Some(hb.clone());
        }
        {
            let mut rt = self.inner.runtime.lock().unwrap();
            if rt.plugin_socket_port != Some(hb.socket_port) {
                rt.plugin_socket_port = Some(hb.socket_port);
                if let Err(e) = runtime::write(&self.inner.config.runtime_dir, &rt) {
                    tracing::warn!("could not update runtime.json: {e}");
                }
            }
        }
        if became_online {
            self.emit(BridgeEvent::PluginOnline { heartbeat: hb });
            // A command may have been written into a dead socket while offline.
            self.inner.reconnect_socket.store(true, Ordering::SeqCst);
        }
        let mut fb = self.inner.fallback.lock().unwrap();
        let n = fb.len().min(FALLBACK_PER_HEARTBEAT);
        fb.drain(..n).collect()
    }

    /// A long import is alive: hold off the re-send and tell the UI.
    pub(crate) fn on_progress(&self, reply_to: &str, p: protocol::Progress) {
        if let Some(c) = self.inner.pending.lock().unwrap().get_mut(reply_to) {
            c.sent_at = Instant::now();
            c.running = true;
        } else {
            return;
        }
        self.emit(BridgeEvent::CommandProgress { id: reply_to.to_string(), done: p.done, total: p.total });
    }

    pub(crate) fn on_ack(&self, reply_to: &str, ack: Ack) {
        self.finish(reply_to, CommandOutcome::Acked { ack });
    }

    pub(crate) fn on_error(&self, reply_to: Option<&str>, error: ErrorReport) {
        match reply_to {
            Some(id) if self.inner.pending.lock().unwrap().contains_key(id) => {
                self.finish(id, CommandOutcome::Failed { error });
            }
            _ => self.emit(BridgeEvent::PluginError { error }),
        }
    }

    fn finish(&self, id: &str, result: CommandOutcome) {
        let Some(mut p) = self.inner.pending.lock().unwrap().remove(id) else {
            tracing::debug!(id, "ack for unknown or finished command");
            return;
        };
        if let Some(w) = p.waiter.take() {
            let _ = w.send(result.clone());
        }
        self.emit(BridgeEvent::CommandFinished { id: id.to_string(), command: p.envelope.kind.clone(), result });
    }

    // ----- called by the socket writer -----

    pub(crate) fn current_socket_port(&self) -> Option<u16> {
        let link = self.inner.link.lock().unwrap();
        if link.online {
            link.heartbeat.as_ref().map(|h| h.socket_port)
        } else {
            None
        }
    }

    pub(crate) fn take_reconnect_hint(&self) -> bool {
        self.inner.reconnect_socket.swap(false, Ordering::SeqCst)
    }

    pub(crate) fn push_fallback(&self, envelope: Envelope<Value>) {
        let mut fb = self.inner.fallback.lock().unwrap();
        if !fb.iter().any(|e| e.id == envelope.id) {
            fb.push_back(envelope);
        }
    }

    pub(crate) fn sent(&self, envelope: &Envelope<Value>, via: &'static str) {
        if let Some(p) = self.inner.pending.lock().unwrap().get_mut(&envelope.id) {
            p.sent_at = Instant::now();
        }
        self.emit(BridgeEvent::CommandSent { id: envelope.id.clone(), command: envelope.kind.clone(), via });
    }
}

/// Every second: mark the plug-in offline after 15 s of silence, and
/// re-send (once, same id) or time out commands without an ack.
async fn watchdog(bridge: Bridge) {
    let mut tick = tokio::time::interval(Duration::from_millis(250));
    loop {
        tick.tick().await;
        let went_offline = {
            let mut link = bridge.inner.link.lock().unwrap();
            let stale = link.last_heartbeat.map(|t| t.elapsed() > OFFLINE_AFTER).unwrap_or(false);
            if link.online && stale {
                link.online = false;
                true
            } else {
                false
            }
        };
        if went_offline {
            tracing::warn!("plug-in heartbeat lost");
            bridge.emit(BridgeEvent::PluginOffline);
        }

        let timeout = bridge.inner.config.ack_timeout;
        let mut resend = Vec::new();
        let mut timed_out = Vec::new();
        {
            let mut pending = bridge.inner.pending.lock().unwrap();
            for (id, p) in pending.iter_mut() {
                if p.sent_at.elapsed() < timeout {
                    continue;
                }
                if p.resent {
                    timed_out.push(id.clone());
                } else {
                    p.resent = true;
                    p.sent_at = Instant::now();
                    resend.push(p.envelope.clone());
                }
            }
        }
        for env in resend {
            tracing::info!(id = %env.id, "no ack yet, re-sending");
            bridge.emit(BridgeEvent::CommandResent { id: env.id.clone() });
            // A silent socket is the usual cause: reconnect before re-sending.
            bridge.inner.reconnect_socket.store(true, Ordering::SeqCst);
            let _ = bridge.inner.outbox.send(env);
        }
        for id in timed_out {
            bridge.finish(&id, CommandOutcome::TimedOut);
        }
    }
}
