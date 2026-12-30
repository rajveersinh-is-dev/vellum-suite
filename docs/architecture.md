# Architecture Overview — Vellum Suite

Vellum Suite is a **100% pure-Rust**, modular, offline-first office productivity ecosystem composed of **8 shared library crates** and **10 independent native binaries**.

## Design Goals

1. **Zero cloud / zero telemetry**: Compiled with `TELEMETRY_ENABLED = false` and `OFFLINE_FIRST = true`. No HTTP clients, no remote fonts, no analytics SDKs, no mandatory accounts.
2. **Minimal footprint**: Uses `eframe`/`egui` with the lightweight **`glow` (OpenGL)** backend instead of Electron, WebView2, or heavyweight `wgpu` shader stacks.
3. **Pure Rust portability**: Avoids C toolchains (including bundled SQLite C code), using a pure-Rust relational SQL engine (`vellum-storage::rdb`) and pure-Rust PDF 1.4 generator (`vellum-pdf`).
4. **Defense in depth for untrusted files**: Safe ZIP/OOXML extraction enforces member path validation, entry count limits (4,096), per-entry size limits (64 MiB), and total uncompressed limits (256 MiB). Macros are never executed.
5. **Atomic persistence**: Temp-file write → `sync_all()` → atomic rename with rotating `.bak1..bakN` backups and `.vrec` recovery snapshots.

## Workspace Layout

```
vellum-suite/
├── crates/
│   ├── vellum-core/         # Primitives, HistoryStack, preferences, security guards, CSV
│   ├── vellum-storage/      # Atomic writes, backups, crash recovery, pure-Rust SQL engine (rdb)
│   ├── vellum-pdf/          # Pure-Rust PDF 1.4 writer (Type1 fonts, shapes, tables, headers/footers)
│   ├── vellum-formats/      # Safe DOCX, XLSX, PPTX, ODT, RTF, CSV, SVG codecs
│   ├── vellum-doc/          # Rich-text document model, templates, spellchecker, find/replace
│   ├── vellum-sheet/        # Sparse spreadsheet engine, formula DAG, 25+ functions, pivot
│   ├── vellum-deck/         # Presentation engine (crate: vellum-deck-engine)
│   └── vellum-ui/           # Shared egui/eframe shell, Light/Dark themes, dialogs, charts
└── apps/
    ├── vellum-write/        # Word alternative
    ├── vellum-grid/         # Excel alternative
    ├── vellum-deck/         # PowerPoint alternative
    ├── vellum-base/         # Access alternative
    ├── vellum-note/         # OneNote alternative
    ├── vellum-press/        # Publisher alternative
    ├── vellum-flow/         # Visio alternative
    ├── vellum-plan/         # Project alternative
    ├── vellum-mail/         # Outlook alternative
    └── vellum-form/         # Forms alternative
```

## Release Profile Optimization

```toml
[profile.release]
opt-level = "z"
lto = "thin"
codegen-units = 1
panic = "abort"
strip = true
```
