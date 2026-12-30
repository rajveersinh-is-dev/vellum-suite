# Changelog

All notable changes to Vellum Suite are documented in this file.

## [0.2.0] - 2026-12-30

### Fixed
- Fixed `quick-xml 0.43` `&str`/`QName` borrow API and `zip 9` `entry.name()` `Result` handling in `vellum-formats`.
- Fixed XML character entity decoding (`&amp;`, `&lt;`, `&gt;`, `&quot;`, `&apos;`, numeric refs) via `Event::GeneralRef` across all XML codecs.
- Fixed formula-parser bug in `vellum-sheet` where compound expressions like `=LEFT("Vellum",3)&RIGHT("Grid",2)` were misparsed as a single function call (`matching_outer_parens` check).
- Fixed `egui 0.38` API migrations (`window_corner_radius`/`menu_corner_radius`, `Panel::default_size`) and `vellum-mail` dependency on `vellum-formats`.
- **CI verified GREEN** (`52804287603`) on both `ubuntu-latest` (6m 48s) and `windows-latest` (8m 49s): **27/27 tests passing**, Clippy clean, **all 10 release binaries built and measured** (4.27–4.70 MB on Windows; 44.11 MB total for the entire suite!).

### Added
- `vellum-core`: `extension` registry, `interchange` cross-app typed payloads, `search` inverted full-text index & Levenshtein distance, `shortcuts` catalog, `ColorRgba::to_pdf_cmyk()`.
- `vellum-formats`: `RichDocPackage` DOCX round-trip (runs, tables, metadata, header/footer), `ODS`, `ODP`, `PPTX` speaker notes XML, `SVG` import, `EML`/`MBOX` codecs, and `audit_office_package()` macro/security scanner.
- `vellum-pdf`: rounded rectangles, circles, arrows, dashed lines, CMYK fills, crop/bleed marks, embedded Bar/HorizontalBar/Line charts, and automatic multi-page table pagination.
- `vellum-storage::rdb`: `INNER JOIN`, `LEFT JOIN`, `GROUP BY`, `DISTINCT`, `IS NULL`/`IS NOT NULL`, `IN (...)`, `ALTER TABLE`, `BEGIN`/`COMMIT`/`ROLLBACK` transactions, `execute_script()` SQLite `.sql` import, and validation rules.
- `vellum-doc`: inline `TextSpan` runs, Auto TOC, Track Changes (accept/reject), Comments, Mail Merge (`{{KEY}}`), Grammar/Style linter, document diff, Levenshtein spellcheck suggestions, embedded Charts.
- `vellum-sheet`: true incremental dependency-graph recalculation (`last_recalc_count`), 50+ Excel functions (math, stats, lookup, logical, financial, text, date), Data Validation rules, `ODS` import/export, virtualized 32-row window with row-offset jumper.
- `vellum-deck-engine`: z-order layers, alignment/distribution, embedded Charts/Tables, slide SVG export, `ODP` & `PPTX` with speaker notes.
- `vellum-ui`: searchable Command Palette (`Ctrl+K`) and unified Bar / Horizontal Bar / Line / Pie vector charts.
- All 10 apps upgraded with real features, interop clipboard publishing/pasting, and CPM forward/backward scheduling unit tests in `vellum-plan` + required-field validation tests in `vellum-form`.

## [0.1.0] - 2026-12-30
- Initial 8-crate, 10-app workspace foundation and GitHub repository publication.
