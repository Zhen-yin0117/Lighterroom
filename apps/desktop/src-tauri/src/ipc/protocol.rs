//! IPC message types, RFC-0001 §2. Field names match the JSON Schema in
//! `schemas/ipc-v1.schema.json`.

use serde::{Deserialize, Serialize};

pub const PROTOCOL_VERSION: u32 = 1;

/// Max NDJSON line size we send on the command socket (RFC §2).
pub const MAX_LINE_BYTES: usize = 64 * 1024;
/// Max `files` per `sync_folder` slice (RFC §3.2).
pub const MAX_FILES_PER_SLICE: usize = 500;

pub fn new_id() -> String {
    ulid::Ulid::generate().to_string()
}

pub fn now_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_millis() as i64).unwrap_or(0)
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Envelope<P> {
    pub v: u32,
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String,
    pub ts: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub auth: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reply_to: Option<String>,
    pub payload: P,
}

// ---------------------------------------------------------------------------
// Command channel C: desktop -> plugin
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SyncMode {
    ImportAndLock,
    LockOnly,
    ImportOnly,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Module {
    Library,
    Develop,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SelectPolicy {
    New,
    All,
    First,
    None,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Batch {
    pub seq: u32,
    pub total: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SyncFolder {
    pub folder_path: String,
    pub mode: SyncMode,
    pub files: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch_to: Option<Module>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<SelectPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub only_if_active_source_is: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<Batch>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct MetadataItem {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub rating: Option<u8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pick: Option<i8>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ImportWithMetadata {
    pub folder_path: String,
    pub items: Vec<MetadataItem>,
    #[serde(default)]
    pub overwrite_existing_metadata: bool,
    #[serde(default = "default_true")]
    pub lock_folder: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub switch_to: Option<Module>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub select: Option<SelectPolicy>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub batch: Option<Batch>,
}

fn default_true() -> bool {
    true
}

/// A command for the plugin. Serialized as an [`Envelope`] whose `type`
/// is the variant name in snake_case.
#[derive(Debug, Clone, PartialEq)]
pub enum Command {
    SyncFolder(SyncFolder),
    ImportWithMetadata(ImportWithMetadata),
    Cancel(Cancel),
    Ping,
}

impl Command {
    pub fn kind(&self) -> &'static str {
        match self {
            Command::SyncFolder(_) => "sync_folder",
            Command::ImportWithMetadata(_) => "import_with_metadata",
            Command::Cancel(_) => "cancel",
            Command::Ping => "ping",
        }
    }

    pub fn payload(&self) -> serde_json::Value {
        match self {
            Command::SyncFolder(p) => serde_json::to_value(p).expect("serializable"),
            Command::ImportWithMetadata(p) => serde_json::to_value(p).expect("serializable"),
            Command::Cancel(p) => serde_json::to_value(p).expect("serializable"),
            Command::Ping => serde_json::json!({}),
        }
    }

    /// Wrap in an envelope with a fresh id.
    pub fn into_envelope(self, auth: &str) -> Envelope<serde_json::Value> {
        Envelope {
            v: PROTOCOL_VERSION,
            id: new_id(),
            kind: self.kind().to_string(),
            ts: now_ms(),
            auth: Some(auth.to_string()),
            reply_to: None,
            payload: self.payload(),
        }
    }
}

// ---------------------------------------------------------------------------
// Return channel R: plugin -> desktop
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum SocketState {
    Listening,
    Connected,
    Rebinding,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Mac,
    Win,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Heartbeat {
    pub plugin_version: String,
    pub lrc_version: String,
    #[serde(default)]
    pub sdk_version: Option<f64>,
    pub catalog_name: String,
    pub socket_port: u16,
    pub socket_state: SocketState,
    pub platform: Platform,
    #[serde(default)]
    pub ui_language: Option<String>,
    #[serde(default)]
    pub uptime_s: Option<i64>,
    #[serde(default)]
    pub last_wake_gap_s: Option<i64>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct HeartbeatResponse {
    pub ok: bool,
    pub desktop_version: String,
    pub plugin_update_available: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub fallback_commands: Vec<Envelope<serde_json::Value>>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum AckStatus {
    Ok,
    Partial,
    /// Stopped by a cancel; what was imported before it stays in the catalog.
    Cancelled,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum ErrorCode {
    AuthFailed,
    BadRequest,
    UnsupportedVersion,
    UnsupportedType,
    CatalogWriteTimeout,
    FileNotFound,
    AddPhotoFailed,
    FolderNotRegistered,
    SetSourceFailed,
    MetadataWriteFailed,
    LabelNotInActiveSet,
    ExportRenderFailed,
    PipelineRejected,
    DesktopUnreachable,
    Internal,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct FailedItem {
    pub path: String,
    pub code: ErrorCode,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Ack {
    pub status: AckStatus,
    pub elapsed_ms: i64,
    #[serde(default)]
    pub imported: Option<u32>,
    #[serde(default)]
    pub skipped_existing: Option<u32>,
    #[serde(default)]
    pub metadata_written: Option<u32>,
    #[serde(default, deserialize_with = "vec_or_empty_object")]
    pub failed: Vec<FailedItem>,
    #[serde(default)]
    pub folder_locked: Option<bool>,
    #[serde(default)]
    pub module: Option<Module>,
    #[serde(default)]
    pub batch: Option<Batch>,
    #[serde(default)]
    pub cancelled: Option<bool>,
}

/// Import progress of a running command, posted between transactions.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
pub struct Progress {
    pub done: u32,
    pub total: u32,
}

/// Stops commands: queued ones are dropped, a running one stops after its
/// current transaction.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Cancel {
    pub ids: Vec<String>,
}

/// The Lua JSON encoder writes an empty unmarked table as `{}`. Accept that
/// as an empty list so a plugin bug cannot break ack handling.
fn vec_or_empty_object<'de, D>(d: D) -> Result<Vec<FailedItem>, D::Error>
where
    D: serde::Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum Either {
        List(Vec<FailedItem>),
        Obj(serde_json::Map<String, serde_json::Value>),
    }
    match Either::deserialize(d)? {
        Either::List(v) => Ok(v),
        Either::Obj(m) if m.is_empty() => Ok(Vec::new()),
        Either::Obj(_) => Err(serde::de::Error::custom("failed must be an array")),
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ErrorReport {
    pub code: ErrorCode,
    pub message: String,
    pub retryable: bool,
    #[serde(default)]
    pub detail: Option<serde_json::Value>,
}

// ---------------------------------------------------------------------------
// Export pipeline (R channel, RFC §2.1 export_*, §4)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum MasterDisposition {
    Keep,
    DeleteAfterSuccess,
}

/// Photo metadata read from the catalog, not from the master's EXIF
/// (the export preset may strip metadata).
#[derive(Debug, Clone, Default, Serialize, Deserialize, PartialEq)]
pub struct ExportPhotoMeta {
    pub local_id: i64,
    pub file_name: String,
    #[serde(default)]
    pub capture_time: Option<String>,
    #[serde(default)]
    pub make: Option<String>,
    #[serde(default)]
    pub model: Option<String>,
    #[serde(default)]
    pub lens: Option<String>,
    #[serde(default)]
    pub focal_length_mm: Option<f64>,
    #[serde(default)]
    pub f_number: Option<f64>,
    #[serde(default)]
    pub exposure_time_s: Option<f64>,
    #[serde(default)]
    pub iso: Option<i64>,
    #[serde(default)]
    pub rating: Option<i64>,
    #[serde(default)]
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExportBegin {
    pub export_session_id: String,
    pub preset_id: String,
    pub count: u32,
    pub master_disposition: MasterDisposition,
    #[serde(default)]
    pub reimport_enabled: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExportTrigger {
    pub export_session_id: String,
    pub index: u32,
    pub master_path: String,
    pub master_size: u64,
    /// Cocoa timestamp from LrFileUtils, only compared for equality.
    pub master_mtime: f64,
    pub photo: ExportPhotoMeta,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct ExportEnd {
    pub export_session_id: String,
    pub rendered: u32,
    pub failed: u32,
    pub cancelled: bool,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sync_folder_envelope_matches_schema_shape() {
        let cmd = Command::SyncFolder(SyncFolder {
            folder_path: "/Photos/2026-12-17".into(),
            mode: SyncMode::ImportAndLock,
            files: vec!["/Photos/2026-12-17/A.ARW".into()],
            switch_to: Some(Module::Develop),
            select: Some(SelectPolicy::New),
            only_if_active_source_is: None,
            batch: Some(Batch { seq: 1, total: 1, group: Some(new_id()) }),
        });
        let env = cmd.into_envelope("t".repeat(43).as_str());
        let v = serde_json::to_value(&env).unwrap();
        assert_eq!(v["v"], 1);
        assert_eq!(v["type"], "sync_folder");
        assert_eq!(v["payload"]["mode"], "import_and_lock");
        assert_eq!(v["payload"]["switch_to"], "develop");
        assert_eq!(v["payload"]["select"], "new");
        assert!(v.get("reply_to").is_none());
        assert!(v["payload"].get("only_if_active_source_is").is_none());
        assert_eq!(env.id.len(), 26);
    }

    #[test]
    fn ack_from_lua_parses_including_empty_object_failed() {
        let raw = r#"{"v":1,"id":"01JFG3W7Q8M5V7H2K9R4T6Y8ZB","type":"ack","ts":1,
            "reply_to":"01JFG3W7Q8M5V7H2K9R4T6Y8ZC",
            "payload":{"status":"ok","elapsed_ms":420,"imported":3,"skipped_existing":12,
                       "metadata_written":0,"failed":{},"folder_locked":true,"module":"develop"}}"#;
        let env: Envelope<Ack> = serde_json::from_str(raw).unwrap();
        assert_eq!(env.payload.status, AckStatus::Ok);
        assert!(env.payload.failed.is_empty());
        assert_eq!(env.payload.module, Some(Module::Develop));
    }

    #[test]
    fn ack_with_failures_parses() {
        let raw = r#"{"status":"partial","elapsed_ms":9,
            "failed":[{"path":"/x/a.nef","code":"FILE_NOT_FOUND"}]}"#;
        let ack: Ack = serde_json::from_str(raw).unwrap();
        assert_eq!(ack.failed[0].code, ErrorCode::FileNotFound);
    }

    #[test]
    fn heartbeat_parses() {
        let raw = r#"{"plugin_version":"0.1.0","lrc_version":"15.2.1","sdk_version":15,
            "catalog_name":"Main.lrcat","socket_port":51902,"socket_state":"connected",
            "platform":"mac","ui_language":"zh_cn","uptime_s":30}"#;
        let hb: Heartbeat = serde_json::from_str(raw).unwrap();
        assert_eq!(hb.socket_port, 51902);
        assert_eq!(hb.socket_state, SocketState::Connected);
    }

    #[test]
    fn error_codes_are_screaming_snake() {
        let s = serde_json::to_string(&ErrorCode::CatalogWriteTimeout).unwrap();
        assert_eq!(s, "\"CATALOG_WRITE_TIMEOUT\"");
    }
}
