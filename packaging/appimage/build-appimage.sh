#!/usr/bin/env bash
set -euo pipefail
umask 022

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/../.." && pwd)"

OUTPUT=""
APPDIR="$REPO_ROOT/target/appimage/AppDir"
SKIP_BUILD=0
NO_DOWNLOAD=0
CHECK_ONLY=0
NO_STRIP=0

APPIMAGETOOL_URL="https://github.com/AppImage/appimagetool/releases/download/continuous/appimagetool-x86_64.AppImage"
APPIMAGETOOL_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/sro-linux-runtime/appimagetool-x86_64.AppImage"
RUNTIME_URL="https://github.com/AppImage/type2-runtime/releases/download/continuous/runtime-x86_64"
RUNTIME_CACHE="${XDG_CACHE_HOME:-$HOME/.cache}/sro-linux-runtime/runtime-x86_64"

LINUX_BINS=(sro-launcher sro-runtime sro-router sro-splash)
INJECTOR_REL="target/i686-pc-windows-gnu/release/sro-injector.exe"
ICON_SRC="$REPO_ROOT/crates/sro-launcher/assets/app_icon.png"
DESKTOP_SRC="$SCRIPT_DIR/silkroad-linux-runtime.desktop"
APPRUN_SRC="$SCRIPT_DIR/AppRun"
METAINFO_SRC="$REPO_ROOT/packaging/linux/silkroad-linux-runtime.appdata.xml"
# AppStream requires the metadata file name to match the component ID, and
# appimagetool looks for the metadata named after the desktop file.
APP_ID="io.github.halillcam.silkroad_linux_runtime"

usage() {
    cat <<'EOF'
Usage: packaging/appimage/build-appimage.sh [options]

Options:
  --skip-build       Use existing release binaries in target/
  --output <path>    Output AppImage path (default: dist/silkroad-linux-runtime-<version>-x86_64.appimage)
  --appdir <path>    Staging AppDir path (default: target/appimage/AppDir)
  --no-download      Fail instead of downloading appimagetool
  --no-strip         Skip stripping ELF binaries before packaging
  --check-only       Populate AppDir and run ldd/glibc checks without running appimagetool
  -h, --help         Show this help
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --skip-build) SKIP_BUILD=1; shift ;;
        --output) OUTPUT="$2"; shift 2 ;;
        --appdir) APPDIR="$2"; shift 2 ;;
        --no-download) NO_DOWNLOAD=1; shift ;;
        --no-strip) NO_STRIP=1; shift ;;
        --check-only) CHECK_ONLY=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "error: unknown option: $1" >&2; usage >&2; exit 1 ;;
    esac
done

read_version() {
    awk -F'"' '/^version[[:space:]]*=[[:space:]]*"/ { print $2; exit }' "$REPO_ROOT/Cargo.toml"
}

audit_elf_deps() {
    local bin="$1"
    local name
    name="$(basename "$bin")"
    if ! command -v ldd >/dev/null 2>&1; then
        echo "warn: ldd not found; skipping dynamic dependency audit for $name"
        return 0
    fi

    local ldd_out
    ldd_out="$(ldd "$bin")"
    echo "=== ldd $name ==="
    echo "$ldd_out"

    if echo "$ldd_out" | grep -q "not found"; then
        echo "error: missing shared library detected in $name" >&2
        exit 1
    fi

    # Only universal glibc/libgcc base libraries are allowed so the AppImage runs across distros.
    local bad
    bad="$(echo "$ldd_out" | awk '
        /linux-vdso\.so/ { next }
        /ld-linux-x86-64\.so\.2/ { next }
        /libc\.so\.6/ { next }
        /libm\.so\.6/ { next }
        /libgcc_s\.so\.1/ { next }
        /libpthread\.so\.0/ { next }
        /libdl\.so\.2/ { next }
        /librt\.so\.1/ { next }
        NF > 0 { print }
    ')"
    if [ -n "$bad" ]; then
        echo "error: unexpected non-base shared library in $name:" >&2
        echo "$bad" >&2
        exit 1
    fi

    if command -v readelf >/dev/null 2>&1; then
        local max_hard max_weak
        max_hard="$(readelf -V "$bin" | awk '
            /Version needs section/ { in_sec=1; next }
            in_sec && /^$/ { in_sec=0 }
            in_sec && /Name: GLIBC_/ && $0 !~ /Flags: WEAK/ {
                sub(/.*Name: /, ""); sub(/[[:space:]].*/, ""); print
            }
        ' | sort -Vu | tail -n 1)"
        max_weak="$(readelf -V "$bin" | awk '
            /Version needs section/ { in_sec=1; next }
            in_sec && /^$/ { in_sec=0 }
            in_sec && /Name: GLIBC_/ && /Flags: WEAK/ {
                sub(/.*Name: /, ""); sub(/[[:space:]].*/, ""); print
            }
        ' | sort -Vu | tail -n 1)"
        echo "glibc[$name]: required=${max_hard:-none} optional_weak=${max_weak:-none}"
    fi
}

find_appimagetool() {
    if command -v appimagetool >/dev/null 2>&1; then
        command -v appimagetool
        return 0
    fi
    if [ -x "$APPIMAGETOOL_CACHE" ]; then
        echo "$APPIMAGETOOL_CACHE"
        return 0
    fi
    if [ "$NO_DOWNLOAD" -eq 1 ]; then
        echo "error: appimagetool not found and --no-download specified" >&2
        exit 1
    fi

    mkdir -p "$(dirname "$APPIMAGETOOL_CACHE")"
    echo "Downloading appimagetool to $APPIMAGETOOL_CACHE ..." >&2
    if command -v curl >/dev/null 2>&1; then
        curl -fsSL "$APPIMAGETOOL_URL" -o "$APPIMAGETOOL_CACHE" || {
            rm -f "$APPIMAGETOOL_CACHE"
            echo "error: failed to download appimagetool via curl" >&2
            return 1
        }
    elif command -v wget >/dev/null 2>&1; then
        wget -qO "$APPIMAGETOOL_CACHE" "$APPIMAGETOOL_URL" || {
            rm -f "$APPIMAGETOOL_CACHE"
            echo "error: failed to download appimagetool via wget" >&2
            return 1
        }
    else
        echo "error: neither curl nor wget available to download appimagetool" >&2
        return 1
    fi
    chmod 0755 "$APPIMAGETOOL_CACHE"
    echo "$APPIMAGETOOL_CACHE"
}

VERSION="$(read_version)"
OUTPUT="${OUTPUT:-$REPO_ROOT/dist/silkroad-linux-runtime-${VERSION}-x86_64.appimage}"
echo "Building Silkroad Linux Runtime AppImage v${VERSION} (x86_64)..."

if [ "$SKIP_BUILD" -eq 0 ]; then
    (
        cd "$REPO_ROOT"
        cargo build --release -p sro-launcher -p sro-runtime -p sro-router -p sro-splash
        cargo build --release -p sro-injector --target i686-pc-windows-gnu
    )
fi

for bin in "${LINUX_BINS[@]}"; do
    src="$REPO_ROOT/target/release/$bin"
    if [ ! -f "$src" ]; then
        echo "error: missing release binary: $src" >&2
        exit 1
    fi
done

INJECTOR_SRC="$REPO_ROOT/$INJECTOR_REL"
if [ ! -f "$INJECTOR_SRC" ]; then
    echo "error: missing 32-bit Windows injector: $INJECTOR_SRC" >&2
    exit 1
fi

rm -rf "$APPDIR"
mkdir -p \
    "$APPDIR/usr/bin" \
    "$APPDIR/usr/share/applications" \
    "$APPDIR/usr/share/icons/hicolor/256x256/apps" \
    "$APPDIR/usr/share/licenses/silkroad-linux-runtime"

for bin in "${LINUX_BINS[@]}"; do
    install -m 0755 "$REPO_ROOT/target/release/$bin" "$APPDIR/usr/bin/$bin"
    if [ "$NO_STRIP" -eq 0 ] && command -v strip >/dev/null 2>&1; then
        strip --strip-unneeded "$APPDIR/usr/bin/$bin"
    fi
done

install -m 0644 "$INJECTOR_SRC" "$APPDIR/usr/bin/sro-injector.exe"
install -m 0755 "$APPRUN_SRC" "$APPDIR/AppRun"
install -m 0644 "$DESKTOP_SRC" "$APPDIR/$APP_ID.desktop"
install -m 0644 "$DESKTOP_SRC" "$APPDIR/usr/share/applications/$APP_ID.desktop"
install -Dm644 "$METAINFO_SRC" "$APPDIR/usr/share/metainfo/$APP_ID.appdata.xml"
sed -i "s|>silkroad-linux-runtime.desktop</launchable>|>$APP_ID.desktop</launchable>|" \
    "$APPDIR/usr/share/metainfo/$APP_ID.appdata.xml"
install -m 0644 "$ICON_SRC" "$APPDIR/silkroad-linux-runtime.png"
install -m 0644 "$ICON_SRC" "$APPDIR/usr/share/icons/hicolor/256x256/apps/silkroad-linux-runtime.png"
ln -sf silkroad-linux-runtime.png "$APPDIR/.DirIcon"
install -m 0644 "$REPO_ROOT/LICENSE" "$APPDIR/usr/share/licenses/silkroad-linux-runtime/LICENSE"
install -m 0644 \
    "$REPO_ROOT/crates/sro-launcher/assets/LICENSE-JellyBitz-SilkroadLauncher.txt" \
    "$APPDIR/usr/share/licenses/silkroad-linux-runtime/LICENSE-JellyBitz-SilkroadLauncher.txt"

if command -v desktop-file-validate >/dev/null 2>&1; then
    desktop-file-validate "$APPDIR/$APP_ID.desktop"
fi

# Same check appimagetool runs, so --check-only catches it in CI.
if command -v appstreamcli >/dev/null 2>&1; then
    appstreamcli validate-tree "$APPDIR"
fi

for bin in "${LINUX_BINS[@]}"; do
    audit_elf_deps "$APPDIR/usr/bin/$bin"
done

if [ "$CHECK_ONLY" -eq 1 ]; then
    echo "AppDir staged and verified at $APPDIR (--check-only)."
    exit 0
fi

APPIMAGETOOL="$(find_appimagetool)"
RUNTIME_ARGS=()
if [ -f "$RUNTIME_CACHE" ]; then
    RUNTIME_ARGS=(--runtime-file "$RUNTIME_CACHE")
elif [ "$NO_DOWNLOAD" -eq 0 ]; then
    mkdir -p "$(dirname "$RUNTIME_CACHE")"
    if command -v curl >/dev/null 2>&1 && curl -fsSL "$RUNTIME_URL" -o "$RUNTIME_CACHE"; then
        RUNTIME_ARGS=(--runtime-file "$RUNTIME_CACHE")
    elif command -v wget >/dev/null 2>&1 && wget -qO "$RUNTIME_CACHE" "$RUNTIME_URL"; then
        RUNTIME_ARGS=(--runtime-file "$RUNTIME_CACHE")
    else
        rm -f "$RUNTIME_CACHE"
    fi
fi

mkdir -p "$(dirname "$OUTPUT")"
rm -f "$OUTPUT"

# APPIMAGE_EXTRACT_AND_RUN=1 avoids requiring libfuse2 in headless CI/build environments.
ARCH=x86_64 APPIMAGE_EXTRACT_AND_RUN=1 "$APPIMAGETOOL" "${RUNTIME_ARGS[@]}" "$APPDIR" "$OUTPUT"
chmod 0755 "$OUTPUT"

echo "Built AppImage: $OUTPUT"
ls -lh "$OUTPUT"
