//! Logging to `~/.lighterroom/desktop.log`, crash capture, and the redacted
//! diagnostics bundle (SPEC module E).
//!
//! The bundle hides the local user name, the home folder and photo file
//! names. It keeps OS and Lightroom Classic versions, heartbeat state, the
//! plug-in log, the desktop log (with Rust panics and their backtraces) and
//! recent export journals.

use std::collections::HashMap;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use serde_json::{json, Value};

pub const LOG_FILE: &str = "desktop.log";
const LOG_MAX_BYTES: u64 = 2 << 20;
/// Each log goes into the bundle trimmed to its last this-many bytes.
const LOG_TAIL_BYTES: u64 = 512 << 10;
const JOURNALS_IN_BUNDLE: usize = 10;

/// File extensions treated as photo names and replaced in the bundle.
const PHOTO_EXTS: &[&str] = &[
    "jpg", "jpeg", "png", "webp", "heic", "heif", "tif", "tiff", "dng", "arw", "srf", "sr2", "cr2", "cr3", "crw",
    "nef", "nrw", "raf", "orf", "rw2", "pef", "3fr", "fff", "iiq", "x3f", "srw", "erf", "mef", "mos", "rwl", "psd",
    "psb", "xmp", "partial",
];

// ---------------------------------------------------------------------------
// Logging

/// A writer that appends to the desktop log and starts it over past
/// `LOG_MAX_BYTES`, keeping one `.1` copy.
struct RollingFile {
    path: PathBuf,
    file: Option<File>,
}

impl RollingFile {
    fn open(path: PathBuf) -> Self {
        let file = OpenOptions::new().create(true).append(true).open(&path).ok();
        Self { path, file }
    }

    fn write_line(&mut self, buf: &[u8]) -> io::Result<usize> {
        if let Some(f) = &self.file {
            if f.metadata().map(|m| m.len() > LOG_MAX_BYTES).unwrap_or(false) {
                let _ = fs::rename(&self.path, self.path.with_extension("log.1"));
                self.file = OpenOptions::new().create(true).append(true).open(&self.path).ok();
            }
        }
        match &mut self.file {
            Some(f) => f.write(buf),
            None => Ok(buf.len()),
        }
    }
}

static LOG: Mutex<Option<RollingFile>> = Mutex::new(None);

#[derive(Clone, Copy)]
struct LogWriter;

impl Write for LogWriter {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        let _ = io::stderr().write_all(buf);
        match LOG.lock() {
            Ok(mut g) => match g.as_mut() {
                Some(f) => f.write_line(buf),
                None => Ok(buf.len()),
            },
            Err(_) => Ok(buf.len()),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// Logs to stderr and to `<runtime_dir>/desktop.log`, and records panics
/// with a backtrace before the default hook runs.
pub fn init_logging(runtime_dir: Option<&Path>) {
    if let Some(dir) = runtime_dir {
        let _ = fs::create_dir_all(dir);
        if let Ok(mut g) = LOG.lock() {
            *g = Some(RollingFile::open(dir.join(LOG_FILE)));
        }
    }
    let _ = tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "lighterroom=info".into()),
        )
        .with_ansi(false)
        .with_writer(|| LogWriter)
        .try_init();

    let default_hook = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let backtrace = std::backtrace::Backtrace::force_capture();
        let thread = std::thread::current().name().unwrap_or("unnamed").to_string();
        tracing::error!("panic on thread {thread}: {info}\n{backtrace}");
        default_hook(info);
    }));
}

// ---------------------------------------------------------------------------
// Redaction

/// Replaces the home folder, the user name and photo file names. The same
/// name always maps to the same placeholder within one bundle, so log lines
/// about one photo can still be followed.
pub struct Redactor {
    homes: Vec<String>,
    user: Option<String>,
    names: HashMap<String, String>,
}

impl Redactor {
    pub fn new(home: Option<&Path>, user: Option<&str>) -> Self {
        let mut homes = Vec::new();
        if let Some(h) = home.map(|h| h.to_string_lossy().trim_end_matches(['/', '\\']).to_string()) {
            if h.len() > 1 {
                homes.push(h.replace('\\', "/"));
                homes.push(h.replace('/', "\\"));
                // As it appears inside JSON strings.
                homes.push(h.replace('/', "\\").replace('\\', "\\\\"));
                homes.push(h);
            }
        }
        homes.sort_by_key(|h| std::cmp::Reverse(h.len()));
        homes.dedup();
        let user = user.map(str::trim).filter(|u| u.len() >= 2).map(str::to_string);
        Self { homes, user, names: HashMap::new() }
    }

    pub fn for_this_machine() -> Self {
        let home = dirs::home_dir();
        let user = std::env::var("USER").or_else(|_| std::env::var("USERNAME")).ok().or_else(|| {
            home.as_ref().and_then(|h| h.file_name()).map(|n| n.to_string_lossy().to_string())
        });
        Self::new(home.as_deref(), user.as_deref())
    }

    pub fn redact(&mut self, text: &str) -> String {
        let mut s = text.to_string();
        for h in &self.homes {
            s = s.replace(h.as_str(), "~");
        }
        if let Some(u) = &self.user {
            s = replace_word(&s, u, "<user>");
        }
        self.redact_photo_names(&s)
    }

    fn redact_photo_names(&mut self, s: &str) -> String {
        let is_sep = |c: char| {
            c.is_whitespace() || matches!(c, '/' | '\\' | '"' | '\'' | ',' | '(' | ')' | '[' | ']' | '{' | '}' | '=' | ':' | ';' | '<' | '>' | '|')
        };
        let mut out = String::with_capacity(s.len());
        let mut token = String::new();
        for c in s.chars() {
            if is_sep(c) {
                out.push_str(&self.map_token(&token));
                token.clear();
                out.push(c);
            } else {
                token.push(c);
            }
        }
        out.push_str(&self.map_token(&token));
        out
    }

    fn map_token(&mut self, token: &str) -> String {
        // "IMG_1.jpg." at the end of a sentence: keep the trailing dots.
        let core = token.trim_end_matches('.');
        let tail = &token[core.len()..];
        let Some((stem, ext)) = core.rsplit_once('.') else { return token.to_string() };
        if stem.is_empty() || !PHOTO_EXTS.contains(&ext.to_ascii_lowercase().as_str()) {
            return token.to_string();
        }
        let next = self.names.len() + 1;
        let placeholder = self.names.entry(stem.to_string()).or_insert_with(|| format!("photo-{next}")).clone();
        format!("{placeholder}.{ext}{tail}")
    }
}

/// Replaces `word` where it is not part of a longer identifier.
fn replace_word(s: &str, word: &str, with: &str) -> String {
    let ident = |c: char| c.is_alphanumeric() || c == '_';
    let mut out = String::with_capacity(s.len());
    let mut rest = s;
    while let Some(i) = rest.find(word) {
        let before = rest[..i].chars().next_back();
        let after = rest[i + word.len()..].chars().next();
        out.push_str(&rest[..i]);
        if before.is_some_and(ident) || after.is_some_and(ident) {
            out.push_str(word);
        } else {
            out.push_str(with);
        }
        rest = &rest[i + word.len()..];
    }
    out.push_str(rest);
    out
}

// ---------------------------------------------------------------------------
// Bundle

/// The last `max` bytes of a file, starting at a line boundary.
fn tail(path: &Path, max: u64) -> Option<String> {
    let mut f = File::open(path).ok()?;
    let len = f.metadata().ok()?.len();
    let start = len.saturating_sub(max);
    f.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::new();
    f.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf).to_string();
    Some(if start > 0 {
        let cut = text.find('\n').map(|i| i + 1).unwrap_or(0);
        format!("[… {start} earlier bytes left out]\n{}", &text[cut..])
    } else {
        text
    })
}

/// Where Lightroom Classic writes the plug-in's own log (`LrLogger`).
fn lrc_plugin_logs() -> Vec<PathBuf> {
    let mut out = Vec::new();
    if let Some(home) = dirs::home_dir() {
        out.push(home.join("Library/Logs/Adobe/Lightroom/LrClassicLogs/LighterRoom.log"));
        out.push(home.join("Documents/LrClassicLogs/LighterRoom.log"));
    }
    if let Some(local) = dirs::data_local_dir() {
        out.push(local.join("Adobe/Lightroom/Logs/LrClassicLogs/LighterRoom.log"));
    }
    out
}

fn system_info() -> Value {
    let memory_gb = sysinfo::System::new().ok().map(|mut sys| {
        sys.refresh_memory();
        (sys.total_memory() as f64 / (1u64 << 30) as f64 * 10.0).round() / 10.0
    });
    json!({
        "os": sysinfo::System::long_os_version().ok(),
        "kernel": sysinfo::System::kernel_version().ok(),
        "arch": std::env::consts::ARCH,
        "cpus": std::thread::available_parallelism().map(|n| n.get()).unwrap_or(0),
        "memory_gb": memory_gb,
        "locale": sys_locale::get_locale(),
    })
}

/// Writes the bundle to `out` and returns the list of files it holds.
/// `status` is the app's own status report (versions, heartbeat, plug-in).
pub fn write_bundle(out: &Path, runtime_dir: &Path, status: Value, redactor: &mut Redactor) -> io::Result<Vec<String>> {
    let mut entries: Vec<(String, String)> = Vec::new();

    let summary = json!({
        "generated_at": chrono_like_now(),
        "app_version": env!("CARGO_PKG_VERSION"),
        "system": system_info(),
        "status": status,
    });
    entries.push(("summary.json".into(), serde_json::to_string_pretty(&summary).unwrap_or_default()));

    let add_log = |name: &str, path: &Path, entries: &mut Vec<(String, String)>| {
        if let Some(text) = tail(path, LOG_TAIL_BYTES) {
            entries.push((name.to_string(), text));
        }
    };
    add_log("logs/desktop.log", &runtime_dir.join(LOG_FILE), &mut entries);
    add_log("logs/desktop.log.1", &runtime_dir.join("desktop.log.1"), &mut entries);
    add_log("logs/plugin.log", &runtime_dir.join("plugin.log"), &mut entries);
    if let Some(p) = lrc_plugin_logs().into_iter().find(|p| p.is_file()) {
        add_log("logs/lrc-plugin.log", &p, &mut entries);
    }

    // runtime.json without the secret.
    if let Ok(text) = fs::read_to_string(runtime_dir.join("runtime.json")) {
        if let Ok(mut v) = serde_json::from_str::<Value>(&text) {
            if let Some(o) = v.as_object_mut() {
                o.remove("auth_token");
            }
            entries.push(("state/runtime.json".into(), serde_json::to_string_pretty(&v).unwrap_or_default()));
        }
    }
    for name in ["sessions.json", "pipelines.json"] {
        if let Ok(text) = fs::read_to_string(runtime_dir.join(name)) {
            entries.push((format!("state/{name}"), text));
        }
    }

    // The most recent export journals.
    if let Ok(dir) = fs::read_dir(runtime_dir.join("jobs")) {
        let mut journals: Vec<(std::time::SystemTime, PathBuf)> = dir
            .flatten()
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "json"))
            .filter_map(|p| Some((fs::metadata(&p).ok()?.modified().ok()?, p)))
            .collect();
        journals.sort_by_key(|(t, _)| std::cmp::Reverse(*t));
        for (i, (_, p)) in journals.into_iter().take(JOURNALS_IN_BUNDLE).enumerate() {
            if let Ok(text) = fs::read_to_string(&p) {
                entries.push((format!("jobs/export-{}.json", i + 1), text));
            }
        }
    }

    entries.push((
        "README.txt".into(),
        "LighterRoom diagnostics. User name, home folder and photo file names are replaced \
         (~, <user>, photo-N). Attach this file to a GitHub issue.\n"
            .into(),
    ));

    let tmp = out.with_extension("zip.partial");
    {
        let file = File::create(&tmp)?;
        let mut zip = zip::ZipWriter::new(file);
        let opts = zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
        for (name, text) in &entries {
            zip.start_file(name.as_str(), opts).map_err(io::Error::other)?;
            zip.write_all(redactor.redact(text).as_bytes())?;
        }
        zip.finish().map_err(io::Error::other)?.sync_all()?;
    }
    fs::rename(&tmp, out)?;
    Ok(entries.into_iter().map(|(n, _)| n).collect())
}

/// UTC time as `YYYY-MM-DDTHH:MM:SSZ`, without a date crate.
fn chrono_like_now() -> String {
    let secs = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let (days, rem) = (secs / 86_400, secs % 86_400);
    // Civil-from-days (Howard Hinnant).
    let z = days as i64 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z", rem / 3600, rem % 3600 / 60, rem % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn redactor() -> Redactor {
        Redactor::new(Some(Path::new("/Users/alice")), Some("alice"))
    }

    #[test]
    fn hides_home_user_and_photo_names() {
        let mut r = redactor();
        let line = r.redact("master /Users/alice/Pictures/Trip/DSC01234.ARW, user alice, next DSC01234.ARW.");
        assert_eq!(line, "master ~/Pictures/Trip/photo-1.ARW, user <user>, next photo-1.ARW.");
        assert!(!line.contains("alice"));
    }

    #[test]
    fn same_name_same_placeholder_and_json_safe() {
        let mut r = redactor();
        let a = r.redact(r#"{"file_name":"IMG_1.jpg","master_path":"C:\\Users\\alice\\x\\IMG_2.CR3"}"#);
        let b = r.redact("IMG_2.CR3 IMG_1.jpg");
        assert_eq!(b, "photo-2.CR3 photo-1.jpg");
        assert!(serde_json::from_str::<Value>(&a).is_ok(), "{a}");
        assert!(a.contains("photo-1.jpg") && a.contains("photo-2.CR3"), "{a}");
    }

    #[test]
    fn user_name_inside_other_words_is_kept() {
        let mut r = Redactor::new(None, Some("al"));
        assert_eq!(r.redact("al: normal, also al"), "<user>: normal, also <user>");
        assert_eq!(r.redact("version 1.2.jpg-like"), "version 1.2.jpg-like");
    }

    #[test]
    fn bundle_has_no_secrets_or_names() {
        let dir = tempfile::tempdir().unwrap();
        let rt = dir.path();
        fs::write(rt.join("runtime.json"), r#"{"auth_token":"SECRET","desktop_http_port":1}"#).unwrap();
        fs::write(rt.join("plugin.log"), "export: master /Users/alice/Pictures/A7_0001.ARW\n").unwrap();
        fs::create_dir_all(rt.join("jobs")).unwrap();
        fs::write(rt.join("jobs/x.json"), r#"{"file_name":"A7_0001.ARW"}"#).unwrap();
        let out = rt.join("diag.zip");
        let files = write_bundle(&out, rt, json!({"lrc":"15.2.1"}), &mut redactor()).unwrap();
        assert!(files.contains(&"logs/plugin.log".to_string()));
        assert!(files.contains(&"jobs/export-1.json".to_string()));

        let mut zip = zip::ZipArchive::new(File::open(&out).unwrap()).unwrap();
        let mut all = String::new();
        for i in 0..zip.len() {
            zip.by_index(i).unwrap().read_to_string(&mut all).unwrap();
        }
        assert!(!all.contains("SECRET"));
        assert!(!all.contains("alice"));
        assert!(!all.contains("A7_0001"));
        assert!(all.contains("~/Pictures/photo-1.ARW"));
        assert!(all.contains("15.2.1"));
    }

    #[test]
    fn tail_starts_on_a_line() {
        let dir = tempfile::tempdir().unwrap();
        let p = dir.path().join("l.log");
        fs::write(&p, "first line\nsecond line\nthird\n").unwrap();
        let t = tail(&p, 12).unwrap();
        assert!(t.ends_with("third\n") && !t.contains("first"), "{t}");
    }

    #[test]
    fn utc_date_format() {
        let s = chrono_like_now();
        assert_eq!(s.len(), 20);
        assert!(s.starts_with("20") && s.ends_with('Z'));
    }
}
