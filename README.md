# sro-linux-runtime

**English** | [Türkçe](README.tr.md)

Run Silkroad Online on Linux. A compatibility layer and native launcher written in Rust, using Wine and DXVK.

[Releases](https://github.com/halillcam/silkroad-linux-runtime/releases) · [License](LICENSE)

[Install](#install) · [Playing](#playing-on-a-private-server) · [Guards](#guard-compatibility) · [Troubleshooting](#troubleshooting) · [Building](#building-from-source)

## Install

### Arch Linux (AUR)

```bash
yay -S silkroad-linux-runtime-bin
```

This installs prebuilt binaries, so nothing is compiled. Replace `yay` with your AUR helper. The package recipe is in [`packaging/arch-bin/PKGBUILD`](packaging/arch-bin/PKGBUILD). The `multilib` repository is not required.

### AppImage (any distribution)

Download `SilkroadLinuxRuntime-x86_64.AppImage` from [Releases](https://github.com/halillcam/silkroad-linux-runtime/releases). Wine and Vulkan drivers must already be installed.

```bash
chmod +x SilkroadLinuxRuntime-x86_64.AppImage
./SilkroadLinuxRuntime-x86_64.AppImage
```

### Debian / Ubuntu / Linux Mint

Download the `.deb` file from [Releases](https://github.com/halillcam/silkroad-linux-runtime/releases), then run:

```bash
sudo apt install ./silkroad-linux-runtime_*_amd64.deb
```

### Install script (apt, pacman, dnf, zypper)

```bash
./scripts/install.sh --check         # show what is missing, change nothing
./scripts/install.sh --install-deps  # install dependencies and the runtime
./scripts/install.sh --uninstall     # remove
```

Binaries go to `~/.local/bin`, or `/usr/local/bin` with `--system`. Fedora users can also build from [`the RPM spec`](packaging/rpm/sro-linux-runtime.spec).

## Playing on a private server

1. Download the server client and extract the archive to a folder, so that `Media.pk2` and `Data.pk2` are on disk.
2. Open **Silkroad Linux Runtime** from your application menu.
3. Click **Select .exe** and pick `Silkroad.exe`, `sro_client.exe` or `Setup.exe`.
4. Click **Start**.

The first launch needs an internet connection: the runtime downloads a patched Wine build (`wine-sro-custom`) and DXVK, then prepares the prefix. Downloads are stored in `~/.local/share/silkroad-linux-runtime/`. You can switch Wine runners under **Option → Runner**.

## Guard compatibility

| Guard | Status | Notes |
| --- | --- | --- |
| KGuardEDGE | Working | Wine + DXVK + `sro-injector` |
| MaxiGuard | Working | Character select and in-game 3D verified, using `wine-sro-custom` |

## Features

- **Native launcher:** a lightweight X11 window with server display, patch progress bar and `.exe` picker.
- **Automatic analysis:** detects guards, packers and installers from the executable.
- **Automatic setup:** prefix, fonts, ClearType, `dxvk.conf` and hardware identity are prepared for you.
- **GPU detection:** NVIDIA, AMD and Intel, preferring the dedicated GPU on hybrid systems.
- **Bots and multiple clients:** `mBot`, `phBot` and `sBot` share the game's Wine session.
- **Limited scope:** only Silkroad clients, bots and installers are handled; other `.exe` files go to system Wine.

## Troubleshooting

- **The menu entry is duplicated or opens an old version:** remove `silkroad-linux-runtime.desktop` and `sro-router.desktop` from `~/.local/share/applications/`. These can be left over from an AppImage or script install.
- **The window does not open on Wayland:** install XWayland (`xorg-xwayland` on Arch).
- **Vulkan errors:** install the Vulkan driver for your GPU (`vulkan-radeon`, `vulkan-intel` or `nvidia-utils` on Arch).
- **The file picker does not open:** install `zenity` or `kdialog`.

## Architecture

```text
sro-launcher (native X11 window)          double-clicked .exe
        |                                          |
        |                                     sro-router ---> system wine (other .exe)
        v                                          v
   sro-core    (detector, PE parser, guard analyzer, config)
        |
        v
   sro-runtime (GPU, provisioner, prefix, MaxiGuard, DXVK, session)
        |--> sro-splash        (progress window, JSON over stdin)
        '--> sro-injector.exe  (32-bit mutex and DLL loader, under Wine)
```

| Crate | Purpose |
| --- | --- |
| [`sro-core`](crates/sro-core) | Detection, PE analysis, config, errors, IPC protocol |
| [`sro-launcher`](crates/sro-launcher) | X11 launcher and desktop integration |
| [`sro-router`](crates/sro-router) | `.exe` routing and MIME integration |
| [`sro-runtime`](crates/sro-runtime) | Wine, DXVK, prefix and session management |
| [`sro-splash`](crates/sro-splash) | Splash screen |
| [`sro-injector`](crates/sro-injector) | 32-bit Windows guard loader |

## Building from source

You need Rust, the `i686-pc-windows-gnu` target and MinGW-w64.

```bash
# Debian / Ubuntu / Mint
sudo apt install mingw-w64 wine wine32 vulkan-tools
rustup target add i686-pc-windows-gnu

# Arch
sudo pacman -S --needed rustup mingw-w64-gcc wine
rustup default stable
rustup target add i686-pc-windows-gnu
```

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p sro-launcher -p sro-runtime -p sro-router -p sro-splash
cargo build --release -p sro-injector --target i686-pc-windows-gnu
```

Pushing a `v*` tag that matches the version in `Cargo.toml` runs the [release workflow](.github/workflows/release.yml). It verifies the package on Arch Linux before publishing, and attaches a `PKGBUILD` with the correct checksum for the AUR.

## Roadmap

Planned:

- PK2 path compatibility for WPF/.NET server launchers
- A permanent fix for the Turkish Q `ı` inventory key without switching the host keymap
- An automated, verified font fetcher

## License

MIT, see [LICENSE](LICENSE). Launcher skin assets are by JellyBitz, also [MIT](crates/sro-launcher/assets/LICENSE-JellyBitz-SilkroadLauncher.txt). Developed by **DeveloperNatanz**.
