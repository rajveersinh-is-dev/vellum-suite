//! Atomic file persistence, crash recovery, rotating backups, and a pure-Rust
//! relational database engine (`rdb`) with SQLite-compatible SQL dump/import.

pub mod rdb;

use std::fs::{self, File};
use std::io::Write;
use std::path::{Path, PathBuf};
use vellum_core::{Result, VellumError};

/// Atomically writes bytes to `path` via temp file + sync_all + rename,
/// never corrupting or overwriting the original file if writing fails.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)?;
        }
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let tmp_name = format!(".{file_name}.{}.vtmp", std::process::id());
    let tmp_path = path.with_file_name(tmp_name);

    let mut file = File::create(&tmp_path)?;
    file.write_all(data)?;
    file.sync_all()?;
    drop(file);

    #[cfg(target_os = "windows")]
    if path.exists() {
        let backup_swap = path.with_file_name(format!(".{file_name}.{}.vswap", std::process::id()));
        let _ = fs::remove_file(&backup_swap);
        fs::rename(path, &backup_swap)?;
        if let Err(e) = fs::rename(&tmp_path, path) {
            let _ = fs::rename(&backup_swap, path);
            let _ = fs::remove_file(&tmp_path);
            return Err(VellumError::Io(e.to_string()));
        }
        let _ = fs::remove_file(&backup_swap);
        return Ok(());
    }

    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        VellumError::Io(e.to_string())
    })
}

/// Atomically writes JSON-serialized data to `path` and optionally rotates backups.
pub fn atomic_write_json<T: serde::Serialize>(
    path: &Path,
    value: &T,
    max_backups: usize,
) -> Result<()> {
    if path.exists() && max_backups > 0 {
        let _ = rotate_backup(path, max_backups);
    }
    let bytes = serde_json::to_vec_pretty(value)?;
    atomic_write(path, &bytes)
}

/// Reads and deserializes a JSON file.
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    let bytes = fs::read(path)?;
    Ok(serde_json::from_slice(&bytes)?)
}

/// Creates a numbered backup copy (`file.bak1`, `file.bak2`, ...) up to `max_backups`.
pub fn rotate_backup(path: &Path, max_backups: usize) -> Result<Option<PathBuf>> {
    if !path.exists() || max_backups == 0 {
        return Ok(None);
    }
    let base = path.to_string_lossy().to_string();
    for i in (1..max_backups).rev() {
        let src = PathBuf::from(format!("{base}.bak{i}"));
        let dst = PathBuf::from(format!("{base}.bak{}", i + 1));
        if src.exists() {
            let _ = fs::rename(&src, &dst);
        }
    }
    let first = PathBuf::from(format!("{base}.bak1"));
    fs::copy(path, &first)?;
    Ok(Some(first))
}

/// Crash-recovery autosave path alongside a document (or inside config dir).
pub fn recovery_path_for(path: &Path) -> PathBuf {
    let base = path.to_string_lossy().to_string();
    PathBuf::from(format!("{base}.vrec"))
}

pub fn write_recovery_snapshot(doc_path: &Path, bytes: &[u8]) -> Result<PathBuf> {
    let rpath = recovery_path_for(doc_path);
    atomic_write(&rpath, bytes)?;
    Ok(rpath)
}

pub fn clear_recovery_snapshot(doc_path: &Path) {
    let rpath = recovery_path_for(doc_path);
    let _ = fs::remove_file(rpath);
}

pub fn has_recovery_snapshot(doc_path: &Path) -> bool {
    recovery_path_for(doc_path).exists()
}

/// Returns the app-specific local offline data directory.
pub fn app_data_dir(app_id: &str) -> PathBuf {
    let dir = vellum_core::SuitePreferences::config_dir().join(app_id);
    let _ = fs::create_dir_all(&dir);
    dir
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn atomic_write_and_backup_rotation() {
        let dir =
            std::env::temp_dir().join(format!("vellum_storage_test_{}", vellum_core::next_id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("doc.json");

        atomic_write_json(&file, &serde_json::json!({"v": 1}), 2).unwrap();
        atomic_write_json(&file, &serde_json::json!({"v": 2}), 2).unwrap();
        atomic_write_json(&file, &serde_json::json!({"v": 3}), 2).unwrap();

        let cur: serde_json::Value = read_json(&file).unwrap();
        assert_eq!(cur["v"], 3);
        let bak1: serde_json::Value = read_json(&dir.join("doc.json.bak1")).unwrap();
        assert_eq!(bak1["v"], 2);
        let bak2: serde_json::Value = read_json(&dir.join("doc.json.bak2")).unwrap();
        assert_eq!(bak2["v"], 1);

        let _ = fs::remove_dir_all(&dir);
    }
}
