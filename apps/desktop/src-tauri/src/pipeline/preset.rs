//! Pipeline presets (SPEC module D): one preset defines several outputs
//! made in parallel from one LrC master. Stored in
//! `~/.lighterroom/pipelines.json`.

use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

/// How a derived output meets its aspect ratio.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum Fit {
    /// Center crop to the ratio.
    #[default]
    Crop,
    /// Keep the whole picture, fill the rest with white.
    PadWhite,
    /// Keep the whole picture, fill the rest with a blurred, darkened copy.
    PadBlur,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Default)]
#[serde(rename_all = "snake_case")]
pub enum OutputKind {
    /// Byte copy of the master: full size, EXIF and ICC kept.
    Original,
    /// Resized / cropped / padded / framed JPEG.
    #[default]
    Derived,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Output {
    /// Stable id, used in the journal and in the file suffix by default.
    pub id: String,
    pub label: String,
    #[serde(default)]
    pub kind: OutputKind,
    /// Appended to the master's stem: `IMG_0001_<suffix>.jpg`.
    pub suffix: String,
    /// Width:height, e.g. `[3, 4]`. None keeps the photo's own ratio.
    #[serde(default)]
    pub aspect: Option<[u32; 2]>,
    #[serde(default)]
    pub fit: Fit,
    /// Long edge of the final file in pixels. Never upscales.
    #[serde(default)]
    pub long_edge: Option<u32>,
    /// Frame template id, see `frame::FrameLibrary`.
    #[serde(default)]
    pub frame: Option<String>,
    /// Strict upper bound for the file size, in KB (1000 bytes).
    #[serde(default)]
    pub max_kb: Option<u32>,
    /// JPEG quality ceiling; the size search only goes down from here.
    #[serde(default = "default_quality")]
    pub quality: u8,
    /// Copy the master's EXIF into this output (off by default: GPS etc.).
    #[serde(default)]
    pub keep_exif: bool,
}

fn default_quality() -> u8 {
    92
}

/// Options for the nameplate shared by every framed output of a preset.
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Default)]
pub struct FrameOptions {
    /// Personal signature, e.g. "© Zhen".
    #[serde(default)]
    pub signature: String,
    /// Fields to leave out: any of make, model, lens, focal, aperture,
    /// shutter, iso, date.
    #[serde(default)]
    pub hide: Vec<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct Preset {
    pub id: String,
    pub name: String,
    pub outputs: Vec<Output>,
    #[serde(default)]
    pub frame_options: FrameOptions,
}

#[derive(Debug, thiserror::Error, PartialEq)]
pub enum PresetError {
    #[error("preset needs a name")]
    NoName,
    #[error("preset needs at least one output")]
    NoOutputs,
    #[error("duplicate preset id {0}")]
    DuplicatePreset(String),
    #[error("output {0}: {1}")]
    BadOutput(String, &'static str),
    #[error("could not save presets: {0}")]
    Io(String),
}

fn valid_suffix(s: &str) -> bool {
    !s.is_empty() && s.len() <= 32 && s.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

impl Preset {
    pub fn validate(&self) -> Result<(), PresetError> {
        if self.name.trim().is_empty() || self.id.trim().is_empty() {
            return Err(PresetError::NoName);
        }
        if self.outputs.is_empty() {
            return Err(PresetError::NoOutputs);
        }
        let mut ids = std::collections::HashSet::new();
        let mut suffixes = std::collections::HashSet::new();
        for o in &self.outputs {
            let bad = |m| Err(PresetError::BadOutput(o.label.clone(), m));
            if !ids.insert(o.id.as_str()) {
                return bad("duplicate id");
            }
            if !valid_suffix(&o.suffix) {
                return bad("suffix may only use letters, digits, - and _");
            }
            if !suffixes.insert(o.suffix.as_str()) {
                return bad("two outputs share a suffix");
            }
            if let Some([w, h]) = o.aspect {
                if w == 0 || h == 0 || w > 100 || h > 100 {
                    return bad("aspect ratio out of range");
                }
            }
            if let Some(l) = o.long_edge {
                if !(256..=16384).contains(&l) {
                    return bad("long edge must be 256–16384 px");
                }
            }
            if let Some(kb) = o.max_kb {
                if kb < 100 {
                    return bad("size limit must be at least 100 KB");
                }
            }
            if !(40..=100).contains(&o.quality) {
                return bad("quality must be 40–100");
            }
        }
        Ok(())
    }
}

fn derived(id: &str, label: &str, aspect: Option<[u32; 2]>, fit: Fit, long: u32, frame: Option<&str>, max_kb: Option<u32>) -> Output {
    Output {
        id: id.into(),
        label: label.into(),
        kind: OutputKind::Derived,
        suffix: id.into(),
        aspect,
        fit,
        long_edge: Some(long),
        frame: frame.map(str::to_string),
        max_kb,
        quality: 92,
        keep_exif: false,
    }
}

fn original() -> Output {
    Output {
        id: "orig".into(),
        label: "原图归档".into(),
        kind: OutputKind::Original,
        suffix: "orig".into(),
        aspect: None,
        fit: Fit::Crop,
        long_edge: None,
        frame: None,
        max_kb: None,
        quality: 100,
        keep_exif: true,
    }
}

/// The presets a fresh install starts with.
pub fn defaults() -> Vec<Preset> {
    vec![
        Preset {
            id: "orig-frame".into(),
            name: "原图 + 铭牌".into(),
            outputs: vec![original(), derived("frame", "经典白边铭牌", None, Fit::Crop, 2560, Some("classic-white"), Some(5000))],
            frame_options: FrameOptions::default(),
        },
        Preset {
            id: "social".into(),
            name: "社媒多规格".into(),
            outputs: vec![
                original(),
                derived("xhs34", "小红书 3:4", Some([3, 4]), Fit::PadBlur, 2560, None, Some(5000)),
                derived("ig45", "Instagram 4:5", Some([4, 5]), Fit::Crop, 2160, None, Some(5000)),
                derived("reel916", "抖音/Reels 9:16", Some([9, 16]), Fit::PadBlur, 1920, None, Some(5000)),
                derived("dark", "暗房深边铭牌", None, Fit::Crop, 2048, Some("darkroom"), Some(5000)),
            ],
            frame_options: FrameOptions::default(),
        },
        Preset {
            id: "polaroid".into(),
            name: "拍立得".into(),
            outputs: vec![derived("polaroid", "拍立得", None, Fit::Crop, 2048, Some("polaroid"), Some(5000))],
            frame_options: FrameOptions::default(),
        },
    ]
}

/// Presets on disk, with defaults when the file is missing or unreadable.
pub struct PresetStore {
    path: PathBuf,
    presets: Mutex<Vec<Preset>>,
}

impl PresetStore {
    pub fn open(path: PathBuf) -> PresetStore {
        let presets = std::fs::read(&path)
            .ok()
            .and_then(|b| serde_json::from_slice::<Vec<Preset>>(&b).ok())
            .filter(|v| !v.is_empty() && v.iter().all(|p| p.validate().is_ok()))
            .unwrap_or_else(defaults);
        PresetStore { path, presets: Mutex::new(presets) }
    }

    pub fn list(&self) -> Vec<Preset> {
        self.presets.lock().unwrap().clone()
    }

    pub fn get(&self, id: &str) -> Option<Preset> {
        self.presets.lock().unwrap().iter().find(|p| p.id == id).cloned()
    }

    pub fn save(&self, presets: Vec<Preset>) -> Result<(), PresetError> {
        if presets.is_empty() {
            return Err(PresetError::NoOutputs);
        }
        let mut seen = std::collections::HashSet::new();
        for p in &presets {
            p.validate()?;
            if !seen.insert(p.id.clone()) {
                return Err(PresetError::DuplicatePreset(p.id.clone()));
            }
        }
        let bytes = serde_json::to_vec_pretty(&presets).map_err(|e| PresetError::Io(e.to_string()))?;
        write_atomic(&self.path, &bytes).map_err(|e| PresetError::Io(e.to_string()))?;
        *self.presets.lock().unwrap() = presets;
        Ok(())
    }
}

/// Write to a temporary sibling, fsync, then rename over the target.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let tmp = path.with_extension("tmp");
    {
        let mut f = std::fs::File::create(&tmp)?;
        f.write_all(bytes)?;
        f.sync_all()?;
    }
    std::fs::rename(&tmp, path)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_round_trip() {
        for p in defaults() {
            p.validate().unwrap();
        }
        let dir = tempfile::tempdir().unwrap();
        let store = PresetStore::open(dir.path().join("pipelines.json"));
        assert_eq!(store.list(), defaults());
        let mut list = store.list();
        list[0].name = "Mine".into();
        store.save(list.clone()).unwrap();
        assert_eq!(PresetStore::open(dir.path().join("pipelines.json")).list(), list);
    }

    #[test]
    fn rejects_bad_outputs() {
        let mut p = defaults().remove(1);
        p.outputs[1].suffix = "a/b".into();
        assert!(matches!(p.validate(), Err(PresetError::BadOutput(..))));
        let mut p = defaults().remove(1);
        p.outputs[2].suffix = p.outputs[1].suffix.clone();
        assert!(p.validate().is_err());
        let mut p = defaults().remove(1);
        p.outputs[1].max_kb = Some(10);
        assert!(p.validate().is_err());
    }
}
