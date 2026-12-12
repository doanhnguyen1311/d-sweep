#!/usr/bin/env bash
set -euo pipefail

PROJECT_ROOT="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$PROJECT_ROOT"

command -v cargo >/dev/null || { echo "cargo is required" >&2; exit 1; }
command -v dpkg-deb >/dev/null || { echo "dpkg-deb is required" >&2; exit 1; }
command -v sha256sum >/dev/null || { echo "sha256sum is required" >&2; exit 1; }

VERSION="$(sed -n 's/^version = "\([^"]*\)"/\1/p' Cargo.toml | head -n 1)"
ARCH="$(dpkg --print-architecture 2>/dev/null || echo amd64)"
[[ -n "$VERSION" ]] || { echo "Cannot read package version from Cargo.toml" >&2; exit 1; }
[[ "$ARCH" == "amd64" ]] || { echo "Only amd64 packaging is supported (found: $ARCH)" >&2; exit 1; }

cargo build --locked --release

STAGE="$(mktemp -d)"
trap 'rm -rf -- "$STAGE"' EXIT
chmod 0755 "$STAGE"

install -Dm755 target/release/dsweep "$STAGE/usr/bin/dsweep"
command -v strip >/dev/null && strip "$STAGE/usr/bin/dsweep"
install -Dm644 packaging/dsweep.desktop \
  "$STAGE/usr/share/applications/dsweep.desktop"
install -Dm644 assets/logo.png "$STAGE/usr/share/pixmaps/dsweep.png"
install -Dm644 README.md "$STAGE/usr/share/doc/dsweep/README.md"
install -Dm644 LICENSE "$STAGE/usr/share/doc/dsweep/LICENSE"
mkdir -p "$STAGE/DEBIAN"

INSTALLED_SIZE="$(du -sk "$STAGE/usr" | cut -f1)"
cat >"$STAGE/DEBIAN/control" <<EOF
Package: dsweep
Version: $VERSION
Section: utils
Priority: optional
Architecture: $ARCH
Maintainer: Doanh Nguyen
Installed-Size: $INSTALLED_SIZE
Depends: libc6 (>= 2.35), libgcc-s1, libegl1, libgl1, libwayland-client0, libwayland-cursor0, libwayland-egl1, libx11-6, libxcb1, libxcursor1, libxi6, libxinerama1, libxkbcommon0, libxkbcommon-x11-0, libxrandr2, policykit-1
Description: Native Linux disk cleaner written in Rust
 DSweep finds large, hidden, cache, and log files, then moves selected files
 to the desktop Trash for safer cleanup.
EOF

mkdir -p dist
OUTPUT="dist/dsweep_${VERSION}_${ARCH}.deb"
rm -f -- "$OUTPUT"
dpkg-deb --build --root-owner-group "$STAGE" "$OUTPUT"
dpkg-deb --info "$OUTPUT" >/dev/null

DEB_NAME="$(basename -- "$OUTPUT")"
(
  cd dist
  sha256sum "$DEB_NAME" >"$DEB_NAME.sha256"
)

echo "Built $OUTPUT"
echo "Built $OUTPUT.sha256"
