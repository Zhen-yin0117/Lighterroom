//! Finds the Lightroom Classic Modules folder, compares the installed plug-in
//! with the bundled one, and installs or updates it (SPEC module E).

use serde::Serialize;
use std::path::{Path, PathBuf};

pub const PLUGIN_DIR_NAME: &str = "LighterRoom.lrplugin";

/// macOS: `~/Library/Application Support/Adobe/Lightroom/Modules`
/// Windows: `%APPDATA%\Adobe\Lightroom\Modules`
pub fn modules_dir() -> Option<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        dirs::home_dir().map(|h| h.join("Library/Application Support/Adobe/Lightroom/Modules"))
    }
    #[cfg(not(target_os = "macos"))]
    {
        // dirs::data_dir() is %APPDATA% (Roaming) on Windows.
        dirs::data_dir().map(|d| d.join("Adobe").join("Lightroom").join("Modules"))
    }
}

/// Read `VERSION = { major = 0, minor = 1, revision = 0, ... }` from Info.lua.
pub fn parse_info_version(info_lua: &str) -> Option<String> {
    // Find the `VERSION = {` assignment, skipping the word in comments.
    let rest = info_lua.match_indices("VERSION").find_map(|(i, _)| {
        let after = info_lua[i + "VERSION".len()..].trim_start().strip_prefix('=')?;
        after.trim_start().starts_with('{').then_some(after)
    })?;
    let open = rest.find('{')?;
    let close = rest[open..].find('}')? + open;
    let body = &rest[open + 1..close];
    let field = |name: &str| -> Option<u32> {
        let i = body.find(name)?;
        let after = body[i + name.len()..].trim_start().strip_prefix('=')?.trim_start();
        let digits: String = after.chars().take_while(|c| c.is_ascii_digit()).collect();
        digits.parse().ok()
    };
    Some(format!("{}.{}.{}", field("major")?, field("minor")?, field("revision")?))
}

fn parse_semver(v: &str) -> Option<(u32, u32, u32)> {
    let mut it = v.trim().split('.').map(|p| p.parse::<u32>().ok());
    Some((it.next()??, it.next()??, it.next()??))
}

/// True when `a` is an older version than `b`. Unparseable versions are never "older".
pub fn version_less(a: &str, b: &str) -> bool {
    match (parse_semver(a), parse_semver(b)) {
        (Some(x), Some(y)) => x < y,
        _ => false,
    }
}

pub fn read_plugin_version(plugin_dir: &Path) -> Option<String> {
    let text = std::fs::read_to_string(plugin_dir.join("Info.lua")).ok()?;
    parse_info_version(&text)
}

/// The running Lightroom Classic: its pid and how many seconds it has run.
pub fn lrc_process() -> Option<(u32, u64)> {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let mut sys = System::new().ok()?;
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    sys.processes()
        .values()
        .find(|p| is_lrc_name(&p.name().to_string_lossy()))
        .map(|p| (p.pid().as_u32(), p.run_time()))
}

fn is_lrc_name(name: &str) -> bool {
    let name = name.to_lowercase();
    name.contains("lightroom classic") || name == "lightroom.exe" || name == "lightroom"
}

/// The first plug-in version with the lightroom:// wake handler.
pub const WAKE_MIN_VERSION: &str = "0.3.1";

pub fn installed_supports_wake() -> bool {
    modules_dir()
        .map(|m| m.join(PLUGIN_DIR_NAME))
        .and_then(|p| read_plugin_version(&p))
        .is_some_and(|v| !version_less(&v, WAKE_MIN_VERSION))
}

/// Is Lightroom Classic running?
pub fn lrc_running() -> bool {
    use sysinfo::{ProcessRefreshKind, ProcessesToUpdate, System};
    let Ok(mut sys) = System::new() else {
        return false;
    };
    sys.refresh_processes_specifics(ProcessesToUpdate::All, true, ProcessRefreshKind::nothing());
    sys.processes().values().any(|p| is_lrc_name(&p.name().to_string_lossy()))
}

/// What the Settings view and the tray show, in priority order (SPEC module E).
#[derive(Debug, Clone, Serialize, PartialEq)]
#[serde(tag = "state", rename_all = "snake_case")]
pub enum PluginState {
    NotInstalled,
    Outdated {
        installed: String,
        bundled: String,
    },
    LrcNotRunning,
    /// Installed and LrC is running, but no heartbeat: not enabled in
    /// Plug-in Manager, or LrC needs a restart after install.
    NotLoaded,
    Ready,
}

pub struct Inputs<'a> {
    pub installed_version: Option<&'a str>,
    pub bundled_version: Option<&'a str>,
    /// Version reported by the running plug-in's heartbeat, if online.
    pub online_version: Option<&'a str>,
    pub lrc_running: bool,
}

pub fn evaluate(i: Inputs<'_>) -> PluginState {
    let bundled = i.bundled_version.unwrap_or("0.0.0");
    // A plug-in loaded from elsewhere (Plug-in Manager > Add) still counts.
    let effective = i.online_version.or(i.installed_version);
    let Some(installed) = effective else {
        return PluginState::NotInstalled;
    };
    if version_less(installed, bundled) {
        return PluginState::Outdated { installed: installed.to_string(), bundled: bundled.to_string() };
    }
    if i.online_version.is_some() {
        return PluginState::Ready;
    }
    if !i.lrc_running {
        return PluginState::LrcNotRunning;
    }
    PluginState::NotLoaded
}

fn copy_dir(src: &Path, dst: &Path) -> std::io::Result<()> {
    std::fs::create_dir_all(dst)?;
    for entry in std::fs::read_dir(src)? {
        let entry = entry?;
        let target = dst.join(entry.file_name());
        let ty = entry.file_type()?;
        if ty.is_dir() {
            copy_dir(&entry.path(), &target)?;
        } else if ty.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}

/// Copy the bundled plug-in into `modules`. The copy goes to a temporary
/// folder first and replaces the old version only when complete, so a
/// failed copy never leaves a half-installed plug-in behind.
pub fn install(bundled: &Path, modules: &Path) -> std::io::Result<PathBuf> {
    if !bundled.join("Info.lua").is_file() {
        return Err(std::io::Error::new(std::io::ErrorKind::NotFound, "bundled plug-in not found"));
    }
    std::fs::create_dir_all(modules)?;
    let final_dir = modules.join(PLUGIN_DIR_NAME);
    let stamp = crate::ipc::protocol::new_id();
    // These names do not end in .lrplugin, so Lightroom never loads them.
    let tmp_dir = modules.join(format!(".LighterRoom-install-{stamp}"));
    let backup_dir = modules.join(format!(".LighterRoom-previous-{stamp}"));

    if let Err(e) = copy_dir(bundled, &tmp_dir) {
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }
    let had_old = final_dir.exists();
    if had_old {
        std::fs::rename(&final_dir, &backup_dir)?;
    }
    if let Err(e) = std::fs::rename(&tmp_dir, &final_dir) {
        if had_old {
            let _ = std::fs::rename(&backup_dir, &final_dir);
        }
        let _ = std::fs::remove_dir_all(&tmp_dir);
        return Err(e);
    }
    if had_old {
        let _ = std::fs::remove_dir_all(&backup_dir);
    }
    Ok(final_dir)
}

#[cfg(test)]
mod tests {
    use super::*;

    const INFO: &str = r#"return {
        LrSdkVersion = 13.0,
        VERSION = { major = 0, minor = 12, revision = 3, display = "0.12.3" },
    }"#;

    #[test]
    fn parses_info_lua_version() {
        assert_eq!(parse_info_version(INFO).as_deref(), Some("0.12.3"));
        assert_eq!(parse_info_version("return {}"), None);
    }

    #[test]
    fn bundled_info_lua_and_bridge_constant_agree() {
        let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../plugin").join(PLUGIN_DIR_NAME);
        let info = read_plugin_version(&root).expect("bundled Info.lua has VERSION");
        let bridge = std::fs::read_to_string(root.join("Bridge.lua")).unwrap();
        assert!(
            bridge.contains(&format!("PLUGIN_VERSION = \"{info}\"")),
            "Bridge.lua PLUGIN_VERSION must equal Info.lua VERSION ({info})"
        );
        let cargo = env!("CARGO_PKG_VERSION");
        assert_eq!(info, cargo, "plug-in and desktop versions move together");
    }

    #[test]
    fn version_ordering() {
        assert!(version_less("0.1.0", "0.1.1"));
        assert!(version_less("0.9.9", "0.10.0"));
        assert!(!version_less("1.0.0", "1.0.0"));
        assert!(!version_less("garbage", "1.0.0"));
    }

    #[test]
    fn evaluate_priority() {
        let base = |installed, online, running| Inputs {
            installed_version: installed,
            bundled_version: Some("0.2.0"),
            online_version: online,
            lrc_running: running,
        };
        assert_eq!(evaluate(base(None, None, true)), PluginState::NotInstalled);
        assert!(matches!(evaluate(base(Some("0.1.0"), None, true)), PluginState::Outdated { .. }));
        assert_eq!(evaluate(base(Some("0.2.0"), None, false)), PluginState::LrcNotRunning);
        assert_eq!(evaluate(base(Some("0.2.0"), None, true)), PluginState::NotLoaded);
        assert_eq!(evaluate(base(Some("0.2.0"), Some("0.2.0"), true)), PluginState::Ready);
        assert_eq!(evaluate(base(None, Some("0.2.0"), true)), PluginState::Ready);
    }

    #[test]
    fn install_replaces_atomically() {
        let tmp = tempfile::tempdir().unwrap();
        let bundled = tmp.path().join("bundle").join(PLUGIN_DIR_NAME);
        std::fs::create_dir_all(bundled.join("sub")).unwrap();
        std::fs::write(bundled.join("Info.lua"), INFO).unwrap();
        std::fs::write(bundled.join("sub/x.txt"), "x").unwrap();
        let modules = tmp.path().join("Modules");
        std::fs::create_dir_all(modules.join(PLUGIN_DIR_NAME)).unwrap();
        std::fs::write(modules.join(PLUGIN_DIR_NAME).join("old.lua"), "old").unwrap();

        let dir = install(&bundled, &modules).unwrap();
        assert_eq!(read_plugin_version(&dir).as_deref(), Some("0.12.3"));
        assert!(dir.join("sub/x.txt").is_file());
        assert!(!dir.join("old.lua").exists());
        let leftovers: Vec<_> = std::fs::read_dir(&modules).unwrap().collect();
        assert_eq!(leftovers.len(), 1, "no temp or backup folders left behind");
    }
}
