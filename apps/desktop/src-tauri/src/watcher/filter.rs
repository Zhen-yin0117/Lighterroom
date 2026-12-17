//! Which files LighterRoom hands to Lightroom Classic (SPEC module A/B, C).

use std::path::{Path, PathBuf};

/// Image extensions, lower case. SPEC module C list plus TIFF.
pub const SUPPORTED_EXTENSIONS: &[&str] = &[
    // common
    "jpg", "jpeg", "png", "webp", "heic", "heif", "tif", "tiff",
    // raw
    "arw", "cr3", "cr2", "nef", "raf", "dng", "3fr", "orf", "rw2",
];

const TEMP_SUFFIXES: &[&str] = &[".tmp", ".part", ".partial", ".crdownload", ".download"];

/// Hidden, temporary or system files that must never be imported.
pub fn is_ignored(name: &str) -> bool {
    let lower = name.to_lowercase();
    name.starts_with('.') // hidden, .DS_Store, AppleDouble "._x"
        || name.starts_with("~$")
        || lower == "thumbs.db"
        || lower == "desktop.ini"
        || TEMP_SUFFIXES.iter().any(|s| lower.ends_with(s))
}

pub fn is_supported_image(path: &Path) -> bool {
    let Some(name) = path.file_name().and_then(|n| n.to_str()) else {
        return false;
    };
    if is_ignored(name) {
        return false;
    }
    path.extension()
        .and_then(|e| e.to_str())
        .map(|e| SUPPORTED_EXTENSIONS.contains(&e.to_lowercase().as_str()))
        .unwrap_or(false)
}

/// Supported images directly inside `folder` (not recursive: this matches
/// what Lightroom shows for a folder without "Show Photos in Subfolders"),
/// sorted by file name. Paths are kept exactly as the file system returns
/// them (RFC §3.4): no symlink resolution, no case or Unicode changes.
pub fn scan_folder(folder: &Path) -> std::io::Result<Vec<PathBuf>> {
    let mut out = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let entry = entry?;
        if !entry.file_type()?.is_file() {
            continue;
        }
        let path = entry.path();
        if is_supported_image(&path) {
            out.push(path);
        }
    }
    out.sort_by(|a, b| a.file_name().cmp(&b.file_name()));
    Ok(out)
}

/// Strip trailing separators but keep roots like "/" and "C:\".
pub fn normalize_folder(path: &str) -> String {
    let trimmed = path.trim_end_matches(['/', '\\']);
    if trimmed.is_empty() {
        return path[..1].to_string();
    }
    if trimmed.len() == 2 && trimmed.ends_with(':') {
        return format!("{trimmed}\\");
    }
    trimmed.to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn filters_temp_hidden_and_unsupported() {
        assert!(is_supported_image(Path::new("/a/DSC0001.ARW")));
        assert!(is_supported_image(Path::new("/a/img.Cr3")));
        assert!(!is_supported_image(Path::new("/a/.DS_Store")));
        assert!(!is_supported_image(Path::new("/a/._DSC0001.ARW")));
        assert!(!is_supported_image(Path::new("/a/DSC0001.ARW.part")));
        assert!(!is_supported_image(Path::new("/a/notes.txt")));
        assert!(!is_supported_image(Path::new("/a/DSC0001.xmp")));
    }

    #[test]
    fn scan_is_flat_sorted_and_filtered() {
        let dir = tempfile::tempdir().unwrap();
        for f in ["b.NEF", "a.jpg", ".hidden.jpg", "c.tmp", "readme.md"] {
            std::fs::write(dir.path().join(f), b"x").unwrap();
        }
        std::fs::create_dir(dir.path().join("sub")).unwrap();
        std::fs::write(dir.path().join("sub/d.jpg"), b"x").unwrap();
        let names: Vec<_> = scan_folder(dir.path())
            .unwrap()
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.jpg", "b.NEF"]);
    }

    #[test]
    fn normalizes_folder_paths() {
        assert_eq!(normalize_folder("/Photos/2026/"), "/Photos/2026");
        assert_eq!(normalize_folder("/"), "/");
        assert_eq!(normalize_folder("C:\\"), "C:\\");
        assert_eq!(normalize_folder("D:\\Shoot\\"), "D:\\Shoot");
    }
}
