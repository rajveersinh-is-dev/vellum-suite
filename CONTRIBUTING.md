# Contributing to Vellum Suite

Thank you for helping build an ultra-lightweight, fully offline productivity suite in Rust!

## Engineering Principles

1. **Minimal disk, RAM, and CPU footprint** over heavyweight frameworks.
2. **100% offline core** — no cloud dependencies, telemetry, or remote assets.
3. **Pure Rust preferred** to keep builds fast, portable, and auditable.
4. **Honest compatibility reporting** — never claim unsupported Microsoft Office features work.

## Development Workflow

```bash
# Run engine unit tests
cargo test -p vellum-core -p vellum-storage -p vellum-pdf -p vellum-formats -p vellum-doc -p vellum-sheet -p vellum-deck-engine

# Check formatting
cargo fmt --all -- --check

# Build a single app in release mode
cargo build --release -p vellum-write
```
