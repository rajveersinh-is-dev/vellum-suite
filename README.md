# Vellum Suite

**Ultra-lightweight, 100% offline Microsoft 365 alternative suite written in pure Rust.**

Zero cloud. Zero telemetry. Zero Electron. Zero C toolchains. Ten independent native desktop applications sharing a clean, CI-verified Rust foundation — **44.11 MB total for all 10 Windows release binaries combined**.

[![CI](https://github.com/rajveersinh-is-dev/vellum-suite/actions/workflows/ci.yml/badge.svg)](https://github.com/rajveersinh-is-dev/vellum-suite/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-teal.svg)](LICENSE)

## Verified Release Binary Sizes (`v0.2.0`)

Measured directly from [GitHub Actions CI run `52804287603`](https://github.com/rajveersinh-is-dev/vellum-suite/actions/runs/52804287603) (**27/27 tests passing** on both `ubuntu-latest` and `windows-latest`):

| App | Replaces | Windows `.exe` | Linux ELF | Key Capabilities |
|---|---|---:|---:|---|
| **Vellum Write** | Word | **4.70 MB** | 9.6 MB | Rich styles, Auto TOC, Track Changes, Comments, Mail Merge, Grammar lint, Levenshtein spellcheck, DOCX/ODT/RTF/TXT/PDF, interop charts |
| **Vellum Grid** | Excel | **4.66 MB** | 9.5 MB | Incremental DAG formula engine, 50+ functions, virtualized row window, Bar/HBar/Line/Pie charts, Pivot, XLSX/ODS/CSV/PDF |
| **Vellum Deck** | PowerPoint | **4.57 MB** | 9.4 MB | Draggable shapes, z-order layers, alignment, presenter mode, speaker notes, embedded charts, PPTX/ODP/SVG/PDF |
| **Vellum Base** | Access | **4.42 MB** | 9.2 MB | Pure-Rust SQL (`JOIN`, `GROUP BY`, `DISTINCT`, `ALTER TABLE`, Transactions), SQLite `.sql` import/export, CSV/PDF reports |
| **Vellum Note** | OneNote | **4.33 MB** | 9.1 MB | Notebooks/sections/pages, `[[WikiLink]]` backlinks, ranked inverted full-text search, tags, checklists, attachments |
| **Vellum Flow** | Visio | **4.30 MB** | 9.1 MB | Draggable nodes, orthogonal/straight connectors, arrowheads, stencils, SVG import/export, PDF export |
| **Vellum Plan** | Project | **4.29 MB** | 9.0 MB | Verified CPM forward/backward pass (`ES`/`EF`/`LS`/`LF`/slack), critical-path Gantt timeline, baselines, PDF export |
| **Vellum Form** | Forms | **4.29 MB** | 9.0 MB | Question types, required-field validation, Pie/Bar/HBar analytics, CSV export, interop clipboard |
| **Vellum Press** | Publisher | **4.28 MB** | 9.0 MB | Draggable frames, guides, bleed/crop marks, CMYK print-ready PDF, flyer/brochure/card templates |
| **Vellum Mail** | Outlook | **4.27 MB** | 9.0 MB | Local inbox/drafts/offline outbox queue, `EML`/`MBOX` import/export, search, calendar, contacts, task reminders |
| **All 10 Apps Combined** | Microsoft 365 | **44.11 MB** | **~91.9 MB** | **100% offline, pure Rust, OpenGL (`glow`)** |

## Honest Coverage & Documentation

Full Microsoft 365 parity is a multi-release goal — we never inflate percentages or fabricate benchmarks:

- [docs/EVOLUTION_AUDIT.md](docs/EVOLUTION_AUDIT.md) — Independent `v0.1.0` source audit & real root causes
- [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md) — Honest per-application coverage (`32%–48%`) & format matrix
- [docs/PERFORMANCE.md](docs/PERFORMANCE.md) — Actual CI-measured binary sizes & pending runtime RAM/CPU benchmarks
- [docs/ARCHITECTURE.md](docs/architecture.md) — Shared 8-crate modular ecosystem design
- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) — Build, test, and contribution instructions
- [docs/ROADMAP.md](docs/ROADMAP.md) — Path toward `v1.0.0`

## Building from Source

```bash
cargo test --workspace
cargo build --release --workspace --bins
```

On Debian/Ubuntu, install GUI headers first:
```bash
sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev libgtk-3-dev
```

## Offline & Security Guarantees

- Zero outbound network calls in core functionality; zero telemetry (`TELEMETRY_ENABLED = false`).
- Untrusted Office packages are audited against zip-slip path traversal, zip-bombs, and macro payloads (`audit_office_package()`). Macros are **never** executed.
- Atomic file writes (`temp` → `sync_all()` → atomic swap) with rotating `.bak1..N` backups.
- MIT License — see [LICENSE](LICENSE). Independent open-source project; not affiliated with Microsoft Corporation.
