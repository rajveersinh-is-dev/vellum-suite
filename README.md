# Vellum Suite

**Ultra-lightweight, 100% offline Microsoft 365 alternative suite written in pure Rust.**

Zero cloud. Zero telemetry. Zero Electron. Zero C toolchains. Ten independent native desktop applications sharing an efficient Rust foundation.

## The 10 Applications

| App | Replaces | Binary | Native Ext | Purpose |
|---|---|---|---|---|
| **Vellum Write** | Microsoft Word | `vellum-write` | `.vwrt` | Rich-text word processor, templates, styles, tables, footnotes, find/replace, offline spellcheck, DOCX/ODT/RTF/TXT/PDF |
| **Vellum Grid** | Microsoft Excel | `vellum-grid` | `.vgrd` | Sparse spreadsheet, 25+ Excel formulas, cross-sheet refs, cycle detection, sorting, pivot summaries, charts, XLSX/CSV/PDF |
| **Vellum Deck** | Microsoft PowerPoint | `vellum-deck` | `.vdck` | Presentations, layouts, themes, transitions, speaker notes, keyboard-driven presentation mode, PPTX/PDF |
| **Vellum Base** | Microsoft Access | `vellum-base` | `.vdb` | Pure-Rust relational database, PK/FK constraints, SQL query editor, relationships, SQLite-compatible `.sql` dump, PDF reports |
| **Vellum Note** | Microsoft OneNote | `vellum-note` | `.vnot` | Notebooks, sections, pages, tags, checklists, instant local search |
| **Vellum Press** | Microsoft Publisher | `vellum-press` | `.vprs` | Desktop publishing, flyers, brochures, business cards, frames, print-ready PDF export |
| **Vellum Flow** | Microsoft Visio | `vellum-flow` | `.vflw` | Draggable flowcharts, connectors, grid snapping, SVG & PDF export |
| **Vellum Plan** | Microsoft Project | `vellum-plan` | `.vpln` | Tasks, assignees, milestones, critical-path highlighting, visual Gantt timeline |
| **Vellum Mail** | Microsoft Outlook | `vellum-mail` | `.vmal` | Local inbox, drafts, offline outbox queue, calendar, contacts, tasks & reminders |
| **Vellum Form** | Microsoft Forms | `vellum-form` | `.vfrm` | Form builder, offline response collection, live bar chart summary, CSV export |

> **Honest Scope Notice (`v0.1.0`):** Every app is a real, working native Rust application with offline persistence and practical workflows. Full Microsoft 365 feature parity (95%+) is a long-term roadmap target—see [docs/compatibility_matrix.md](docs/compatibility_matrix.md) for honest, per-application coverage percentages and remaining gaps.

## Architecture & Offline Guarantees

- **100% pure Rust** using `eframe`/`egui` (`glow` OpenGL backend) for minimal RAM and near-0% idle CPU.
- **No network calls** in core functionality; zero telemetry (`TELEMETRY_ENABLED = false`).
- **Safe file handling**: ZIP-slip / path-traversal checks, zip-bomb size limits, no macro execution.
- **Atomic writes**: temp file + `sync_all()` + atomic swap with rotating `.bak1..N` backups.
- See [docs/architecture.md](docs/architecture.md) for the full workspace structure.

## Building from Source

```bash
# Run all engine unit tests
cargo test -p vellum-core -p vellum-storage -p vellum-pdf -p vellum-formats -p vellum-doc -p vellum-sheet -p vellum-deck-engine

# Build all 10 release binaries
cargo build --release --workspace --bins

# Run any individual app
cargo run --release -p vellum-write
cargo run --release -p vellum-grid
```

On Linux, install GUI development headers first:
```bash
sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev libgtk-3-dev
```

## Security & Licensing

- Licensed under the **MIT License** — see [LICENSE](LICENSE).
- Security model & hardening details — see [SECURITY.md](SECURITY.md).
- Contribution guide — see [CONTRIBUTING.md](CONTRIBUTING.md).
- Vellum Suite is an independent open-source project and is not affiliated with, endorsed by, or derived from Microsoft Corporation.
