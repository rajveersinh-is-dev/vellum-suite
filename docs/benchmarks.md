# Benchmarks & Resource Measurements

## Measurement Policy

Vellum Suite **never fabricates benchmarks**. Every metric below is explicitly labeled as either **Measured** or **Pending CI / Local Linker**.

## Local Build Environment (Initial Authoring Machine)

- **OS:** Windows (`x86_64`)
- **Rust:** `1.100.1` (`stable-x86_64-pc-windows-msvc` / `stable-x86_64-pc-windows-gnu`)
- **Constraint encountered:** Local host had neither Visual Studio C++ Build Tools (`link.exe`) nor full MinGW binutils (`as.exe` required by `dlltool.exe` for `raw-dylib` crates `getrandom 0.4` and `windows-sys 0.101`).
- **Resolution:** Full compilation, unit testing, Clippy linting, and release binary builds are automated via GitHub Actions (`.github/workflows/ci.yml` and `.github/workflows/release.yml`) on both `ubuntu-latest` and `windows-latest`.

## Engineering Targets vs. Status

| Metric | Target | Status |
|---|---|---|
| Primary language | Rust (100% pure Rust) | Verified |
| Network dependency (core) | Zero | Verified (`TELEMETRY_ENABLED = false`) |
| Idle RAM per app | < 50 MB | Pending release binary measurement |
| Typical document RAM | < 150 MB | Pending release binary measurement |
| Idle CPU | ~0% | Immediate-mode `egui` repaints on events only |
| Startup time | < 1 s | Pending release binary measurement |
| Release binary size | Minimized (`opt-level="z"`, `lto="thin"`, `strip=true`, `panic="abort"`) | Pending CI release build |

## Reproducible Benchmark Commands

```bash
# Build release binaries
cargo build --release --workspace --bins

# Measure binary sizes (Linux/macOS)
ls -lh target/release/vellum-*

# Measure binary sizes (Windows PowerShell)
Get-ChildItem target\release\vellum-*.exe | Select-Object Name,@{N='MB';E={[math]::Round($_.Length/1MB,2)}}
```
