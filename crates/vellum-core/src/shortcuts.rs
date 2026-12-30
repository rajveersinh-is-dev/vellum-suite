//! Unified global keyboard shortcut catalog and density/accessibility settings.

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum UiDensity {
    Compact,
    Comfortable,
    Spacious,
}

impl Default for UiDensity {
    fn default() -> Self {
        Self::Comfortable
    }
}

impl UiDensity {
    pub fn spacing_factor(self) -> f32 {
        match self {
            Self::Compact => 0.8,
            Self::Comfortable => 1.0,
            Self::Spacious => 1.25,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Compact => "Compact",
            Self::Comfortable => "Comfortable",
            Self::Spacious => "Spacious",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ShortcutDef {
    pub id: &'static str,
    pub combo: &'static str,
    pub label: &'static str,
}

pub const GLOBAL_SHORTCUTS: &[ShortcutDef] = &[
    ShortcutDef {
        id: "palette",
        combo: "Ctrl+K",
        label: "Open Command Palette",
    },
    ShortcutDef {
        id: "new",
        combo: "Ctrl+N",
        label: "New Document / File",
    },
    ShortcutDef {
        id: "open",
        combo: "Ctrl+O",
        label: "Open File",
    },
    ShortcutDef {
        id: "save",
        combo: "Ctrl+S",
        label: "Save",
    },
    ShortcutDef {
        id: "undo",
        combo: "Ctrl+Z",
        label: "Undo",
    },
    ShortcutDef {
        id: "redo",
        combo: "Ctrl+Y",
        label: "Redo",
    },
    ShortcutDef {
        id: "find",
        combo: "Ctrl+F",
        label: "Find / Search",
    },
    ShortcutDef {
        id: "export_pdf",
        combo: "Ctrl+Shift+P",
        label: "Export PDF",
    },
    ShortcutDef {
        id: "toggle_theme",
        combo: "Ctrl+Shift+D",
        label: "Toggle Light / Dark Theme",
    },
];
