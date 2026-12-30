# Security Policy

## Reporting a Vulnerability

Please report security issues privately through GitHub Security Advisories for this repository rather than opening a public issue.

## Threat Model & Hardening

Vellum Suite treats all imported Office files (`DOCX`, `XLSX`, `PPTX`, `ODT`, `RTF`, `CSV`) as untrusted input:

- **Archive path traversal protection** (`validate_archive_member_path`): rejects `..`, absolute paths, drive prefixes, and null bytes.
- **Zip-bomb mitigation**: enforces per-entry (64 MiB), total uncompressed (256 MiB), and entry-count (4,096) limits during extraction.
- **No macro execution**: VBA macros, scripts, and embedded executable content are never executed or extracted.
- **Atomic file saving**: writes to a temp file, calls `sync_all()`, and atomically replaces targets with rotating backups.
- **Zero network telemetry**: core apps make zero outbound network connections.
