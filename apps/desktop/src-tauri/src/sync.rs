//! Turns "sync this folder" into `sync_folder` commands, sliced per RFC §3.2.

use crate::ipc::protocol::{self, Batch, Command, Module, SelectPolicy, SyncFolder, SyncMode};
use crate::watcher::filter;
use serde::Serialize;
use std::path::{Path, PathBuf};

#[derive(Debug, thiserror::Error, Serialize, PartialEq)]
#[serde(tag = "code", content = "detail", rename_all = "snake_case")]
pub enum SyncError {
    #[error("path does not exist: {0}")]
    NotFound(String),
    #[error("folder has no supported images: {0}")]
    NoSupportedImages(String),
    #[error("path is not valid UTF-8")]
    NonUtf8Path,
    #[error("cannot read folder: {0}")]
    Io(String),
}

#[derive(Debug, Clone, Copy)]
pub struct SyncOptions {
    pub mode: SyncMode,
    pub switch_to: Option<Module>,
    pub select: SelectPolicy,
}

impl Default for SyncOptions {
    /// The drag-and-drop default (M1): import, lock the folder, open Develop.
    fn default() -> Self {
        SyncOptions { mode: SyncMode::ImportAndLock, switch_to: Some(Module::Develop), select: SelectPolicy::New }
    }
}

#[derive(Debug, Clone)]
pub struct SyncPlan {
    pub folder: String,
    pub group: String,
    pub file_count: usize,
    pub commands: Vec<Command>,
}

/// A dropped file means "its folder".
pub fn resolve_folder(path: &Path) -> Result<PathBuf, SyncError> {
    let meta = std::fs::metadata(path).map_err(|_| SyncError::NotFound(path.display().to_string()))?;
    if meta.is_dir() {
        Ok(path.to_path_buf())
    } else {
        path.parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| SyncError::NotFound(path.display().to_string()))
    }
}

pub fn plan(path: &Path, opts: SyncOptions) -> Result<SyncPlan, SyncError> {
    let folder_path = resolve_folder(path)?;
    let folder = filter::normalize_folder(folder_path.to_str().ok_or(SyncError::NonUtf8Path)?);
    let files: Vec<String> = filter::scan_folder(&folder_path)
        .map_err(|e| SyncError::Io(e.to_string()))?
        .into_iter()
        .filter_map(|p| p.to_str().map(str::to_string))
        .collect();
    if files.is_empty() && opts.mode != SyncMode::LockOnly {
        return Err(SyncError::NoSupportedImages(folder));
    }
    Ok(plan_files(folder, files, opts))
}

/// Slice an explicit file list (watch sessions send only the new files).
/// `import_only` also sets `only_if_active_source_is` to the folder, so the
/// plug-in never moves the user's view (RFC §3.3).
pub fn plan_files(folder: String, files: Vec<String>, opts: SyncOptions) -> SyncPlan {
    let group = protocol::new_id();
    let file_count = files.len();
    // Slice by count (≤ 500) and by bytes, so one line always stays under
    // the 64 KiB socket limit even with very long paths.
    let budget = protocol::MAX_LINE_BYTES - 4096 - folder.len() * 2;
    let mut chunks: Vec<Vec<String>> = vec![Vec::new()];
    let mut bytes = 0usize;
    for f in files {
        // JSON escaping can at most double a path (backslashes on Windows).
        let cost = f.len() * 2 + 3;
        let current = chunks.last_mut().expect("never empty");
        if !current.is_empty() && (current.len() >= protocol::MAX_FILES_PER_SLICE || bytes + cost > budget) {
            chunks.push(Vec::new());
            bytes = 0;
        }
        chunks.last_mut().expect("never empty").push(f);
        bytes += cost;
    }
    let total = chunks.len() as u32;
    let commands = chunks
        .into_iter()
        .enumerate()
        .map(|(i, files)| {
            Command::SyncFolder(SyncFolder {
                folder_path: folder.clone(),
                mode: opts.mode,
                files,
                switch_to: opts.switch_to,
                select: Some(opts.select),
                only_if_active_source_is: (opts.mode == SyncMode::ImportOnly).then(|| folder.clone()),
                batch: Some(Batch { seq: i as u32 + 1, total, group: Some(group.clone()) }),
            })
        })
        .collect();
    SyncPlan { folder, group, file_count, commands }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slices_large_folders_into_one_group() {
        let files: Vec<String> = (0..1201).map(|i| format!("/p/IMG_{i:04}.CR3")).collect();
        let plan = plan_files("/p".into(), files, SyncOptions::default());
        assert_eq!(plan.commands.len(), 3);
        let batches: Vec<_> = plan
            .commands
            .iter()
            .map(|c| match c {
                Command::SyncFolder(s) => (s.files.len(), s.batch.clone().unwrap()),
                _ => unreachable!(),
            })
            .collect();
        assert_eq!(batches[0].0, 500);
        assert_eq!(batches[2].0, 201);
        assert!(batches.iter().all(|(_, b)| b.total == 3 && b.group.as_deref() == Some(plan.group.as_str())));
        assert_eq!(batches[2].1.seq, 3);
    }

    #[test]
    fn every_slice_fits_in_one_socket_line() {
        // 500 long paths must stay under the 64 KiB line limit.
        let long = format!("/Volumes/Photo SSD/{}/", "很长的目录名".repeat(12));
        let files: Vec<String> = (0..500).map(|i| format!("{long}DSC{i:05}.ARW")).collect();
        let plan = plan_files(long.clone(), files, SyncOptions::default());
        assert!(plan.commands.len() > 1, "long paths force more slices");
        for c in &plan.commands {
            let env = c.clone().into_envelope(&"t".repeat(43));
            let line = serde_json::to_vec(&env).unwrap();
            assert!(line.len() < protocol::MAX_LINE_BYTES, "line is {} bytes", line.len());
        }
        let total: usize = plan
            .commands
            .iter()
            .map(|c| match c {
                Command::SyncFolder(s) => s.files.len(),
                _ => 0,
            })
            .sum();
        assert_eq!(total, 500);
    }

    #[test]
    fn dropped_file_resolves_to_its_folder_and_empty_folder_errors() {
        let dir = tempfile::tempdir().unwrap();
        let img = dir.path().join("a.ARW");
        std::fs::write(&img, b"x").unwrap();
        let plan = plan(&img, SyncOptions::default()).unwrap();
        assert_eq!(plan.file_count, 1);
        assert_eq!(plan.folder, dir.path().to_str().unwrap());

        let empty = tempfile::tempdir().unwrap();
        assert!(matches!(super::plan(empty.path(), SyncOptions::default()), Err(SyncError::NoSupportedImages(_))));
    }
}
