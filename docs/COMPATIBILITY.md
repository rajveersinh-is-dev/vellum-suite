# Compatibility Matrix (`v0.2.0` — Verified & Honest)

Statuses follow the strict verification scale:
- **TESTED:** Automated unit/round-trip tests pass on Linux & Windows CI (`52804287603`).
- **IMPLEMENTED:** Code exists and compiles cleanly on Linux & Windows CI; manual GUI workflow verification pending.
- **PARTIAL:** Core path works; full Microsoft 365 depth remains on roadmap.
- **PLANNED:** Not yet implemented.

## Per-Application Practical Coverage Progression

| Application | Strict `v0.1.0` Audit | Honest `v0.2.0` Coverage | Key `v0.2.0` Additions | Remaining Gaps toward 95% |
|---|---:|---:|---|---|
| **Vellum Write** | 26% | **44%** | Inline `TextSpan` model, Auto TOC, Track Changes (accept/reject), Comments, Mail Merge (`{{KEY}}`), Grammar lint, Levenshtein spellcheck suggestions, DOCX package (runs/tables/metadata/header/footer), interop Chart/Table embedding, `Ctrl+K` palette | Live WYSIWYG inline rich-span editor canvas, raster image rendering, DOCX comments/footnotes/styles.xml, print dialog, cross-references. |
| **Vellum Grid** | 28% | **48%** | True incremental dependency-graph recalc, 50+ Excel functions (`SUMIF`/`COUNTIF`/`AVERAGEIF`/`VLOOKUP`/`INDEX`/`MATCH`/`PMT`/`FV`/`PV`/`NPV`/`LEFT`/`RIGHT`/`MID`/`YEAR`/`MONTH`/`DAY`/etc.), `matching_outer_parens` parser fix, Data Validation model, Bar/HBar/Line/Pie charts, ODS import/export, virtualized row window, interop Chart/Table copy | Full 400+ functions, array formulas, conditional formatting editor UI, interactive chart axis/legend styling, merged cells & styles in XLSX. |
| **Vellum Deck** | 22% | **38%** | Draggable shapes on canvas, z-order (`Front`/`Back`), alignment, embedded Charts/Tables via interop, slide SVG export, PPTX & ODP round-trips with speaker notes XML, `Ctrl+K` palette | Resize handles on shapes, slide master editor, transition/animation playback, raster images, PPTX shapes/theme XML round-trip. |
| **Vellum Base** | 24% | **40%** | `INNER JOIN` / `LEFT JOIN`, `GROUP BY`, `DISTINCT`, `IS NULL` / `IN (...)`, `ALTER TABLE`, `BEGIN`/`COMMIT`/`ROLLBACK` transactions, SQLite `.sql` script import (`execute_script`), CSV export, paginated PDF reports, query templates, `Ctrl+K` palette | Native binary `.sqlite`/`.db` file opening, `HAVING` filter execution, visual query designer canvas, interactive record-entry form view. |
| **Vellum Note** | 25% | **40%** | Ranked `InvertedIndex` full-text search, `[[WikiLink]]` backlinks, local file attachment references, meeting note template, `Ctrl+K` palette | Rich inline formatting, embedded images/ink drawing, full-text snippet highlighting, page deletion/reordering UI. |
| **Vellum Press** | 20% | **34%** | Draggable canvas frames, margin guides toggle, bleed/crop marks, CMYK PDF fill mode (`fill_rect_cmyk`) | Resize handles on frames, rulers, raster image embedding, linked multi-column text flow, typography kerning/leading controls. |
| **Vellum Flow** | 24% | **38%** | Orthogonal & straight connectors, arrowheads (canvas, SVG & PDF), Process/Decision/Database stencils, SVG import & export | Curved/bezier connectors, diamond/cylinder vector rendering on canvas, auto-layout engine, layers, spatial R-tree index, UML/ER packs. |
| **Vellum Plan** | 18% | **36%** | Mathematically verified CPM forward/backward pass (`ES`/`EF`/`LS`/`LF`/total `slack`, tested), dependency-driven critical path highlighting, baseline end tracking, paginated schedule PDF export | Working-day calendar & holidays, dependency arrows drawn on Gantt, resource leveling, task hierarchies (WBS), multi-predecessor DAGs. |
| **Vellum Mail** | 16% | **32%** | `EML` & `MBOX` import/export (verified round-trip incl. `>From` escaping), full-text message search, attachments metadata, task reminder count badge | Optional SMTP/IMAP sync plugin, full multipart MIME decoding & binary attachments, monthly calendar grid view. |
| **Vellum Form** | 22% | **36%** | Question type selector (`ShortText`, `Rating1to5`, `YesNo`, `MultipleChoice`), enforced required-field validation (tested), Pie/Bar/HBar response charts, CSV export, interop Table copy | Conditional branching rules editor, regex/range validation rules, reusable template library, PDF summary report export. |

## File Format Compatibility Matrix (`v0.2.0`)

| Format | Import | Export | Status | Notes |
|---|---|---|---|---|
| Native JSON (`.v*`) | Full | Full | TESTED | Atomic temp+sync+swap with rotating backups. |
| PDF 1.4 | No | Full | TESTED | Pure-Rust writer: shapes, rounded rects, arrows, dashed lines, crop marks, CMYK rect fill, embedded bar/hbar/line charts, multi-page paginated tables. |
| DOCX | Partial | Partial | TESTED | Headings, alignment, list flag, inline styled runs (bold/italic/underline/color/size), tables, core metadata, header/footer XML, XML entity decoding. |
| XLSX | Partial | Partial | TESTED | Multi-sheet, shared strings, inline strings, numbers, bools, formulas. Styles/charts/merged cells pending. |
| PPTX | Partial | Partial | TESTED | Titles, bullets, **speaker notes XML** (`notesSlides/`). |
| ODT | Partial | Partial | TESTED | Headings, paragraphs, XML entity decoding. |
| ODS | Partial | Partial | TESTED | Multi-sheet numeric & string cells. |
| ODP | Partial | Partial | TESTED | Slide titles, bullets, speaker notes. |
| RTF | Partial | Partial | TESTED | Basic paragraphs, bold/italic/underline export. |
| SVG | Partial | Full | TESTED | Shapes/lines/text import; orthogonal arrows & markers export. |
| EML / MBOX | Full | Full | TESTED | RFC 5322 headers, body, `>From` mbox escaping. |
| CSV / TXT | Full | Full | TESTED | RFC 4180 quoted fields & UTF-8 text. |
| SQL (`.sql`) | Subset | Full | TESTED | Multi-statement SQLite-compatible DDL + INSERT script execution. |
