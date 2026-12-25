<div align="center">

# Silkroad Linux Runtime

**Wine’ı elle kurmakla uğraşmadan Silkroad Online’ı Linux’ta oynayın.**

[![Release](https://img.shields.io/github/v/release/halillcam/silkroad-linux-runtime)](https://github.com/halillcam/silkroad-linux-runtime/releases/latest)
[![CI](https://img.shields.io/github/actions/workflow/status/halillcam/silkroad-linux-runtime/ci.yml?branch=main&label=CI)](https://github.com/halillcam/silkroad-linux-runtime/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue)](LICENSE)
![Platform](https://img.shields.io/badge/platform-Linux%20x86__64-informational)

[English](README.md) · **Türkçe**

<img src="docs/screenshot.png" alt="Linux’ta çalışan yerel Silkroad launcher" width="758">

</div>

Rust ile yazılmış yerel bir launcher ve uyumluluk katmanı. Sunucunuzun `.exe` dosyasını seçip **Start**’a basın; Wine, DXVK, prefix, fontlar ve guard gereksinimleri sizin yerinize hazırlanır.

## Özellikler

- 🎮 **Yerel launcher**, klasik Silkroad görünümüyle. Electron da WebKit de yok.
- 🛡️ **Guard desteği**: KGuardEDGE ve MaxiGuard.
- 🔍 **Otomatik algılama**: guard, packer ve kurulum dosyaları tanınır.
- ⚙️ **Ayar gerektirmez**: her sunucuya ayrı bir Wine prefix’i hazırlanır.
- 🖥️ **Ekran kartı uyumu**: NVIDIA, AMD ve Intel; hibrit laptoplarda harici kart tercih edilir.
- 🤖 **Bot dostu**: mBot, phBot ve sBot oyunla aynı Wine oturumunu paylaşır.

## Kurulum

### Arch Linux

```bash
yay -S silkroad-linux-runtime-bin
```

Hazır ikililer kurulur; derleme ve `multilib` gerekmez. İstediğiniz AUR yardımcısını kullanabilirsiniz.

<details>
<summary><b>Diğer dağıtımlar</b></summary>
<br>

**AppImage**: [Sürümler](https://github.com/halillcam/silkroad-linux-runtime/releases/latest) sayfasından indirin. Wine ve Vulkan sürücüleri kurulu olmalıdır.

```bash
chmod +x silkroad-linux-runtime-*-x86_64.appimage
./silkroad-linux-runtime-*-x86_64.appimage
```

**Debian, Ubuntu, Linux Mint**: [Sürümler](https://github.com/halillcam/silkroad-linux-runtime/releases/latest) sayfasından `.deb` dosyasını indirin.

```bash
sudo apt install ./silkroad-linux-runtime_*_amd64.deb
```

**Kurulum betiği (apt, pacman, dnf, zypper), bu deponun klonu içinden çalıştırılır:**

```bash
./scripts/install.sh --check         # eksikleri raporlar
./scripts/install.sh --install-deps  # bağımlılıkları ve programı kurar
./scripts/install.sh --uninstall     # kaldırır
```

</details>

## Başlarken

1. Sunucunun istemcisini bir klasöre çıkartın; `Media.pk2` ve `Data.pk2` diskte görünmeli.
2. Uygulama menüsünden **Silkroad Linux Runtime**’ı açın.
3. Alt çubuktaki **Select .exe**’ye basıp `Silkroad.exe`, `sro_client.exe` veya sunucunun `Setup.exe` dosyasını seçin.
4. **Start**’a basın.

> [!NOTE]
> İlk açılışta yamalı Wine (yaklaşık 340 MB) ve DXVK indirilir, bu yüzden biraz sürer. Sonraki açılışlarda aynıları kullanılır.

## Komut satırı

Launcher zorunlu değildir; `sro-runtime` istemciyi doğrudan başlatabilir:

```bash
sro-runtime /path/to/Silkroad.exe              # başlat
sro-runtime --dry-run /path/to/Silkroad.exe    # başlatmadan planı göster
sro-runtime --provision                        # yalnız Wine ve DXVK indir
sro-runtime --runner system /path/to/Silkroad.exe   # kendi Wine’ını kullan
```

| Seçenek | Etkisi |
| --- | --- |
| `--fullscreen`, `--windowed` | Görüntü modu |
| `--virtual-desktop <GxY\|auto>` | Wine sanal masaüstünde çalıştırır |
| `--clientless` | Botlar için düşük kaynak modu |
| `--runner <ad\|system\|auto>` | Wine sürümünü seçer |
| `--tr-kbd <mod>` | Türkçe Q klavye düzeltmesi: `auto`, `en-us`, `us-keymap`, `tr-locale`, `off` |
| `--direct-client` | İstemciyi `sro-injector` ile başlatır |
| `--dll <yol>` | Ek DLL yükler (`--direct-client` açılır) |
| `--no-splash` | Açılış ekranını gizler |

<details>
<summary><b>Ortam değişkenleri</b></summary>
<br>

| Değişken | Etkisi |
| --- | --- |
| `SRO_RUNNER` | `--runner` ile aynı |
| `SRO_FULLSCREEN=1` | Tam ekrana zorlar |
| `SRO_VIRTUAL_DESKTOP` | `--virtual-desktop` ile aynı |
| `SRO_CLIENTLESS=1` | `--clientless` ile aynı |
| `SRO_TR_KEYBOARD_FIX` | `--tr-kbd` ile aynı değerler |
| `SRO_DXVK_PATH` | Yerel bir DXVK sürümü kullanır |
| `SRO_ENABLE_WINETRICKS=1` | Ek DLL’leri winetricks ile de kurar |
| `RUST_LOG=debug` | Ayrıntılı günlük |

Wine sürümleri, DXVK ve prefix’ler `~/.local/share/silkroad-linux-runtime/` (veya `$XDG_DATA_HOME` altında) tutulur.

</details>

## Uyumluluk

| Guard | Durum | Not |
| --- | :---: | --- |
| KGuardEDGE | ✅ | Wine, DXVK ve `sro-injector` |
| MaxiGuard | ✅ | `wine-sro-custom` ile karakter seçimi ve oyun içi 3D doğrulandı |

Private server’lar birbirinden farklıdır; belirli bir sunucu yine de farklı davranabilir. x86_64 Linux, Vulkan destekli ekran kartı ve X11 veya XWayland gerekir.

## Sorun giderme

| Sorun | Çözüm |
| --- | --- |
| Wayland’de pencere açılmıyor | XWayland kurun (Arch’ta `xorg-xwayland`) |
| Vulkan hataları | Ekran kartınızın sürücüsünü kurun (`vulkan-radeon`, `vulkan-intel` veya `nvidia-utils`) |
| Dosya seçici açılmıyor | `zenity` veya `kdialog` kurun |
| Menüde çift ya da eski kayıt | `~/.local/share/applications/` altındaki `silkroad-linux-runtime.desktop` ve `sro-router.desktop` dosyalarını silin |

Sorun sürüyorsa dağıtımınızı, ekran kartınızı, sunucu adını ve `RUST_LOG=debug` ile aldığınız çıktıyı ekleyerek [issue açın](https://github.com/halillcam/silkroad-linux-runtime/issues).

### ACPI tabloları (MaxiGuard)

MaxiGuard, makinede sanal makine belirtisi arar. Bu yüzden runtime, ana sistemin ACPI tablolarını (`APIC`, `DSDT`, `FACP`, `MCFG`) Wine’a aktarır. Linux bu tabloları yalnızca root’un okumasına izin verir. Tablolar kopyalanana kadar runtime `host ACPI tables require elevated read permission` uyarısını verir, launcher da `ACPI needs sudo bridge` yazar.

Tabloları bir kez kopyalayıp launcher’ı yeniden başlatın:

```bash
mkdir -p "$HOME/.local/share/silkroad-linux-runtime/acpi"
sudo install -m 600 -o "$USER" \
  /sys/firmware/acpi/tables/{APIC,DSDT,FACP,MCFG} \
  "$HOME/.local/share/silkroad-linux-runtime/acpi/"
```

Runtime sonraki çalıştırmalarda bu kopyaları kullanır ve kendisi root yetkisi istemez. `XDG_DATA_HOME` tanımlıysa `$HOME/.local/share` yerine onu kullanın. Aygıt yazılımı (BIOS) güncellemesinden sonra veya başka bir makineye geçince adımı tekrarlayın. Dosyalar bu bilgisayarın donanımını tanımladığı için paylaşmayın.

## Nasıl çalışır

```mermaid
flowchart LR
    L[sro-launcher] --> R[sro-runtime]
    E([.exe]) --> O[sro-router]
    O -->|Silkroad| R
    O -->|diğer .exe| W[system wine]
    R --> S[sro-splash]
    R --> I[sro-injector.exe]
    R --> G[Wine + DXVK]
    I --> G
```

| Crate | Görevi |
| --- | --- |
| [`sro-launcher`](crates/sro-launcher) | X11 launcher ve masaüstü entegrasyonu |
| [`sro-runtime`](crates/sro-runtime) | Wine, DXVK, prefix ve oturum yönetimi |
| [`sro-router`](crates/sro-router) | `.exe` dosyalarını yönlendirir |
| [`sro-core`](crates/sro-core) | Algılama, PE analizi, yapılandırma |
| [`sro-splash`](crates/sro-splash) | Açılış ekranı |
| [`sro-injector`](crates/sro-injector) | 32-bit Windows DLL yükleyicisi |

## Geliştirme

Rust (rustup ile) ve MinGW-w64 gerekir.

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

Pull request’lere açığız; testlerin ve clippy’nin geçtiğinden emin olun. `Cargo.toml` ile eşleşen bir `v*` etiketi gönderildiğinde [release workflow](.github/workflows/release.yml) çalışır ve yayından önce paketi Arch Linux’ta doğrular.

## Geliştiriciler ve Katkıda Bulunanlar

- [DeveloperNatanz](https://github.com/halillcam): ana geliştirici
- [fr0stb1rd](https://fr0stb1rd.gitlab.io) ([@leylabuyuk](https://github.com/leylabuyuk)): Arch Linux paketi, AppStream/CI iyileştirmeleri ve dokümantasyon

## Lisans

[MIT](LICENSE), **DeveloperNatanz**. Launcher görselleri JellyBitz/SilkroadLauncher projesindendir ([MIT](crates/sro-launcher/assets/LICENSE-JellyBitz-SilkroadLauncher.txt)).

Bu, resmî olmayan bir topluluk projesidir; Joymax ile bağlantılı değildir ve onun tarafından desteklenmez. Silkroad Online ve görselleri hak sahiplerine aittir.
