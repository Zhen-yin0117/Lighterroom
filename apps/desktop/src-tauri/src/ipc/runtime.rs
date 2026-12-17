//! `~/.lighterroom/runtime.json` handshake file, RFC-0001 §1.

use base64::Engine;
use serde::{Deserialize, Serialize};
use std::io::Write;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct RuntimeInfo {
    pub schema: u32,
    pub desktop_version: String,
    pub pid: u32,
    pub started_at: String,
    pub desktop_http_port: u16,
    pub auth_token: String,
    #[serde(default)]
    pub plugin_socket_port: Option<u16>,
}

/// `~/.lighterroom` (Windows: `%USERPROFILE%\.lighterroom`).
pub fn default_dir() -> Option<PathBuf> {
    dirs::home_dir().map(|h| h.join(".lighterroom"))
}

/// 32 random bytes, base64url without padding: 43 characters.
pub fn generate_token() -> String {
    let bytes: [u8; 32] = rand::random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

fn rfc3339_now() -> String {
    // Seconds precision UTC timestamp without pulling in a date crate.
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let days = secs.div_euclid(86_400);
    let rem = secs.rem_euclid(86_400);
    let (y, m, d) = civil_from_days(days);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        (rem % 3600) / 60,
        rem % 60
    )
}

/// Howard Hinnant's days-to-civil algorithm.
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (if m <= 2 { y + 1 } else { y }, m, d)
}

impl RuntimeInfo {
    pub fn new(http_port: u16, token: String) -> Self {
        RuntimeInfo {
            schema: 1,
            desktop_version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            started_at: rfc3339_now(),
            desktop_http_port: http_port,
            auth_token: token,
            plugin_socket_port: None,
        }
    }
}

/// Write atomically (tmp + rename), mode 0600 on Unix.
pub fn write(dir: &Path, info: &RuntimeInfo) -> std::io::Result<PathBuf> {
    std::fs::create_dir_all(dir)?;
    let final_path = dir.join("runtime.json");
    let tmp_path = dir.join("runtime.json.tmp");
    {
        let mut opts = std::fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp_path)?;
        f.write_all(&serde_json::to_vec_pretty(info).map_err(std::io::Error::other)?)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp_path, &final_path)?;
    Ok(final_path)
}

/// Remove runtime.json, but only if it still belongs to this process.
pub fn remove_if_ours(dir: &Path) {
    let path = dir.join("runtime.json");
    if let Ok(bytes) = std::fs::read(&path) {
        if let Ok(info) = serde_json::from_slice::<RuntimeInfo>(&bytes) {
            if info.pid == std::process::id() {
                let _ = std::fs::remove_file(path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn token_is_43_url_safe_chars() {
        let t = generate_token();
        assert_eq!(t.len(), 43);
        assert!(t.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_'));
        assert_ne!(t, generate_token());
    }

    #[test]
    fn write_and_remove_round_trip() {
        let dir = tempfile::tempdir().unwrap();
        let info = RuntimeInfo::new(51873, generate_token());
        let path = write(dir.path(), &info).unwrap();
        let back: RuntimeInfo = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        assert_eq!(back, info);
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o600);
        }
        remove_if_ours(dir.path());
        assert!(!path.exists());
    }

    #[test]
    fn civil_date_is_correct() {
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(civil_from_days(20_439), (2025, 12, 17));
    }
}
