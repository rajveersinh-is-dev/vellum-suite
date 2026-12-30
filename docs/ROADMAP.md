# Roadmap — Vellum Suite

## Completed in `v0.2.0`
- Fixed `quick-xml 0.43`, `zip 9`, `egui 0.38`, and formula-parser bugs — **100% green CI on both Linux & Windows** (27/27 tests passing, 10 release binaries built & measured at 4.27–4.70 MB on Windows).
- Added Extension Registry, Cross-App Interchange (`ChartSpec`/`TablePayload`/`VellumPayload`), Inverted Full-Text Search Index, and Command Palette (`Ctrl+K`).
- Upgraded OOXML/ODF/EML/MBOX/SVG codecs with `Event::GeneralRef` entity decoding and macro-detection package audits.
- Upgraded `vellum-storage::rdb` with `JOIN`, `GROUP BY`, `DISTINCT`, `ALTER TABLE`, transactions, and SQLite `.sql` script import.
- Upgraded `vellum-sheet` with incremental dependency-graph recalculation and 50+ Excel functions.
- Upgraded `vellum-plan` with mathematically verified CPM forward/backward pass and slack calculation.

## Next Milestones (`v0.3.0` → `v1.0.0`)
1. **Desktop Runtime Benchmarks:** Measure idle RSS, active RAM, cold startup ms, and FPS on physical Windows & Linux workstations.
2. **Visual Canvas Maturity:** Direct resize handles & text editing on canvas for Deck, Press, and Flow; live WYSIWYG inline rich-span editor for Write.
3. **High-Fidelity OOXML Round-Trips:** Preserve DOCX styles/images/comments/footnotes, XLSX styling/merged cells/charts, and PPTX shapes/themes/images.
4. **Native Binary SQLite Option:** Evaluate optional `winsqlite3.dll` (Windows) / system `libsqlite3` (Linux/macOS) backend alongside pure-Rust `rdb` for `.db`/`.sqlite` files.
5. **Local-First Optional AI:** Plug-in local summarization/formula-assist adapter using user-supplied local models (zero mandatory cloud or bundled weights).
6. **Packaging & Installers:** Windows `.msi`/`.zip`, Linux `.AppImage`/`.deb`, macOS `.dmg` (arm64/x86_64).
