//! LighterRoom desktop companion.

pub mod commands;
pub mod cull;
pub mod diag;
pub mod ipc;
pub mod lang;
pub mod pipeline;
pub mod plugin_manager;
pub mod raw_preview;
pub mod sync;
pub mod wake;
pub mod watcher;

use commands::AppState;
use ipc::{Bridge, BridgeConfig};
use std::path::PathBuf;
use tauri::menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager, RunEvent, WindowEvent};
use watcher::session::WatchManager;

/// Bundled plug-in: the app's resources, or the repo copy in dev builds.
fn bundled_plugin_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    if let Ok(res) = app.path().resource_dir() {
        let p = res.join(plugin_manager::PLUGIN_DIR_NAME);
        if p.join("Info.lua").is_file() {
            return Some(p);
        }
    }
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../../../plugin").join(plugin_manager::PLUGIN_DIR_NAME);
    dev.join("Info.lua").is_file().then_some(dev)
}

fn is_chinese() -> bool {
    lang::is_chinese()
}

fn show_main(app: &tauri::AppHandle) {
    if let Some(w) = app.get_webview_window("main") {
        let _ = w.unminimize();
        let _ = w.show();
        let _ = w.set_focus();
    }
}

fn toggle_window(app: &tauri::AppHandle, label: &str) {
    if let Some(w) = app.get_webview_window(label) {
        if w.is_visible().unwrap_or(false) {
            let _ = w.hide();
        } else {
            let _ = w.show();
            let _ = w.set_focus();
        }
    }
}

fn folder_name(path: &str) -> &str {
    path.rsplit(['/', '\\']).find(|s| !s.is_empty()).unwrap_or(path)
}

/// Tray menu, listing the folders being watched (SPEC §2.1).
fn tray_menu<R: tauri::Runtime, M: Manager<R>>(app: &M, watching: &[String]) -> tauri::Result<Menu<R>> {
    let zh = is_chinese();
    let t = |en: &'static str, cn: &'static str| if zh { cn } else { en };
    let open = MenuItem::with_id(app, "open", t("Open Workspace", "打开工作台"), true, None::<&str>)?;
    let drop = MenuItem::with_id(app, "dropzone", t("Floating Drop Target", "悬浮拖放窗"), true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "quit", t("Quit LighterRoom", "退出 LighterRoom"), true, None::<&str>)?;
    let mut watch_items = Vec::new();
    if watching.is_empty() {
        watch_items.push(MenuItem::with_id(
            app,
            "w-none",
            t("No folders watched", "没有监听中的文件夹"),
            false,
            None::<&str>,
        )?);
    } else {
        watch_items.push(MenuItem::with_id(app, "w-title", t("Watching", "监听中"), false, None::<&str>)?);
        for (i, f) in watching.iter().enumerate() {
            watch_items.push(MenuItem::with_id(
                app,
                format!("w-{i}"),
                format!("  {}", folder_name(f)),
                false,
                None::<&str>,
            )?);
        }
    }
    let sep1 = PredefinedMenuItem::separator(app)?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let mut items: Vec<&dyn IsMenuItem<R>> = vec![&open, &drop, &sep1];
    items.extend(watch_items.iter().map(|m| m as &dyn IsMenuItem<R>));
    items.push(&sep2);
    items.push(&quit);
    Menu::with_items(app, &items)
}

pub(crate) fn watching_folders(sessions: &[watcher::session::SessionView]) -> Vec<String> {
    sessions.iter().filter(|s| s.enabled).map(|s| s.folder.clone()).collect()
}

pub(crate) fn refresh_tray(app: &tauri::AppHandle, watching: &[String]) {
    let Some(tray) = app.tray_by_id("main") else {
        return;
    };
    if let Ok(menu) = tray_menu(app, watching) {
        let _ = tray.set_menu(Some(menu));
    }
    let names: Vec<&str> = watching.iter().map(|f| folder_name(f)).collect();
    let tip = if names.is_empty() { "LighterRoom".to_string() } else { format!("LighterRoom · {}", names.join(", ")) };
    let _ = tray.set_tooltip(Some(tip));
}

fn build_tray(app: &tauri::App, watching: &[String]) -> tauri::Result<()> {
    let menu = tray_menu(app, watching)?;
    let mut builder =
        TrayIconBuilder::with_id("main").tooltip("LighterRoom").menu(&menu).on_menu_event(|app, event| {
            match event.id.as_ref() {
                "open" => toggle_window(app, "main"),
                "dropzone" => toggle_window(app, "dropzone"),
                "quit" => app.exit(0),
                _ => {}
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

/// `lrpreview://localhost/<session>/<index>/<variant>[?pf=1]`, variant is
/// `thumb`, `full` or `fit-<edge>`. Current images render at once on a
/// blocking thread; read-ahead and thumbnails go to the bounded preview pool
/// and read-ahead that the cursor has moved away from is dropped (RFC §5.4).
fn preview_protocol(
    app: &tauri::AppHandle,
    request: tauri::http::Request<Vec<u8>>,
    responder: tauri::UriSchemeResponder,
) {
    use raw_preview::render::Variant;
    use tauri::http::{header, Response, StatusCode};

    fn reply(
        status: StatusCode,
        content_type: &str,
        extra: Option<(&str, String)>,
        body: Vec<u8>,
    ) -> Response<Vec<u8>> {
        let mut b = Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, content_type)
            .header(header::CACHE_CONTROL, "no-store")
            .header(header::ACCESS_CONTROL_ALLOW_ORIGIN, "*")
            .header(header::ACCESS_CONTROL_EXPOSE_HEADERS, "x-lr-meta, x-lr-error");
        if let Some((k, v)) = extra {
            b = b.header(k, v);
        }
        b.body(body).expect("valid response")
    }
    fn error(status: StatusCode, code: &str) -> Response<Vec<u8>> {
        reply(status, "text/plain", Some(("x-lr-error", code.to_string())), code.as_bytes().to_vec())
    }

    let Some(state) = app.try_state::<AppState>() else {
        return responder.respond(error(StatusCode::SERVICE_UNAVAILABLE, "starting"));
    };
    let cull = state.cull.clone();
    let parts: Vec<&str> = request.uri().path().trim_matches('/').split('/').collect();
    let parsed = match parts.as_slice() {
        [s, i, v] => {
            let variant = match *v {
                "thumb" => Some(Variant::Thumb),
                "full" => Some(Variant::Full),
                v => {
                    v.strip_prefix("fit-").and_then(|e| e.parse::<u32>().ok()).map(|e| Variant::Fit(e.clamp(256, 8192)))
                }
            };
            s.parse::<u32>().ok().zip(i.parse::<usize>().ok()).zip(variant)
        }
        _ => None,
    };
    let Some(((session, index), variant)) = parsed else {
        return responder.respond(error(StatusCode::BAD_REQUEST, "bad_request"));
    };
    let prefetch = request.uri().query().is_some_and(|q| q.split('&').any(|kv| kv == "pf=1"));

    let work = move |cull: &cull::CullManager| -> Response<Vec<u8>> {
        if prefetch && cull.is_stale(session, index) {
            return error(StatusCode::CONFLICT, "stale");
        }
        let Some(key) = cull.key(session, index, variant) else {
            return error(StatusCode::NOT_FOUND, "not_found");
        };
        match cull.cache.get(&key).as_ref() {
            Ok(r) => reply(
                StatusCode::OK,
                "image/jpeg",
                Some(("x-lr-meta", serde_json::to_string(r).unwrap_or_default())),
                r.jpeg.clone(),
            ),
            Err(e) => error(StatusCode::UNPROCESSABLE_ENTITY, e.code()),
        }
    };

    if prefetch || variant == Variant::Thumb {
        let c = cull.clone();
        cull.cache.spawn(move |_| responder.respond(work(&c)));
    } else {
        cull.set_focus(session, index);
        tauri::async_runtime::spawn_blocking(move || responder.respond(work(&cull)));
    }
}

/// System notification when an export session is finished (SPEC module D).
fn notify_export_finished(app: &tauri::AppHandle, s: &pipeline::jobs::SessionSummary) {
    use tauri_plugin_notification::NotificationExt;
    let zh = is_chinese();
    let title =
        if zh { format!("导出完成 · {}", s.preset_name) } else { format!("Export finished · {}", s.preset_name) };
    let mut body = if zh {
        format!("{} 张照片，生成 {} 个文件", s.photos, s.outputs_done)
    } else {
        format!("{} photos, {} files", s.photos, s.outputs_done)
    };
    if s.outputs_failed > 0 {
        body.push_str(&if zh {
            format!("，{} 个失败", s.outputs_failed)
        } else {
            format!(", {} failed", s.outputs_failed)
        });
    }
    body.push_str(if zh {
        "。在 LighterRoom 的「导出管道」里打开文件夹。"
    } else {
        ". Open the folder from Export Pipelines."
    });
    if let Err(e) = app.notification().builder().title(title).body(body).show() {
        tracing::warn!("notification failed: {e}");
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let runtime = ipc::runtime::default_dir();
    diag::init_logging(runtime.as_deref());
    if let Some(dir) = &runtime {
        lang::load(dir);
    }
    tracing::info!("LighterRoom {} starting", env!("CARGO_PKG_VERSION"));

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(tauri_plugin_notification::init())
        .register_asynchronous_uri_scheme_protocol("lrpreview", |ctx, request, responder| {
            preview_protocol(ctx.app_handle(), request, responder)
        })
        .setup(|app| {
            let handle = app.handle().clone();
            let bundled = bundled_plugin_dir(&handle);
            let runtime_dir = ipc::runtime::default_dir().ok_or("home folder not found")?;
            let mut config = BridgeConfig::new(runtime_dir.clone());
            config.bundled_plugin_version = bundled.as_deref().and_then(plugin_manager::read_plugin_version);

            let bridge = tauri::async_runtime::block_on(Bridge::start(config))?;
            wake::spawn(bridge.clone());

            // Forward bridge events to every window.
            let mut events = bridge.subscribe();
            let emitter = handle.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match events.recv().await {
                        Ok(ev) => {
                            let _ = emitter.emit("bridge-event", ev);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            });

            // Watch sessions (M2), restored from ~/.lighterroom/sessions.json.
            let watch = tauri::async_runtime::block_on(async { WatchManager::start(bridge.clone(), &runtime_dir) });
            let mut watch_events = watch.subscribe();
            let emitter = handle.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match watch_events.recv().await {
                        Ok(ev) => {
                            if let watcher::session::WatchEvent::SessionsChanged { sessions } = &ev {
                                refresh_tray(&emitter, &watching_folders(sessions));
                            }
                            let _ = emitter.emit("watch-event", ev);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            });

            let watching = watching_folders(&watch.list());
            // Cull (M3): marks in ~/.lighterroom/cull, 768 MB of display JPEGs.
            let cull = std::sync::Arc::new(cull::CullManager::new(runtime_dir.join("cull"), 768 << 20));
            // Export pipeline (M4): presets, frame templates, job journals.
            let presets = std::sync::Arc::new(pipeline::preset::PresetStore::open(runtime_dir.join("pipelines.json")));
            let frames = std::sync::Arc::new(pipeline::frame::FrameLibrary::new(runtime_dir.join("frames")));
            let export = pipeline::jobs::ExportManager::open(runtime_dir.join("jobs"), presets, frames);
            bridge.set_export_handler(std::sync::Arc::new(export.clone()));
            let mut export_events = export.subscribe();
            let emitter = handle.clone();
            tauri::async_runtime::spawn(async move {
                loop {
                    match export_events.recv().await {
                        Ok(ev) => {
                            if let pipeline::jobs::ExportEvent::Finished { summary } = &ev {
                                notify_export_finished(&emitter, summary);
                            }
                            let _ = emitter.emit("export-event", ev);
                        }
                        Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => continue,
                        Err(_) => break,
                    }
                }
            });
            let idle = export.clone();
            std::thread::Builder::new().name("export-timeout".into()).spawn(move || loop {
                std::thread::sleep(std::time::Duration::from_secs(30));
                idle.expire_idle(pipeline::jobs::SESSION_TIMEOUT);
            })?;
            app.manage(AppState {
                bridge,
                watch,
                cull,
                export,
                bundled_plugin: bundled,
                runtime_dir: runtime_dir.clone(),
            });
            build_tray(app, &watching)?;
            // Launching the app by hand opens its window; closing it keeps
            // LighterRoom in the menu bar / tray.
            show_main(app.handle());
            Ok(())
        })
        .on_window_event(|window, event| {
            // Closing a window keeps LighterRoom in the menu bar / tray.
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
            }
        })
        .invoke_handler(tauri::generate_handler![
            commands::get_status,
            commands::sync_folder,
            commands::ping_plugin,
            commands::install_plugin,
            commands::reveal_modules_dir,
            commands::list_watch_sessions,
            commands::add_watch_session,
            commands::set_watch_enabled,
            commands::remove_watch_session,
            commands::cull_open,
            commands::cull_set_mark,
            commands::cull_focus,
            commands::cull_send,
            commands::export_presets,
            commands::export_save_presets,
            commands::export_frames,
            commands::export_import_frame,
            commands::export_sessions,
            commands::export_journal,
            commands::export_trash_master,
            commands::export_preview,
            commands::get_language,
            commands::sync_paths,
            commands::cancel_sync,
            commands::set_language,
            commands::export_diagnostics,
            commands::reveal_folder,
        ])
        .build(tauri::generate_context!())
        .expect("error while building LighterRoom");

    app.run(|handle, event| {
        // Clicking the Dock or Applications icon while LighterRoom runs
        // with its window closed brings the window back.
        #[cfg(target_os = "macos")]
        if let RunEvent::Reopen { .. } = event {
            show_main(handle);
            return;
        }
        if let RunEvent::Exit = event {
            if let Some(state) = handle.try_state::<AppState>() {
                state.watch.shutdown();
                state.bridge.shutdown();
            }
        }
    });
}
