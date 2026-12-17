//! LighterRoom desktop companion.

pub mod commands;
pub mod ipc;
pub mod plugin_manager;
pub mod sync;
pub mod watcher;

use commands::AppState;
use ipc::{Bridge, BridgeConfig};
use watcher::session::WatchManager;
use std::path::PathBuf;
use tauri::menu::{IsMenuItem, Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::TrayIconBuilder;
use tauri::{Emitter, Manager, RunEvent, WindowEvent};

/// Bundled plug-in: the app's resources, or the repo copy in dev builds.
fn bundled_plugin_dir(app: &tauri::AppHandle) -> Option<PathBuf> {
    if let Ok(res) = app.path().resource_dir() {
        let p = res.join(plugin_manager::PLUGIN_DIR_NAME);
        if p.join("Info.lua").is_file() {
            return Some(p);
        }
    }
    let dev = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../../plugin")
        .join(plugin_manager::PLUGIN_DIR_NAME);
    dev.join("Info.lua").is_file().then_some(dev)
}

fn is_chinese() -> bool {
    sys_locale::get_locale().map(|l| l.to_lowercase().starts_with("zh")).unwrap_or(false)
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
        watch_items.push(MenuItem::with_id(app, "w-none", t("No folders watched", "没有监听中的文件夹"), false, None::<&str>)?);
    } else {
        watch_items.push(MenuItem::with_id(app, "w-title", t("Watching", "监听中"), false, None::<&str>)?);
        for (i, f) in watching.iter().enumerate() {
            watch_items.push(MenuItem::with_id(app, format!("w-{i}"), format!("  {}", folder_name(f)), false, None::<&str>)?);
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

fn watching_folders(sessions: &[watcher::session::SessionView]) -> Vec<String> {
    sessions.iter().filter(|s| s.enabled).map(|s| s.folder.clone()).collect()
}

fn refresh_tray(app: &tauri::AppHandle, watching: &[String]) {
    let Some(tray) = app.tray_by_id("main") else { return };
    if let Ok(menu) = tray_menu(app, watching) {
        let _ = tray.set_menu(Some(menu));
    }
    let names: Vec<&str> = watching.iter().map(|f| folder_name(f)).collect();
    let tip = if names.is_empty() { "LighterRoom".to_string() } else { format!("LighterRoom · {}", names.join(", ")) };
    let _ = tray.set_tooltip(Some(tip));
}

fn build_tray(app: &tauri::App, watching: &[String]) -> tauri::Result<()> {
    let menu = tray_menu(app, watching)?;
    let mut builder = TrayIconBuilder::with_id("main")
        .tooltip("LighterRoom")
        .menu(&menu)
        .on_menu_event(|app, event| match event.id.as_ref() {
            "open" => toggle_window(app, "main"),
            "dropzone" => toggle_window(app, "dropzone"),
            "quit" => app.exit(0),
            _ => {}
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    Ok(())
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "lighterroom=info".into()),
        )
        .init();

    let app = tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .setup(|app| {
            let handle = app.handle().clone();
            let bundled = bundled_plugin_dir(&handle);
            let runtime_dir = ipc::runtime::default_dir().ok_or("home folder not found")?;
            let mut config = BridgeConfig::new(runtime_dir.clone());
            config.bundled_plugin_version = bundled.as_deref().and_then(plugin_manager::read_plugin_version);

            let bridge = tauri::async_runtime::block_on(Bridge::start(config))?;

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
            app.manage(AppState { bridge, watch, bundled_plugin: bundled });
            build_tray(app, &watching)?;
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
        ])
        .build(tauri::generate_context!())
        .expect("error while building LighterRoom");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            if let Some(state) = handle.try_state::<AppState>() {
                state.watch.shutdown();
                state.bridge.shutdown();
            }
        }
    });
}
