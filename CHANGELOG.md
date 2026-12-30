# Changelog

All notable changes to Vellum Suite are documented in this file.

## [0.1.0] - 2026-12-30

### Added
- **Shared Foundation (8 crates):**
  - `vellum-core`: shared primitives, bounded undo/redo stack, preferences, archive path security, CSV parser/escaper, search.
  - `vellum-storage`: atomic file writes, rotating backups, crash recovery snapshots, pure-Rust relational SQL database engine (`rdb`) with PK/FK validation and SQLite `.sql` export.
  - `vellum-pdf`: pure-Rust PDF 1.4 generator with standard fonts, text wrapping, tables, shapes, headers/footers, and page numbering.
  - `vellum-formats`: safe `DOCX`, `XLSX`, `PPTX`, `ODT`, `RTF`, `CSV`, and `SVG` codecs with zip-bomb and path-traversal guards.
  - `vellum-doc`: rich-text document model, templates, styles, find/replace, word counts, embedded offline spellchecker, DOCX/ODT/RTF/TXT/PDF bridge.
  - `vellum-sheet`: sparse spreadsheet engine with incremental formula evaluation, cycle detection (`#CIRC!`), 25+ Excel functions, cross-sheet references, sorting, pivot summaries, XLSX/CSV/PDF export.
  - `vellum-deck-engine`: slide model, layouts, themes, transitions, shapes, speaker notes, PPTX/PDF export.
  - `vellum-ui`: cohesive `egui`/`eframe` shell (`glow` OpenGL backend) with Light/Dark themes, offline badge, native file dialogs, and vector bar charts.
- **10 Independent Native Applications:**
  - `vellum-write`, `vellum-grid`, `vellum-deck`, `vellum-base`, `vellum-note`, `vellum-press`, `vellum-flow`, `vellum-plan`, `vellum-mail`, `vellum-form`.
- GitHub Actions CI/Release workflows, issue/PR templates, security policy, and honest feature/compatibility documentation.
