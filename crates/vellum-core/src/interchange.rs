//! Cross-application typed interchange payloads for lossless sharing
//! between all 10 Vellum Suite apps (local clipboard file & direct embedding).

use crate::{ColorRgba, Result, SuitePreferences, VellumError, now_iso, write_atomic};
use serde::{Deserialize, Serialize};
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

/// Maximum allowed size of a local interchange clipboard file (16 MiB).
pub const MAX_INTERCHANGE_BYTES: usize = 16 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ChartKind {
    Bar,
    HorizontalBar,
    Line,
    Pie,
}

impl ChartKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Bar => "Bar Chart",
            Self::HorizontalBar => "Horizontal Bar",
            Self::Line => "Line Chart",
            Self::Pie => "Pie Chart",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ChartSpec {
    pub title: String,
    pub kind: ChartKind,
    pub series: Vec<(String, f64)>,
    pub accent: ColorRgba,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct TablePayload {
    pub title: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<String>>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedContact {
    pub name: String,
    pub email: String,
    pub phone: String,
    pub org: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct SharedEvent {
    pub date: String,
    pub time: String,
    pub title: String,
    pub source_app: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub enum VellumPayload {
    Table(TablePayload),
    Chart(ChartSpec),
    DiagramSvg { title: String, svg: String },
    DocumentSnippet { title: String, markdown: String },
    Contacts(Vec<SharedContact>),
    Events(Vec<SharedEvent>),
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct InterchangeEnvelope {
    pub source_app: String,
    pub created_at: String,
    pub payload: VellumPayload,
}

impl InterchangeEnvelope {
    pub fn new(source_app: &str, payload: VellumPayload) -> Self {
        Self {
            source_app: source_app.to_string(),
            created_at: now_iso(),
            payload,
        }
    }

    pub fn clipboard_path() -> PathBuf {
        SuitePreferences::config_dir().join("interop_clipboard.json")
    }

    pub fn publish_local(&self) -> Result<PathBuf> {
        let path = Self::clipboard_path();
        self.publish_to_path(&path)?;
        Ok(path)
    }

    fn publish_to_path(&self, path: &Path) -> Result<()> {
        self.validate()?;
        let json = serde_json::to_vec_pretty(self)?;
        if json.len() > MAX_INTERCHANGE_BYTES {
            return Err(VellumError::Security(format!(
                "Interchange payload exceeds {} byte limit",
                MAX_INTERCHANGE_BYTES
            )));
        }
        write_atomic(path, &json)
    }

    pub fn load_local() -> Result<Self> {
        let path = Self::clipboard_path();
        Self::load_from_path(&path)
    }

    fn load_from_path(path: &Path) -> Result<Self> {
        if !path.exists() {
            return Err(VellumError::NotFound(
                "No shared Vellum clipboard payload yet".into(),
            ));
        }
        let max = MAX_INTERCHANGE_BYTES as u64;
        let meta = std::fs::metadata(path)?;
        if meta.len() > max {
            return Err(VellumError::Security(format!(
                "Shared clipboard file exceeds {} byte limit",
                MAX_INTERCHANGE_BYTES
            )));
        }
        let mut bytes = Vec::new();
        File::open(path)?
            .take(max.saturating_add(1))
            .read_to_end(&mut bytes)?;
        if bytes.len() > MAX_INTERCHANGE_BYTES {
            return Err(VellumError::Security(format!(
                "Shared clipboard file exceeds {} byte limit",
                MAX_INTERCHANGE_BYTES
            )));
        }
        let env: Self = serde_json::from_slice(&bytes)?;
        env.validate()?;
        Ok(env)
    }

    /// Validates basic structural invariants of the envelope and its payload.
    pub fn validate(&self) -> Result<()> {
        if self.source_app.trim().is_empty() {
            return Err(VellumError::Validation(
                "Interchange source_app cannot be empty".into(),
            ));
        }
        match &self.payload {
            VellumPayload::Chart(spec) => {
                for (label, value) in &spec.series {
                    if !value.is_finite() {
                        return Err(VellumError::Validation(format!(
                            "Chart series value for '{label}' must be finite"
                        )));
                    }
                }
            }
            VellumPayload::Table(table) => {
                if !table.headers.is_empty() {
                    for (ri, row) in table.rows.iter().enumerate() {
                        if row.len() != table.headers.len() {
                            return Err(VellumError::Validation(format!(
                                "Table row {ri} has {} column(s), expected {}",
                                row.len(),
                                table.headers.len()
                            )));
                        }
                    }
                }
            }
            VellumPayload::DiagramSvg { .. }
            | VellumPayload::DocumentSnippet { .. }
            | VellumPayload::Contacts(_)
            | VellumPayload::Events(_) => {}
        }
        Ok(())
    }

    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
    }

    pub fn to_json_pretty(&self) -> Result<String> {
        Ok(serde_json::to_string_pretty(self)?)
    }

    pub fn from_json(s: &str) -> Result<Self> {
        Ok(serde_json::from_str(s)?)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn interchange_chart_json_roundtrip() {
        let env = InterchangeEnvelope::new(
            "grid",
            VellumPayload::Chart(ChartSpec {
                title: "Revenue".into(),
                kind: ChartKind::Bar,
                series: vec![("Q1".into(), 100.0), ("Q2".into(), 160.0)],
                accent: ColorRgba::ACCENT_TEAL,
            }),
        );
        env.validate().unwrap();
        let j = env.to_json_pretty().unwrap();
        assert!(j.contains('\n'));
        let back = InterchangeEnvelope::from_json(&j).unwrap();
        assert_eq!(back.source_app, "grid");
        match back.payload {
            VellumPayload::Chart(c) => assert_eq!(c.series.len(), 2),
            _ => panic!("unexpected payload"),
        }
    }

    #[test]
    fn interchange_validation_and_atomic_io() {
        let bad_chart = InterchangeEnvelope::new(
            "grid",
            VellumPayload::Chart(ChartSpec {
                title: "Bad".into(),
                kind: ChartKind::Line,
                series: vec![("X".into(), f64::NAN)],
                accent: ColorRgba::BLACK,
            }),
        );
        assert!(bad_chart.validate().is_err());

        let bad_table = InterchangeEnvelope::new(
            "form",
            VellumPayload::Table(TablePayload {
                title: "Ragged".into(),
                headers: vec!["A".into(), "B".into()],
                rows: vec![vec!["only_one".into()]],
            }),
        );
        assert!(bad_table.validate().is_err());

        let empty_src = InterchangeEnvelope::new("  ", VellumPayload::Contacts(vec![]));
        assert!(empty_src.validate().is_err());

        let dir = std::env::temp_dir().join(format!("vellum_interop_test_{}", crate::next_id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("clip.json");
        let env = InterchangeEnvelope::new(
            "grid",
            VellumPayload::Table(TablePayload {
                title: "OK".into(),
                headers: vec!["A".into()],
                rows: vec![vec!["1".into()]],
            }),
        );
        env.publish_to_path(&path).unwrap();
        let back = InterchangeEnvelope::load_from_path(&path).unwrap();
        assert_eq!(back.source_app, "grid");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn interchange_all_payload_variants_roundtrip() {
        for kind in [
            ChartKind::Bar,
            ChartKind::HorizontalBar,
            ChartKind::Line,
            ChartKind::Pie,
        ] {
            assert!(!kind.label().is_empty());
        }

        let payloads = vec![
            VellumPayload::DiagramSvg {
                title: "Flow".into(),
                svg: "<svg></svg>".into(),
            },
            VellumPayload::DocumentSnippet {
                title: "Intro".into(),
                markdown: "# Heading\nBody".into(),
            },
            VellumPayload::Contacts(vec![SharedContact {
                name: "Ada".into(),
                email: "ada@local".into(),
                phone: "555-0100".into(),
                org: "Vellum".into(),
            }]),
            VellumPayload::Events(vec![SharedEvent {
                date: "2026-01-15".into(),
                time: "09:00".into(),
                title: "Review".into(),
                source_app: "plan".into(),
            }]),
        ];

        for payload in payloads {
            let env = InterchangeEnvelope::new("note", payload.clone());
            env.validate().unwrap();
            let compact = env.to_json().unwrap();
            assert!(!compact.contains('\n'));
            let back = InterchangeEnvelope::from_json(&compact).unwrap();
            assert_eq!(back.payload, payload);
        }
    }

    #[test]
    fn interchange_rejects_infinite_chart_and_oversized_file() {
        for bad_val in [f64::INFINITY, f64::NEG_INFINITY] {
            let env = InterchangeEnvelope::new(
                "grid",
                VellumPayload::Chart(ChartSpec {
                    title: "Inf".into(),
                    kind: ChartKind::Bar,
                    series: vec![("A".into(), bad_val)],
                    accent: ColorRgba::BLACK,
                }),
            );
            assert!(matches!(env.validate(), Err(VellumError::Validation(_))));
        }

        let headerless = InterchangeEnvelope::new(
            "base",
            VellumPayload::Table(TablePayload {
                title: "Headerless".into(),
                headers: vec![],
                rows: vec![vec!["a".into()], vec!["b".into(), "c".into()]],
            }),
        );
        assert!(headerless.validate().is_ok());

        let dir = std::env::temp_dir().join(format!("vellum_interop_big_{}", crate::next_id()));
        std::fs::create_dir_all(&dir).unwrap();

        let missing = dir.join("missing.json");
        assert!(matches!(
            InterchangeEnvelope::load_from_path(&missing),
            Err(VellumError::NotFound(_))
        ));

        let big = dir.join("big.json");
        let file = File::create(&big).unwrap();
        file.set_len((MAX_INTERCHANGE_BYTES as u64) + 1).unwrap();
        drop(file);
        assert!(matches!(
            InterchangeEnvelope::load_from_path(&big),
            Err(VellumError::Security(_))
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
