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
                version: crate::SUITE_VERSION.into(),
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
                version: crate::SUITE_VERSION.into(),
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
                version: crate::SUITE_VERSION.into(),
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
                version: crate::SUITE_VERSION.into(),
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
                version: crate::SUITE_VERSION.into(),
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

    /// Registers an extension unless an existing built-in extension shares its ID.
    pub fn register(&mut self, manifest: ExtensionManifest) {
        let _ = self.register_checked(manifest);
    }

    /// Registers an extension and returns `false` if a built-in extension blocks overwriting.
    pub fn register_checked(&mut self, manifest: ExtensionManifest) -> bool {
        if self
            .extensions
            .get(&manifest.id)
            .is_some_and(|existing| existing.builtin)
        {
            return false;
        }
        self.extensions.insert(manifest.id.clone(), manifest);
        true
    }

    pub fn get(&self, id: &str) -> Option<&ExtensionManifest> {
        self.extensions.get(id)
    }

    /// Removes a non-built-in extension; returns `false` if missing or built-in.
    pub fn unregister(&mut self, id: &str) -> bool {
        if self.extensions.get(id).is_none_or(|m| m.builtin) {
            return false;
        }
        self.extensions.remove(id).is_some()
    }

    /// Returns `true` if the extension exists, is enabled, and holds `perm`.
    pub fn has_permission(&self, id: &str, perm: ExtensionPermission) -> bool {
        self.extensions
            .get(id)
            .is_some_and(|m| m.enabled && m.permissions.contains(&perm))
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

    #[test]
    fn builtin_protection_and_queries() {
        let mut reg = ExtensionRegistry::with_builtins();
        let ooxml = reg.get("vellum.codec.ooxml").unwrap();
        assert_eq!(ooxml.version, crate::SUITE_VERSION);

        let spoof = ExtensionManifest {
            id: "vellum.codec.ooxml".into(),
            name: "Spoof".into(),
            version: "9.9.9".into(),
            description: "Attempt overwrite".into(),
            kind: ExtensionKind::FormatCodec,
            target_apps: vec![],
            permissions: vec![],
            builtin: false,
            enabled: true,
        };
        assert!(!reg.register_checked(spoof));
        assert_eq!(
            reg.get("vellum.codec.ooxml").unwrap().name,
            "OOXML Document Codecs"
        );
        assert!(!reg.unregister("vellum.codec.ooxml"));
        assert!(reg.has_permission("vellum.codec.ooxml", ExtensionPermission::ExportFile));
        assert!(reg.set_enabled("vellum.codec.ooxml", false));
        assert!(!reg.has_permission("vellum.codec.ooxml", ExtensionPermission::ExportFile));

        let custom = ExtensionManifest {
            id: "local.custom.tool".into(),
            name: "Custom Tool".into(),
            version: "0.1.0".into(),
            description: "User extension".into(),
            kind: ExtensionKind::ProductivityTool,
            target_apps: vec!["write".into()],
            permissions: vec![ExtensionPermission::ReadDocument],
            builtin: false,
            enabled: true,
        };
        assert!(reg.register_checked(custom));
        assert!(reg.has_permission("local.custom.tool", ExtensionPermission::ReadDocument));
        assert!(reg.unregister("local.custom.tool"));
        assert!(reg.get("local.custom.tool").is_none());
    }

    #[test]
    fn wildcard_apps_updates_and_missing_ids() {
        let mut reg = ExtensionRegistry::with_builtins();
        assert!(!reg.unregister("does.not.exist"));
        assert!(!reg.set_enabled("does.not.exist", false));
        assert!(!reg.has_permission("does.not.exist", ExtensionPermission::ReadDocument));
        assert!(!reg.has_permission("vellum.viz.charts", ExtensionPermission::ExportFile));

        for ext in reg.all() {
            assert!(ext.builtin);
            assert!(!ext.id.is_empty());
            assert!(!ext.name.is_empty());
            assert!(!ext.version.is_empty());
            assert!(!ext.description.is_empty());
            assert!(!ext.permissions.is_empty());
        }

        let global_ext = ExtensionManifest {
            id: "local.global.helper".into(),
            name: "Global Helper".into(),
            version: "0.1.0".into(),
            description: "Applies to all apps".into(),
            kind: ExtensionKind::TemplatePack,
            target_apps: vec![],
            permissions: vec![ExtensionPermission::ReadDocument],
            builtin: false,
            enabled: true,
        };
        assert!(reg.register_checked(global_ext));
        assert!(
            reg.for_app("mail")
                .iter()
                .any(|e| e.id == "local.global.helper")
        );

        let updated = ExtensionManifest {
            id: "local.global.helper".into(),
            name: "Global Helper v2".into(),
            version: "0.2.0".into(),
            description: "Updated".into(),
            kind: ExtensionKind::TemplatePack,
            target_apps: vec!["mail".into()],
            permissions: vec![ExtensionPermission::ReadDocument],
            builtin: false,
            enabled: true,
        };
        assert!(reg.register_checked(updated));
        assert_eq!(
            reg.get("local.global.helper").unwrap().name,
            "Global Helper v2"
        );
        assert!(
            reg.for_app("form")
                .iter()
                .all(|e| e.id != "local.global.helper")
        );
    }
}
