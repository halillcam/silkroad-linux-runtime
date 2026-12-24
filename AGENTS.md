# AGENTS.md — sro-linux-runtime

Rust-based plug-and-play Silkroad Online compatibility layer for all Linux distros (Debian, Ubuntu, Mint, Arch, Fedora).

## Core Architecture Rules
- **Scope Isolation**: Target only Silkroad clients (`.pk2` folder signature: `Media.pk2`, `Data.pk2`, `sro_client.exe`) and bots (`mBot`, `phBot`, `sBot`). Never intercept unrelated `.exe` files; pass them to system default `wine`.
- **Zero Background Overhead**: Native Rust binaries (`sro-router`, `sro-runtime`) keep RAM 5–12 MB. Sleep on `waitpid` (0% CPU) after game launch.
- **Shared Base Prefix**: Keep single read-only template (`~/.local/share/sro-runtime/base-prefix`) with core DLLs (`d3dx9_43`, `vcrun`, `.NET`). Isolate only per-server registry/user data.
- **DXVK & Universal GPU**: Force DXVK over WineD3D (`WINEDLLOVERRIDES="d3d9=n,b"`). Auto-generate `dxvk.conf` (`dxvk.enableGraphicsPipelineLibrary = True`, CPU-scaled `dxvk.numCompilerThreads`). Auto-detect NVIDIA (`0x10de`), AMD (`0x1002`), Intel (`0x8086`); prefer dGPU (`DRI_PRIME=1` / `DXVK_FILTER_DEVICE_NAME`).
- **Multi-Client & Bot Bridge**: Share active `WINEPREFIX` and `WINESERVER` socket via `/tmp/sro-runtime-session.lock`. Bots join same virtual memory and `127.0.0.1` network. Apply `DXVK_FRAME_RATE=15` for clientless/low-resource mode. Auto-enable `WINEFSYNC=1` or fallback `WINEESYNC=1`.
- **Distro-Independent Paths**: Never hardcode distro-specific library paths. Resolve dynamically via `PATH`, XDG dirs, and `/etc/os-release`.
- **UI Budget**: `sro-splash` uses pure Rust native UI (`egui/eframe` or `slint`), < 15 MB RAM, Unix Domain Socket IPC, auto-close on game window ready.

## Workspace Layout
- `Cargo.toml` — Workspace root (`resolver = "2"`, shared `anyhow`, `thiserror`, `tracing`, `tracing-subscriber`)
- `.cargo/config.toml` — 32-bit Windows cross-compile config (`i686-pc-windows-gnu`, `i686-w64-mingw32-gcc`)
- `crates/sro-core` — Shared types, errors (`thiserror`), logging (`tracing`), signature scanner, distro/GPU detector
- `crates/sro-router` — `.exe` filter and XDG MIME router (Linux)
- `crates/sro-runtime` — Wine/Proton, DXVK, Prefix, Bot Bridge manager (Linux)
- `crates/sro-splash` — Lightweight Silkroad splash UI (Linux)
- `crates/sro-injector` — 32-bit (`i686`) Windows Mutex & Guard DLL loader (`.exe`)
- `docs/sro-linux-runtime-mimari-ve-faz-plani.docx` — Full architecture and 6-phase plan

## Build & Verification Commands
```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cargo build -p sro-injector --target i686-pc-windows-gnu
wine target/i686-pc-windows-gnu/debug/sro-injector.exe --version
```

## Phase Order (Strict)
1. **FAZ 1**: Workspace scaffold, cross-compile (`i686-pc-windows-gnu`), `tracing`, `anyhow`/`thiserror`, baseline unit tests.
2. **FAZ 2**: `.pk2`/bot signature filter (`sro-core`/`sro-router`), system `wine` fallback, XDG MIME integration.
3. **FAZ 3**: GPU vendor detection, shared base prefix, DLL setup, `dxvk.conf` generation (`sro-runtime`).
4. **FAZ 4**: Native Rust splash UI + Unix Domain Socket IPC (`sro-splash`).
5. **FAZ 5**: 32-bit Mutex + `CREATE_SUSPENDED` Guard DLL injection (`sro-injector`), shared wineserver lock, bot bridge, clientless protection.
6. **FAZ 6**: Iconic Silkroad launcher (`sro-launcher` — Stitch MCP design + pure Rust native UI, patch loading bar), 2-layer PE/DLL & guard/installer analyzer (`sro-core`), automated MaxiGuard/font/disk/ACPI/DXVK prefix setup, Turkish Q `ı`/`I` Inventory fix.
7. **FAZ 7**: Universal packaging (`.deb`, `PKGBUILD`, `.rpm`, AppImage, `install.sh`), CI/CD, docs.

## QA Audit Criteria (All 5 Mandatory)
1. Intercepts only Silkroad clients and bots?
2. Zero RAM/CPU leaks?
3. Multi-client/clientless and bots share same `wineserver`?
4. Universal Linux standards used (no hardcoded distro paths)?
5. Complete unit tests passing?

## Git Release Workflow
- After phase complete and all tests pass (`cargo test --workspace`, `clippy` 0 warnings), auto-commit changes with clear Conventional Commit message (`git commit`) and push (`git push origin main`) to GitHub repo.
