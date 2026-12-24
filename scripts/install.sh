#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
GITHUB_REPO="halillcam/silkroad-linux-runtime"

BIN_DIR="${HOME}/.local/bin"
CHECK_ONLY=0
INSTALL_DEPS=0
UNINSTALL=0
SKIP_DESKTOP=0
NO_PROMPT=0
FORCE_BUILD=0
RELEASE_TAG=""
FROM_DIR=""

LINUX_BINS=(sro-launcher sro-runtime sro-router sro-splash)
ALL_FILES=(sro-launcher sro-runtime sro-router sro-splash sro-injector.exe)

usage() {
    cat <<'EOF'
Usage: scripts/install.sh [options]

Options:
  --check, --dry-run      Detect distro, check missing prerequisites, print actions (no changes)
  --install-deps          Install missing system prerequisites via distro package manager
  --system                Install binaries into /usr/local/bin instead of ~/.local/bin
  --prefix <dir>          Install binaries into <dir>/bin
  --from-dir <dir>        Copy prebuilt binaries directly from <dir>
  --from-release <tag>    Download release tarball from GitHub (e.g. v1.0.0 or latest)
  --build                 Build release binaries from local Cargo workspace
  --skip-desktop          Skip sro-launcher / sro-router desktop integration
  --uninstall             Remove installed binaries and desktop entries
  -y, --no-prompt         Do not prompt interactively
  -h, --help              Show this help
EOF
}

while [ "$#" -gt 0 ]; do
    case "$1" in
        --check|--dry-run) CHECK_ONLY=1; shift ;;
        --install-deps) INSTALL_DEPS=1; shift ;;
        --system) BIN_DIR="/usr/local/bin"; shift ;;
        --prefix) BIN_DIR="${2%/}/bin"; shift 2 ;;
        --from-dir) FROM_DIR="$2"; shift 2 ;;
        --from-release) RELEASE_TAG="$2"; shift 2 ;;
        --build) FORCE_BUILD=1; shift ;;
        --skip-desktop) SKIP_DESKTOP=1; shift ;;
        --uninstall) UNINSTALL=1; shift ;;
        -y|--no-prompt) NO_PROMPT=1; shift ;;
        -h|--help) usage; exit 0 ;;
        *) echo "error: unknown option: $1" >&2; usage >&2; exit 1 ;;
    esac
done

run_priv() {
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif command -v sudo >/dev/null 2>&1; then
        sudo "$@"
    else
        echo "error: root privileges required (sudo not found): $*" >&2
        exit 1
    fi
}

detect_distro() {
    DISTRO_ID="unknown"
    DISTRO_LIKE=""
    DISTRO_NAME="Unknown Linux"
    PKG_MGR="unknown"

    if [ -r /etc/os-release ]; then
        # shellcheck disable=SC1091
        . /etc/os-release
        DISTRO_ID="${ID:-unknown}"
        DISTRO_LIKE="${ID_LIKE:-}"
        DISTRO_NAME="${PRETTY_NAME:-$DISTRO_ID}"
    fi

    local combined=" ${DISTRO_ID} ${DISTRO_LIKE} "
    case "$combined" in
        *" debian "*|*" ubuntu "*|*" linuxmint "*|*" pop "*|*" kali "*)
            PKG_MGR="apt"
            ;;
        *" arch "*|*" manjaro "*|*" endeavouros "*|*" cachyos "*|*" garuda "*)
            PKG_MGR="pacman"
            ;;
        *" fedora "*|*" rhel "*|*" centos "*|*" rocky "*|*" almalinux "*|*" nobara "*)
            PKG_MGR="dnf"
            ;;
        *" opensuse "*|*" suse "*|*" tumbleweed "*|*" leap "*)
            PKG_MGR="zypper"
            ;;
        *)
            if command -v apt-get >/dev/null 2>&1; then
                PKG_MGR="apt"
            elif command -v pacman >/dev/null 2>&1; then
                PKG_MGR="pacman"
            elif command -v dnf >/dev/null 2>&1; then
                PKG_MGR="dnf"
            elif command -v zypper >/dev/null 2>&1; then
                PKG_MGR="zypper"
            fi
            ;;
    esac
}

has_nvidia_gpu() {
    local vf
    for vf in /sys/bus/pci/devices/*/vendor; do
        [ -r "$vf" ] || continue
        if [ "$(cat "$vf" 2>/dev/null || true)" = "0x10de" ]; then
            return 0
        fi
    done
    return 1
}

has_wine32() {
    if command -v wine32 >/dev/null 2>&1; then
        return 0
    fi
    for p in /usr/lib/i386-linux-gnu/wine/wine /usr/lib/wine/wine /usr/lib32/wine/wine; do
        [ -x "$p" ] && return 0
    done
    if command -v wine >/dev/null 2>&1; then
        # WoW64 Wine builds can run 32-bit PE binaries without a separate wine32 binary.
        if wine --version 2>/dev/null | grep -qE 'wine-(9|10|11)\.'; then
            return 0
        fi
    fi
    if [ "$PKG_MGR" = "apt" ] && command -v dpkg >/dev/null 2>&1; then
        dpkg -s wine32:i386 >/dev/null 2>&1 && return 0
    fi
    return 1
}

has_vulkan32() {
    for p in \
        /usr/lib/i386-linux-gnu/libvulkan.so.1 \
        /usr/lib32/libvulkan.so.1 \
        /usr/lib/libvulkan.so.1; do
        [ -e "$p" ] && return 0
    done
    return 1
}

has_dialog_tool() {
    command -v zenity >/dev/null 2>&1 || command -v kdialog >/dev/null 2>&1
}

check_prereqs() {
    MISSING_ITEMS=()

    if ! command -v wine >/dev/null 2>&1; then
        MISSING_ITEMS+=("wine")
    fi
    if ! has_wine32; then
        MISSING_ITEMS+=("wine32")
    fi
    if ! has_vulkan32; then
        MISSING_ITEMS+=("vulkan-32bit")
    fi
    if ! command -v vulkaninfo >/dev/null 2>&1; then
        MISSING_ITEMS+=("vulkan-tools")
    fi
    if ! has_dialog_tool; then
        MISSING_ITEMS+=("zenity|kdialog")
    fi

    NVIDIA_DETECTED=0
    if has_nvidia_gpu; then
        NVIDIA_DETECTED=1
    fi
}

print_install_cmd() {
    case "$PKG_MGR" in
        apt)
            echo "sudo dpkg --add-architecture i386 && sudo apt update && sudo apt install -y wine wine32 libvulkan1 libvulkan1:i386 mesa-vulkan-drivers mesa-vulkan-drivers:i386 vulkan-tools zenity"
            if [ "$NVIDIA_DETECTED" -eq 1 ]; then
                echo "  # NVIDIA GPU detected: ensure 32-bit driver libs match your installed driver (e.g. libnvidia-gl-<ver>:i386 or nvidia-driver-libs:i386)."
            fi
            ;;
        pacman)
            echo "sudo pacman -S --needed wine vulkan-icd-loader lib32-vulkan-icd-loader vulkan-tools zenity"
            if [ "$NVIDIA_DETECTED" -eq 1 ]; then
                echo "  # NVIDIA GPU detected: also install lib32-nvidia-utils (enable [multilib] in /etc/pacman.conf)."
            else
                echo "  # AMD/Intel GPU: also install lib32-mesa vulkan-radeon lib32-vulkan-radeon (or vulkan-intel lib32-vulkan-intel)."
            fi
            ;;
        dnf)
            echo "sudo dnf install -y wine vulkan-loader vulkan-loader.i686 mesa-vulkan-drivers mesa-vulkan-drivers.i686 vulkan-tools zenity"
            if [ "$NVIDIA_DETECTED" -eq 1 ]; then
                echo "  # NVIDIA GPU detected: also install xorg-x11-drv-nvidia-libs.i686 (RPM Fusion)."
            fi
            ;;
        zypper)
            echo "sudo zypper install -y wine libvulkan1 libvulkan1-32bit Mesa-vulkan-device-select Mesa-vulkan-device-select-32bit vulkan-tools zenity"
            if [ "$NVIDIA_DETECTED" -eq 1 ]; then
                echo "  # NVIDIA GPU detected: ensure 32-bit NVIDIA Vulkan driver package is installed."
            fi
            ;;
        *)
            echo "Install manually: wine, wine32/WoW64, 32-bit Vulkan/Mesa (or NVIDIA 32-bit libs), vulkan-tools, zenity or kdialog"
            ;;
    esac
}

install_system_deps() {
    case "$PKG_MGR" in
        apt)
            run_priv dpkg --add-architecture i386
            run_priv apt-get update
            run_priv apt-get install -y \
                wine wine32 libvulkan1 libvulkan1:i386 \
                mesa-vulkan-drivers mesa-vulkan-drivers:i386 \
                vulkan-tools zenity
            ;;
        pacman)
            run_priv pacman -S --needed --noconfirm \
                wine vulkan-icd-loader lib32-vulkan-icd-loader vulkan-tools zenity
            ;;
        dnf)
            run_priv dnf install -y \
                wine vulkan-loader vulkan-loader.i686 \
                mesa-vulkan-drivers mesa-vulkan-drivers.i686 \
                vulkan-tools zenity
            ;;
        zypper)
            run_priv zypper --non-interactive install \
                wine libvulkan1 libvulkan1-32bit \
                Mesa-vulkan-device-select Mesa-vulkan-device-select-32bit \
                vulkan-tools zenity
            ;;
        *)
            echo "error: unsupported package manager for auto-install; run manually:" >&2
            print_install_cmd >&2
            exit 1
            ;;
    esac
}

uninstall_all() {
    if [ "$CHECK_ONLY" -eq 1 ]; then
        echo "[check] would uninstall binaries from $BIN_DIR and remove desktop entries"
        for f in "${ALL_FILES[@]}"; do
            echo "[check] rm -f $BIN_DIR/$f"
        done
        exit 0
    fi

    if [ "$SKIP_DESKTOP" -eq 0 ]; then
        if [ -x "$BIN_DIR/sro-launcher" ]; then
            "$BIN_DIR/sro-launcher" --uninstall-desktop || true
        fi
        if [ -x "$BIN_DIR/sro-router" ]; then
            "$BIN_DIR/sro-router" --uninstall-desktop || true
        fi
    fi

    local use_priv=0
    if [ -d "$BIN_DIR" ] && [ ! -w "$BIN_DIR" ]; then
        use_priv=1
    fi
    for f in "${ALL_FILES[@]}"; do
        if [ -e "$BIN_DIR/$f" ] || [ -L "$BIN_DIR/$f" ]; then
            if [ "$use_priv" -eq 1 ]; then
                run_priv rm -f "$BIN_DIR/$f"
            else
                rm -f "$BIN_DIR/$f"
            fi
            echo "removed $BIN_DIR/$f"
        fi
    done
    echo "Uninstall complete."
}

stage_from_release() {
    local tag="$1"
    local tmpdir
    tmpdir="$(mktemp -d)"
    local url
    if [ "$tag" = "latest" ]; then
        local resolved
        resolved="$(curl -fsSL "https://api.github.com/repos/${GITHUB_REPO}/releases/latest" \
            | awk -F'"' '/"tag_name"/ { print $4; exit }')"
        if [ -z "$resolved" ]; then
            echo "error: failed to resolve latest release tag from GitHub" >&2
            rm -rf "$tmpdir"
            exit 1
        fi
        tag="$resolved"
    fi
    local ver="${tag#v}"
    url="https://github.com/${GITHUB_REPO}/releases/download/${tag}/silkroad-linux-runtime-${ver}-x86_64-linux.tar.gz"
    echo "Downloading $url ..."
    curl -fsSL "$url" -o "$tmpdir/release.tar.gz"
    tar -xzf "$tmpdir/release.tar.gz" -C "$tmpdir"
    STAGED_DIR="$(find "$tmpdir" -maxdepth 2 -type f -name sro-launcher -printf '%h\n' | head -n 1)"
    if [ -z "$STAGED_DIR" ]; then
        echo "error: downloaded archive missing sro-launcher binary" >&2
        rm -rf "$tmpdir"
        exit 1
    fi
    CLEANUP_TMP="$tmpdir"
}

detect_distro
check_prereqs

echo "Distro: $DISTRO_NAME (id=$DISTRO_ID, pkg_mgr=$PKG_MGR)"
echo "Install target: $BIN_DIR"
if [ "$NVIDIA_DETECTED" -eq 1 ]; then
    echo "GPU hint: NVIDIA PCI device detected (0x10de)"
fi

if [ "$UNINSTALL" -eq 1 ]; then
    uninstall_all
    exit 0
fi

if [ "${#MISSING_ITEMS[@]}" -eq 0 ]; then
    echo "Prerequisites: OK (wine, 32-bit wine, 32-bit vulkan, vulkaninfo, file picker)"
else
    echo "Missing prerequisites: ${MISSING_ITEMS[*]}"
    echo "Recommended command:"
    echo "  $(print_install_cmd)"
fi

if [ "$CHECK_ONLY" -eq 1 ]; then
    echo "Mode: check/dry-run (no files modified)"
    echo "Would install: ${ALL_FILES[*]} -> $BIN_DIR"
    if [ "$SKIP_DESKTOP" -eq 0 ]; then
        echo "Would run: $BIN_DIR/sro-launcher --install-desktop"
        echo "Would run: $BIN_DIR/sro-router --install-desktop"
    fi
    exit 0
fi

if [ "${#MISSING_ITEMS[@]}" -gt 0 ]; then
    if [ "$INSTALL_DEPS" -eq 1 ]; then
        install_system_deps
    elif [ "$NO_PROMPT" -eq 0 ] && [ -t 0 ]; then
        printf "Install missing prerequisites now via %s? [y/N] " "$PKG_MGR"
        read -r reply
        case "$reply" in
            y|Y|yes|YES) install_system_deps ;;
            *) echo "Skipping prerequisite install." ;;
        esac
    else
        echo "Continuing without auto-installing deps (pass --install-deps to install)."
    fi
fi

CLEANUP_TMP=""
trap '[ -n "${CLEANUP_TMP:-}" ] && rm -rf "$CLEANUP_TMP"' EXIT
STAGED_DIR=""

if [ -n "$FROM_DIR" ]; then
    STAGED_DIR="$FROM_DIR"
elif [ -n "$RELEASE_TAG" ]; then
    stage_from_release "$RELEASE_TAG"
elif [ "$FORCE_BUILD" -eq 1 ] || [ ! -f "$REPO_ROOT/target/release/sro-launcher" ]; then
    if [ -f "$REPO_ROOT/Cargo.toml" ] && command -v cargo >/dev/null 2>&1; then
        echo "Building release binaries from $REPO_ROOT ..."
        (
            cd "$REPO_ROOT"
            cargo build --release -p sro-launcher -p sro-runtime -p sro-router -p sro-splash
            cargo build --release -p sro-injector --target i686-pc-windows-gnu
        )
        STAGED_DIR="$REPO_ROOT/target/release"
    else
        stage_from_release "latest"
    fi
else
    STAGED_DIR="$REPO_ROOT/target/release"
fi

INJECTOR_SRC=""
for candidate in \
    "$STAGED_DIR/sro-injector.exe" \
    "$REPO_ROOT/target/i686-pc-windows-gnu/release/sro-injector.exe" \
    "$REPO_ROOT/target/i686-pc-windows-gnu/debug/sro-injector.exe"; do
    if [ -f "$candidate" ]; then
        INJECTOR_SRC="$candidate"
        break
    fi
done

if [ -z "$INJECTOR_SRC" ]; then
    echo "error: sro-injector.exe not found (run cargo build --release -p sro-injector --target i686-pc-windows-gnu)" >&2
    exit 1
fi

for bin in "${LINUX_BINS[@]}"; do
    if [ ! -f "$STAGED_DIR/$bin" ]; then
        echo "error: missing binary $STAGED_DIR/$bin" >&2
        exit 1
    fi
done

if [ -d "$BIN_DIR" ] && [ -w "$BIN_DIR" ]; then
    mkdir -p "$BIN_DIR"
    for bin in "${LINUX_BINS[@]}"; do
        install -m 0755 "$STAGED_DIR/$bin" "$BIN_DIR/$bin"
    done
    install -m 0644 "$INJECTOR_SRC" "$BIN_DIR/sro-injector.exe"
elif [ ! -e "$BIN_DIR" ] && mkdir -p "$BIN_DIR" 2>/dev/null; then
    for bin in "${LINUX_BINS[@]}"; do
        install -m 0755 "$STAGED_DIR/$bin" "$BIN_DIR/$bin"
    done
    install -m 0644 "$INJECTOR_SRC" "$BIN_DIR/sro-injector.exe"
else
    run_priv mkdir -p "$BIN_DIR"
    for bin in "${LINUX_BINS[@]}"; do
        run_priv install -m 0755 "$STAGED_DIR/$bin" "$BIN_DIR/$bin"
    done
    run_priv install -m 0644 "$INJECTOR_SRC" "$BIN_DIR/sro-injector.exe"
fi

echo "Installed binaries into $BIN_DIR"

if [ "$SKIP_DESKTOP" -eq 0 ]; then
    "$BIN_DIR/sro-launcher" --install-desktop
    "$BIN_DIR/sro-router" --install-desktop
fi

case ":${PATH}:" in
    *":${BIN_DIR}:"*) ;;
    *) echo "Note: $BIN_DIR is not in PATH. Add: export PATH=\"$BIN_DIR:\$PATH\"" ;;
esac

echo "Install complete."
