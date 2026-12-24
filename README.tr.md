# sro-linux-runtime

[English](README.md) | **Türkçe**

Silkroad Online’ı Linux’ta oynayın. Rust ile yazılmış, Wine ve DXVK kullanan bir uyumluluk katmanı ve yerel launcher.

[Sürümler](https://github.com/halillcam/silkroad-linux-runtime/releases) · [Lisans](LICENSE)

[Kurulum](#kurulum) · [Oynama](#private-serverda-oynama) · [Guard uyumluluğu](#guard-uyumluluğu) · [Sorun giderme](#sorun-giderme) · [Derleme](#kaynaktan-derleme)

## Kurulum

### Arch Linux (AUR)

```bash
yay -S silkroad-linux-runtime-bin
```

Hazır ikilileri kurar, hiçbir şey derlenmez. `yay` yerine kendi AUR yardımcınızı kullanabilirsiniz. Paket tarifi [`packaging/arch-bin/PKGBUILD`](packaging/arch-bin/PKGBUILD) dosyasındadır. `multilib` deposu gerekmez.

### AppImage (tüm dağıtımlar)

[Sürümler](https://github.com/halillcam/silkroad-linux-runtime/releases) sayfasından `SilkroadLinuxRuntime-x86_64.AppImage` dosyasını indirin. Wine ve Vulkan sürücüleri kurulu olmalıdır.

```bash
chmod +x SilkroadLinuxRuntime-x86_64.AppImage
./SilkroadLinuxRuntime-x86_64.AppImage
```

### Debian / Ubuntu / Linux Mint

[Sürümler](https://github.com/halillcam/silkroad-linux-runtime/releases) sayfasından `.deb` dosyasını indirip çalıştırın:

```bash
sudo apt install ./silkroad-linux-runtime_*_amd64.deb
```

### Kurulum betiği (apt, pacman, dnf, zypper)

```bash
./scripts/install.sh --check         # eksikleri gösterir, değişiklik yapmaz
./scripts/install.sh --install-deps  # bağımlılıkları ve programı kurar
./scripts/install.sh --uninstall     # kaldırır
```

İkililer `~/.local/bin` altına, `--system` ile `/usr/local/bin` altına kurulur. Fedora kullanıcıları [`RPM spec`](packaging/rpm/sro-linux-runtime.spec) ile de derleyebilir.

## Private server’da oynama

1. Sunucunun istemcisini indirin ve arşivi bir klasöre çıkartın; `Media.pk2` ve `Data.pk2` diskte görünmeli.
2. Uygulama menüsünden **Silkroad Linux Runtime**’ı açın.
3. **Select .exe** ile `Silkroad.exe`, `sro_client.exe` veya `Setup.exe` seçin.
4. **Start**’a basın.

İlk açılışta internet gerekir: yamalı Wine (`wine-sro-custom`) ve DXVK indirilir, ardından prefix hazırlanır. İndirilenler `~/.local/share/silkroad-linux-runtime/` altında tutulur. Wine sürümünü **Option → Runner** menüsünden değiştirebilirsiniz.

## Guard uyumluluğu

| Guard | Durum | Not |
| --- | --- | --- |
| KGuardEDGE | Çalışıyor | Wine + DXVK + `sro-injector` |
| MaxiGuard | Çalışıyor | `wine-sro-custom` ile karakter seçimi ve oyun içi 3D doğrulandı |

## Özellikler

- **Yerel launcher:** sunucu gösterimi, yama ilerleme çubuğu ve `.exe` seçici sunan hafif bir X11 penceresi.
- **Otomatik analiz:** guard, packer ve kurulum dosyalarını çalıştırılabilir dosyadan tanır.
- **Otomatik hazırlık:** prefix, fontlar, ClearType, `dxvk.conf` ve donanım kimliği sizin yerinize ayarlanır.
- **GPU algılama:** NVIDIA, AMD ve Intel; hibrit sistemlerde harici ekran kartı tercih edilir.
- **Bot ve çoklu istemci:** `mBot`, `phBot` ve `sBot` oyunla aynı Wine oturumunu paylaşır.
- **Sınırlı kapsam:** yalnız Silkroad istemcileri, botlar ve kurulum dosyaları işlenir; diğer `.exe` dosyaları sistem Wine’ına gider.

## Sorun giderme

- **Menüde çift kayıt var veya eski sürüm açılıyor:** `~/.local/share/applications/` altındaki `silkroad-linux-runtime.desktop` ve `sro-router.desktop` dosyalarını silin. Bunlar AppImage veya betik kurulumundan kalmış olabilir.
- **Wayland’de pencere açılmıyor:** XWayland kurun (Arch’ta `xorg-xwayland`).
- **Vulkan hataları:** ekran kartınızın Vulkan sürücüsünü kurun (Arch’ta `vulkan-radeon`, `vulkan-intel` veya `nvidia-utils`).
- **Dosya seçici açılmıyor:** `zenity` veya `kdialog` kurun.

## Mimari

```text
sro-launcher (native X11 window)          double-clicked .exe
        |                                          |
        |                                     sro-router ---> sistem wine (diğer .exe)
        v                                          v
   sro-core    (detector, PE parser, guard analyzer, config)
        |
        v
   sro-runtime (GPU, provisioner, prefix, MaxiGuard, DXVK, session)
        |--> sro-splash        (progress window, JSON over stdin)
        '--> sro-injector.exe  (32-bit mutex and DLL loader, under Wine)
```

| Crate | Görevi |
| --- | --- |
| [`sro-core`](crates/sro-core) | Algılama, PE analizi, yapılandırma, hatalar, IPC protokolü |
| [`sro-launcher`](crates/sro-launcher) | X11 launcher ve masaüstü entegrasyonu |
| [`sro-router`](crates/sro-router) | `.exe` yönlendirme ve MIME entegrasyonu |
| [`sro-runtime`](crates/sro-runtime) | Wine, DXVK, prefix ve oturum yönetimi |
| [`sro-splash`](crates/sro-splash) | Açılış ekranı |
| [`sro-injector`](crates/sro-injector) | 32-bit Windows guard yükleyicisi |

## Kaynaktan derleme

Rust, `i686-pc-windows-gnu` hedefi ve MinGW-w64 gerekir.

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

`Cargo.toml` sürümüyle eşleşen bir `v*` etiketi gönderildiğinde [release workflow](.github/workflows/release.yml) çalışır. Yayından önce paketi Arch Linux’ta doğrular ve AUR için doğru checksum’lı `PKGBUILD` ekler.

## Yol haritası

Planlananlar:

- WPF/.NET sunucu launcher’ları için PK2 yol uyumluluğu
- Sistem klavye düzenini değiştirmeden Türkçe Q `ı` envanter tuşu için kalıcı çözüm
- Otomatik ve doğrulamalı font indirici

## Lisans

MIT, bkz. [LICENSE](LICENSE). Launcher görselleri JellyBitz’e aittir ve yine [MIT](crates/sro-launcher/assets/LICENSE-JellyBitz-SilkroadLauncher.txt) lisanslıdır. Geliştirici: **DeveloperNatanz**.
