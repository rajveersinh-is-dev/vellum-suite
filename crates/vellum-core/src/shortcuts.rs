//! Unified global keyboard shortcut catalog and density/accessibility settings.

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum UiDensity {
    Compact,
    #[default]
    Comfortable,
    Spacious,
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
        id: "save_as",
        combo: "Ctrl+Shift+S",
        label: "Save As",
    },
    ShortcutDef {
        id: "print",
        combo: "Ctrl+P",
        label: "Print",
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
        id: "replace",
        combo: "Ctrl+H",
        label: "Find & Replace",
    },
    ShortcutDef {
        id: "bold",
        combo: "Ctrl+B",
        label: "Bold",
    },
    ShortcutDef {
        id: "italic",
        combo: "Ctrl+I",
        label: "Italic",
    },
    ShortcutDef {
        id: "underline",
        combo: "Ctrl+U",
        label: "Underline",
    },
    ShortcutDef {
        id: "refresh",
        combo: "F5",
        label: "Refresh / Run",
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

/// Returns `(combo, first_id, second_id)` tuples for any conflicting shortcut combos.
pub fn find_shortcut_conflicts(
    defs: &[ShortcutDef],
) -> Vec<(&'static str, &'static str, &'static str)> {
    let mut seen: HashMap<String, (&'static str, &'static str)> = HashMap::new();
    let mut conflicts = Vec::new();
    for def in defs {
        let key = def.combo.trim().to_ascii_lowercase();
        if let Some(&(orig_combo, orig_id)) = seen.get(&key) {
            conflicts.push((orig_combo, orig_id, def.id));
        } else {
            seen.insert(key, (def.combo, def.id));
        }
    }
    conflicts
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn global_shortcuts_have_no_conflicts() {
        assert!(find_shortcut_conflicts(GLOBAL_SHORTCUTS).is_empty());
    }

    #[test]
    fn detects_duplicate_shortcuts() {
        let defs = [
            ShortcutDef {
                id: "a",
                combo: "Ctrl+S",
                label: "Save A",
            },
            ShortcutDef {
                id: "b",
                combo: "ctrl+s",
                label: "Save B",
            },
        ];
        assert_eq!(find_shortcut_conflicts(&defs), vec![("Ctrl+S", "a", "b")]);
    }
}
