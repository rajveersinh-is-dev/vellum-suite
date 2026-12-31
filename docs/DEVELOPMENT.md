# Development Guide

## Prerequisites

- **Rust** stable toolchain (edition 2024; CI tests latest stable).
- **Windows:** Visual Studio C++ Build Tools (`link.exe` required for linking native `.exe` binaries).
- **Linux (Debian/Ubuntu):**
  ```bash
  sudo apt-get install libxcb-render0-dev libxcb-shape0-dev libxcb-xfixes0-dev libxkbcommon-dev libssl-dev libgtk-3-dev
  ```

## Common Commands

```bash
# Check formatting
cargo fmt --all -- --check

# Run all workspace unit & round-trip tests (8 crates + 10 apps)
cargo test --workspace --no-fail-fast

# Lint entire workspace
cargo clippy --workspace --all-targets

# Build all 10 release binaries (optimized for minimal size)
cargo build --release --workspace --bins

# Run any individual app
cargo run --release -p vellum-write
cargo run --release -p vellum-grid
cargo run --release -p vellum-plan
```

## Packaging & Benchmarking

```powershell
# Install all 10 Windows apps per-user with Start Menu shortcuts & uninstaller
powershell -ExecutionPolicy Bypass -File packaging/windows/install.ps1

# Uninstall
powershell -ExecutionPolicy Bypass -File packaging/windows/install.ps1 -Uninstall

# Reproducible Windows runtime benchmark (startup ms, private RAM, working set, idle CPU)
powershell -ExecutionPolicy Bypass -File packaging/bench-windows-runtime.ps1 -BinDir target/release -OutJson runtime.json
```

```bash
# Build Debian/Ubuntu .deb package with all 10 apps & .desktop launchers
./packaging/linux/build-deb.sh 0.2.0 amd64 target/release dist
```

## Architecture Conventions

- Keep **core domain logic pure Rust & unit-testable** inside `crates/*` or app modules (`#[cfg(test)]`).
- Never introduce HTTP/cloud dependencies, telemetry, or remote fonts into core crates.
- Always treat imported files as untrusted: use `validate_archive_member_path`, `audit_office_package()`, and bounded readers.
- All cross-app copy/paste uses `vellum_core::interchange::InterchangeEnvelope`.
