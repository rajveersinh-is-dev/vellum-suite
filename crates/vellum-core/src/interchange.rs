//! Cross-application typed interchange payloads for lossless sharing
//! between all 10 Vellum Suite apps (local clipboard file & direct embedding).

use crate::{ColorRgba, Result, SuitePreferences, VellumError, now_iso};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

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
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)?;
        }
        let json = serde_json::to_string_pretty(self)?;
        std::fs::write(&path, json)?;
        Ok(path)
    }

    pub fn load_local() -> Result<Self> {
        let path = Self::clipboard_path();
        if !path.exists() {
            return Err(VellumError::NotFound(
                "No shared Vellum clipboard payload yet".into(),
            ));
        }
        let text = std::fs::read_to_string(&path)?;
        Ok(serde_json::from_str(&text)?)
    }

    pub fn to_json(&self) -> Result<String> {
        Ok(serde_json::to_string(self)?)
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
        let j = env.to_json().unwrap();
        let back = InterchangeEnvelope::from_json(&j).unwrap();
        assert_eq!(back.source_app, "grid");
        match back.payload {
            VellumPayload::Chart(c) => assert_eq!(c.series.len(), 2),
            _ => panic!("unexpected payload"),
        }
    }
}
