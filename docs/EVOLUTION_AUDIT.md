# Vellum Suite — Evolution Audit (`v0.1.0` → `v0.2.0`)

## Executive Summary

This audit was performed by inspecting every crate, application entrypoint, workflow, and real GitHub Actions CI run (`52774836375`) before modifying the repository.

### Real Baseline Verification Results (`00b9fb1`)

- **Local host (`x86_64` Windows):** `cargo fmt --all` passed; local linking remained blocked because the host lacks Visual Studio C++ Build Tools (`link.exe`) and full MinGW binutils (`as.exe`).
- **GitHub Actions CI (`52774836375`):** **FAILED** on both `ubuntu-latest` and `windows-latest` during `cargo test` inside `vellum-formats`.
  - **Root cause:** `quick-xml 0.43` switched `QName::as_ref()`, `Attribute::key.as_ref()`, and `Attribute::value` to `&str` / `Cow<str>` and removed `BytesText::decode()`. `vellum-formats/src/lib.rs` used the older byte-slice API.
  - **Confirmed passing crates before blocker:** `vellum-core`, `vellum-pdf`, and `vellum-storage` compiled cleanly.
  - **Unverified at baseline:** `vellum-doc`, `vellum-sheet`, `vellum-deck-engine`, `vellum-ui`, and all 10 GUI binaries were blocked behind `vellum-formats`.

### Strict Re-Audit of Baseline Coverage

The `v0.1.0` docs estimated 35–48% parity per app. Auditing the *actual* source code against weighted practical Microsoft 365 workflows shows those initial estimates were optimistic because many core capabilities were simplified stubs:

| Application | Claimed `v0.1.0` | Strict Source Audit | Major Deficiencies Found |
|---|---:|---:|---|
| **Vellum Write** | 48% | **26%** | Plain block text edits only (no styled inline runs, no TOC, no track changes, no comments, no mail merge, no grammar checks, no DOCX table/style preservation). |
| **Vellum Grid** | 45% | **28%** | `recalculate_all()` evaluates every cell every edit (no incremental DAG); ~22 functions (missing financial/lookup/date/conditional stats); fixed 30×12 grid (no virtualization); no ODS codec; no validation enforcement. |
| **Vellum Deck** | 42% | **22%** | Form-based slide editor (no direct drag/resize canvas, no alignment/distribution/z-order, no embedded tables/charts, no PPTX speaker notes round-trip, no ODP codec). |
| **Vellum Base** | 40% | **24%** | Pure-Rust `rdb` lacked `JOIN`, `GROUP BY`, `HAVING`, `DISTINCT`, `ALTER TABLE`, transactions (`BEGIN`/`COMMIT`/`ROLLBACK`), SQL script import, and validation rule enforcement. |
| **Vellum Note** | 46% | **25%** | No `[[backlinks]]`, no inverted full-text search index, no attachments, no templates, no page deletion/reordering. |
| **Vellum Press** | 38% | **20%** | Canvas frames clickable but not draggable/resizable; no rulers, guides, bleed/print margins, multi-column text flow, or CMYK-aware PDF output. |
| **Vellum Flow** | 44% | **24%** | Straight center-to-center lines only (no arrowheads, orthogonal/curved routing, diamond/cylinder/actor SVG rendering, layers, stencils, or SVG import). |
| **Vellum Plan** | 40% | **18%** | `critical_path_days()` only took `max(start + duration)` — no topological forward/backward pass, no ES/EF/LS/LF, no slack, no dependency enforcement, no working-day calendar/holidays, no baselines, no PDF export. |
| **Vellum Mail** | 35% | **16%** | No EML/MBOX import/export, no MIME parsing, no message search, no attachments, no reminder checks, no month calendar view. |
| **Vellum Form** | 42% | **22%** | No conditional branching logic, no question type picker UI, no required-field validation on submit, no templates, no statistical summaries/charts by question. |

### Architectural Deficiencies

1. **Zero cross-app interoperability:** No shared interchange payload for passing tables, charts, diagrams, schedules, contacts, or events between the 10 apps.
2. **No plugin/extension architecture:** No modular local extension registry for built-in or local tools/codecs.
3. **Minimal UI shell:** No command palette (`Ctrl+K`), no global shortcut map, no density settings, no accent selector, only a single bar-chart renderer.
4. **Incomplete CI:** `ci.yml` excluded `vellum-ui` and all 10 GUI binaries from compilation checks, hiding build regressions.
5. **No benchmark harness:** Zero automated benchmarks measuring formula recalc, search, DB queries, PDF generation, or release binary sizes.

## Evolution Priorities (`v0.2.0` Transformation)

1. Fix `quick-xml 0.43` and expand `vellum-formats` to full **DOCX, XLSX, PPTX, ODT, ODS, ODP, RTF, CSV, SVG, EML, MBOX** with security regression tests.
2. Add **Extension Registry**, **Cross-App Interchange**, **Inverted Search Index**, and **Global Shortcut Registry** in `vellum-core`.
3. Upgrade `vellum-storage::rdb` with **JOIN, GROUP BY, HAVING, DISTINCT, ALTER TABLE, Transactions, SQL script import, parameterized inserts, and validation rules**.
4. Upgrade `vellum-pdf` with **rounded rects, ellipses, arrows, dashed lines, CMYK helpers, and embedded bar/line/pie charts**.
5. Transform `vellum-doc`, `vellum-sheet` (incremental DAG + 55+ functions + validation + virtualized UI), and `vellum-deck-engine` (alignment, distribution, z-order, charts, tables, notes, ODP).
6. Upgrade `vellum-ui` (Command Palette, 4 chart types, density, accent picker, interop clipboard).
7. Transform all 10 applications with real domain algorithms (true CPM scheduler in Plan, orthogonal/curved router + SVG import in Flow, drag-resize canvas + guides/bleed in Press, EML/MBOX + search + reminders in Mail, backlinks + index in Note, branching + validation + stats in Form).
8. Enable full workspace CI on Linux & Windows including all 10 binary builds, benchmarks, and security tests.
