#!/usr/bin/env bash
set -euo pipefail

# Build a Debian/Ubuntu .deb package containing all 10 Vellum Suite binaries
# and freedesktop .desktop launchers. Zero external runtime dependencies beyond
# standard X11/Wayland/OpenGL desktop libraries.

VERSION="${1:-0.2.0}"
ARCH="${2:-amd64}"
BIN_DIR="${3:-target/release}"
OUT_DIR="${4:-dist}"
PKG_NAME="vellum-suite_${VERSION}_${ARCH}"
STAGE="$(mktemp -d)"
trap 'rm -rf "$STAGE"' EXIT

mkdir -p "$STAGE/DEBIAN" "$STAGE/usr/bin" "$STAGE/usr/share/applications"

cat > "$STAGE/DEBIAN/control" <<EOF
Package: vellum-suite
Version: ${VERSION}
Section: utils
Priority: optional
Architecture: ${ARCH}
Maintainer: Vellum Suite Contributors
Depends: libc6, libxkbcommon0, libxcb-render0, libxcb-shape0, libxcb-xfixes0, libgtk-3-0 | libgtk-3-0t64
Description: Ultra-lightweight, 100% offline pure-Rust office productivity suite
 Ten independent native desktop apps (Write, Grid, Deck, Base, Note, Press,
 Flow, Plan, Mail, Form) with zero cloud dependency and zero telemetry.
EOF

install_app() {
  local bin="$1" name="$2" comment="$3" categories="$4" mime="${5:-}"
  if [[ ! -f "${BIN_DIR}/${bin}" ]]; then
    echo "error: missing binary ${BIN_DIR}/${bin}" >&2
    exit 1
  fi
  install -m 0755 "${BIN_DIR}/${bin}" "$STAGE/usr/bin/${bin}"
  cat > "$STAGE/usr/share/applications/${bin}.desktop" <<EOF
[Desktop Entry]
Type=Application
Name=${name}
Comment=${comment}
Exec=/usr/bin/${bin}
Terminal=false
Categories=${categories}
StartupNotify=true
EOF
  if [[ -n "$mime" ]]; then
    echo "MimeType=${mime}" >> "$STAGE/usr/share/applications/${bin}.desktop"
  fi
}

install_app "vellum-write" "Vellum Write" "Offline Word Processor" "Office;WordProcessor;" "application/vnd.openxmlformats-officedocument.wordprocessingml.document;application/vnd.oasis.opendocument.text;application/rtf;"
install_app "vellum-grid"  "Vellum Grid"  "Offline Spreadsheet" "Office;Spreadsheet;" "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet;application/vnd.oasis.opendocument.spreadsheet;text/csv;"
install_app "vellum-deck"  "Vellum Deck"  "Offline Presentations" "Office;Presentation;" "application/vnd.openxmlformats-officedocument.presentationml.presentation;application/vnd.oasis.opendocument.presentation;"
install_app "vellum-base"  "Vellum Base"  "Offline Relational Database" "Office;Database;" "application/sql;"
install_app "vellum-note"  "Vellum Note"  "Offline Notebooks" "Office;Utility;"
install_app "vellum-press" "Vellum Press" "Offline Desktop Publishing" "Office;Publishing;Graphics;"
install_app "vellum-flow"  "Vellum Flow"  "Offline Diagramming" "Office;FlowChart;Graphics;" "image/svg+xml;"
install_app "vellum-plan"  "Vellum Plan"  "Offline Project & Gantt" "Office;ProjectManagement;"
install_app "vellum-mail"  "Vellum Mail"  "Offline Mail, Calendar & Tasks" "Office;Email;Calendar;" "message/rfc822;"
install_app "vellum-form"  "Vellum Form"  "Offline Forms & Surveys" "Office;"

mkdir -p "$OUT_DIR"
dpkg-deb --build --root-owner-group "$STAGE" "${OUT_DIR}/${PKG_NAME}.deb"
echo "Built ${OUT_DIR}/${PKG_NAME}.deb"
