# Vellum Suite

**Ultra-lightweight, 100% offline Microsoft 365 alternative suite written in pure Rust.**

Zero cloud. Zero telemetry. Zero Electron. Zero C toolchains. Ten independent native desktop applications sharing an 8-crate pure-Rust foundation — **45.52 MB total for all 10 Windows release binaries combined**, **0% idle CPU**, and **699–949 ms startup** measured on Windows 11.

[![CI](https://github.com/rajveersinh-is-dev/vellum-suite/actions/workflows/ci.yml/badge.svg)](https://github.com/rajveersinh-is-dev/vellum-suite/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-teal.svg)](LICENSE)

## Verified Release Binary Sizes & Windows Runtime (`main` / CI `52894907732`)

Measured directly from [GitHub Actions CI run `52894907732`](https://github.com/rajveersinh-is-dev/vellum-suite/actions/runs/52894907732) (**122/122 tests passing** on both `ubuntu-latest` and `windows-latest`; Linux Debian package `vellum-suite_0.2.0_amd64.deb` is **29 MB**). Windows startup, private RAM, and idle CPU measured via [`packaging/bench-windows-runtime.ps1`](packaging/bench-windows-runtime.ps1) on Windows 11 (`i5-11260H`, 16 GB RAM).

| App | Replaces | Windows `.exe` | Linux ELF | Startup | Idle Private RAM | Idle CPU | Key Capabilities |
|---|---|---:|---:|---:|---:|---:|---|
| **Vellum Write** | Word | **4.82 MB** | 9.7 MB | 703 ms | 50.11 MB | 0% | Styled layouter, inline span preview, TOC, Track Changes (coalesced), Comments, Mail Merge, Grammar lint, Spellcheck w/ contractions & custom dict, DOCX/ODT/RTF/TXT/PDF |
| **Vellum Grid** | Excel | **4.78 MB** | 9.7 MB | 812 ms | 51.38 MB | 0% | Incremental DAG formula engine, 60+ functions, UTF-8 safe parser, inline editing, arrow/Tab/Enter nav, H+V virtual window, interactive charts, Pivot, XLSX/ODS/CSV/PDF |
| **Vellum Deck** | PowerPoint | **4.74 MB** | 9.6 MB | 859 ms | 45.22 MB | 0% | Unified 960×540 canvas, resize handles, multi-select, groups, z-order, Presenter mode w/ shapes/charts/tables/notes/timer, handout PDF, PPTX/ODP/SVG/PDF |
| **Vellum Base** | Access | **4.53 MB** | 9.3 MB | 804 ms | 45.12 MB | 0% | Pure-Rust SQL (`JOIN` hash equi-join, `GROUP BY`, `HAVING`, `BETWEEN`, `NOT`, `LIKE`, `NULL` 3-valued semantics, `ALTER TABLE`, TX, params), row pagination, add/edit/delete forms, schema browser, CSV/SQL/PDF |
| **Vellum Flow** | Visio | **4.48 MB** | 9.3 MB | 699 ms | 51.25 MB | 0% | 5 distinct shapes (canvas/SVG/PDF), rotated arrowheads, Straight/Orthogonal/Curved Bezier connectors, edge labels, auto-layout, UML/ER packs, layers, SVG import/export |
| **Vellum Mail** | Outlook | **4.47 MB** | 9.3 MB | 949 ms | 45.34 MB | 0% | Offline inbox/drafts/outbox queue, reply/forward threading, draft autosave, attachments metadata, cached search + snippets, EML (RFC 2047/QP) & MBOXRD, Calendar, Contacts, Tasks w/ overdue badge |
| **Vellum Form** | Forms | **4.44 MB** | 9.2 MB | 715 ms | 46.12 MB | 0% | 8 question types, conditional branching, domain validation, templates, response edit/delete/search, dynamic per-question chart stats, CSV formula-safe export, PDF summary report |
| **Vellum Press** | Publisher | **4.43 MB** | 9.2 MB | 781 ms | 49.43 MB | 0% | Multi-page navigation, 3-col brochure template, rulers, bleed/crop marks, resize handles, multi-column text flow, typography/CMYK inspector, CMYK PDF w/ `/BleedBox` & `/TrimBox` |
| **Vellum Note** | OneNote | **4.42 MB** | 9.2 MB | 807 ms | 44.07 MB | 0% | Notebooks/sections/pages CRUD, cached inverted index + search snippets, tag filters, clickable `[[WikiLink]]` forward/backlinks, checklists, templates, attachments, Markdown export |
| **Vellum Plan** | Project | **4.39 MB** | 9.2 MB | 719 ms | 45.84 MB | 0% | Kahn topological CPM w/ cycle & dangling warnings, multi-predecessor DAG, WBS levels, weekend/holiday calendar, baselines & variance, Gantt arrows & diamond milestones, PDF |
| **All 10 Apps Combined** | Microsoft 365 | **45.52 MB** | **~93.7 MB** | **699–949 ms** | **44.07–51.38 MB** | **0%** | **100% offline, pure Rust, OpenGL (`glow`)** |

## Honest Coverage & Documentation

Full Microsoft 365 parity is a multi-release goal — we never inflate percentages or fabricate benchmarks:

- [docs/COMPATIBILITY.md](docs/COMPATIBILITY.md) — Honest per-application coverage (`32%–48%` baseline → `44%–58%` Phase III) & format matrix
- [docs/PERFORMANCE.md](docs/PERFORMANCE.md) — CI-measured binary sizes + real Windows 11 before/after RAM, startup, and CPU benchmarks
- [docs/architecture.md](docs/architecture.md) — Shared 8-crate modular ecosystem & packaging design
- [docs/DEVELOPMENT.md](docs/DEVELOPMENT.md) — Build, test, packaging, and benchmark instructions
- [docs/EVOLUTION_AUDIT.md](docs/EVOLUTION_AUDIT.md) — Independent `v0.1.0` source audit & root causes
- [docs/ROADMAP.md](docs/ROADMAP.md) — Path toward `v1.0.0`

## Building & Packaging

```bash
cargo fmt --all -- --check
cargo test --workspace --no-fail-fast
cargo clippy --workspace --all-targets
cargo build --release --workspace --bins
```

- **Windows per-user install (Start Menu shortcuts + uninstaller):** `powershell -ExecutionPolicy Bypass -File packaging/windows/install.ps1`
- **Linux `.deb` package:** `./packaging/linux/build-deb.sh 0.2.0 amd64 target/release dist`
- **Windows runtime benchmark:** `packaging/bench-windows-runtime.ps1 -BinDir target/release -OutJson runtime.json`

On Debian/Ubuntu, install GUI headers first:
```bash
sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev libgtk-3-dev
```

## Offline & Security Guarantees

- Zero outbound network calls in core functionality; zero telemetry (`TELEMETRY_ENABLED = false`).
- All 6 Office archive importers (`DOCX`, `XLSX`, `PPTX`, `ODT`, `ODS`, `ODP`) run `audit_office_package()`, reject path traversal and zip bombs (entry/total/compression-ratio caps), enforce XLSX dense-grid OOM bounds, and flag macro/external-rel indicators. Macros are **never** executed.
- `export_eml` strips CRLF header injection; SVG parser strips `<script>` subtrees and `on*` handlers.
- Atomic file writes (`temp` → `sync_all()` → atomic swap) with orphan swap recovery and rotating `.bak1..N` backups.
- MIT License — see [LICENSE](LICENSE). Independent open-source project; not affiliated with Microsoft Corporation.
