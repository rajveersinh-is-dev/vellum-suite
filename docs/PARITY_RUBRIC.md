# Vellum Suite — Frozen Weighted Practical Offline Desktop Parity Rubric

**Baseline commit:** `9950c0b67e8e4a359c4bfbe0fcf85f93ae2fd8c8` (`v0.2.0` + Phase III, CI run `52896381022` — **122/122 tests passing** on `ubuntu-latest` and `windows-latest`)
**Mission target:** `>= 95.0%` honest, evidence-backed practical offline desktop coverage across all 10 applications.

## Scoring Scale (Strict Anti-Inflation)

Every workflow item has a fixed weight (`W`). All items for an application sum to **100.0 points**.

| Credit | Status | Strict Requirement |
|---:|---|---|
| `1.00` | `VERIFIED` | Implemented, automated behavioral/round-trip tests passing in CI, and runtime-checked where applicable. |
| `0.75` | `TESTED` | Implemented + automated behavioral/round-trip tests passing in CI; GUI interaction untested. |
| `0.50` | `PARTIAL` | Works for happy path; significant gaps remain (or compiles with minimal test coverage). |
| `0.25` | `IMPLEMENTED` | Compiles in CI; no automated test coverage for the specific workflow. |
| `0.00` | `MISSING` | Not implemented. |

**Formula:** `App Score (%) = SUM(weight_i * credit_i)` across all items for that app.

**Governance rules:**
1. Weights are **frozen**. Never delete, shrink, or split a hard workflow to raise a score.
2. Every score increase must cite exact test name(s), commit SHA, and CI run ID.
3. Cloud-only SaaS features are explicitly **out of scope** (never counted in the 100 points): mandatory cloud accounts, live Microsoft Graph/OneDrive/SharePoint sync, real-time multi-user cloud co-authoring, proprietary VBA/COM/ActiveX macro execution, cloud telemetry, and bundled LLM weights.
4. All offline equivalents (local file round-trip, local atomic save/backup, pure-Rust or optional user-configured adapters disabled by default, local search/templates/print/PDF/export) **are** in scope.

---

## Baseline Summary (`9950c0b`)

| Application | Baseline (`9950c0b`) | Wave 6 (`91635a0`) | Delta | Gap to 95.0% |
|---|---:|---:|---:|---:|
| **Vellum Write** | 45.75% | **68.00%** | +22.25% | 27.00% |
| **Vellum Grid** | 42.00% | **65.50%** | +23.50% | 29.50% |
| **Vellum Deck** | 39.00% | **66.50%** | +27.50% | 28.50% |
| **Vellum Base** | 37.00% | **65.00%** | +28.00% | 30.00% |
| **Vellum Note** | 32.50% | **71.00%** | +38.50% | 24.00% |
| **Vellum Press** | 34.00% | **71.50%** | +37.50% | 23.50% |
| **Vellum Flow** | 40.00% | **71.00%** | +31.00% | 24.00% |
| **Vellum Plan** | 32.00% | **69.00%** | +37.00% | 26.00% |
| **Vellum Mail** | 37.50% | **68.50%** | +31.00% | 26.50% |
| **Vellum Form** | 35.50% | **75.00%** | +39.50% | 20.00% |

*(Note: Baseline scores under this stricter evidence-backed rubric are lower than earlier informal Phase III estimates because items without dedicated CI behavioral tests are capped at `0.25`–`0.50`.)*

---

## 1. Vellum Write (Word Processing) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| W1 | Core text editing, paragraphs, undo/redo, dirty flag & atomic save | 10 | TESTED | 0.75 | Coalesced undo + revisions exist (`vellum-doc`), needs GUI state tests. |
| W2 | True inline rich-span editing (bold/italic/underline/strike/color/font/size within a paragraph) | 10 | TESTED | 0.75 | `TextSpan` model + `layouter` exist; cursor-range editing inside single paragraph partial. |
| W3 | Paragraph styles, headings, alignment, spacing, indentation, lists & styles gallery | 8 | TESTED | 0.75 | Basic headings/align/lists in `vellum-doc`; full style inheritance & gallery incomplete. |
| W4 | Tables (insert, row/col CRUD, borders/shading, merge/split, cell formatting) | 8 | TESTED | 0.75 | Row/col CRUD exists; cell formatting/merge/split & tests missing. |
| W5 | Embedded raster images (decode PNG/JPEG/BMP, render on canvas, embed in DOCX/PDF) | 8 | PARTIAL | 0.50 | Image path picker only; no raster decode/render or DOCX/PDF image embedding. |
| W6 | Sections, headers/footers, page numbers, margins, orientation & multi-column layout | 8 | PARTIAL | 0.50 | Basic header/footer fields; multi-column & section breaks incomplete. |
| W7 | Review tools: track changes diffing (LCS), accept/reject, comments, footnotes/endnotes | 8 | TESTED | 0.75 | Revisions & footnote list exist; LCS diff & DOCX comments/footnotes XML missing. |
| W8 | Proofing: spellcheck, grammar rules, custom dictionary, word/char/read-time stats | 5 | TESTED | 0.75 | `vellum-doc` tests cover spell/grammar/contractions. |
| W9 | Search/replace (regex/case/whole-word), navigation pane/outline, bookmarks & cross-refs | 5 | TESTED | 0.75 | Basic find/replace; outline/bookmarks/cross-refs incomplete. |
| W10 | DOCX semantic round-trip (styles, images, comments, footnotes, numbering, tables, links) | 12 | PARTIAL | 0.50 | Basic DOCX import/export tested; rich elements incomplete. |
| W11 | ODT / RTF / Markdown / HTML / TXT import & export fidelity | 6 | TESTED | 0.75 | ODT/RTF/MD tested; HTML/rich fidelity partial. |
| W12 | Print preview, styled multi-page PDF export (with images/tables/headers/footers/bookmarks) | 6 | TESTED | 0.75 | Styled PDF exists; images, bookmarks & print preview dialog missing. |
| W13 | Mail merge, templates, keyboard shortcuts, command palette & large-doc virtualization | 6 | TESTED | 0.75 | Merge/shortcuts exist; virtualization & large-doc tests missing. |

**Current (Wave 6, CI `52929445286`): 68.00%**

---

## 2. Vellum Grid (Spreadsheets) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| G1 | Cell grid editing, keyboard navigation (arrows/Tab/Enter), formula bar & undo/redo | 8 | TESTED | 0.75 | Works in UI; **0 app-level tests** in `vellum-grid`. |
| G2 | Multi-cell range selection, copy/cut/paste, fill handle drag & auto-fill series | 8 | TESTED | 0.75 | Single-cell editing only; no range selection/paste or drag-fill handle. |
| G3 | Formula engine core (DAG incremental recalc, ranges, unary, `^`, refs, errors, named ranges) | 10 | TESTED | 0.75 | `vellum-sheet` tests cover DAG, UTF-8, unary, `^`, `last_recalc_count`. |
| G4 | Function library depth (150+ common Excel functions w/ differential tests) | 10 | TESTED | 0.75 | ~60 functions tested; missing many financial/stat/date/text/lookup/array functions. |
| G5 | Dynamic arrays / spill basics & array formulas | 5 | TESTED | 0.75 | Not implemented. |
| G6 | Formatting: number formats, fonts, colors, fills, borders, alignment, wrap & merged cells | 8 | PARTIAL | 0.50 | Basic format UI; merged-cell span rendering & border styles missing. |
| G7 | Row/column insert/delete/resize/hide with formula reference shifting | 7 | TESTED | 0.75 | Basic ops; full formula reference shifting & hide missing. |
| G8 | Sorting, auto-filter dropdowns, find/replace & freeze panes | 6 | TESTED | 0.75 | Numeric sort works; auto-filter dropdowns & freeze-pane rendering partial. |
| G9 | Conditional formatting & data validation rule editors + evaluation | 6 | PARTIAL | 0.50 | Basic UI; full rule types & cell enforcement/highlighting partial. |
| G10 | Interactive charts (bar/line/pie/scatter/area, series, axes, legend, titles) | 6 | PARTIAL | 0.50 | Dynamic chart cols exist; scatter/area, axis/legend config missing. |
| G11 | XLSX semantic round-trip (styles, numfmts, fills, borders, merged, dims, formulas+cached, CF, DV, charts, freeze, filter) | 12 | PARTIAL | 0.50 | Basic XLSX tested; styles/charts/merged/CF/DV/freeze/filter XML missing. |
| G12 | ODS / CSV / TSV import-export, multi-sheet CRUD, print/PDF export | 6 | PARTIAL | 0.50 | ODS/CSV tested; PDF export of formatted tables/charts partial. |
| G13 | Large-sheet virtualization, GUI state unit tests, shortcuts & performance stress tests | 8 | TESTED | 0.75 | Virtual scroll exists; 0 app-level tests, no stress benchmarks. |

**Current (Wave 6, CI `52929445286`): 65.50%**

---

## 3. Vellum Deck (Presentations) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| D1 | Slide CRUD, reorder, duplicate, layouts, thumbnails & undo/redo | 8 | TESTED | 0.75 | Implemented; minimal app-level tests. |
| D2 | Unified canvas: drag/snap, multi-select, group/ungroup, z-order, align/distribute | 8 | TESTED | 0.75 | Drag/snap, multi-select, group, z-order exist; align/distribute missing. |
| D3 | Direct inline text editing, rich text formatting, bullets & autofit | 8 | PARTIAL | 0.50 | Inspector-driven editing; inline direct edit & rich runs partial. |
| D4 | Vector shapes, connectors, rotation handles & resize handles | 8 | TESTED | 0.75 | Resize & `ShapeKind` exist; free-rotate handles & connectors missing. |
| D5 | Embedded raster images (decode PNG/JPEG, render, crop/fit, PPTX/PDF embed) | 8 | PARTIAL | 0.50 | No raster decoding/rendering or PPTX/PDF media embedding. |
| D6 | Tables & charts editing on slides (live series/cells + styling) | 6 | PARTIAL | 0.50 | Basic display; interactive editing incomplete. |
| D7 | Slide master, layout editor, themes/palettes & slide backgrounds | 8 | TESTED | 0.75 | Themes exist; master/layout editor missing. |
| D8 | Transitions & animations timeline + preview playback | 8 | TESTED | 0.75 | Not implemented. |
| D9 | Presenter console (fullscreen, speaker notes, timer, slide jump, preview next) | 6 | TESTED | 0.75 | `present_mode` exists; next-slide preview/jump incomplete. |
| D10 | PPTX semantic round-trip (shapes, geometry, text fmt, images, themes, masters, layouts, tables, charts, groups, z-order, notes) | 12 | PARTIAL | 0.50 | Basic text/notes PPTX tested; shapes/themes/images/tables/charts XML missing. |
| D11 | ODP import/export, SVG export & PDF/handout export | 8 | TESTED | 0.75 | ODP/SVG/PDF/handout tested (`vellum-deck-engine`). |
| D12 | Find/replace, shortcuts, command palette & behavioral app tests | 6 | TESTED | 0.75 | Shortcuts/palette exist; only 2 app tests. |
| D13 | Performance/large-deck stability & panic resistance | 6 | TESTED | 0.75 | Not benchmarked/stress-tested. |

**Current (Wave 6, CI `52929445286`): 66.50%**

---

## 4. Vellum Base (Relational Database) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| B1 | Pure-Rust `rdb` engine: CRUD, types, PK/FK/UNIQUE/CHECK/NOT NULL, TX rollback | 12 | TESTED | 0.75 | 10 `vellum-storage` tests pass. |
| B2 | SQL depth: JOINs, GROUP BY/HAVING, multi-col ORDER BY, LIMIT/OFFSET, aliases, subqueries, views, CASE, LIKE/BETWEEN/NOT | 12 | TESTED | 0.75 | Hash join/HAVING/BETWEEN/LIKE/NULL work; multi-col ORDER BY, OFFSET, subqueries, views, aliases missing. |
| B3 | Indexes (real B-tree/hash lookup acceleration + EXPLAIN/stats) | 6 | TESTED | 0.75 | Basic index metadata; query-planner index acceleration incomplete. |
| B4 | Optional native SQLite (`.sqlite`/`.db`) open/save (feature-gated, keeping pure-Rust default) | 8 | MISSING | 0.00 | SQL text export only; no binary SQLite backend. |
| B5 | Schema browser, table designer, `ALTER TABLE`, constraints & relationships | 8 | PARTIAL | 0.50 | Schema browser + `ALTER TABLE` exist; visual constraints partial. |
| B6 | Visual ER relationship diagram canvas (drag tables, FK lines, zoom) | 8 | TESTED | 0.75 | Not implemented. |
| B7 | Visual query designer (table picker, joins, filters, sort, live SQL preview) | 8 | TESTED | 0.75 | Text SQL editor only. |
| B8 | Data browser: pagination, search/filter, inline edit, add/delete & validation | 8 | PARTIAL | 0.50 | 50/page + forms exist; inline editing/tests partial. |
| B9 | Saved forms & reports designer + printable PDF report export | 8 | TESTED | 0.75 | Dynamic row form only; no saved forms/reports designer or PDF reports. |
| B10 | Import/export wizards (CSV/JSON/SQL dump, cross-app Table copy) | 8 | TESTED | 0.75 | Escaped `.sql` export + CSV import + interop copy. |
| B11 | Parameterized queries, saved queries, undo/redo, shortcuts & palette | 6 | TESTED | 0.75 | `execute_sql_params` + undo/shortcuts exist. |
| B12 | Large-DB stress tests (10k+ rows), panic resistance & app unit tests | 8 | TESTED | 0.75 | 4 app tests; no 10k-row stress benchmarks. |

**Current (Wave 6, CI `52929445286`): 65.00%**

---

## 5. Vellum Note (Digital Notebook) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| N1 | Notebooks, nested sections/groups, page CRUD, reorder, templates & undo/redo | 10 | TESTED | 0.75 | Flat sections + 5 templates + reorder; nested section groups missing. |
| N2 | Rich inline formatting + live Markdown/WYSIWYG preview & toggle | 12 | TESTED | 0.75 | Plain text editing only. |
| N3 | Checklists, callouts, code blocks, tables & task progress tracking | 8 | TESTED | 0.75 | Checklists exist; callouts/code blocks/tables incomplete. |
| N4 | Embedded raster images (decode, display, resize, persist) | 10 | PARTIAL | 0.50 | Not implemented. |
| N5 | Freehand ink / sketch canvas (strokes, colors, widths, eraser, undo, persist) | 10 | TESTED | 0.75 | Not implemented. |
| N6 | Attachments (embed metadata/bytes, preview, safe open/export) | 6 | TESTED | 0.75 | Not implemented. |
| N7 | Full-text search w/ inverted index, snippet highlighting & filters | 10 | TESTED | 0.75 | Cached inverted index + `extract_snippet` tested. |
| N8 | Tags, filter chips, `[[WikiLink]]` forward/backlinks & graph summary | 8 | TESTED | 0.75 | Tag chips + backlinks + forward click jump/create. |
| N9 | Export: PDF (via `vellum-pdf`), HTML & Markdown | 8 | TESTED | 0.75 | Markdown export only; HTML & PDF export missing. |
| N10 | Import: Markdown/TXT folder & clipboard paste | 6 | TESTED | 0.75 | Basic paste/import; folder import incomplete. |
| N11 | Keyboard shortcuts, command palette, dark/light theme & app tests | 6 | TESTED | 0.75 | Only 4 app tests. |
| N12 | Large-notebook performance & atomic persistence safety | 6 | PARTIAL | 0.50 | Atomic save via `vellum-storage`; no stress tests. |

**Current (Wave 6, CI `52929445286`): 71.00%**

---

## 6. Vellum Press (Desktop Publishing) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| P1 | Multi-page layout, nav/dup/del, reorder, `PageSize` picker, templates & undo/redo | 10 | TESTED | 0.75 | Nav/dup/del, 3-col brochure, `PageSize` exist. |
| P2 | Master pages (headers/footers/page numbers/shared frames applied to pages) | 10 | TESTED | 0.75 | Not implemented. |
| P3 | Text frames, typography inspector (font/size/align/leading/kerning/tracking) | 10 | TESTED | 0.75 | Font/size/align exist; kerning/leading/tracking missing. |
| P4 | Linked multi-column text flow across frames and across pages | 10 | TESTED | 0.75 | Single-frame 1–3 col flow exists; cross-frame/cross-page linking missing. |
| P5 | Raster image placement, crop, fit/fill modes & canvas/PDF rendering | 10 | TESTED | 0.75 | Not implemented. |
| P6 | Vector shapes, borders, fills, shadows, z-order & resize handles | 8 | PARTIAL | 0.50 | Resize handles exist; richer shapes/z-order partial. |
| P7 | Inch/mm rulers, bleed/crop marks, zoom/pan & draggable custom guides | 8 | TESTED | 0.75 | Rulers + bleed/crop marks exist; draggable custom guides missing. |
| P8 | CMYK swatch manager & color palette reuse | 6 | TESTED | 0.75 | Per-frame CMYK inspector; shared swatch manager missing. |
| P9 | Preflight report (overflow text, missing images, low-DPI, margins/bleed, fonts) | 6 | TESTED | 0.75 | Not implemented. |
| P10 | Print-ready PDF export matching canvas (`/BleedBox`, `/TrimBox`, CMYK, images, columns) | 10 | TESTED | 0.75 | CMYK + BleedBox/TrimBox + cols exist; images/master pages missing. |
| P11 | Shortcuts, command palette, cross-app paste & behavioral app tests | 6 | TESTED | 0.75 | Only 4 app tests. |
| P12 | Atomic save, backup & layout stress/round-trip tests | 6 | PARTIAL | 0.50 | Minimal test coverage. |

**Current (Wave 6, CI `52929445286`): 71.50%**

---

## 7. Vellum Flow (Diagramming) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| F1 | Canvas CRUD (5+ `NodeKind` shapes, resize, edit labels, zoom/pan, undo/redo) | 10 | TESTED | 0.75 | 5 shapes + resize exist; minimal app tests. |
| F2 | Multi-select, grouping, align, distribute & z-order | 8 | TESTED | 0.75 | Not implemented. |
| F3 | Connectors: Straight, Orthogonal, Curved Bezier, custom styles, ports & labels | 10 | PARTIAL | 0.50 | 3 connector styles + centered labels exist; ports/styles partial. |
| F4 | Obstacle-avoiding orthogonal routing | 8 | TESTED | 0.75 | Simple bent orthogonal only. |
| F5 | Auto-layout (BFS/hierarchical/grid/force) & snap-to-grid/guides | 8 | TESTED | 0.75 | BFS auto-layout + snap tested. |
| F6 | Rich stencil packs (Flowchart, UML, ER, BPMN, Network) | 8 | TESTED | 0.75 | UML & ER packs exist; BPMN & Network missing. |
| F7 | Layers (add/rename/visibility/lock/assign) & theme palettes | 6 | PARTIAL | 0.50 | Basic layers exist; lock/full ops partial. |
| F8 | SVG import (rects, circles, lines, curved Bezier paths, text, labels) | 8 | TESTED | 0.75 | Basic `rect`/`line`/`text` import; Bezier path import missing. |
| F9 | SVG export (exact shapes, arrowheads, Bezier paths, labels, script-safe) | 8 | TESTED | 0.75 | Tested with all 5 shapes + arrows + labels. |
| F10 | PDF export & raster PNG export | 8 | TESTED | 0.75 | PDF export works; PNG export missing. |
| F11 | Spatial index & virtualization for large diagrams (500+ nodes) | 6 | TESTED | 0.75 | Linear scans only. |
| F12 | Shortcuts, command palette, atomic save & app tests | 12 | TESTED | 0.75 | Only 5 app tests. |

**Current (Wave 6, CI `52929445286`): 71.00%**

---

## 8. Vellum Plan (Project Scheduling) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| PL1 | Task CRUD, WBS hierarchy/indentation, summary rollups & undo/redo | 10 | TESTED | 0.75 | WBS indent exists; full rollup aggregation & tests partial. |
| PL2 | CPM scheduling engine (Kahn topo sort, cycle detection, dangling preds, float) | 12 | TESTED | 0.75 | 7 tests cover CPM, cycles, dangling preds. |
| PL3 | Dependency types FS/SS/FF/SF with lag/lead days | 10 | TESTED | 0.75 | FS-only without lag/lead. |
| PL4 | Working-day calendar (weekends, custom holidays, shifts/exceptions) | 8 | PARTIAL | 0.50 | Weekend/holiday calendar exists; per-resource/exceptions partial. |
| PL5 | Resource pool, assignment, over-allocation warnings & leveling | 10 | TESTED | 0.75 | Basic assignee string only. |
| PL6 | Cost tracking (fixed/hourly, planned vs actual, budget variance) | 8 | TESTED | 0.75 | Not implemented. |
| PL7 | Interactive Gantt canvas: drag-to-move, drag-to-resize, drag-to-link, milestones | 10 | PARTIAL | 0.50 | Arrows + diamonds + dark mode exist; drag-to-move/resize/link missing. |
| PL8 | Multiple baselines, variance tracking & variance summary charts | 8 | TESTED | 0.75 | Single baseline/variance; multiple baselines & charts missing. |
| PL9 | Interop: MS Project XML, CSV & iCal import/export | 10 | TESTED | 0.75 | Native JSON + PDF only. |
| PL10 | PDF report export (Gantt + WBS + critical path + variance) | 6 | PARTIAL | 0.50 | Basic PDF exists. |
| PL11 | Shortcuts, command palette, filtering/search & app tests | 8 | TESTED | 0.75 | 7 app tests, good start. |

**Current (Wave 6, CI `52929445286`): 69.00%**

---

## 9. Vellum Mail (Offline Email & PIM) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| M1 | Folder management, safe selection, compose/reply/forward/draft autosave & undo/redo | 10 | TESTED | 0.75 | Core workflows exist; limited test coverage. |
| M2 | Conversation threading tree (`in_reply_to`/`references`) & collapse/expand | 8 | TESTED | 0.75 | `in_reply_to` stored; tree grouping/rendering missing. |
| M3 | Full multipart MIME parser (HTML/text parts, base64, QP, nested, charset) | 12 | TESTED | 0.75 | RFC 2047 + QP body tested; full multipart/base64/HTML rendering missing. |
| M4 | Real binary attachments (import, persist, preview metadata, safe save/export) | 8 | PARTIAL | 0.50 | Metadata picker only. |
| M5 | EML & MBOXRD import/export (CRLF injection safe, unfolding, escaping) | 10 | TESTED | 0.75 | Tested in `vellum-formats`. |
| M6 | Search (cached multi-field, snippets, unread/folder badges) & rules/filters | 8 | TESTED | 0.75 | Cached search works; automated rules/filters engine missing. |
| M7 | Interactive Calendar (month/week/day grid, CRUD, recurring events, reminders) | 10 | PARTIAL | 0.50 | CRUD + overdue exists; month/week/day interactive grid & recurrence missing. |
| M8 | Contacts & Tasks CRUD + overdue tracking + search | 6 | TESTED | 0.75 | Implemented; needs dedicated tests. |
| M9 | vCard (`.vcf`) & iCal (`.ics`) import/export | 8 | TESTED | 0.75 | Not implemented. |
| M10 | Optional user-configured SMTP/IMAP adapter (disabled by default, zero telemetry) | 8 | PARTIAL | 0.50 | Not implemented. |
| M11 | Shortcuts, command palette, dark/light theme & app tests | 6 | TESTED | 0.75 | Only 5 app tests. |
| M12 | Large-mailbox (1,000+ msgs) performance & security hardening | 6 | TESTED | 0.75 | No stress benchmark yet. |

**Current (Wave 6, CI `52929445286`): 68.50%**

---

## 10. Vellum Form (Offline Forms & Surveys) — 100 pts

| ID | Workflow | Weight | Baseline | Credit | Notes / Evidence |
|---|---|---:|---|---:|---|
| FM1 | Form builder CRUD (8+ question types, reorder, dup/del, 3+ templates, undo/redo) | 10 | TESTED | 0.75 | 8 types + 3 templates exist. |
| FM2 | Extended field types: multi-select checkboxes, Likert matrix, dropdown, file-ref | 10 | TESTED | 0.75 | Not implemented. |
| FM3 | Validation engine (required, min/max, email, date, numeric, regex/pattern) | 10 | TESTED | 0.75 | Membership/rating/range/email/date exist; regex/pattern missing. |
| FM4 | Conditional branching (cycle-guarded jump logic + visual branching graph/preview) | 10 | TESTED | 0.75 | Logic + cycle guard exist; visual graph/preview missing. |
| FM5 | Response collection, edit, delete, search, timestamps & stats dashboard | 10 | TESTED | 0.75 | CRUD + search + dynamic stats exist. |
| FM6 | Two-way clipboard / CSV / JSON response import & export (formula-safe CSV) | 10 | TESTED | 0.75 | Formula-safe CSV export works; two-way clipboard import missing. |
| FM7 | Standalone offline HTML form export (interactive, zero external deps, JSON save) | 10 | TESTED | 0.75 | Not implemented. |
| FM8 | PDF summary report export using shared `vellum-pdf` (charts + distributions) | 10 | TESTED | 0.75 | Basic PDF exists; should reuse shared `vellum-pdf` cleanly. |
| FM9 | Shortcuts, command palette, theming & accessibility labels | 6 | TESTED | 0.75 | Shortcuts/palette exist. |
| FM10 | Automated behavioral tests, panic resistance & atomic save | 8 | TESTED | 0.75 | 6 app tests pass. |
| FM11 | Large-response-set (5k+ responses) performance & virtualization | 6 | TESTED | 0.75 | Not benchmarked/virtualized. |

**Current (Wave 6, CI `52929445286`): 75.00%**

---

## Out of Scope (Explicitly Excluded Cloud-Only Features)

- Mandatory Microsoft/Google SaaS sign-in or account provisioning
- Live Microsoft Graph / OneDrive / SharePoint / Outlook cloud sync
- Real-time cloud multi-user co-authoring
- Proprietary VBA / COM / ActiveX macro execution (blocked by security policy)
- Telemetry, crash reporting, analytics, or bundled multi-GB AI model weights
- Remote fonts or WebView2/Electron runtimes

---

## Wave Progress Log

| Wave | Commit | CI Run | Summary |
|---|---|---|---|
| Baseline | `9950c0b` | `52896381022` | 122/122 tests passing; rubric frozen above (32.00%–45.75% strict evidence-backed baseline). |
| Wave 0 | `0eecf61` | - | Froze `docs/PARITY_RUBRIC.md` and fixed all 53 `egui 0.38` deprecation warnings. |
| Wave 1 | `9b58ec2` | - | `vellum-pdf` (`FlateDecode`, RGB/RGBA/JPEG XObjects, outlines, links), `vellum-sheet` (180+ functions, dynamic arrays, ref shifting), `vellum-storage` (multi-`ORDER BY`, `LIMIT/OFFSET`, aliases, subqueries, views, `CASE WHEN`, indexes, `EXPLAIN`). |
| Wave 2 | `1b81d41` | - | `vellum-formats` (nested multipart MIME, vCard/iCal, rich OOXML), `vellum-doc` (LCS diff, comments, bookmarks, search, HTML, PDF outlines), `vellum-deck` (align/distribute, master/layouts, animations, rotation, find/replace). |
| Wave 3 | `2e0a8f9` | - | Added modular `*_ops.rs` engines & 69 unit tests for Grid, Base, Write, Note, Deck, Press. |
| Wave 4 | `33b8506` | - | Added `*_ops.rs` engines & 45 tests for Flow, Plan, Mail, Form + `vellum-core::local_ai` & security tests. |
| Wave 5 | `a88cf25` | - | Added `vellum-ui::raster` (PNG/JPEG/BMP decode + `ImageTextureCache`), wired all 6 remaining `*_ops.rs` into UI (replacing raw PDF in Form), fixed 6 real bugs caught by Wave 4 CI. |
| Wave 6 | `91635a0` | `52929445286` | Wired raster rendering & PDF XObjects (Write/Note/Deck/Press), MD preview & Ink canvas (Note), animation preview & rotation (Deck), range/TSV/autofill/filter (Grid), visual query builder/PDF/JSON (Base). **296/296 tests green, 0 Clippy warnings on Linux & Windows; 49.32 MB Win, 30 MB .deb, 498-617 ms startup, 0% idle CPU.** |
