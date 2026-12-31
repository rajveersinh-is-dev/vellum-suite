# Roadmap — Vellum Suite

## Completed in `v0.2.0` + Phase III (`52894907732`)
- **CI verified GREEN on both Linux & Windows:** **122/122 tests passing** (up from 27), all 10 release binaries built (**45.52 MB** total Windows, **~93.7 MB** Linux), and **`vellum-suite_0.2.0_amd64.deb` (29 MB)** built.
- **Measured real Windows 11 runtime metrics:** **699–949 ms** cold startup, **44.07–51.38 MB** idle private RAM, **0%** idle CPU across all 10 apps.
- **Shared-engine security & correctness:** XLSX OOM bomb fix, archive audits on all 6 importers, CRLF EML fix, SVG script stripping, UTF-8/path/CSV/search fixes, SQL quote-aware parsing/`HAVING`/`BETWEEN`/`NULL`/hash-join/constraints/params, Windows atomic write fix, real Pie charts & `WinAnsiEncoding`, `/BleedBox` & `/TrimBox`, and `vellum-ui` Command Palette/chart tooltip upgrades.
- **All 10 applications upgraded:** Styled Write editor & caching, Grid inline editing & H+V scroll, Deck 960×540 canvas & full Presenter mode, Base pagination/CRUD/schema browser, Note cached snippets & wikilink nav, Press rulers/resize/3-col/CMYK PDF, Flow 5 shapes/Bezier/auto-layout/UML+ER, Plan Kahn CPM/calendars/baselines/arrows/milestones, Mail threading/RFC 2047/MBOXRD/CRUD, Form 8 types/branching/validation/dynamic stats/PDF.
- **Packaging foundation:** Windows `install.ps1` (shortcuts + uninstaller), Linux `.deb` packager, and release `.zip`/`.deb` workflow steps.

## Next Milestones (toward `v1.0.0`)
1. **Clean Clippy Deprecations:** Migrate remaining `egui 0.38` deprecations (`Panel::show_inside` → `show`, `Id::new` → `Id::unique`, `horizontal_align` → `align`, `Ui::id` → `scope_id`) and minor style warnings across all 18 packages.
2. **Stress Benchmarks & Linux Runtime Metrics:** Measure Linux desktop RSS/startup and active RAM under large synthetic corpora (50k-cell workbooks, 200-page docs, 10k-row SQL DBs, 1k-message mailboxes).
3. **High-Fidelity OOXML Round-Trips & Images:** Preserve DOCX styles/images/comments/footnotes XML, XLSX styling/merged cells/charts XML, PPTX shapes/themes/images XML, and raster image rendering inside Write/Deck/Press.
4. **Native Binary SQLite Option:** Evaluate optional `winsqlite3.dll` (Windows) / system `libsqlite3` (Linux/macOS) backend alongside pure-Rust `rdb` for `.db`/`.sqlite` files.
5. **Expanded Packaging & macOS:** Windows `.msi` / file associations, Linux AppImage, and macOS `.dmg` (arm64/x86_64) build validation.
6. **Optional Local AI Adapter:** Plug-in local summarization/formula-assist adapter using user-supplied local endpoints/models (zero mandatory cloud, zero telemetry, zero bundled weights).
