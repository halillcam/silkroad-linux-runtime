<div align="center">

# Silkroad Linux Runtime

**Play Silkroad Online on Linux, without setting up Wine by hand.**

[![Release](https://img.shields.io/github/v/release/halillcam/silkroad-linux-runtime)](https://github.com/halillcam/silkroad-linux-runtime/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/halillcam/silkroad-linux-runtime/ci.yml?branch=main&label=CI)](https://github.com/halillcam/silkroad-linux-runtime/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Linux%20x86__64-informational)

**English** · [Türkçe](README.tr.md)

<img src="docs/screenshot.png" alt="The native Silkroad launcher running on Linux" width="758">

</div>

A native launcher and compatibility layer written in Rust. Pick your server’s `.exe` and press **Start**: Wine, DXVK, the prefix, fonts and guard requirements are handled for you.

## Features

- 🎮 **Native launcher** with the classic Silkroad look. No Electron, no WebKit.
- 🛡️ **Guard support** for KGuardEDGE and MaxiGuard.
- 🔍 **Automatic detection** of guards, packers and installers.
- ⚙️ **Zero-config setup** of a separate Wine prefix for each server.
- 🖥️ **GPU aware**: NVIDIA, AMD and Intel, preferring the dedicated card on hybrid laptops.
- 🤖 **Bot friendly**: mBot, phBot and sBot share the game’s Wine session.

## Installation

### Arch Linux

```bash
yay -S silkroad-linux-runtime-bin
```

Prebuilt binaries, nothing to compile and no `multilib` needed. Use any AUR helper.

<details>
<summary><b>Other distributions</b></summary>
<br>

**AppImage**: download it from [Releases](https://github.com/halillcam/silkroad-linux-runtime/releases/latest). Wine and Vulkan drivers must be installed.

```bash
chmod +x silkroad-linux-runtime-*-x86_64.appimage
./silkroad-linux-runtime-*-x86_64.appimage
```

**Debian, Ubuntu, Linux Mint**: download the `.deb` from [Releases](https://github.com/halillcam/silkroad-linux-runtime/releases/latest).

```bash
sudo apt install ./silkroad-linux-runtime_*_amd64.deb
```

**Install script (apt, pacman, dnf, zypper), run from a clone of this repository:**

```bash
./scripts/install.sh --check         # report what is missing
./scripts/install.sh --install-deps  # install dependencies and the runtime
./scripts/install.sh --uninstall     # remove
```

</details>

## Getting started

1. Extract your server’s client to a folder, so that `Media.pk2` and `Data.pk2` are on disk.
2. Open **Silkroad Linux Runtime** from your application menu.
3. Click **Select .exe** on the bottom bar and pick `Silkroad.exe`, `sro_client.exe` or the server’s `Setup.exe`.
4. Press **Start**.

> [!NOTE]
> The first launch downloads a patched Wine build (about 340 MB) and DXVK, so it takes a while. Later launches reuse them.

## Command line

The launcher is optional. `sro-runtime` can start a client directly:

```bash
sro-runtime /path/to/Silkroad.exe              # launch
sro-runtime --dry-run /path/to/Silkroad.exe    # show the plan without starting
sro-runtime --provision                        # download Wine and DXVK only
sro-runtime --runner system /path/to/Silkroad.exe   # use your own Wine
```

| Option | Effect |
| --- | --- |
| `--fullscreen`, `--windowed` | Display mode |
| `--virtual-desktop <WxH\|auto>` | Run inside a Wine virtual desktop |
| `--clientless` | Low-resource mode for bots |
| `--runner <name\|system\|auto>` | Choose the Wine runner |
| `--tr-kbd <mode>` | Turkish Q keyboard fix: `auto`, `en-us`, `us-keymap`, `tr-locale`, `off` |
| `--direct-client` | Start the client through `sro-injector` |
| `--dll <path>` | Load an extra DLL (implies `--direct-client`) |
| `--no-splash` | Hide the splash screen |

<details>
<summary><b>Environment variables</b></summary>
<br>

| Variable | Effect |
| --- | --- |
| `SRO_RUNNER` | Same as `--runner` |
| `SRO_FULLSCREEN=1` | Force fullscreen |
| `SRO_VIRTUAL_DESKTOP` | Same as `--virtual-desktop` |
| `SRO_CLIENTLESS=1` | Same as `--clientless` |
| `SRO_TR_KEYBOARD_FIX` | Same values as `--tr-kbd` |
| `SRO_DXVK_PATH` | Use a local DXVK build |
| `SRO_ENABLE_WINETRICKS=1` | Also install runtime DLLs with winetricks |
| `RUST_LOG=debug` | Verbose logging |

Runners, DXVK and prefixes live in `~/.local/share/silkroad-linux-runtime/` (or under `$XDG_DATA_HOME`).

</details>

## Compatibility

| Guard | Status | Notes |
| --- | :---: | --- |
| KGuardEDGE | ✅ | Wine, DXVK and `sro-injector` |
| MaxiGuard | ✅ | Character select and in-game 3D verified with `wine-sro-custom` |

Private servers differ, so a given server may still behave differently. Requires x86_64 Linux, a Vulkan-capable GPU and X11 or XWayland.

## Troubleshooting

| Problem | Solution |
| --- | --- |
| No window on Wayland | Install XWayland (`xorg-xwayland` on Arch) |
| Vulkan errors | Install your GPU’s driver (`vulkan-radeon`, `vulkan-intel` or `nvidia-utils`) |
| File picker does not open | Install `zenity` or `kdialog` |
| Duplicate or outdated menu entry | Delete `silkroad-linux-runtime.desktop` and `sro-router.desktop` from `~/.local/share/applications/` |

Still stuck? [Open an issue](https://github.com/halillcam/silkroad-linux-runtime/issues) with your distribution, GPU, server name and the output of a run with `RUST_LOG=debug`.

### ACPI tables (MaxiGuard)

MaxiGuard inspects the machine for signs of a virtual machine, so the runtime passes the host's ACPI tables (`APIC`, `DSDT`, `FACP`, `MCFG`) through to Wine. Linux lets only root read them. Until they are copied, the runtime logs `host ACPI tables require elevated read permission` and the launcher shows `ACPI needs sudo bridge`.

Copy them once, then restart the launcher:

```bash
mkdir -p "$HOME/.local/share/silkroad-linux-runtime/acpi"
sudo install -m 600 -o "$USER" \
  /sys/firmware/acpi/tables/{APIC,DSDT,FACP,MCFG} \
  "$HOME/.local/share/silkroad-linux-runtime/acpi/"
```

The runtime reuses the copies on later runs and never needs root itself. If `XDG_DATA_HOME` is set, use it instead of `$HOME/.local/share`. Repeat the step after a firmware (BIOS) update or when moving to another machine. The files describe this computer's hardware, so do not share them.

## How it works

```mermaid
flowchart LR
    L[sro-launcher] --> R[sro-runtime]
    E([.exe]) --> O[sro-router]
    O -->|Silkroad| R
    O -->|other .exe| W[system wine]
    R --> S[sro-splash]
    R --> I[sro-injector.exe]
    R --> G[Wine + DXVK]
    I --> G
```

| Crate | Responsibility |
| --- | --- |
| [`sro-launcher`](crates/sro-launcher) | X11 launcher and desktop integration |
| [`sro-runtime`](crates/sro-runtime) | Wine, DXVK, prefixes and sessions |
| [`sro-router`](crates/sro-router) | Routes `.exe` files |
| [`sro-core`](crates/sro-core) | Detection, PE analysis, configuration |
| [`sro-splash`](crates/sro-splash) | Splash screen |
| [`sro-injector`](crates/sro-injector) | 32-bit Windows DLL loader |

## Development

You need Rust (via rustup) and MinGW-w64.

```bash
# Arch
sudo pacman -S --needed rustup mingw-w64-gcc wine

# Debian / Ubuntu / Mint
sudo apt install mingw-w64 wine wine32 vulkan-tools
```

```bash
rustup target add i686-pc-windows-gnu

cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p sro-launcher -p sro-runtime -p sro-router -p sro-splash
cargo build --release -p sro-injector --target i686-pc-windows-gnu
```

Pull requests are welcome. Please make sure tests and clippy pass. Pushing a `v*` tag that matches `Cargo.toml` runs the [release workflow](.github/workflows/release.yml), which verifies the package on Arch Linux before publishing.

## Developers & Contributors

- [DeveloperNatanz](https://github.com/halillcam): lead developer
- [fr0stb1rd](https://fr0stb1rd.gitlab.io) ([@leylabuyuk](https://github.com/leylabuyuk)): Arch Linux package, AppStream/CI improvements, and bilingual docs

## License

[MIT](LICENSE), by **DeveloperNatanz**. Launcher skin assets come from JellyBitz/SilkroadLauncher ([MIT](crates/sro-launcher/assets/LICENSE-JellyBitz-SilkroadLauncher.txt)).

This is an unofficial community project, not affiliated with or endorsed by Joymax. Silkroad Online and its artwork belong to their respective owners.
