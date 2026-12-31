//! Vellum Core: shared primitives, undo/redo history, preferences, search,
//! extension registry, cross-app interchange, security guards, and
//! zero-network offline guarantees.

pub mod extension;
pub mod interchange;
pub mod local_ai;
pub mod search;
pub mod shortcuts;

pub use interchange::{ChartKind, ChartSpec};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt;
use std::fs::{self, File};
use std::io::Write;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

/// Compile-time guarantee: Vellum Suite core has zero telemetry or cloud calls.
pub const TELEMETRY_ENABLED: bool = false;
pub const OFFLINE_FIRST: bool = true;
pub const SUITE_NAME: &str = "Vellum Suite";
pub const SUITE_VERSION: &str = env!("CARGO_PKG_VERSION");

/// Maximum allowed single uncompressed entry when reading untrusted archives (64 MiB).
pub const MAX_ARCHIVE_ENTRY_BYTES: u64 = 64 * 1024 * 1024;
/// Maximum allowed total uncompressed bytes across an archive (256 MiB).
pub const MAX_ARCHIVE_TOTAL_BYTES: u64 = 256 * 1024 * 1024;
/// Maximum allowed number of entries inside an untrusted Office archive.
pub const MAX_ARCHIVE_ENTRIES: usize = 4096;

/// Unified error type for core suite operations.
#[derive(Debug, Clone)]
pub enum VellumError {
    Io(String),
    Format(String),
    Security(String),
    NotFound(String),
    Validation(String),
    Database(String),
    Formula(String),
    Unsupported(String),
}

impl fmt::Display for VellumError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(m) => write!(f, "I/O error: {m}"),
            Self::Format(m) => write!(f, "Format error: {m}"),
            Self::Security(m) => write!(f, "Security error: {m}"),
            Self::NotFound(m) => write!(f, "Not found: {m}"),
            Self::Validation(m) => write!(f, "Validation error: {m}"),
            Self::Database(m) => write!(f, "Database error: {m}"),
            Self::Formula(m) => write!(f, "Formula error: {m}"),
            Self::Unsupported(m) => write!(f, "Unsupported: {m}"),
        }
    }
}

impl std::error::Error for VellumError {}

impl From<std::io::Error> for VellumError {
    fn from(e: std::io::Error) -> Self {
        Self::Io(e.to_string())
    }
}

impl From<serde_json::Error> for VellumError {
    fn from(e: serde_json::Error) -> Self {
        Self::Format(e.to_string())
    }
}

pub type Result<T> = std::result::Result<T, VellumError>;

/// Monotonic lightweight unique ID generator (no external UUID crate needed).
static ID_COUNTER: AtomicU64 = AtomicU64::new(1);

pub fn next_id() -> u64 {
    ID_COUNTER.fetch_add(1, Ordering::Relaxed)
}

pub fn now_utc() -> DateTime<Utc> {
    Utc::now()
}

pub fn now_iso() -> String {
    Utc::now().to_rfc3339()
}

/// Atomically writes bytes to `path` via temp file + `sync_all()` + rename.
pub(crate) fn write_atomic(path: &Path, data: &[u8]) -> Result<()> {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        fs::create_dir_all(parent)?;
    }
    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "file".to_string());
    let pid = std::process::id();
    let seq = next_id();
    let tmp_path = path.with_file_name(format!(".{file_name}.{pid}.{seq}.vtmp"));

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

    #[cfg(target_os = "windows")]
    if path.exists() {
        let swap_path = path.with_file_name(format!(".{file_name}.{pid}.{seq}.vswap"));
        let _ = fs::remove_file(&swap_path);
        if let Err(e) = fs::rename(path, &swap_path) {
            let _ = fs::remove_file(&tmp_path);
            return Err(VellumError::Io(format!(
                "Failed to stage existing file '{}' for atomic replace: {e}",
                path.display()
            )));
        }
        if let Err(e) = fs::rename(&tmp_path, path) {
            let restore_err = fs::rename(&swap_path, path).err();
            let _ = fs::remove_file(&tmp_path);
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
        let _ = fs::remove_file(&swap_path);
        return Ok(());
    }

    fs::rename(&tmp_path, path).map_err(|e| {
        let _ = fs::remove_file(&tmp_path);
        VellumError::Io(format!("Failed to replace '{}': {e}", path.display()))
    })
}

/// Standard document metadata shared across Vellum Suite applications.
#[derive(Debug, Clone, Serialize, Deserialize, Default, PartialEq, Eq)]
pub struct DocumentMetadata {
    pub title: String,
    pub author: String,
    pub subject: String,
    pub keywords: String,
    pub created: String,
    pub modified: String,
    pub generator: String,
}

/// RGBA color stored compactly (4 bytes).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ColorRgba {
    pub r: u8,
    pub g: u8,
    pub b: u8,
    pub a: u8,
}

impl ColorRgba {
    pub const BLACK: Self = Self::rgb(0, 0, 0);
    pub const WHITE: Self = Self::rgb(255, 255, 255);
    pub const TRANSPARENT: Self = Self {
        r: 0,
        g: 0,
        b: 0,
        a: 0,
    };
    pub const ACCENT_TEAL: Self = Self::rgb(20, 128, 118);
    pub const ACCENT_BLUE: Self = Self::rgb(37, 99, 235);
    pub const ACCENT_SLATE: Self = Self::rgb(71, 85, 105);
    pub const ACCENT_AMBER: Self = Self::rgb(217, 119, 6);
    pub const ACCENT_PLUM: Self = Self::rgb(124, 58, 237);
    pub const ACCENT_ROSE: Self = Self::rgb(225, 29, 72);

    pub const fn rgb(r: u8, g: u8, b: u8) -> Self {
        Self { r, g, b, a: 255 }
    }

    pub const fn rgba(r: u8, g: u8, b: u8, a: u8) -> Self {
        Self { r, g, b, a }
    }

    pub fn to_hex(self) -> String {
        format!("{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Formats color as 8-digit uppercase `RRGGBBAA` hex without leading `#`.
    pub fn to_hex_rgba(&self) -> String {
        format!("{:02X}{:02X}{:02X}{:02X}", self.r, self.g, self.b, self.a)
    }

    pub fn to_hash_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    /// Parses `#RGB`, `#RRGGBB`, or `#AARRGGBB` (OOXML convention), with or without `#`.
    pub fn from_hex(s: &str) -> Option<Self> {
        let h = s.trim().trim_start_matches('#');
        if !h.is_ascii() {
            return None;
        }
        match h.len() {
            3 => {
                let r = u8::from_str_radix(&h[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&h[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&h[2..3], 16).ok()? * 17;
                Some(Self::rgb(r, g, b))
            }
            6 => {
                let r = u8::from_str_radix(&h[0..2], 16).ok()?;
                let g = u8::from_str_radix(&h[2..4], 16).ok()?;
                let b = u8::from_str_radix(&h[4..6], 16).ok()?;
                Some(Self::rgb(r, g, b))
            }
            8 => {
                let a = u8::from_str_radix(&h[0..2], 16).ok()?;
                let r = u8::from_str_radix(&h[2..4], 16).ok()?;
                let g = u8::from_str_radix(&h[4..6], 16).ok()?;
                let b = u8::from_str_radix(&h[6..8], 16).ok()?;
                Some(Self::rgba(r, g, b, a))
            }
            _ => None,
        }
    }

    pub fn to_pdf_rgb(self) -> (f32, f32, f32) {
        (
            self.r as f32 / 255.0,
            self.g as f32 / 255.0,
            self.b as f32 / 255.0,
        )
    }

    /// Converts RGB color to approximate device CMYK tuple for print-ready PDF output.
    pub fn to_pdf_cmyk(self) -> (f32, f32, f32, f32) {
        let r = self.r as f32 / 255.0;
        let g = self.g as f32 / 255.0;
        let b = self.b as f32 / 255.0;
        let k = 1.0 - r.max(g).max(b);
        if k >= 0.999 {
            return (0.0, 0.0, 0.0, 1.0);
        }
        let inv = 1.0 - k;
        (
            (1.0 - r - k) / inv,
            (1.0 - g - k) / inv,
            (1.0 - b - k) / inv,
            k,
        )
    }
}

impl Default for ColorRgba {
    fn default() -> Self {
        Self::BLACK
    }
}

/// Page orientation & size presets (dimensions in typographic points: 1 in = 72 pt).
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub enum PageSize {
    Letter,
    A4,
    Legal,
    Tabloid,
    Widescreen16x9,
    Standard4x3,
    BusinessCard,
    Custom { width_pt: f32, height_pt: f32 },
}

impl PageSize {
    pub fn dimensions_pt(self) -> (f32, f32) {
        match self {
            Self::Letter => (612.0, 792.0),
            Self::A4 => (595.28, 841.89),
            Self::Legal => (612.0, 1008.0),
            Self::Tabloid => (792.0, 1224.0),
            Self::Widescreen16x9 => (960.0, 540.0),
            Self::Standard4x3 => (720.0, 540.0),
            Self::BusinessCard => (252.0, 144.0),
            Self::Custom {
                width_pt,
                height_pt,
            } => {
                let w = if width_pt.is_finite() && width_pt > 0.0 {
                    width_pt.max(72.0)
                } else {
                    612.0
                };
                let h = if height_pt.is_finite() && height_pt > 0.0 {
                    height_pt.max(72.0)
                } else {
                    792.0
                };
                (w, h)
            }
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Letter => "US Letter (8.5×11 in)",
            Self::A4 => "A4 (210×297 mm)",
            Self::Legal => "Legal (8.5×14 in)",
            Self::Tabloid => "Tabloid (11×17 in)",
            Self::Widescreen16x9 => "Widescreen (16:9)",
            Self::Standard4x3 => "Standard (4:3)",
            Self::BusinessCard => "Business Card (3.5×2 in)",
            Self::Custom { .. } => "Custom",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum PageOrientation {
    Portrait,
    Landscape,
}

#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct Margins {
    pub top_pt: f32,
    pub bottom_pt: f32,
    pub left_pt: f32,
    pub right_pt: f32,
}

impl Margins {
    /// Returns `true` when all margins are finite, non-negative, and leave positive content area.
    pub fn is_valid(&self, page: PageSize, orientation: PageOrientation) -> bool {
        let vals = [self.top_pt, self.bottom_pt, self.left_pt, self.right_pt];
        if !vals.iter().all(|v| v.is_finite() && *v >= 0.0) {
            return false;
        }
        let (w, h) = page.dimensions_pt();
        let (pw, ph) = match orientation {
            PageOrientation::Portrait => (w, h),
            PageOrientation::Landscape => (h, w),
        };
        self.left_pt + self.right_pt < pw && self.top_pt + self.bottom_pt < ph
    }
}

impl Default for Margins {
    fn default() -> Self {
        Self {
            top_pt: 54.0,
            bottom_pt: 54.0,
            left_pt: 54.0,
            right_pt: 54.0,
        }
    }
}

/// Generic bounded undo/redo stack using snapshots (simple, rock-solid, zero corruption).
///
/// Tracks a savepoint depth initialized at `Some(0)` (clean until pushed or invalidated).
#[derive(Debug, Clone)]
pub struct HistoryStack<T: Clone> {
    undo_stack: VecDeque<T>,
    redo_stack: Vec<T>,
    max_depth: usize,
    saved_depth: Option<usize>,
}

impl<T: Clone> HistoryStack<T> {
    pub fn new(max_depth: usize) -> Self {
        Self {
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            max_depth: max_depth.max(1),
            saved_depth: Some(0),
        }
    }

    pub fn push(&mut self, state: T) {
        if self.saved_depth.is_some_and(|s| self.undo_stack.len() < s) {
            // Diverging onto a new branch invalidates a savepoint on the redo stack.
            self.saved_depth = None;
        }
        if self.undo_stack.len() >= self.max_depth {
            self.undo_stack.pop_front();
            self.saved_depth = self.saved_depth.and_then(|s| s.checked_sub(1));
        }
        self.undo_stack.push_back(state);
        self.redo_stack.clear();
    }

    pub fn undo(&mut self, current: T) -> Option<T> {
        let prev = self.undo_stack.pop_back()?;
        if self.redo_stack.len() >= self.max_depth {
            self.redo_stack.remove(0);
        }
        self.redo_stack.push(current);
        Some(prev)
    }

    pub fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo_stack.pop()?;
        if self.undo_stack.len() >= self.max_depth {
            self.undo_stack.pop_front();
            self.saved_depth = self.saved_depth.and_then(|s| s.checked_sub(1));
        }
        self.undo_stack.push_back(current);
        Some(next)
    }

    pub fn peek_undo(&self) -> Option<&T> {
        self.undo_stack.back()
    }

    pub fn peek_redo(&self) -> Option<&T> {
        self.redo_stack.last()
    }

    pub fn can_undo(&self) -> bool {
        !self.undo_stack.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo_stack.is_empty()
    }

    pub fn undo_len(&self) -> usize {
        self.undo_stack.len()
    }

    pub fn redo_len(&self) -> usize {
        self.redo_stack.len()
    }

    /// Marks the current history position as saved (clean).
    pub fn mark_saved(&mut self) {
        self.saved_depth = Some(self.undo_stack.len());
    }

    /// Returns `true` if the current history position differs from the last saved position.
    pub fn is_dirty_since_save(&self) -> bool {
        self.saved_depth != Some(self.undo_stack.len())
    }

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
        self.saved_depth = None;
    }
}

impl<T: Clone> Default for HistoryStack<T> {
    fn default() -> Self {
        Self::new(64)
    }
}

/// Application theme mode shared across all 10 Vellum Suite apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ThemeMode {
    #[default]
    Light,
    Dark,
}

/// Shared suite preferences persisted locally.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SuitePreferences {
    pub theme: ThemeMode,
    pub accent: ColorRgba,
    pub autosave_interval_secs: u64,
    pub max_backups: usize,
    pub show_status_bar: bool,
    pub compact_toolbar: bool,
    pub default_author: String,
    pub recent_files: Vec<String>,
}

impl Default for SuitePreferences {
    fn default() -> Self {
        Self {
            theme: ThemeMode::Light,
            accent: ColorRgba::ACCENT_TEAL,
            autosave_interval_secs: 60,
            max_backups: 5,
            show_status_bar: true,
            compact_toolbar: false,
            default_author: "Local User".to_string(),
            recent_files: Vec::new(),
        }
    }
}

impl SuitePreferences {
    pub fn add_recent_file(&mut self, path: &Path) {
        let s = path.to_string_lossy().to_string();
        self.recent_files.retain(|p| p != &s);
        self.recent_files.insert(0, s);
        self.recent_files.truncate(12);
    }

    pub fn config_dir() -> PathBuf {
        #[cfg(target_os = "windows")]
        {
            if let Ok(appdata) = std::env::var("APPDATA") {
                return PathBuf::from(appdata).join("VellumSuite");
            }
        }
        #[cfg(not(target_os = "windows"))]
        {
            if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
                return PathBuf::from(xdg).join("vellum-suite");
            }
            if let Ok(home) = std::env::var("HOME") {
                return PathBuf::from(home).join(".config").join("vellum-suite");
            }
        }
        PathBuf::from(".vellum-suite")
    }

    pub fn load_with_warning() -> (Self, Option<String>) {
        let path = Self::config_dir().join("preferences.json");
        Self::load_from_with_warning(&path)
    }

    pub fn load_from_with_warning(path: &Path) -> (Self, Option<String>) {
        let text = match fs::read_to_string(path) {
            Ok(s) => s,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return (Self::default(), None);
            }
            Err(e) => {
                return (
                    Self::default(),
                    Some(format!(
                        "Could not read preferences '{}': {e}",
                        path.display()
                    )),
                );
            }
        };
        match serde_json::from_str(&text) {
            Ok(prefs) => (prefs, None),
            Err(e) => (
                Self::default(),
                Some(format!(
                    "Preferences file '{}' was invalid and reset to defaults: {e}",
                    path.display()
                )),
            ),
        }
    }

    pub fn load() -> Self {
        Self::load_with_warning().0
    }

    pub fn save_to(&self, path: &Path) -> Result<()> {
        let data = serde_json::to_vec_pretty(self)?;
        write_atomic(path, &data)
    }

    pub fn save(&self) -> Result<()> {
        let dir = Self::config_dir();
        fs::create_dir_all(&dir)?;
        let path = dir.join("preferences.json");
        self.save_to(&path)
    }
}

fn is_reserved_windows_name(stem: &str) -> bool {
    match stem.to_ascii_uppercase().as_str() {
        "CON" | "PRN" | "AUX" | "NUL" => true,
        s if s.len() == 4 => {
            let bytes = s.as_bytes();
            let digit = bytes[3];
            matches!(digit, b'1'..=b'9') && (s.starts_with("COM") || s.starts_with("LPT"))
        }
        _ => false,
    }
}

/// Validates an archive member path to prevent zip-slip / path traversal attacks.
pub fn validate_archive_member_path(name: &str) -> Result<PathBuf> {
    if name.contains('\0') {
        return Err(VellumError::Security("Null byte in archive path".into()));
    }
    if name.chars().any(char::is_control) {
        return Err(VellumError::Security(
            "Control character in archive path".into(),
        ));
    }
    let normalized = name.replace('\\', "/");
    if normalized.starts_with('/') || (normalized.len() >= 2 && normalized.as_bytes()[1] == b':') {
        return Err(VellumError::Security(format!(
            "Absolute path forbidden in archive: {name}"
        )));
    }
    let path = Path::new(&normalized);
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::Normal(c) => {
                let seg = c.to_string_lossy();
                if seg.ends_with('.') || seg.ends_with(' ') {
                    return Err(VellumError::Security(format!(
                        "Trailing dot or space forbidden in archive segment: {name}"
                    )));
                }
                let stem = seg.split('.').next().unwrap_or("");
                if is_reserved_windows_name(stem) {
                    return Err(VellumError::Security(format!(
                        "Reserved Windows device name forbidden in archive: {name}"
                    )));
                }
                clean.push(c);
            }
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(VellumError::Security(format!(
                    "Path traversal forbidden in archive: {name}"
                )));
            }
        }
    }
    if clean.as_os_str().is_empty() {
        return Err(VellumError::Security(format!(
            "Empty archive member path forbidden: {name}"
        )));
    }
    Ok(clean)
}

/// Case-insensitive or case-sensitive substring search returning valid byte ranges in `haystack`.
pub fn find_all_matches(haystack: &str, needle: &str, case_sensitive: bool) -> Vec<(usize, usize)> {
    if needle.is_empty() {
        return Vec::new();
    }
    if case_sensitive {
        haystack
            .match_indices(needle)
            .map(|(i, m)| (i, i + m.len()))
            .collect()
    } else {
        let n_lower = needle.to_lowercase();
        if n_lower.is_empty() {
            return Vec::new();
        }
        let mut h_lower = String::with_capacity(haystack.len());
        let mut byte_starts = Vec::with_capacity(haystack.len());
        let mut byte_ends = Vec::with_capacity(haystack.len());
        for (orig_start, ch) in haystack.char_indices() {
            let orig_end = orig_start + ch.len_utf8();
            for lch in ch.to_lowercase() {
                let len = lch.len_utf8();
                h_lower.push(lch);
                for _ in 0..len {
                    byte_starts.push(orig_start);
                    byte_ends.push(orig_end);
                }
            }
        }
        let mut matches = Vec::new();
        let mut search_from = 0;
        while let Some(rel) = h_lower[search_from..].find(&n_lower) {
            let start = search_from + rel;
            let end = start + n_lower.len();
            matches.push((byte_starts[start], byte_ends[end - 1]));
            search_from = end;
        }
        matches
    }
}

/// Catalog of all 10 applications in the Vellum Suite ecosystem.
#[derive(Debug, Clone, Copy)]
pub struct AppInfo {
    pub id: &'static str,
    pub name: &'static str,
    pub binary: &'static str,
    pub tagline: &'static str,
    pub extension: &'static str,
    pub accent: ColorRgba,
}

pub const SUITE_APPS: &[AppInfo] = &[
    AppInfo {
        id: "write",
        name: "Vellum Write",
        binary: "vellum-write",
        tagline: "Word Processor",
        extension: "vwrt",
        accent: ColorRgba::rgb(37, 99, 235),
    },
    AppInfo {
        id: "grid",
        name: "Vellum Grid",
        binary: "vellum-grid",
        tagline: "Spreadsheet & Formulas",
        extension: "vgrd",
        accent: ColorRgba::rgb(22, 163, 74),
    },
    AppInfo {
        id: "deck",
        name: "Vellum Deck",
        binary: "vellum-deck",
        tagline: "Presentations",
        extension: "vdck",
        accent: ColorRgba::rgb(217, 119, 6),
    },
    AppInfo {
        id: "base",
        name: "Vellum Base",
        binary: "vellum-base",
        tagline: "Relational Database",
        extension: "vdb",
        accent: ColorRgba::rgb(190, 24, 93),
    },
    AppInfo {
        id: "note",
        name: "Vellum Note",
        binary: "vellum-note",
        tagline: "Notebooks & Notes",
        extension: "vnot",
        accent: ColorRgba::rgb(124, 58, 237),
    },
    AppInfo {
        id: "press",
        name: "Vellum Press",
        binary: "vellum-press",
        tagline: "Desktop Publishing",
        extension: "vprs",
        accent: ColorRgba::rgb(13, 148, 136),
    },
    AppInfo {
        id: "flow",
        name: "Vellum Flow",
        binary: "vellum-flow",
        tagline: "Diagrams & Flowcharts",
        extension: "vflw",
        accent: ColorRgba::rgb(2, 132, 199),
    },
    AppInfo {
        id: "plan",
        name: "Vellum Plan",
        binary: "vellum-plan",
        tagline: "Project & Gantt",
        extension: "vpln",
        accent: ColorRgba::rgb(79, 70, 229),
    },
    AppInfo {
        id: "mail",
        name: "Vellum Mail",
        binary: "vellum-mail",
        tagline: "Offline Mail, Calendar & Tasks",
        extension: "vmal",
        accent: ColorRgba::rgb(14, 116, 144),
    },
    AppInfo {
        id: "form",
        name: "Vellum Form",
        binary: "vellum-form",
        tagline: "Forms & Responses",
        extension: "vfrm",
        accent: ColorRgba::rgb(161, 98, 7),
    },
];

/// Basic CSV field escaping helper.
pub fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') || field.contains('\r') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

/// Escapes a CSV field and neutralizes spreadsheet formula injection prefixes.
pub fn csv_escape_formula_safe(field: &str) -> String {
    if field.starts_with(['=', '+', '-', '@', '\t', '\r']) {
        let neutralized = format!("'{field}");
        csv_escape(&neutralized)
    } else {
        csv_escape(field)
    }
}

/// RFC 4180 CSV parser with configurable delimiter and leading UTF-8 BOM stripping.
pub fn csv_parse_with_delimiter(input: &str, delim: char) -> Vec<Vec<String>> {
    let input = input.strip_prefix('\u{feff}').unwrap_or(input);
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
    let mut at_field_start = true;
    let mut had_quote = false;
    let mut chars = input.chars().peekable();

    while let Some(c) = chars.next() {
        if in_quotes {
            if c == '"' {
                if chars.peek() == Some(&'"') {
                    chars.next();
                    field.push('"');
                } else {
                    in_quotes = false;
                }
            } else {
                field.push(c);
            }
        } else if c == delim {
            row.push(std::mem::take(&mut field));
            at_field_start = true;
            had_quote = false;
        } else {
            match c {
                '"' if at_field_start => {
                    in_quotes = true;
                    at_field_start = false;
                    had_quote = true;
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                    at_field_start = true;
                    had_quote = false;
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                    at_field_start = true;
                    had_quote = false;
                }
                _ => {
                    field.push(c);
                    at_field_start = false;
                }
            }
        }
    }
    if !field.is_empty() || !row.is_empty() || had_quote {
        row.push(field);
        rows.push(row);
    }
    rows
}

/// Basic RFC 4180 CSV parser supporting quoted fields and escaped quotes.
pub fn csv_parse(input: &str) -> Vec<Vec<String>> {
    csv_parse_with_delimiter(input, ',')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offline_invariants() {
        assert!(!TELEMETRY_ENABLED);
        assert!(OFFLINE_FIRST);
        assert_eq!(SUITE_APPS.len(), 10);
    }

    #[test]
    fn color_hex_roundtrip_and_utf8_safety() {
        let c = ColorRgba::rgb(20, 128, 118);
        assert_eq!(ColorRgba::from_hex(&c.to_hash_hex()), Some(c));
        assert_eq!(ColorRgba::from_hex("148076"), Some(c));
        assert_eq!(
            ColorRgba::from_hex("#f0a"),
            Some(ColorRgba::rgb(255, 0, 170))
        );
        assert_eq!(
            ColorRgba::from_hex("80FF00AA"),
            Some(ColorRgba::rgba(255, 0, 170, 128))
        );
        assert_eq!(ColorRgba::rgba(20, 128, 118, 200).to_hex_rgba(), "148076C8");
        assert_eq!(ColorRgba::from_hex("ééé"), None);
        assert_eq!(ColorRgba::from_hex("€€"), None);
        assert_eq!(ColorRgba::from_hex("#zzzzzz"), None);
    }

    #[test]
    fn history_undo_redo_and_savepoint() {
        let mut h = HistoryStack::new(3);
        assert!(!h.is_dirty_since_save());
        h.push(1);
        assert!(h.is_dirty_since_save());
        assert_eq!(h.peek_undo(), Some(&1));
        h.push(2);
        h.push(3);
        h.mark_saved();
        assert!(!h.is_dirty_since_save());

        h.push(4);
        assert!(h.is_dirty_since_save());
        assert_eq!(h.undo_len(), 3);
        assert_eq!(h.undo(5), Some(4));
        assert!(!h.is_dirty_since_save());
        assert_eq!(h.peek_redo(), Some(&5));
        assert_eq!(h.undo(4), Some(3));
        assert!(h.is_dirty_since_save());
        assert_eq!(h.redo(3), Some(4));
        assert!(!h.is_dirty_since_save());
        h.undo(4);
        h.push(99);
        assert!(!h.can_redo());
        // Branch divergence invalidated savepoint even though undo_len matches.
        assert!(h.is_dirty_since_save());
    }

    #[test]
    fn page_size_custom_and_margins_validation() {
        assert_eq!(
            PageSize::Custom {
                width_pt: f32::NAN,
                height_pt: -10.0,
            }
            .dimensions_pt(),
            (612.0, 792.0)
        );
        assert_eq!(
            PageSize::Custom {
                width_pt: f32::INFINITY,
                height_pt: 20.0,
            }
            .dimensions_pt(),
            (612.0, 72.0)
        );
        assert!(Margins::default().is_valid(PageSize::Letter, PageOrientation::Portrait));
        assert!(
            !(Margins {
                top_pt: 400.0,
                bottom_pt: 400.0,
                left_pt: 10.0,
                right_pt: 10.0,
            })
            .is_valid(PageSize::Letter, PageOrientation::Portrait)
        );
        assert!(
            !(Margins {
                top_pt: f32::NAN,
                bottom_pt: 0.0,
                left_pt: 0.0,
                right_pt: 0.0,
            })
            .is_valid(PageSize::Letter, PageOrientation::Portrait)
        );
    }

    #[test]
    fn archive_path_security() {
        assert!(validate_archive_member_path("word/document.xml").is_ok());
        assert!(validate_archive_member_path("../evil.txt").is_err());
        assert!(validate_archive_member_path("/etc/passwd").is_err());
        assert!(validate_archive_member_path("C:\\Windows\\System32").is_err());
        assert!(validate_archive_member_path("a/b/\0c").is_err());
        assert!(validate_archive_member_path("a/b\nc").is_err());
        assert!(validate_archive_member_path("").is_err());
        assert!(validate_archive_member_path(".").is_err());
        assert!(validate_archive_member_path("./").is_err());
        assert!(validate_archive_member_path("CON").is_err());
        assert!(validate_archive_member_path("dir/nul.txt").is_err());
        assert!(validate_archive_member_path("dir/com1.xml").is_err());
        assert!(validate_archive_member_path("dir/lpt9").is_err());
        assert!(validate_archive_member_path("dir/bad.").is_err());
        assert!(validate_archive_member_path("dir/bad ").is_err());
        assert!(validate_archive_member_path("word/../../evil.xml").is_err());
        assert!(validate_archive_member_path("..\\evil.txt").is_err());
        assert!(validate_archive_member_path("D:file.txt").is_err());
        assert!(validate_archive_member_path("dir/aux.xml").is_err());
        assert!(validate_archive_member_path("dir/CoM9.bin").is_err());
        assert!(validate_archive_member_path("dir/lpt1.txt").is_err());
        assert_eq!(
            validate_archive_member_path("word\\document.xml").unwrap(),
            PathBuf::from("word").join("document.xml")
        );
        assert!(MAX_ARCHIVE_ENTRY_BYTES > 0);
        assert!(MAX_ARCHIVE_TOTAL_BYTES >= MAX_ARCHIVE_ENTRY_BYTES);
        assert!(MAX_ARCHIVE_ENTRIES > 0);
    }

    #[test]
    fn color_conversions_and_invalid_hex() {
        assert_eq!(ColorRgba::WHITE.to_pdf_rgb(), (1.0, 1.0, 1.0));
        assert_eq!(ColorRgba::BLACK.to_pdf_cmyk(), (0.0, 0.0, 0.0, 1.0));
        assert_eq!(ColorRgba::WHITE.to_pdf_cmyk(), (0.0, 0.0, 0.0, 0.0));
        let (c, m, y, k) = ColorRgba::rgb(255, 0, 0).to_pdf_cmyk();
        assert_eq!((c, m, y, k), (0.0, 1.0, 1.0, 0.0));
        assert_eq!(ColorRgba::from_hex("#12345"), None);
        assert_eq!(ColorRgba::from_hex(""), None);
    }

    #[test]
    fn history_eviction_and_clear_semantics() {
        let mut h = HistoryStack::new(0);
        h.push("a");
        h.mark_saved();
        assert!(!h.is_dirty_since_save());
        // Capacity clamped to 1 evicts the saved entry.
        h.push("b");
        assert_eq!(h.undo_len(), 1);
        assert!(h.is_dirty_since_save());
        h.clear();
        assert!(!h.can_undo());
        assert!(!h.can_redo());
        assert!(h.is_dirty_since_save());
    }

    #[test]
    fn csv_edge_cases() {
        assert!(csv_parse("").is_empty());
        assert_eq!(
            csv_parse("a,b\r\n\"x\ny\",\"\"\r\n"),
            vec![vec!["a", "b"], vec!["x\ny", ""]]
        );
        assert_eq!(csv_escape_formula_safe("\tcmd"), "'\tcmd");
        assert_eq!(csv_escape_formula_safe("\rcmd"), "\"'\rcmd\"");
        assert_eq!(csv_escape("say \"hi\""), "\"say \"\"hi\"\"\"");
    }

    #[test]
    fn find_matches_edge_cases() {
        assert!(find_all_matches("abc", "", false).is_empty());
        assert_eq!(find_all_matches("aaaa", "aa", true), vec![(0, 2), (2, 4)]);
        assert_eq!(find_all_matches("café CAFÉ", "café", false).len(), 2);
    }

    #[test]
    fn csv_bom_delimiter_quotes_and_formula_safety() {
        let input = "\u{feff}name,note\n\"Alice, B.\",\"He said \"\"hi\"\"\"\nBob,a\"b\n";
        let rows = csv_parse(input);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[0][0], "name");
        assert_eq!(rows[1][0], "Alice, B.");
        assert_eq!(rows[1][1], "He said \"hi\"");
        assert_eq!(rows[2][1], "a\"b");

        let tsv = csv_parse_with_delimiter("a\tb\n1\t2\n", '\t');
        assert_eq!(tsv, vec![vec!["a", "b"], vec!["1", "2"]]);

        assert_eq!(csv_escape("a,b"), "\"a,b\"");
        assert_eq!(csv_escape_formula_safe("=SUM(A1)"), "'=SUM(A1)");
        assert_eq!(csv_escape_formula_safe("+1,2"), "\"'+1,2\"");
        assert_eq!(csv_escape_formula_safe("-5"), "'-5");
        assert_eq!(csv_escape_formula_safe("@cmd"), "'@cmd");
        assert_eq!(csv_escape_formula_safe("safe"), "safe");
    }

    #[test]
    fn find_matches_case_modes_and_unicode() {
        let m = find_all_matches("Hello hello HELLO", "hello", false);
        assert_eq!(m.len(), 3);
        let m2 = find_all_matches("Hello hello HELLO", "hello", true);
        assert_eq!(m2, vec![(6, 11)]);

        let turk = "İstanbul hello HELLO";
        let m3 = find_all_matches(turk, "hello", false);
        assert_eq!(m3.len(), 2);
        for (s, e) in m3 {
            assert!(turk[s..e].eq_ignore_ascii_case("hello"));
        }

        let sharp = "Straße hello";
        let m4 = find_all_matches(sharp, "hello", false);
        assert_eq!(m4.len(), 1);
        let (s, e) = m4[0];
        assert_eq!(&sharp[s..e], "hello");
    }

    #[test]
    fn preferences_atomic_roundtrip_and_warning() {
        let dir = std::env::temp_dir().join(format!("vellum_prefs_test_{}", next_id()));
        fs::create_dir_all(&dir).unwrap();
        let path = dir.join("preferences.json");

        let (missing, warn) = SuitePreferences::load_from_with_warning(&path);
        assert!(warn.is_none());
        assert_eq!(missing.default_author, "Local User");

        let mut prefs = SuitePreferences::default();
        prefs.default_author = "Tester".into();
        prefs.save_to(&path).unwrap();
        let (loaded, warn) = SuitePreferences::load_from_with_warning(&path);
        assert!(warn.is_none());
        assert_eq!(loaded.default_author, "Tester");

        fs::write(&path, "{not valid json").unwrap();
        let (fallback, warn) = SuitePreferences::load_from_with_warning(&path);
        assert!(warn.is_some());
        assert_eq!(fallback.default_author, "Local User");

        let _ = fs::remove_dir_all(&dir);
    }
}
