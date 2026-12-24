# sro-linux-runtime

[English](#sro-linux-runtime) | [Türkçe](#türkçe)

Rust-based plug-and-play Silkroad Online compatibility layer and native launcher for Linux (Debian, Ubuntu, Linux Mint, Arch, Fedora, openSUSE).

Developer: **DeveloperNatanz** (`halillcam/silkroad-linux-runtime`)

## Status: `v1.0.0`

- Stable universal Linux release (`v1.0.0`).
- Phases 1–7 implemented and verified (native launcher, PE/DLL analyzer, MaxiGuard/KGuard pipeline, AppImage, `.deb`, `PKGBUILD`, `.rpm`, `install.sh`, CI/CD).

## Guard Compatibility

| Guard / Filter | Status | Notes |
| --- | --- | --- |
| **KGuardEDGE** | Working | Launches and runs on Linux via Wine + DXVK + `sro-injector` |
| **MaxiGuard** | Working | Verified (character select + 3D in-game) via automated NVMe/Storage PnP registry, host ACPI tables (`APIC`/`DSDT`/`FACP`/`MCFG`), core Windows `.ttf` fonts + ClearType, and DXVK GPL |

## Core Features

- **Iconic Native Silkroad Launcher (`sro-launcher`)**: Pure Rust X11 borderless launcher (~13.9 MB RAM) using MIT-licensed `JellyBitz/SilkroadLauncher` `758x473` skin assets. Strict UI/Logic separation (`ui/` vs `controller.rs` + `service.rs` + `state.rs`). Includes `Option`, `Select .exe`, server display, `Exit`, `Start`, dual-track purple patch loading bar, and `--install-desktop` / `--uninstall-desktop`.
- **2-Layer PE/DLL, Guard & Installer Analyzer (`sro-core`)**:
  - Layer 1 (< 50 ms): Static PE Import/Export/section/string scan for `MaxiGuard`, `KGuardEDGE`, rebranded guard DLLs (`GoldenLib.dll` etc.), Anti-VM APIs, GDI/font APIs, high-entropy packers (VMProtect/Themida/UPX), and standalone `.exe` installers (NSIS/InnoSetup/SFX).
  - Layer 2: Safe full compatibility profile fallback for packed guards + Wine `loaddll` missing DLL parser.
- **Automated MaxiGuard/KGuard Prefix Pipeline (`sro-runtime`)**: Dynamic host hardware identity (`/sys/class/dmi/id/*`, `/proc/cpuinfo`, `lsblk`, GPU vendor), ACPI table bridge, 15 core Windows `.ttf` slots + ClearType + CP1254, shared base prefix (`~/.local/share/silkroad-linux-runtime/base-prefix`) with per-server isolation.
- **Scope Isolation**: Intercepts only Silkroad clients (`.pk2` folder signature) and bots (`mBot`, `phBot`, `sBot`). Passes unrelated `.exe` files untouched to system `wine`.
- **Universal GPU & DXVK**: Auto-detects NVIDIA (`0x10de`), AMD (`0x1002`), Intel (`0x8086`), prioritizes dGPU (`DRI_PRIME=1`, `DXVK_FILTER_DEVICE_NAME`), enforces DXVK (`WINEDLLOVERRIDES="d3d9=n,b"`) and generates `dxvk.conf` (`dxvk.enableGraphicsPipelineLibrary = True`, `dxvk.numCompilerThreads = nproc/2`).
- **32-Bit Guard Injector & Shared Session Bot Bridge**: Cross-compiled `i686` Windows `sro-injector.exe` handles mutexes + `CREATE_SUSPENDED` DLL injection. Shares active `WINEPREFIX` and `wineserver` session so bots connect over `127.0.0.1` and shared memory.

## Architecture

```text
User opens [sro-launcher] (758x473 native X11) OR double-clicks .exe ([sro-router])
        |
        v
  [sro-core] (detector.rs + pe.rs + analyzer.rs + config.rs)
        |
        +--- TargetKind::OtherWindowsApp ---> System `wine` (passthrough)
        |
        +--- TargetKind::SilkroadClient / SilkroadBot / Standalone Installer
                    |
                    v
              [sro-runtime]
               |-- gpu.rs          (DRM/Vulkan GPU detect, dGPU select)
               |-- provisioner.rs  (Wine/DXVK availability & auto-setup)
               |-- maxiguard.rs    (Dynamic lsblk PnP, ACPI bridge, 15 core fonts)
               |-- prefix.rs       (Shared base prefix, dynamic host DMI, CP1254)
               |-- dxvk.rs         (dxvk.conf generation & DLL overrides)
               |-- installer.rs    (Standalone .exe installer runner & profile registration)
               |-- keyboard.rs     (Keyboard layout handling)
               |-- session.rs      (Shared wineserver lock, bot bridge, clientless rules)
               |-- splash.rs  ---> [sro-splash] (Pure Rust X11 UI via stdin JSON IPC)
               |-- injector.rs --> [sro-injector.exe] (32-bit Win32 Mutex & DLL loader)
```

### Workspace Crates

- `crates/sro-core` — Shared errors (`thiserror`), logging (`tracing`), `.pk2`/bot detector, zero-dependency PE parser, 2-layer guard/packer/installer analyzer, profile config, splash IPC JSON protocol.
- `crates/sro-launcher` — Native Rust X11 Silkroad launcher (~13.9 MB RAM), strict UI/Logic separation, desktop shortcut/icon installer.
- `crates/sro-router` — `.exe` filter, system `wine` passthrough, XDG desktop/MIME installer.
- `crates/sro-runtime` — Hardware/GPU detector, MaxiGuard/DXVK/prefix automation, installer handler, runtime provisioner, session/bot bridge, process launcher.
- `crates/sro-splash` — Ultra-lightweight native Linux splash screen.
- `crates/sro-injector` — 32-bit Windows (`i686-pc-windows-gnu`) binary using raw Win32 `kernel32.dll` FFI (`CreateMutexA`, `CreateProcessA`, `VirtualAllocEx`, `WriteProcessMemory`, `CreateRemoteThread`, `LoadLibraryA`, `ResumeThread`).

## Technologies Used

- **Language & Toolchain**: Rust (Edition 2021, Cargo Workspace `resolver = "2"`), `rustup`, `clippy`.
- **Cross-Compilation**: `i686-pc-windows-gnu` target with `mingw-w64` (`i686-w64-mingw32-gcc`).
- **Rust Dependencies (Minimal)**: `anyhow`, `thiserror`, `tracing`, `tracing-subscriber`, `png` (no Electron, no WebKit, no heavy GUI frameworks).
- **Graphics & Compatibility**: Wine / Wine32 (WoW64), DXVK (DirectX 9 -> Vulkan), Vulkan (`vulkaninfo`, `/sys/class/drm`), Fsync/Esync.
- **Linux Desktop & UI**: Pure Rust X11 protocol backend, XDG Desktop Entry & `xdg-mime` standards.
- **Windows Interop**: Direct Win32 FFI (`kernel32.dll`) for 32-bit mutex creation and suspended-process DLL injection.

## Install

### AppImage (all distros)

Download `SilkroadLinuxRuntime-x86_64.AppImage` from [GitHub Releases](https://github.com/halillcam/silkroad-linux-runtime/releases):

```bash
chmod +x SilkroadLinuxRuntime-x86_64.AppImage
./SilkroadLinuxRuntime-x86_64.AppImage
```

- Pass `.exe` path to route through `sro-router` (`./SilkroadLinuxRuntime-x86_64.AppImage /path/to/Silkroad.exe`).
- Build locally: `./packaging/appimage/build-appimage.sh`.

### Universal Installer (`apt`, `pacman`, `dnf`, `zypper`)

```bash
./scripts/install.sh --check
./scripts/install.sh --install-deps
./scripts/install.sh --uninstall
```

- Auto-detects Debian/Ubuntu/Mint (`apt`), Arch/Manjaro/EndeavourOS (`pacman`), Fedora/RHEL (`dnf`), openSUSE (`zypper`).
- Installs `sro-launcher`, `sro-runtime`, `sro-router`, `sro-splash`, `sro-injector.exe` to `~/.local/bin` (or `/usr/local/bin` with `--system`).

### Distro Packages

- Debian/Ubuntu/Mint: `./packaging/deb/build-deb.sh` (`packaging/deb/control`)
- Arch Linux / AUR: `packaging/arch/PKGBUILD`
- Fedora / RPM: `packaging/rpm/sro-linux-runtime.spec`

## Build & Verification

Prerequisites on Debian/Ubuntu/Linux Mint:
```bash
sudo apt update && sudo apt install -y mingw-w64 wine wine32 vulkan-tools
rustup target add i686-pc-windows-gnu
```

Build and test:
```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build --release -p sro-launcher -p sro-runtime -p sro-router -p sro-splash
cargo build -p sro-injector --target i686-pc-windows-gnu
```

Install desktop launcher shortcut:
```bash
./target/release/sro-launcher --install-desktop
```

## Roadmap

- **Phase 1 (Done)**: Cargo workspace, `i686-pc-windows-gnu` cross-compile, `tracing`/`thiserror`/`anyhow`, baseline tests.
- **Phase 2 (Done)**: `.pk2`/bot detector, `sro-router` Wine fallback, XDG desktop/MIME integration.
- **Phase 3 & 3.5 (Done)**: GPU detection, shared base prefix, DXVK config, runtime provisioner.
- **Phase 4 (Done)**: Pure Rust X11 Silkroad splash UI + stdin JSON IPC.
- **Phase 5 (Done)**: 32-bit Win32 `sro-injector`, shared `wineserver` session & bot bridge, CP1254 Turkish font support, MaxiGuard VM & font crash fix.
- **Phase 6 (Done)**: Native Rust `sro-launcher`, 2-layer PE/DLL & guard/installer analyzer, automated MaxiGuard/font/disk/ACPI/DXVK prefix pipeline.
- **Phase 7 (Done)**: Universal Linux packaging (`AppImage`, `.deb`, `PKGBUILD`, `.rpm`, `scripts/install.sh`), GitHub Actions CI/CD (`ci.yml`, `release.yml`).
- **Phase 8 (Planned)**: WPF/.NET server launcher PK2 path compatibility, permanent Turkish Q `ı` -> Inventory fix without host keymap switch, automated verified font fetcher.

## License

MIT — see [LICENSE](LICENSE). Launcher skin assets by JellyBitz (`crates/sro-launcher/assets/LICENSE-JellyBitz-SilkroadLauncher.txt`, MIT).

---

## Türkçe

Linux (Debian, Ubuntu, Linux Mint, Arch, Manjaro, Fedora, openSUSE) için saf Rust Silkroad Online uyumluluk katmanı ve yerel launcher (`v1.0.0`).

### Öne Çıkanlar

- **Guard uyumluluğu**: **KGuardEDGE** ve **MaxiGuard** doğrulandı (dinamik disk PnP, ACPI köprüsü, 15 temel Windows `.ttf` font + ClearType, DXVK GPL).
- **Yerel Silkroad Launcher (`sro-launcher`)**: Saf Rust X11 arayüz (~13.9 MB RAM), `Option`, `Select .exe`, sunucu seçimi, mor yükleme çubuğu; oyun başlayınca otomatik kapanır.
- **Kapsam izolasyonu**: Yalnız Silkroad (`.pk2`) istemcilerini ve botları (`mBot`, `phBot`, `sBot`) yakalar; diğer `.exe` dosyalarını sistem `wine` ikilisine bırakır.
- **Evrensel GPU ve DXVK**: NVIDIA/AMD/Intel otomatik algılar, hibrit sistemde dGPU seçer, `dxvk.conf` otomatik üretir.
- **Bot köprüsü ve 32-bit injector**: Çoklu istemci ve botlar aynı `WINEPREFIX` ve `wineserver` oturumunu paylaşır; 32-bit `sro-injector.exe` Guard DLL yükler.

### Kurulum

**AppImage (tüm dağıtımlar — önerilen)**:
[GitHub Releases](https://github.com/halillcam/silkroad-linux-runtime/releases) sayfasından `SilkroadLinuxRuntime-x86_64.AppImage` indir:
```bash
chmod +x SilkroadLinuxRuntime-x86_64.AppImage
./SilkroadLinuxRuntime-x86_64.AppImage
```

**Evrensel kurulum betiği (`apt`, `pacman`, `dnf`, `zypper`)**:
```bash
./scripts/install.sh --check
./scripts/install.sh --install-deps
./scripts/install.sh --uninstall
```
- Eksik `wine`, `wine32`, 32-bit Vulkan, `vulkan-tools` ve `zenity` paketlerini kurar.
- İkilileri `~/.local/bin` (veya `--system` ile `/usr/local/bin`) altına kurar; uygulama menüsü ve masaüstü kısayolunu ekler.

**Dağıtım paketleri**:
- Debian/Ubuntu/Mint: `sudo apt install ./silkroad-linux-runtime_1.0.0_amd64.deb`
- Arch Linux / AUR: `packaging/arch/PKGBUILD`
- Fedora / RPM: `packaging/rpm/sro-linux-runtime.spec`
