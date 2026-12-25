#!/usr/bin/env bash
set -euo pipefail
umask 022

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

OUTPUT_DIR="$REPO_ROOT/dist"
SKIP_BUILD=0
ARCH="amd64"
VERSION="$(awk -F'"' '/^version[[:space:]]*=[[:space:]]*"/ { print $2; exit }' "$REPO_ROOT/Cargo.toml")"
LINUX_BINS=(sro-launcher sro-runtime sro-router sro-splash)
INJECTOR_REL="target/i686-pc-windows-gnu/release/sro-injector.exe"

usage() {
    cat <<'EOF'
Usage: packaging/deb/build-deb.sh [options]

Options:
  --skip-build          Use existing release binaries in target/
  --version <ver>       Package version (default: workspace version in Cargo.toml)
  --output-dir <dir>    Output directory (default: dist)
  -h, --help            Show this help
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --skip-build) SKIP_BUILD=1; shift ;;
        --version) VERSION="$2"; shift 2 ;;
        --output-dir) OUTPUT_DIR="$2"; shift 2 ;;
        -h|--help) usage; exit 0 ;;
        *) echo "error: unknown option: $1" >&2; usage >&2; exit 1 ;;
    esac
done

if ! command -v dpkg-deb >/dev/null 2>&1; then
    echo "error: dpkg-deb not found" >&2
    exit 1
fi

if [ "$SKIP_BUILD" -eq 0 ]; then
    (
        cd "$REPO_ROOT"
        cargo build --release -p sro-launcher -p sro-runtime -p sro-router -p sro-splash
        cargo build --release -p sro-injector --target i686-pc-windows-gnu
    )
fi

for bin in "${LINUX_BINS[@]}"; do
    if [ ! -f "$REPO_ROOT/target/release/$bin" ]; then
        echo "error: missing release binary: $REPO_ROOT/target/release/$bin" >&2
        exit 1
    fi
done

INJECTOR_SRC="$REPO_ROOT/$INJECTOR_REL"
if [ ! -f "$INJECTOR_SRC" ]; then
    echo "error: missing 32-bit Windows injector: $INJECTOR_SRC" >&2
    exit 1
fi

PKG_ROOT="$REPO_ROOT/target/deb/silkroad-linux-runtime_${VERSION}_${ARCH}"
rm -rf "$PKG_ROOT"
mkdir -p \
    "$PKG_ROOT/DEBIAN" \
    "$PKG_ROOT/usr/bin" \
    "$PKG_ROOT/usr/share/silkroad-linux-runtime" \
    "$PKG_ROOT/usr/share/applications" \
    "$PKG_ROOT/usr/share/icons/hicolor/256x256/apps" \
    "$PKG_ROOT/usr/share/doc/silkroad-linux-runtime"

for bin in "${LINUX_BINS[@]}"; do
    install -m 0755 "$REPO_ROOT/target/release/$bin" "$PKG_ROOT/usr/bin/$bin"
    if command -v strip >/dev/null 2>&1; then
        strip --strip-unneeded "$PKG_ROOT/usr/bin/$bin"
    fi
done

install -m 0644 "$INJECTOR_SRC" "$PKG_ROOT/usr/share/silkroad-linux-runtime/sro-injector.exe"
install -m 0644 \
    "$REPO_ROOT/crates/sro-launcher/assets/app_icon.png" \
    "$PKG_ROOT/usr/share/icons/hicolor/256x256/apps/silkroad-linux-runtime.png"

cat > "$PKG_ROOT/usr/share/applications/silkroad-linux-runtime.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Version=1.0
Name=Silkroad Linux Runtime
GenericName=Silkroad Online Launcher
Comment=Native Rust Silkroad Online compatibility launcher for Linux (MaxiGuard & KGuardEDGE)
Exec=/usr/bin/sro-launcher
Icon=silkroad-linux-runtime
Terminal=false
Categories=Game;
Keywords=Silkroad;SRO;Silkroad Online;Wine;DXVK;MaxiGuard;KGuard;
StartupNotify=true
StartupWMClass=Silkroad Linux Runtime Launcher
EOF

cat > "$PKG_ROOT/usr/share/applications/sro-router.desktop" <<'EOF'
[Desktop Entry]
Type=Application
Name=Silkroad Linux Runtime Router
Comment=Routes Silkroad Online clients and bots to sro-runtime; forwards other .exe files to Wine
Exec=/usr/bin/sro-router %f
Terminal=false
NoDisplay=true
StartupNotify=false
Categories=Game;Utility;
MimeType=application/x-ms-dos-executable;application/vnd.microsoft.portable-executable;application/x-dosexec;application/x-msdownload;
EOF

install -Dm644 "$REPO_ROOT/packaging/linux/silkroad-linux-runtime.appdata.xml" "$PKG_ROOT/usr/share/metainfo/silkroad-linux-runtime.appdata.xml"

install -m 0644 "$REPO_ROOT/LICENSE" "$PKG_ROOT/usr/share/doc/silkroad-linux-runtime/LICENSE"
cat > "$PKG_ROOT/usr/share/doc/silkroad-linux-runtime/copyright" <<'EOF'
Format: https://www.debian.org/doc/packaging-manuals/copyright-format/1.0/
Upstream-Name: silkroad-linux-runtime
Source: https://github.com/halillcam/silkroad-linux-runtime

Files: *
License: MIT

Files: crates/sro-launcher/assets/*
Copyright: JellyBitz/SilkroadLauncher contributors
License: MIT
EOF

sed -e "s/@VERSION@/${VERSION}/g" -e "s/@ARCH@/${ARCH}/g" \
    "$SCRIPT_DIR/control" > "$PKG_ROOT/DEBIAN/control"
chmod 0755 "$PKG_ROOT/DEBIAN"
chmod 0644 "$PKG_ROOT/DEBIAN/control"

cat > "$PKG_ROOT/DEBIAN/postinst" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -f -t /usr/share/icons/hicolor || true
fi
EOF
chmod 0755 "$PKG_ROOT/DEBIAN/postinst"

cat > "$PKG_ROOT/DEBIAN/postrm" <<'EOF'
#!/bin/sh
set -e
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q /usr/share/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -f -t /usr/share/icons/hicolor || true
fi
EOF
chmod 0755 "$PKG_ROOT/DEBIAN/postrm"

mkdir -p "$OUTPUT_DIR"
OUT_DEB="$OUTPUT_DIR/silkroad-linux-runtime_${VERSION}_${ARCH}.deb"
rm -f "$OUT_DEB"
dpkg-deb --build --root-owner-group "$PKG_ROOT" "$OUT_DEB"
echo "Built Debian package: $OUT_DEB"
ls -lh "$OUT_DEB"
