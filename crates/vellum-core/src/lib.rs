//! Vellum Core: shared primitives, undo/redo history, preferences, search,
//! extension registry, cross-app interchange, security guards, and
//! zero-network offline guarantees.

pub mod extension;
pub mod interchange;
pub mod search;
pub mod shortcuts;

pub use interchange::{ChartKind, ChartSpec};

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::collections::VecDeque;
use std::fmt;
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

    pub fn to_hash_hex(self) -> String {
        format!("#{:02X}{:02X}{:02X}", self.r, self.g, self.b)
    }

    pub fn from_hex(s: &str) -> Option<Self> {
        let h = s.trim().trim_start_matches('#');
        if h.len() == 6 {
            let r = u8::from_str_radix(&h[0..2], 16).ok()?;
            let g = u8::from_str_radix(&h[2..4], 16).ok()?;
            let b = u8::from_str_radix(&h[4..6], 16).ok()?;
            Some(Self::rgb(r, g, b))
        } else if h.len() == 8 {
            let a = u8::from_str_radix(&h[0..2], 16).ok()?;
            let r = u8::from_str_radix(&h[2..4], 16).ok()?;
            let g = u8::from_str_radix(&h[4..6], 16).ok()?;
            let b = u8::from_str_radix(&h[6..8], 16).ok()?;
            Some(Self::rgba(r, g, b, a))
        } else {
            None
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
            } => (width_pt.max(72.0), height_pt.max(72.0)),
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
#[derive(Debug, Clone)]
pub struct HistoryStack<T: Clone> {
    undo_stack: VecDeque<T>,
    redo_stack: Vec<T>,
    max_depth: usize,
}

impl<T: Clone> HistoryStack<T> {
    pub fn new(max_depth: usize) -> Self {
        Self {
            undo_stack: VecDeque::new(),
            redo_stack: Vec::new(),
            max_depth: max_depth.max(1),
        }
    }

    pub fn push(&mut self, state: T) {
        if self.undo_stack.len() >= self.max_depth {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(state);
        self.redo_stack.clear();
    }

    pub fn undo(&mut self, current: T) -> Option<T> {
        let prev = self.undo_stack.pop_back()?;
        self.redo_stack.push(current);
        Some(prev)
    }

    pub fn redo(&mut self, current: T) -> Option<T> {
        let next = self.redo_stack.pop()?;
        if self.undo_stack.len() >= self.max_depth {
            self.undo_stack.pop_front();
        }
        self.undo_stack.push_back(current);
        Some(next)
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

    pub fn clear(&mut self) {
        self.undo_stack.clear();
        self.redo_stack.clear();
    }
}

impl<T: Clone> Default for HistoryStack<T> {
    fn default() -> Self {
        Self::new(64)
    }
}

/// Application theme mode shared across all 10 Vellum Suite apps.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ThemeMode {
    Light,
    Dark,
}

impl Default for ThemeMode {
    fn default() -> Self {
        Self::Light
    }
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

    pub fn load() -> Self {
        let path = Self::config_dir().join("preferences.json");
        std::fs::read_to_string(&path)
            .ok()
            .and_then(|s| serde_json::from_str(&s).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let dir = Self::config_dir();
        std::fs::create_dir_all(&dir)?;
        let path = dir.join("preferences.json");
        let data = serde_json::to_string_pretty(self)?;
        std::fs::write(path, data)?;
        Ok(())
    }
}

/// Validates an archive member path to prevent zip-slip / path traversal attacks.
pub fn validate_archive_member_path(name: &str) -> Result<PathBuf> {
    if name.contains('\0') {
        return Err(VellumError::Security("Null byte in archive path".into()));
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
            Component::Normal(c) => clean.push(c),
            Component::CurDir => {}
            Component::ParentDir | Component::RootDir | Component::Prefix(_) => {
                return Err(VellumError::Security(format!(
                    "Path traversal forbidden in archive: {name}"
                )));
            }
        }
    }
    Ok(clean)
}

/// Case-insensitive substring search returning byte ranges.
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
        let h_lower = haystack.to_lowercase();
        let n_lower = needle.to_lowercase();
        h_lower
            .match_indices(&n_lower)
            .map(|(i, m)| (i, i + m.len()))
            .collect()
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

/// Basic RFC 4180 CSV parser supporting quoted fields and escaped quotes.
pub fn csv_parse(input: &str) -> Vec<Vec<String>> {
    let mut rows = Vec::new();
    let mut row = Vec::new();
    let mut field = String::new();
    let mut in_quotes = false;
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
        } else {
            match c {
                '"' => in_quotes = true,
                ',' => {
                    row.push(std::mem::take(&mut field));
                }
                '\r' => {
                    if chars.peek() == Some(&'\n') {
                        chars.next();
                    }
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                '\n' => {
                    row.push(std::mem::take(&mut field));
                    rows.push(std::mem::take(&mut row));
                }
                _ => field.push(c),
            }
        }
    }
    if !field.is_empty() || !row.is_empty() {
        row.push(field);
        rows.push(row);
    }
    rows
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
    fn color_hex_roundtrip() {
        let c = ColorRgba::rgb(20, 128, 118);
        assert_eq!(ColorRgba::from_hex(&c.to_hash_hex()), Some(c));
        assert_eq!(ColorRgba::from_hex("148076"), Some(c));
    }

    #[test]
    fn history_undo_redo() {
        let mut h = HistoryStack::new(3);
        h.push(1);
        h.push(2);
        h.push(3);
        h.push(4);
        assert_eq!(h.undo_len(), 3);
        assert_eq!(h.undo(5), Some(4));
        assert_eq!(h.undo(4), Some(3));
        assert_eq!(h.redo(3), Some(4));
        h.push(99);
        assert!(!h.can_redo());
    }

    #[test]
    fn archive_path_security() {
        assert!(validate_archive_member_path("word/document.xml").is_ok());
        assert!(validate_archive_member_path("../evil.txt").is_err());
        assert!(validate_archive_member_path("/etc/passwd").is_err());
        assert!(validate_archive_member_path("C:\\Windows\\System32").is_err());
        assert!(validate_archive_member_path("a/b/\0c").is_err());
    }

    #[test]
    fn csv_roundtrip() {
        let input = "name,note\n\"Alice, B.\",\"He said \"\"hi\"\"\"\nBob,plain\n";
        let rows = csv_parse(input);
        assert_eq!(rows.len(), 3);
        assert_eq!(rows[1][0], "Alice, B.");
        assert_eq!(rows[1][1], "He said \"hi\"");
        assert_eq!(csv_escape("a,b"), "\"a,b\"");
    }

    #[test]
    fn find_matches_case_modes() {
        let m = find_all_matches("Hello hello HELLO", "hello", false);
        assert_eq!(m.len(), 3);
        let m2 = find_all_matches("Hello hello HELLO", "hello", true);
        assert_eq!(m2, vec![(6, 11)]);
    }
}
