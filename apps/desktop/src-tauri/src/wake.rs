//! Wakes the plug-in when Lightroom Classic runs but the plug-in has not
//! started. Lightroom Classic 15 does not always run a plug-in's init script
//! at launch; opening lightroom://dev.lighterroom.companion/wake loads the
//! plug-in, whose URL handler then starts the bridge.

use crate::ipc::Bridge;
use crate::plugin_manager;
use std::time::{Duration, Instant};

pub const WAKE_URL: &str = "lightroom://dev.lighterroom.companion/wake";
/// Let Lightroom Classic finish starting (and maybe init the plug-in itself).
const GRACE_S: u64 = 15;
const RETRY: Duration = Duration::from_secs(20);
const MAX_TRIES_PER_LAUNCH: u32 = 5;

pub fn spawn(bridge: Bridge) {
    std::thread::Builder::new()
        .name("plugin-wake".into())
        .spawn(move || {
            let mut launch: Option<u32> = None;
            let mut tries = 0u32;
            let mut last: Option<Instant> = None;
            loop {
                std::thread::sleep(Duration::from_secs(5));
                if bridge.status().online {
                    continue;
                }
                let Some((pid, age)) = plugin_manager::lrc_process() else {
                    continue;
                };
                if launch != Some(pid) {
                    launch = Some(pid);
                    tries = 0;
                    last = None;
                }
                if age < GRACE_S || tries >= MAX_TRIES_PER_LAUNCH || last.is_some_and(|t| t.elapsed() < RETRY) {
                    continue;
                }
                if !plugin_manager::installed_supports_wake() {
                    continue;
                }
                tries += 1;
                last = Some(Instant::now());
                tracing::info!(attempt = tries, "plug-in silent, waking it through {WAKE_URL}");
                if let Err(e) = open_url(WAKE_URL) {
                    tracing::warn!("could not open the wake URL: {e}");
                }
            }
        })
        .expect("spawn wake thread");
}

fn open_url(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    let status = std::process::Command::new("open").args(["-g", url]).status()?;
    #[cfg(target_os = "windows")]
    let status = std::process::Command::new("cmd").args(["/C", "start", "", url]).status()?;
    #[cfg(not(any(target_os = "macos", target_os = "windows")))]
    let status = std::process::Command::new("xdg-open").arg(url).status()?;
    if status.success() {
        Ok(())
    } else {
        Err(std::io::Error::other(format!("exit status {status}")))
    }
}
