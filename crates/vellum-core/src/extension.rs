//! Modular, offline, capability-gated extension registry for Vellum Suite.
//!
//! Built-in and locally registered extensions can expose format codecs,
//! visualization renderers, templates, or domain tools without gaining network
//! access or bypassing core security boundaries.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub enum ExtensionKind {
    FormatCodec,
    Visualization,
    TemplatePack,
    ProductivityTool,
    LocalIntelligence,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExtensionPermission {
    ReadDocument,
    WriteDocument,
    ExportFile,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExtensionManifest {
    pub id: String,
    pub name: String,
    pub version: String,
    pub description: String,
    pub kind: ExtensionKind,
    pub target_apps: Vec<String>,
    pub permissions: Vec<ExtensionPermission>,
    pub builtin: bool,
    pub enabled: bool,
}

/// Safe local registry of Vellum extensions.
/// Never allows network permissions or arbitrary code execution.
#[derive(Debug, Clone, Default)]
pub struct ExtensionRegistry {
    extensions: BTreeMap<String, ExtensionManifest>,
}

impl ExtensionRegistry {
    pub fn with_builtins() -> Self {
        let mut reg = Self::default();
        for ext in [
            ExtensionManifest {
                id: "vellum.codec.ooxml".into(),
                name: "OOXML Document Codecs".into(),
                version: "0.2.0".into(),
                description: "Safe DOCX, XLSX, and PPTX import/export with macro blocking.".into(),
                kind: ExtensionKind::FormatCodec,
                target_apps: vec!["write".into(), "grid".into(), "deck".into()],
                permissions: vec![
                    ExtensionPermission::ReadDocument,
                    ExtensionPermission::WriteDocument,
                    ExtensionPermission::ExportFile,
                ],
                builtin: true,
                enabled: true,
            },
            ExtensionManifest {
                id: "vellum.codec.odf".into(),
                name: "OpenDocument Codecs".into(),
                version: "0.2.0".into(),
                description: "ODT, ODS, and ODP import/export.".into(),
                kind: ExtensionKind::FormatCodec,
                target_apps: vec!["write".into(), "grid".into(), "deck".into()],
                permissions: vec![
                    ExtensionPermission::ReadDocument,
                    ExtensionPermission::WriteDocument,
                    ExtensionPermission::ExportFile,
                ],
                builtin: true,
                enabled: true,
            },
            ExtensionManifest {
                id: "vellum.viz.charts".into(),
                name: "Vector Charts Pack".into(),
                version: "0.2.0".into(),
                description: "Bar, horizontal bar, line, and pie/donut vector chart renderers."
                    .into(),
                kind: ExtensionKind::Visualization,
                target_apps: vec!["grid".into(), "deck".into(), "form".into(), "write".into()],
                permissions: vec![ExtensionPermission::ReadDocument],
                builtin: true,
                enabled: true,
            },
            ExtensionManifest {
                id: "vellum.intel.local_lint".into(),
                name: "Local Writing & Grammar Lint".into(),
                version: "0.2.0".into(),
                description:
                    "Offline spellcheck, duplicate-word, passive-voice, and readability checks."
                        .into(),
                kind: ExtensionKind::LocalIntelligence,
                target_apps: vec!["write".into(), "note".into()],
                permissions: vec![ExtensionPermission::ReadDocument],
                builtin: true,
                enabled: true,
            },
            ExtensionManifest {
                id: "vellum.tool.cpm".into(),
                name: "Critical Path Scheduler".into(),
                version: "0.2.0".into(),
                description: "Topological forward/backward pass, ES/EF/LS/LF, and slack analysis."
                    .into(),
                kind: ExtensionKind::ProductivityTool,
                target_apps: vec!["plan".into()],
                permissions: vec![
                    ExtensionPermission::ReadDocument,
                    ExtensionPermission::WriteDocument,
                ],
                builtin: true,
                enabled: true,
            },
        ] {
            reg.register(ext);
        }
        reg
    }

    pub fn register(&mut self, manifest: ExtensionManifest) {
        self.extensions.insert(manifest.id.clone(), manifest);
    }

    pub fn set_enabled(&mut self, id: &str, enabled: bool) -> bool {
        if let Some(m) = self.extensions.get_mut(id) {
            m.enabled = enabled;
            true
        } else {
            false
        }
    }

    pub fn for_app(&self, app_id: &str) -> Vec<&ExtensionManifest> {
        self.extensions
            .values()
            .filter(|m| {
                m.enabled && (m.target_apps.iter().any(|a| a == app_id) || m.target_apps.is_empty())
            })
            .collect()
    }

    pub fn all(&self) -> Vec<&ExtensionManifest> {
        self.extensions.values().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_filters_by_app_and_toggle() {
        let mut reg = ExtensionRegistry::with_builtins();
        assert!(reg.for_app("write").len() >= 3);
        assert!(reg.set_enabled("vellum.codec.odf", false));
        assert!(
            reg.for_app("write")
                .iter()
                .all(|e| e.id != "vellum.codec.odf")
        );
    }
}
