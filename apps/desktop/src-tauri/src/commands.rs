//! Tauri commands called by the React front end.

use crate::cull::{CullError, CullManager, CullOpened, Mark, SendScope};
use crate::ipc::protocol::Command;
use crate::ipc::{Bridge, CommandOutcome, LinkStatus};
use crate::plugin_manager::{self, PluginState};
use crate::sync::{self, SyncError, SyncOptions};
use crate::watcher::session::{SessionView, WatchError, WatchManager};
use serde::Serialize;
use std::path::PathBuf;
use std::time::Duration;
use tauri::State;

pub struct AppState {
    pub bridge: Bridge,
    pub watch: WatchManager,
    pub cull: std::sync::Arc<CullManager>,
    /// The plug-in folder shipped with this build.
    pub bundled_plugin: Option<PathBuf>,
}

#[derive(Serialize)]
pub struct StatusDto {
    pub link: LinkStatus,
    pub plugin: PluginState,
    pub bundled_version: Option<String>,
    pub installed_version: Option<String>,
    pub modules_dir: Option<String>,
}

fn installed_version() -> Option<String> {
    plugin_manager::modules_dir()
        .map(|m| m.join(plugin_manager::PLUGIN_DIR_NAME))
        .and_then(|p| plugin_manager::read_plugin_version(&p))
}

#[tauri::command]
pub async fn get_status(state: State<'_, AppState>) -> Result<StatusDto, String> {
    let link = state.bridge.status();
    let installed = installed_version();
    let bundled = state.bridge.bundled_plugin_version().map(str::to_string);
    let online_version = if link.online { link.heartbeat.as_ref().map(|h| h.plugin_version.clone()) } else { None };
    let running = tauri::async_runtime::spawn_blocking(plugin_manager::lrc_running).await.unwrap_or(false);
    let plugin = plugin_manager::evaluate(plugin_manager::Inputs {
        installed_version: installed.as_deref(),
        bundled_version: bundled.as_deref(),
        online_version: online_version.as_deref(),
        lrc_running: running,
    });
    Ok(StatusDto {
        link,
        plugin,
        bundled_version: bundled,
        installed_version: installed,
        modules_dir: plugin_manager::modules_dir().map(|p| p.display().to_string()),
    })
}

#[derive(Serialize)]
pub struct SyncStarted {
    pub group: String,
    pub folder: String,
    pub file_count: usize,
    pub command_ids: Vec<String>,
}

/// Drop target action: silent import + lock folder view + open Develop.
#[tauri::command]
pub fn sync_folder(state: State<'_, AppState>, path: String) -> Result<SyncStarted, SyncError> {
    let plan = sync::plan(std::path::Path::new(&path), SyncOptions::default())?;
    let command_ids = plan
        .commands
        .into_iter()
        .map(|c| state.bridge.send(c).0)
        .collect();
    Ok(SyncStarted { group: plan.group, folder: plan.folder, file_count: plan.file_count, command_ids })
}

/// Round trip through both channels, for Settings & Diagnostics.
#[tauri::command]
pub async fn ping_plugin(state: State<'_, AppState>) -> Result<u64, String> {
    let started = std::time::Instant::now();
    let (_, rx) = state.bridge.send(Command::Ping);
    match tokio::time::timeout(Duration::from_secs(45), rx).await {
        Ok(Ok(CommandOutcome::Acked { .. })) => Ok(started.elapsed().as_millis() as u64),
        Ok(Ok(other)) => Err(format!("{other:?}")),
        _ => Err("timed_out".into()),
    }
}

#[tauri::command]
pub fn install_plugin(state: State<'_, AppState>) -> Result<String, String> {
    let bundled = state.bundled_plugin.as_ref().ok_or("bundled plug-in not found")?;
    let modules = plugin_manager::modules_dir().ok_or("Lightroom Modules folder not found")?;
    plugin_manager::install(bundled, &modules)
        .map(|p| p.display().to_string())
        .map_err(|e| e.to_string())
}

#[tauri::command]
pub fn reveal_modules_dir() -> Result<(), String> {
    let dir = plugin_manager::modules_dir().ok_or("Lightroom Modules folder not found")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let program = "xdg-open";
    std::process::Command::new(program).arg(&dir).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn list_watch_sessions(state: State<'_, AppState>) -> Vec<SessionView> {
    state.watch.list()
}

/// Start watching a folder: new images are imported without moving the view.
#[tauri::command]
pub fn add_watch_session(state: State<'_, AppState>, path: String) -> Result<SessionView, WatchError> {
    state.watch.add(std::path::Path::new(&path))
}

#[tauri::command]
pub fn set_watch_enabled(state: State<'_, AppState>, id: String, enabled: bool) -> Result<(), WatchError> {
    state.watch.set_enabled(&id, enabled)
}

#[tauri::command]
pub fn remove_watch_session(state: State<'_, AppState>, id: String) -> Result<(), WatchError> {
    state.watch.remove(&id)
}

#[tauri::command]
pub async fn cull_open(state: State<'_, AppState>, path: String) -> Result<CullOpened, CullError> {
    let cull = state.cull.clone();
    tauri::async_runtime::spawn_blocking(move || cull.open(std::path::Path::new(&path)))
        .await
        .map_err(|_| CullError::StaleSession)?
}

#[tauri::command]
pub fn cull_set_mark(state: State<'_, AppState>, session: u32, name: String, mark: Mark) -> Result<(), CullError> {
    state.cull.set_mark(session, &name, mark)
}

#[tauri::command]
pub fn cull_focus(state: State<'_, AppState>, session: u32, index: usize) {
    state.cull.set_focus(session, index);
}

/// Send marks to Lightroom Classic: import + ratings/flags/labels + lock the
/// folder view, then show the Library grid.
#[tauri::command]
pub fn cull_send(
    state: State<'_, AppState>,
    session: u32,
    scope: SendScope,
    labels: Vec<String>,
) -> Result<SyncStarted, CullError> {
    let (group, folder, commands, file_count) = state.cull.plan_send(session, scope, &labels)?;
    let command_ids = commands.into_iter().map(|c| state.bridge.send(c).0).collect();
    Ok(SyncStarted { group, folder, file_count, command_ids })
}
