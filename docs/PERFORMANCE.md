# Performance & Runtime Benchmarks (Wave 6 — Verified & Honest)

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

## CI-Measured Release Binary Sizes (`52929445286` on `91635a0`)

Compared against the `9950c0b` baseline (`52894907732` — `47,729,664 B` / `45.52 MB`):

| Binary | Baseline Win | Wave 6 Win (`Bytes`) | Wave 6 Win | Wave 6 Linux ELF | Delta Win |
|---|---:|---:|---:|---:|---:|
| `vellum-plan` | 4.39 MB | `4,979,712` | **4.75 MB** | **9.6 MB** | +0.36 MB |
| `vellum-press` | 4.43 MB | `5,010,432` | **4.78 MB** | **9.7 MB** | +0.35 MB |
| `vellum-form` | 4.44 MB | `5,028,352` | **4.80 MB** | **9.7 MB** | +0.36 MB |
| `vellum-note` | 4.42 MB | `5,061,120` | **4.83 MB** | **9.7 MB** | +0.41 MB |
| `vellum-mail` | 4.47 MB | `5,065,728` | **4.83 MB** | **9.8 MB** | +0.36 MB |
| `vellum-flow` | 4.48 MB | `5,074,432` | **4.84 MB** | **9.7 MB** | +0.36 MB |
| `vellum-base` | 4.53 MB | `5,178,368` | **4.94 MB** | **9.9 MB** | +0.41 MB |
| `vellum-deck` | 4.74 MB | `5,389,824` | **5.14 MB** | **11 MB** | +0.40 MB |
| `vellum-write` | 4.82 MB | `5,439,488` | **5.19 MB** | **11 MB** | +0.37 MB |
| `vellum-grid` | 4.78 MB | `5,489,664` | **5.24 MB** | **11 MB** | +0.46 MB |
| **Total (all 10 apps)** | **45.52 MB** | **`51,717,120`** | **49.32 MB** | **~101.1 MB** | **+3.80 MB (+8.3%)** |

Linux Debian package (`vellum-suite_0.2.0_amd64.deb`, all 10 binaries + `.desktop` launchers): **30 MB** (baseline: 29 MB).

## Real Windows 11 Desktop Runtime Benchmarks (Baseline vs Wave 6)

Measured directly using [`packaging/bench-windows-runtime.ps1`](../packaging/bench-windows-runtime.ps1) on the **same physical machine**:
- **Host:** Dell G15 5511, 11th Gen Intel Core i5-11260H @ 2.60 GHz (12 logical processors), 16 GB RAM
- **OS:** Microsoft Windows 11 Home Single Language (`10.0.22631`, 64-bit)
- **Artifacts:** Downloaded from green CI run `52929445286` (`vellum-suite-windows-bins`).

| App | Baseline Startup | Wave 6 Startup | Baseline Idle Priv | Wave 6 Idle Priv | Baseline Idle WS | Wave 6 Idle WS | Idle CPU |
|---|---:|---:|---:|---:|---:|---:|---:|
| `vellum-base` | 804 ms | **617 ms** | 45.12 MB | **45.16 MB** | 93.63 MB | **94.14 MB** | **0%** |
| `vellum-deck` | 859 ms | **506 ms** | 45.22 MB | **46.12 MB** | 96.57 MB | **97.84 MB** | **0%** |
| `vellum-flow` | 699 ms | **498 ms** | 51.25 MB | **52.04 MB** | 99.50 MB | **100.38 MB** | **0%** |
| `vellum-form` | 715 ms | **616 ms** | 46.12 MB | **44.91 MB** | 94.50 MB | **93.69 MB** | **0%** |
| `vellum-grid` | 812 ms | **582 ms** | 51.38 MB | **51.84 MB** | 101.96 MB | **102.68 MB** | **0%** |
| `vellum-mail` | 949 ms | **531 ms** | 45.34 MB | **44.56 MB** | 93.83 MB | **93.47 MB** | **0%** |
| `vellum-note` | 807 ms | **532 ms** | 44.07 MB | **45.00 MB** | 91.27 MB | **92.53 MB** | **0%** |
| `vellum-plan` | 719 ms | **551 ms** | 45.84 MB | **44.87 MB** | 95.46 MB | **95.06 MB** | **0%** |
| `vellum-press` | 781 ms | **545 ms** | 49.43 MB | **51.74 MB** | 97.74 MB | **99.84 MB** | **0%** |
| `vellum-write` | 703 ms | **521 ms** | 50.11 MB | **49.47 MB** | 99.63 MB | **99.31 MB** | **0%** |

### CI Verification Summary (`52929445286` on `91635a0`)

| Check | `ubuntu-latest` | `windows-latest` |
|---|---|---|
| Tests passing | **296 / 296** | **296 / 296** |
| Tests failed | **0** | **0** |
| Clippy warnings | **0** | **0** |
| Release build | **PASS** | **PASS** |
| Packaging artifact | `vellum-suite_0.2.0_amd64.deb` (**30 MB**) | `vellum-suite-windows-bins` (**49.32 MB**) |
| Stress tests in CI | 10k-row SQL DB, 5,200-formula incremental recalc, 500-node spatial grid, 500-task CPM, 1,500-msg mailbox threading/rules, 5,000-response form aggregation, 100-slide deck export, 200+ paragraph doc search/HTML | Same |
