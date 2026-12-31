//! Atomic file persistence, crash recovery, rotating backups, and a pure-Rust
//! relational database engine (`rdb`) with SQLite-compatible SQL dump/import.

pub mod rdb;

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use vellum_core::{Result, VellumError};

/// Default maximum JSON file size read by [`read_json`] (128 MiB).
pub const MAX_JSON_BYTES: u64 = 128 * 1024 * 1024;

static TMP_COUNTER: AtomicU64 = AtomicU64::new(1);

fn unique_temp_path(path: &Path, suffix: &str) -> PathBuf {
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let seq = TMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    path.with_file_name(format!(
        ".{file_name}.{}.{seq}.{suffix}",
        std::process::id()
    ))
}

fn replace_file_atomic(tmp_path: &Path, path: &Path) -> Result<()> {
    #[cfg(target_os = "windows")]
    if path.exists() {
        let backup_swap = unique_temp_path(path, "vswap");
        let _ = fs::remove_file(&backup_swap);
        if let Err(e) = fs::rename(path, &backup_swap) {
            let _ = fs::remove_file(tmp_path);
            return Err(VellumError::Io(format!(
                "Failed to stage existing file '{}' for atomic replace: {e}",
                path.display()
            )));
        }
        if let Err(e) = fs::rename(tmp_path, path) {
            let restore_err = fs::rename(&backup_swap, path).err();
            let _ = fs::remove_file(tmp_path);
            return match restore_err {
                None => Err(VellumError::Io(format!(
                    "Failed to replace '{}': {e}",
                    path.display()
                ))),
                Some(re) => Err(VellumError::Io(format!(
                    "Failed to replace '{}': {e} (swap rollback also failed: {re})",
                    path.display()
                ))),
            };
        }
        let _ = fs::remove_file(&backup_swap);
        return Ok(());
    }

    fs::rename(tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(tmp_path);
        VellumError::Io(format!("Failed to replace '{}': {e}", path.display()))
    })
}

/// Atomically writes bytes to `path` via temp file + sync_all + rename,
/// never corrupting or overwriting the original file if writing fails.
pub fn atomic_write(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = unique_temp_path(path, "vtmp");
    let write_res = (|| -> std::io::Result<()> {
        let mut file = File::create(&tmp_path)?;
        file.write_all(data)?;
        file.sync_all()?;
        Ok(())
    })();
    if let Err(e) = write_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(VellumError::Io(e.to_string()));
    }
    replace_file_atomic(&tmp_path, path)
}

fn atomic_copy(src: &Path, dst: &Path) -> Result<()> {
    if let Some(parent) = dst.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let tmp_path = unique_temp_path(dst, "vtmp");
    let copy_res = (|| -> std::io::Result<()> {
        fs::copy(src, &tmp_path)?;
        let f = fs::OpenOptions::new().write(true).open(&tmp_path)?;
        f.sync_all()?;
        Ok(())
    })();
    if let Err(e) = copy_res {
        let _ = fs::remove_file(&tmp_path);
        return Err(VellumError::Io(e.to_string()));
    }
    replace_file_atomic(&tmp_path, dst)
}

/// Restores an orphaned `.vswap` file back to `path` if `path` is missing.
/// Returns `Ok(true)` when a swap file was recovered, `Ok(false)` otherwise.
pub fn recover_orphan_swap(path: &Path) -> Result<bool> {
    if path.exists() {
        return Ok(false);
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let legacy_swap = path.with_file_name(format!(".{file_name}.vswap"));
    if legacy_swap.exists() {
        fs::rename(&legacy_swap, path)?;
        return Ok(true);
    }
    let parent = match path.parent() {
        Some(p) if !p.as_os_str().is_empty() => p,
        _ => Path::new("."),
    };
    let prefix = format!(".{file_name}.");
    let mut best: Option<(std::time::SystemTime, PathBuf)> = None;
    if let Ok(entries) = fs::read_dir(parent) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with(&prefix) && name.ends_with(".vswap") {
                let mtime = entry
                    .metadata()
                    .and_then(|m| m.modified())
                    .unwrap_or(std::time::UNIX_EPOCH);
                if best.as_ref().is_none_or(|(t, _)| mtime >= *t) {
                    best = Some((mtime, entry.path()));
                }
            }
        }
    }
    if let Some((_, swap_path)) = best {
        fs::rename(&swap_path, path)?;
        return Ok(true);
    }
    Ok(false)
}

/// Atomically writes JSON-serialized data to `path` and optionally rotates backups.
pub fn atomic_write_json<T: serde::Serialize>(
    path: &Path,
    value: &T,
    max_backups: usize,
) -> Result<()> {
    if path.exists() && max_backups > 0 {
        rotate_backup(path, max_backups)?;
    }
    let bytes = serde_json::to_vec_pretty(value)?;
    atomic_write(path, &bytes)
}

/// Reads and deserializes a JSON file enforcing a strict byte-size cap.
pub fn read_json_bounded<T: serde::de::DeserializeOwned>(path: &Path, max_bytes: u64) -> Result<T> {
    let meta = fs::metadata(path)?;
    if meta.len() > max_bytes {
        return Err(VellumError::Security(format!(
            "JSON file '{}' exceeds {} byte limit",
            path.display(),
            max_bytes
        )));
    }
    let mut bytes = Vec::new();
    File::open(path)?
        .take(max_bytes.saturating_add(1))
        .read_to_end(&mut bytes)?;
    if bytes.len() as u64 > max_bytes {
        return Err(VellumError::Security(format!(
            "JSON file '{}' exceeds {} byte limit",
            path.display(),
            max_bytes
        )));
    }
    Ok(serde_json::from_slice(&bytes)?)
}

/// Reads and deserializes a JSON file capped at [`MAX_JSON_BYTES`] (128 MiB).
pub fn read_json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T> {
    read_json_bounded(path, MAX_JSON_BYTES)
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
            replace_file_atomic(&src, &dst)?;
        }
    }
    let first = PathBuf::from(format!("{base}.bak1"));
    atomic_copy(path, &first)?;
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

fn sanitize_app_id(app_id: &str) -> String {
    let cleaned: String = app_id
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || *c == '-' || *c == '_')
        .collect();
    if cleaned.is_empty() {
        "default".to_string()
    } else {
        cleaned
    }
}

/// Returns the app-specific local offline data directory with sanitized `app_id`.
pub fn app_data_dir(app_id: &str) -> PathBuf {
    let safe_id = sanitize_app_id(app_id);
    let dir = vellum_core::SuitePreferences::config_dir().join(safe_id);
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
        assert!(!dir.join("doc.json.bak3").exists());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn unique_temp_paths_never_collide() {
        let p = Path::new("/tmp/sample.vdb");
        let a = unique_temp_path(p, "vtmp");
        let b = unique_temp_path(p, "vtmp");
        assert_ne!(a, b);
    }

    #[test]
    fn orphan_swap_recovery_and_bounded_read() {
        let dir =
            std::env::temp_dir().join(format!("vellum_recover_test_{}", vellum_core::next_id()));
        fs::create_dir_all(&dir).unwrap();
        let file = dir.join("note.json");
        let swap = dir.join(format!(".note.json.{}.999.vswap", std::process::id()));
        fs::write(&swap, br#"{"ok":true}"#).unwrap();

        assert!(recover_orphan_swap(&file).unwrap());
        assert!(!recover_orphan_swap(&file).unwrap());
        let parsed: serde_json::Value = read_json_bounded(&file, 64).unwrap();
        assert_eq!(parsed["ok"], true);
        assert!(read_json_bounded::<serde_json::Value>(&file, 4).is_err());

        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn app_id_sanitization_prevents_traversal() {
        assert_eq!(sanitize_app_id("../evil/app!"), "evilapp");
        assert_eq!(sanitize_app_id("vellum-write_2"), "vellum-write_2");
        assert_eq!(sanitize_app_id(""), "default");
        assert_eq!(sanitize_app_id("../../../"), "default");
    }
}
