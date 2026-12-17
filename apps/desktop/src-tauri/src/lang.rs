//! Interface language: follow the system, or a choice made in Settings
//! (SPEC §2.2). Stored in `<runtime_dir>/ui.json`; the tray menu and
//! notifications read it, the web front end keeps its own copy.

use serde::{Deserialize, Serialize};
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    System,
    En,
    Zh,
}

const FILE: &str = "ui.json";
static CURRENT: AtomicU8 = AtomicU8::new(0);

#[derive(Serialize, Deserialize)]
struct Stored {
    language: Language,
}

fn encode(l: Language) -> u8 {
    match l {
        Language::System => 0,
        Language::En => 1,
        Language::Zh => 2,
    }
}

pub fn current() -> Language {
    match CURRENT.load(Ordering::Relaxed) {
        1 => Language::En,
        2 => Language::Zh,
        _ => Language::System,
    }
}

pub fn load(dir: &Path) {
    let lang = std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|t| serde_json::from_str::<Stored>(&t).ok())
        .map(|s| s.language)
        .unwrap_or(Language::System);
    CURRENT.store(encode(lang), Ordering::Relaxed);
}

pub fn save(dir: &Path, lang: Language) -> std::io::Result<()> {
    CURRENT.store(encode(lang), Ordering::Relaxed);
    let text = serde_json::to_string_pretty(&Stored { language: lang }).unwrap_or_default();
    crate::pipeline::preset::write_atomic(&dir.join(FILE), text.as_bytes())
}

fn system_is_chinese() -> bool {
    sys_locale::get_locale().map(|l| l.to_lowercase().starts_with("zh")).unwrap_or(false)
}

pub fn is_chinese() -> bool {
    match current() {
        Language::Zh => true,
        Language::En => false,
        Language::System => system_is_chinese(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        save(dir.path(), Language::Zh).unwrap();
        CURRENT.store(0, Ordering::Relaxed);
        load(dir.path());
        assert_eq!(current(), Language::Zh);
        assert!(is_chinese());
        save(dir.path(), Language::En).unwrap();
        assert!(!is_chinese());
        save(dir.path(), Language::System).unwrap();
    }
}
