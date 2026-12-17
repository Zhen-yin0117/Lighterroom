//! Tauri commands called by the React front end.

use crate::cull::{CullError, CullManager, CullOpened, Mark, SendScope};
use crate::ipc::protocol::Command;
use crate::ipc::{Bridge, CommandOutcome, LinkStatus};
use crate::pipeline::frame::{Fields, FrameTemplate};
use crate::pipeline::jobs::{ExportManager, Journal, SessionSummary};
use crate::pipeline::preset::{FrameOptions, Output, Preset};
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
    pub export: ExportManager,
    /// The plug-in folder shipped with this build.
    pub bundled_plugin: Option<PathBuf>,
    /// `~/.lighterroom`.
    pub runtime_dir: PathBuf,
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
    Ok(status_dto(&state).await)
}

async fn status_dto(state: &AppState) -> StatusDto {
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
    StatusDto {
        link,
        plugin,
        bundled_version: bundled,
        installed_version: installed,
        modules_dir: plugin_manager::modules_dir().map(|p| p.display().to_string()),
    }
}

#[tauri::command]
pub fn get_language() -> crate::lang::Language {
    crate::lang::current()
}

/// Saves the interface language and rebuilds the tray menu in it.
#[tauri::command]
pub fn set_language(
    app: tauri::AppHandle,
    state: State<'_, AppState>,
    language: crate::lang::Language,
) -> Result<(), String> {
    crate::lang::save(&state.runtime_dir, language).map_err(|e| e.to_string())?;
    let watching = crate::watching_folders(&state.watch.list());
    crate::refresh_tray(&app, &watching);
    Ok(())
}

#[derive(Serialize)]
pub struct DiagnosticsWritten {
    pub path: String,
    pub files: Vec<String>,
}

/// Writes the redacted diagnostics ZIP to `path` (chosen in a save dialog).
#[tauri::command]
pub async fn export_diagnostics(state: State<'_, AppState>, path: String) -> Result<DiagnosticsWritten, String> {
    let status = serde_json::to_value(status_dto(&state).await).unwrap_or_default();
    let dir = state.runtime_dir.clone();
    let out = PathBuf::from(&path);
    let files = tauri::async_runtime::spawn_blocking(move || {
        crate::diag::write_bundle(&out, &dir, status, &mut crate::diag::Redactor::for_this_machine())
    })
    .await
    .map_err(|e| e.to_string())?
    .map_err(|e| e.to_string())?;
    tracing::info!("diagnostics written ({} files)", files.len());
    Ok(DiagnosticsWritten { path, files })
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
    let command_ids = plan.commands.into_iter().map(|c| state.bridge.send(c).0).collect();
    Ok(SyncStarted { group: plan.group, folder: plan.folder, file_count: plan.file_count, command_ids })
}

#[derive(Serialize)]
pub struct DropResult {
    pub started: Vec<SyncStarted>,
    pub errors: Vec<SyncError>,
}

/// A drop of folders and/or photos: one import per folder. Photos dropped
/// on their own import only themselves, not their whole folder.
#[tauri::command]
pub fn sync_paths(state: State<'_, AppState>, paths: Vec<String>) -> DropResult {
    let paths: Vec<PathBuf> = paths.into_iter().map(PathBuf::from).collect();
    let (plans, errors) = sync::plan_dropped(&paths, SyncOptions::default());
    let started = plans
        .into_iter()
        .map(|plan| SyncStarted {
            command_ids: plan.commands.into_iter().map(|c| state.bridge.send(c).0).collect(),
            group: plan.group,
            folder: plan.folder,
            file_count: plan.file_count,
        })
        .collect();
    DropResult { started, errors }
}

/// Stops an import: commands still waiting are dropped, a running one
/// stops after its current batch of photos.
#[tauri::command]
pub fn cancel_sync(state: State<'_, AppState>, command_ids: Vec<String>) -> usize {
    state.bridge.cancel(&command_ids)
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
    plugin_manager::install(bundled, &modules).map(|p| p.display().to_string()).map_err(|e| e.to_string())
}

fn open_in_file_manager(dir: &std::path::Path) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    let program = "open";
    #[cfg(target_os = "windows")]
    let program = "explorer";
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let program = "xdg-open";
    std::process::Command::new(program).arg(dir).spawn().map_err(|e| e.to_string())?;
    Ok(())
}

#[tauri::command]
pub fn reveal_modules_dir() -> Result<(), String> {
    let dir = plugin_manager::modules_dir().ok_or("Lightroom Modules folder not found")?;
    std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    open_in_file_manager(&dir)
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

// ----- Export pipeline (M4) -----

#[tauri::command]
pub fn export_presets(state: State<'_, AppState>) -> Vec<Preset> {
    state.export.presets().list()
}

#[tauri::command]
pub fn export_save_presets(state: State<'_, AppState>, presets: Vec<Preset>) -> Result<(), String> {
    state.export.presets().save(presets).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn export_frames(state: State<'_, AppState>) -> Vec<FrameTemplate> {
    state.export.frames().list()
}

#[tauri::command]
pub fn export_import_frame(state: State<'_, AppState>, path: String) -> Result<FrameTemplate, String> {
    state.export.frames().import(std::path::Path::new(&path)).map_err(|e| e.to_string())
}

#[tauri::command]
pub fn export_sessions(state: State<'_, AppState>) -> Vec<SessionSummary> {
    state.export.list()
}

#[tauri::command]
pub fn export_journal(state: State<'_, AppState>, session: String) -> Option<Journal> {
    state.export.journal(&session)
}

#[tauri::command]
pub fn export_trash_master(state: State<'_, AppState>, session: String, index: u32) -> Result<(), String> {
    state.export.trash_master(&session, index)
}

/// Open a folder in Finder / Explorer.
#[tauri::command]
pub fn reveal_folder(path: String) -> Result<(), String> {
    let p = std::path::Path::new(&path);
    if !p.is_dir() {
        return Err("folder not found".into());
    }
    open_in_file_manager(p)
}

/// A built-in sample picture: dusk sky, sun, two layers of hills.
fn sample_photo(w: u32, h: u32) -> crate::pipeline::image::Rgb {
    let mut px = Vec::with_capacity((w * h * 3) as usize);
    let (fw, fh) = (w as f32, h as f32);
    for y in 0..h {
        for x in 0..w {
            let (xf, yf) = (x as f32 / fw, y as f32 / fh);
            let mut c = [40.0 + 200.0 * yf.powf(1.4), 50.0 + 110.0 * yf, 110.0 - 30.0 * yf];
            let d = ((xf - 0.68).powi(2) * (fw / fh).powi(2) + (yf - 0.55).powi(2)).sqrt();
            if d < 0.07 {
                c = [255.0, 226.0, 170.0];
            } else if d < 0.2 {
                let g = 1.0 - (d - 0.07) / 0.13;
                c = [c[0] + 60.0 * g, c[1] + 40.0 * g, c[2] + 10.0 * g];
            }
            let hill1 = 0.68 + 0.06 * (xf * 7.0).sin() + 0.03 * (xf * 17.0).cos();
            let hill2 = 0.80 + 0.05 * (xf * 4.0 + 1.0).sin();
            if yf > hill2 {
                c = [22.0, 24.0, 34.0];
            } else if yf > hill1 {
                c = [58.0, 52.0, 72.0];
            }
            px.extend(c.iter().map(|v| v.clamp(0.0, 255.0) as u8));
        }
    }
    crate::pipeline::image::Rgb { w, h, px }
}

#[derive(Serialize)]
pub struct PreviewDto {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
}

/// Render one output of a preset on a sample picture (or a picture the
/// user picked), for the live preview in the pipeline editor.
#[tauri::command]
pub async fn export_preview(
    state: State<'_, AppState>,
    output: Output,
    frame_options: FrameOptions,
    sample_path: Option<String>,
) -> Result<PreviewDto, String> {
    let export = state.export.clone();
    tauri::async_runtime::spawn_blocking(move || {
        use base64::Engine;
        let master = match sample_path {
            Some(p) => {
                let r = crate::raw_preview::render::render(
                    std::path::Path::new(&p),
                    crate::raw_preview::render::Variant::Fit(1400),
                )
                .map_err(|e| e.to_string())?;
                crate::pipeline::image::decode_master(&r.jpeg).map_err(|e| e.to_string())?.0
            }
            None => sample_photo(1500, 1000),
        };
        let frame = match &output.frame {
            Some(id) => Some(export.frames().get(id).map_err(|e| e.to_string())?),
            None => None,
        };
        let mut o = output;
        o.long_edge = Some(1100);
        o.max_kb = None;
        o.quality = 88;
        o.keep_exif = false;
        let fields = Fields::sample_with(&frame_options);
        let enc = crate::pipeline::render_output(&master, &Default::default(), &o, frame.as_ref(), &fields)
            .map_err(|e| e.to_string())?;
        Ok(PreviewDto {
            data_url: format!(
                "data:image/jpeg;base64,{}",
                base64::engine::general_purpose::STANDARD.encode(&enc.bytes)
            ),
            width: enc.width,
            height: enc.height,
        })
    })
    .await
    .map_err(|e| e.to_string())?
}
