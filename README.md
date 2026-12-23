# sro-linux-runtime

Rust-based plug-and-play Silkroad Online compatibility layer for Linux (Debian, Ubuntu, Linux Mint, Arch, Fedora).

## Status: Alpha (`v0.1.0-alpha`)

- Project is in early **Alpha** stage.
- Phases 1–5 implemented and verified; Phase 6 (distro packaging: `.deb`, `PKGBUILD`, `.rpm`, AppImage, `install.sh`, CI/CD) pending.
- Breaking changes, bugs, and missing server/guard edge cases expected.

## Guard Compatibility

| Guard / Filter | Status | Notes |
| --- | --- | --- |
| **KGuardEDGE** | Working | Launches and runs on Linux via Wine + DXVK + `sro-injector` |
| **MaxiGuard** | Working | Verified on MaxiGuard server (character select + 3D in-game) via custom WoW64 Wine (NVMe `mountmgr.sys` + host ACPI `ntdll` patches), Storage PnP registry, core Windows `.ttf` fonts, and DXVK GPL |

## Core Features

- **Scope Isolation**: Intercepts only Silkroad clients (`.pk2` folder signature: `Media.pk2`, `Data.pk2`, `sro_client.exe`) and bots (`mBot`, `phBot`, `sBot`). Passes all other `.exe` files untouched to system `wine`.
- **Zero Background Overhead**: Native Rust binaries; sleeps on `waitpid` (0% CPU) after game launch.
- **Universal GPU & DXVK**: Detects NVIDIA (`0x10de`), AMD (`0x1002`), Intel (`0x8086`) via `/sys/class/drm` and `vulkaninfo`. Prioritizes dGPU (`DRI_PRIME=1`, `DXVK_FILTER_DEVICE_NAME`). Forces DXVK (`WINEDLLOVERRIDES="d3d9=n,b"`) and generates `dxvk.conf` (`dxvk.enableGraphicsPipelineLibrary = True`, CPU-scaled `dxvk.numCompilerThreads`).
- **Shared Base Prefix**: Maintains shared template under `~/.local/share/silkroad-linux-runtime/base-prefix` with per-server lightweight isolation and CP1254 Turkish font support.
- **Native Splash UI**: Pure Rust X11 splash window with stdin JSON IPC; auto-closes when game starts; skips automatically in headless mode.
- **32-Bit Guard Injector & Bot Bridge**: Cross-compiled `i686` Windows `sro-injector.exe` creates Silkroad mutexes, launches client in `CREATE_SUSPENDED` mode, injects DLLs via `LoadLibraryA`, and resumes main thread. Shares active `WINEPREFIX` and `wineserver` session so bots connect over `127.0.0.1` and shared memory; applies clientless/low-resource limits (`DXVK_FRAME_RATE=15`, `WINEFSYNC`/`WINEESYNC`).

## Architecture

```text
User double-clicks .exe (XDG MIME)
        |
        v
  [sro-router] ---> uses [sro-core] (detector.rs + pe.rs)
        |
        +--- TargetKind::OtherWindowsApp ---> System `wine` (passthrough)
        |
        +--- TargetKind::SilkroadClient / SilkroadBot
                    |
                    v
              [sro-runtime]
               |-- gpu.rs          (DRM/Vulkan GPU detect, dGPU select)
               |-- provisioner.rs  (Wine/DXVK availability & auto-setup)
               |-- prefix.rs       (Shared base prefix, server isolation, CP1254 fonts)
               |-- dxvk.rs         (dxvk.conf generation & DLL overrides)
               |-- session.rs      (Shared wineserver lock, bot bridge, clientless rules)
               |-- splash.rs  ---> [sro-splash] (Pure Rust X11 UI via stdin JSON IPC)
               |-- injector.rs --> [sro-injector.exe] (32-bit Win32 Mutex & DLL loader)
```

### Workspace Crates

- `crates/sro-core` — Shared error types (`thiserror`), structured logging (`tracing`), `.pk2`/bot signature detector (`detector.rs`), zero-dependency PE header parser (`pe.rs`), splash IPC JSON protocol (`splash_ipc.rs`).
- `crates/sro-router` — `.exe` filter, system `wine` passthrough, XDG desktop/MIME installer (`--install-desktop`, `--uninstall-desktop`).
- `crates/sro-runtime` — Hardware/GPU detector, DXVK/prefix automation, runtime provisioner, session/bot bridge, process launcher.
- `crates/sro-splash` — Ultra-lightweight native Linux splash screen (`x11_backend.rs`, `theme.rs`).
- `crates/sro-injector` — 32-bit Windows (`i686-pc-windows-gnu`) binary using raw Win32 `kernel32.dll` FFI (`CreateMutexA`, `CreateProcessA`, `VirtualAllocEx`, `WriteProcessMemory`, `CreateRemoteThread`, `LoadLibraryA`, `ResumeThread`).

## Technologies Used

- **Language & Toolchain**: Rust (Edition 2021, Cargo Workspace `resolver = "2"`), `rustup`, `clippy`.
- **Cross-Compilation**: `i686-pc-windows-gnu` target with `mingw-w64` (`i686-w64-mingw32-gcc`).
- **Rust Dependencies (Minimal)**: `anyhow`, `thiserror`, `tracing`, `tracing-subscriber` (no heavy frameworks, no WebKit/Electron).
- **Graphics & Compatibility**: Wine / Wine32, DXVK (DirectX 9 -> Vulkan), Vulkan (`vulkaninfo`, `/sys/class/drm`), Fsync/Esync.
- **Linux Desktop & UI**: Native X11 protocol backend (pure Rust), XDG Desktop Entry & `xdg-mime` standards.
- **Windows Interop**: Direct Win32 FFI (`kernel32.dll`) for 32-bit mutex creation and suspended-process DLL injection.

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
cargo build --workspace
cargo build -p sro-injector --target i686-pc-windows-gnu
wine target/i686-pc-windows-gnu/debug/sro-injector.exe --version
```

## Roadmap

- **Phase 1 (Done)**: Cargo workspace, `i686-pc-windows-gnu` cross-compile, `tracing`/`thiserror`/`anyhow`, baseline tests.
- **Phase 2 (Done)**: `.pk2`/bot detector, `sro-router` Wine fallback, XDG desktop/MIME integration.
- **Phase 3 & 3.5 (Done)**: GPU detection, shared base prefix, DXVK config, runtime provisioner.
- **Phase 4 (Done)**: Pure Rust X11 Silkroad splash UI + stdin JSON IPC.
- **Phase 5 (Done)**: 32-bit Win32 `sro-injector`, shared `wineserver` session & bot bridge, CP1254 Turkish font support, MaxiGuard VM & font crash fix.
- **Next / Phase 6 (Pending)**: Turkish Q keyboard `ı`/`I` Inventory fix, `sro-launcher` (guard/custom DLL detection, client/bot mode selection, single-`.exe` installer handling, automated MaxiGuard font/disk/ACPI/DXVK prefix setup), universal packaging (`.deb`, `PKGBUILD`, `.rpm`, AppImage, `install.sh`), GitHub Actions CI/CD.

## License

MIT — see [LICENSE](LICENSE).
