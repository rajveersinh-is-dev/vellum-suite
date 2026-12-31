# Architecture Overview — Vellum Suite

Vellum Suite is a **100% pure-Rust**, modular, offline-first office productivity ecosystem composed of **8 shared library crates** and **10 independent native binaries**.

## Design Goals

1. **Zero cloud / zero telemetry**: Compiled with `TELEMETRY_ENABLED = false` and `OFFLINE_FIRST = true`. No HTTP clients, no remote fonts, no analytics SDKs, no mandatory accounts.
2. **Minimal footprint**: Uses `eframe`/`egui 0.38` with the lightweight **`glow` (OpenGL)** backend instead of Electron, WebView2, or heavyweight `wgpu` shader stacks.
3. **Pure Rust portability**: Avoids C toolchains (including bundled SQLite C code), using a pure-Rust relational SQL engine (`vellum-storage::rdb`) and pure-Rust PDF 1.4 generator (`vellum-pdf`).
4. **Defense in depth for untrusted files**: All 6 Office archive importers run `audit_office_package()`, enforcing member path validation (incl. reserved Windows names, control chars, `.`), entry count (4,096), per-entry (64 MiB), total uncompressed (256 MiB), compression-ratio (200:1 > 1 MiB), XML event (500,000), and XLSX dense-grid OOM bounds. Macros are never executed.
5. **Atomic persistence**: Thread-safe temp-file write → `sync_all()` (write handle on Windows) → atomic swap with orphan `.vswap` recovery and rotating `.bak1..bakN` backups.

## Workspace Layout

```
vellum-suite/
├── crates/
│   ├── vellum-core/         # Primitives, DocumentMetadata, HistoryStack w/ savepoints, InvertedIndex, ExtensionRegistry, InterchangeEnvelope, shortcuts, CSV
│   ├── vellum-storage/      # Atomic writes, recovery, backups, pure-Rust SQL engine (rdb: hash equi-join, HAVING, BETWEEN, 3-valued NULL, constraints, params)
│   ├── vellum-pdf/          # Pure-Rust PDF 1.4 writer (11 Type1 fonts, WinAnsiEncoding, real Pie wedges, negative-value charts, BleedBox/TrimBox, atomic save)
│   ├── vellum-formats/      # Audited DOCX, XLSX, PPTX, ODT, ODS, ODP, RTF, CSV, SVG, EML (RFC 2047/QP), MBOXRD codecs
│   ├── vellum-doc/          # Rich-text document model, synced spans, TOC, Track Changes, comments, mail merge, spellcheck, grammar lint, PDF
│   ├── vellum-sheet/        # Sparse spreadsheet engine, incremental DAG, UTF-8 safe parser, 60+ functions, validation, pivot, charts, ODS/XLSX/CSV/PDF
│   ├── vellum-deck/         # Presentation engine (crate: vellum-deck-engine) — 960x540 layouts, shapes, groups, z-order, SVG, handout PDF, PPTX/ODP
│   └── vellum-ui/           # Shared egui/eframe shell, Light/Dark themes, WCAG ink, Command Palette (Ctrl+K), 4-type negative-aware charts w/ tooltips
├── apps/
│   ├── vellum-write/        # Word alternative
│   ├── vellum-grid/         # Excel alternative
│   ├── vellum-deck/         # PowerPoint alternative
│   ├── vellum-base/         # Access alternative
│   ├── vellum-note/         # OneNote alternative
│   ├── vellum-press/        # Publisher alternative
│   ├── vellum-flow/         # Visio alternative
│   ├── vellum-plan/         # Project alternative
│   ├── vellum-mail/         # Outlook alternative
│   └── vellum-form/         # Forms alternative
└── packaging/
    ├── windows/install.ps1  # Per-user installer, Start Menu shortcuts & uninstaller
    ├── linux/build-deb.sh   # Debian/Ubuntu .deb packager w/ .desktop entries
    └── bench-windows-runtime.ps1  # Reproducible startup, RAM & idle CPU benchmark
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
