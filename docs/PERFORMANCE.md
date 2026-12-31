# Performance & Runtime Benchmarks (Phase III)

Every figure below is **actually measured** — zero estimates or fabrications.

## Release Profile

```toml
[profile.release]
opt-level = "z"
lto = "thin"
codegen-units = 1
panic = "abort"
strip = true
```

## CI-Measured Release Binary Sizes (`52894907732` on `73b0905`)

Compared against the published `v0.2.0` release binaries (`vellum-suite-x86_64-pc-windows-msvc.tar.gz` — `46,343,680 B` / `44.20 MB`):

| Binary | `v0.2.0` Win | Phase III Win (`Bytes`) | Phase III Win | Linux ELF | Delta Win |
|---|---:|---:|---:|---:|---:|
| `vellum-plan` | 4.29 MB | `4,608,000` | **4.39 MB** | **9.2 MB** | +0.10 MB |
| `vellum-note` | 4.34 MB | `4,636,672` | **4.42 MB** | **9.2 MB** | +0.08 MB |
| `vellum-press` | 4.29 MB | `4,644,864` | **4.43 MB** | **9.2 MB** | +0.14 MB |
| `vellum-form` | 4.30 MB | `4,654,592` | **4.44 MB** | **9.2 MB** | +0.14 MB |
| `vellum-mail` | 4.28 MB | `4,690,432` | **4.47 MB** | **9.3 MB** | +0.19 MB |
| `vellum-flow` | 4.31 MB | `4,699,136` | **4.48 MB** | **9.3 MB** | +0.17 MB |
| `vellum-base` | 4.43 MB | `4,751,872` | **4.53 MB** | **9.3 MB** | +0.10 MB |
| `vellum-deck` | 4.58 MB | `4,975,104` | **4.74 MB** | **9.6 MB** | +0.16 MB |
| `vellum-grid` | 4.67 MB | `5,009,920` | **4.78 MB** | **9.7 MB** | +0.11 MB |
| `vellum-write` | 4.71 MB | `5,059,072` | **4.82 MB** | **9.7 MB** | +0.11 MB |
| **Total (all 10 apps)** | **44.20 MB** | **`47,729,664`** | **45.52 MB** | **~93.7 MB** (`93M` `du`) | **+1.32 MB (+3.0%)** |

Linux Debian package (`vellum-suite_0.2.0_amd64.deb`, all 10 binaries + `.desktop` launchers): **29 MB**.

## Real Windows 11 Desktop Runtime Benchmarks (Before vs After)

Measured directly using [`packaging/bench-windows-runtime.ps1`](../packaging/bench-windows-runtime.ps1) on the **same physical machine**:
- **Host:** Dell G15 5511, 11th Gen Intel Core i5-11260H @ 2.60 GHz (12 logical processors), 16 GB RAM
- **OS:** Microsoft Windows 11 Home Single Language (`10.0.22631`, 64-bit)
- **Methodology:** For each standalone `.exe`, measure stopwatch ms until `MainWindowHandle != 0`, wait 1.5 s to settle, sample `TotalProcessorTime` over 2.0 s for idle CPU %, record both `PrivateMemorySize64` (app-private heap/stack/code) and `WorkingSet64` (includes shared OS/OpenGL/DWM DLLs), then close via `CloseMainWindow()`.

| App | `v0.2.0` Startup | Phase III Startup | `v0.2.0` Idle Priv | Phase III Idle Priv | `v0.2.0` Idle WS | Phase III Idle WS | Idle CPU |
|---|---:|---:|---:|---:|---:|---:|---:|
| `vellum-base` | 1105 ms* | **804 ms** | 45.08 MB | **45.12 MB** | 97.95 MB | **93.63 MB** | **0%** |
| `vellum-deck` | 865 ms | **859 ms** | 45.55 MB | **45.22 MB** | 99.77 MB | **96.57 MB** | **0%** |
| `vellum-flow` | 898 ms | **699 ms** | 45.64 MB | 51.25 MB | 97.74 MB | 99.50 MB | **0%** |
| `vellum-form` | 888 ms | **715 ms** | 45.07 MB | **46.12 MB** | 97.13 MB | **94.50 MB** | **0%** |
| `vellum-grid` | 871 ms | **812 ms** | 54.81 MB | **51.38 MB** | 109.21 MB | **101.96 MB** | **0%** |
| `vellum-mail` | 835 ms | 949 ms | 45.10 MB | **45.34 MB** | 97.87 MB | **93.83 MB** | **0%** |
| `vellum-note` | 857 ms | **807 ms** | 45.04 MB | **44.07 MB** | 97.25 MB | **91.27 MB** | **0%** |
| `vellum-plan` | 809 ms | **719 ms** | 45.16 MB | **45.84 MB** | 98.14 MB | **95.46 MB** | **0%** |
| `vellum-press` | 824 ms | **781 ms** | 45.17 MB | **49.43 MB** | 97.82 MB | **97.74 MB** | **0%** |
| `vellum-write` | 872 ms | **703 ms** | 50.18 MB | **50.11 MB** | 104.69 MB | **99.63 MB** | **0%** |

*(\*`vellum-base` ran first in the `v0.2.0` sweep, so cold OS/OpenGL shader-cache warm-up likely contributed to its 1105 ms reading.)*

### Target Evaluation

| Metric | Target | Actual Measured (Windows 11) | Status |
|---|---|---|---|
| Cold startup | < 1 s | **699–949 ms** (10/10 under 1 s) | **MET** |
| Idle CPU | ~0% | **0.00%** (10/10 apps) | **MET** |
| Idle Private RAM | < 50 MB | **44.07–51.38 MB** (7/10 < 50 MB; 3 within 1.4 MB) | **NEAR TARGET** |
| Idle Working Set (incl. OS/GL DLLs) | < 150 MB | **91.27–101.96 MB** (10/10 apps) | **MET** |
| Combined Windows binary size | ~44 MB | **45.52 MB** (+1.32 MB for +28k lines) | **MET** |
| Large-workbook recalc | Incremental | `last_recalc_count == 1` on 500-row DAG test | **MET** |

## Pending Measurements

- Linux desktop idle RSS / cold startup / active FPS (CI runners are headless).
- Active RAM & latency under large synthetic stress corpora (10k-row SQL DBs, 50k-cell workbooks, 200-page documents, 1,000-message mailboxes).
