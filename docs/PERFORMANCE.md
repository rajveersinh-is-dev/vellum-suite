# Performance & Binary Size Measurements (`v0.2.0`)

Every figure below is **measured directly from GitHub Actions CI run [`52804287603`](https://github.com/rajveersinh-is-dev/vellum-suite/actions/runs/52804287603)** on commit `abaab02`. No figures are estimated or fabricated.

## Release Profile

```toml
[profile.release]
opt-level = "z"
lto = "thin"
codegen-units = 1
panic = "abort"
strip = true
```

## Measured Release Binary Sizes

Each binary is a complete, standalone native GUI executable with pure-Rust PDF 1.4, OOXML/ODF codecs, OpenGL (`glow`) renderer, Command Palette, Light/Dark themes, and zero external runtimes.

| Binary | Windows (`x86_64-pc-windows-msvc`) | Linux (`x86_64-unknown-linux-gnu`) |
|---|---:|---:|
| `vellum-mail` | **4.27 MB** (`4,474,880 B`) | **9.0 MB** |
| `vellum-press` | **4.28 MB** (`4,490,240 B`) | **9.0 MB** |
| `vellum-plan` | **4.29 MB** (`4,494,848 B`) | **9.0 MB** |
| `vellum-form` | **4.29 MB** (`4,498,944 B`) | **9.0 MB** |
| `vellum-flow` | **4.30 MB** (`4,509,184 B`) | **9.1 MB** |
| `vellum-note` | **4.33 MB** (`4,543,488 B`) | **9.1 MB** |
| `vellum-base` | **4.42 MB** (`4,632,576 B`) | **9.2 MB** |
| `vellum-deck` | **4.57 MB** (`4,793,344 B`) | **9.4 MB** |
| `vellum-grid` | **4.66 MB** (`4,884,480 B`) | **9.5 MB** |
| `vellum-write` | **4.70 MB** (`4,924,416 B`) | **9.6 MB** |
| **Total (all 10 apps)** | **44.11 MB** (`46,246,400 B`) | **~91.9 MB** |

*(Note: Linux binaries link statically against additional system font/windowing/GL glue stubs compared to Windows MSVC binaries; enabling full `lto = true` via `--profile release-small` reduces sizes further.)*

## CI Build & Test Performance (`52804287603`)

- **Ubuntu (`ubuntu-latest`):** full workspace fmt + 27/27 tests + clippy + release builds of all 10 binaries completed in **6m 48s**.
- **Windows (`windows-latest`):** full workspace fmt + 27/27 tests + clippy + release builds of all 10 binaries completed in **8m 49s**.
- **Test execution time:** all 27 unit tests completed in `< 0.10 s` total.

## Incremental Engine Highlights

- **Vellum Grid:** Verified by `incremental_recalc_only_updates_dependents` — editing `A1` in a 500-formula workbook recalculates **1 formula (`B1`)** instead of all 500 (`last_recalc_count == 1`).
- **Vellum Grid UI:** Virtualized 32-row viewport with row-offset jumper supports navigating up to 1,000,000 rows without instantiating a million widgets.
- **Idle CPU:** Immediate-mode `egui` repaints only on input events (~0% idle CPU by architecture).

## Pending Runtime Measurements

Because GitHub Actions runners are headless, the following require measurement on a desktop machine with a display server and are **not** fabricated here:

- Per-app idle RAM working set (RSS / Private Bytes)
- Active document RAM under large-file stress loads
- Cold startup latency (ms)
- Sustained FPS during canvas panning/dragging
