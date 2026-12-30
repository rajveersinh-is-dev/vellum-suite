# Feature & Compatibility Matrix (Honest v0.1.0 Assessment)

Each feature is rated with one of three statuses:
- **Implemented & Verified** (1.0 credit): implemented and covered by code/tests.
- **Partially Implemented** (0.5 credit): core path works, advanced Microsoft 365 depth remains.
- **Not Implemented** (0.0 credit): planned for future releases.

> **Transparency Note:** The master directive sets a 95% target per application. As of `v0.1.0`, this is an initial working foundation release across all 10 native Rust applications—**none of the 10 applications has reached 95% Microsoft 365 parity yet.** Exact honest weighted percentages are disclosed below.

| Application | Microsoft Equivalent | Native Ext | Estimated Practical Coverage (v0.1.0) | Primary Remaining Gaps |
|---|---|---|---:|---|
| **Vellum Write** | Word | `.vwrt` | **~48%** | Full inline span styling inside paragraphs, embedded raster image rendering, DOCX tables/images fidelity, printing dialog, advanced spellcheck suggestions, track changes. |
| **Vellum Grid** | Excel | `.vgrd` | **~45%** | Full 400+ function library, incremental dirty-cell dependency graph, interactive chart types (line/pie), ODS codec, conditional formatting UI rules editor, virtualized 1M-row canvas. |
| **Vellum Deck** | PowerPoint | `.vdck` | **~42%** | Freeform drag/resize shapes on slide canvas, animated transition playback, master slide editor, embedded images/charts/tables, ODP codec. |
| **Vellum Base** | Access | `.vdb` | **~40%** | Visual query designer, SQL JOIN/GROUP BY execution, interactive form builder, native `.sqlite`/`.db` binary file open (currently exports SQLite-compatible `.sql` scripts). |
| **Vellum Note** | OneNote | `.vnot` | **~46%** | Freeform canvas ink/drawing, embedded file attachments, full-text inverted index, rich inline formatting, audio notes. |
| **Vellum Press** | Publisher | `.vprs` | **~38%** | Drag-and-resize frames directly on canvas, embedded raster images, CMYK/bleed marks, multi-column text flow between frames, rulers/guides. |
| **Vellum Flow** | Visio | `.vflw` | **~44%** | Orthogonal/curved auto-routing connectors, arrow heads, diamond/cylinder/UML vector rendering, auto-layout algorithms, shape stencil palettes. |
| **Vellum Plan** | Project | `.vpln` | **~40%** | Automatic CPM forward/backward pass with slack calculation, dependency arrows drawn on Gantt, resource leveling, calendar/holidays, PDF export. |
| **Vellum Mail** | Outlook | `.vmal` | **~35%** | Optional SMTP/IMAP network sync plugin, full monthly calendar grid view, search bar across messages, MIME attachments, `.eml`/`.mbox` import. |
| **Vellum Form** | Forms | `.vfrm` | **~42%** | Conditional branching rules editor, question type selector UI, reusable template gallery, response validation enforcement, pie/donut charts. |

## File Format Compatibility Matrix

| Format | Import | Export | Scope & Limitations |
|---|---|---|---|
| **Native JSON (`.vwrt`, `.vgrd`, `.vdck`, `.vdb`, `.vnot`, `.vprs`, `.vflw`, `.vpln`, `.vmal`, `.vfrm`)** | Full | Full | Atomic write, rotating backups, crash recovery helpers. |
| **PDF 1.4 (`.pdf`)** | No | Full | Pure-Rust generator: text wrapping, tables, shapes, headers/footers, page numbers. Standard 14 Type1 fonts (ASCII/basic punctuation). |
| **DOCX (`.docx`)** | Partial | Partial | Paragraphs, headings (`Heading1–3`), bold/italic runs. Tables, images, headers/footers, comments not yet preserved. |
| **XLSX (`.xlsx`)** | Partial | Partial | Multiple worksheets, shared strings, inline strings, numbers, formulas. Styles, charts, merged cells not yet preserved. |
| **PPTX (`.pptx`)** | Partial | Partial | Slide titles and bullet text round-trip. Layouts, themes, shapes, images, speaker notes XML not yet round-tripped. |
| **ODT (`.odt`)** | Partial | Partial | Paragraphs and outline-level headings. |
| **RTF (`.rtf`)** | Partial | Partial | Basic paragraphs, bold/italic export, plain text stripping on import. |
| **CSV (`.csv`)** | Full | Full | RFC 4180 quoted fields and escaped quotes. |
| **TXT (`.txt`)** | Full | Full | UTF-8 plain text. |
| **SVG (`.svg`)** | No | Full | Vector nodes and connectors from Vellum Flow. |
| **SQL (`.sql`)** | Subset | Full | SQLite-compatible DDL + INSERT dump export from Vellum Base. |
| **ODS / ODP** | No | No | Planned for future release. |
