Name:           silkroad-linux-runtime
Version:        1.0.1
Release:        1%{?dist}
Summary:        Plug-and-play Silkroad Online compatibility layer and native launcher for Linux

License:        MIT
URL:            https://github.com/halillcam/silkroad-linux-runtime
Source0:        %{url}/archive/refs/tags/v%{version}/%{name}-%{version}.tar.gz

ExclusiveArch:  x86_64

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  mingw32-gcc

Requires:       wine
Requires:       vulkan-loader
Recommends:     vulkan-tools
Recommends:     mesa-vulkan-drivers
Recommends:     zenity
Recommends:     desktop-file-utils
Recommends:     xdg-utils

%description
Lightweight native Rust Silkroad Online launcher, .pk2/bot MIME router,
DXVK/MaxiGuard/KGuardEDGE Wine runtime, splash UI, and 32-bit guard injector
for Linux distributions.

%prep
%autosetup -n %{name}-%{version}

%build
cargo build --release -p sro-launcher -p sro-runtime -p sro-router -p sro-splash
cargo build --release -p sro-injector --target i686-pc-windows-gnu

%check
cargo test --workspace

%install
install -Dm0755 target/release/sro-launcher %{buildroot}%{_bindir}/sro-launcher
install -Dm0755 target/release/sro-runtime  %{buildroot}%{_bindir}/sro-runtime
install -Dm0755 target/release/sro-router   %{buildroot}%{_bindir}/sro-router
install -Dm0755 target/release/sro-splash   %{buildroot}%{_bindir}/sro-splash

install -Dm0644 target/i686-pc-windows-gnu/release/sro-injector.exe \
    %{buildroot}%{_datadir}/%{name}/sro-injector.exe

install -Dm0644 crates/sro-launcher/assets/app_icon.png \
    %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/%{name}.png

install -Dm0644 packaging/linux/silkroad-linux-runtime.appdata.xml \
    %{buildroot}%{_datadir}/metainfo/%{name}.appdata.xml

mkdir -p %{buildroot}%{_datadir}/applications
cat > %{buildroot}%{_datadir}/applications/%{name}.desktop <<'EOF'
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

cat > %{buildroot}%{_datadir}/applications/sro-router.desktop <<'EOF'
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

install -Dm0644 LICENSE %{buildroot}%{_licensedir}/%{name}/LICENSE
install -Dm0644 crates/sro-launcher/assets/LICENSE-JellyBitz-SilkroadLauncher.txt \
    %{buildroot}%{_licensedir}/%{name}/LICENSE-JellyBitz-SilkroadLauncher.txt

%post
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q %{_datadir}/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -f -t %{_datadir}/icons/hicolor || true
fi

%postun
if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database -q %{_datadir}/applications || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -q -f -t %{_datadir}/icons/hicolor || true
fi

%files
%license LICENSE crates/sro-launcher/assets/LICENSE-JellyBitz-SilkroadLauncher.txt
%{_bindir}/sro-launcher
%{_bindir}/sro-runtime
%{_bindir}/sro-router
%{_bindir}/sro-splash
%{_datadir}/%{name}/sro-injector.exe
%{_datadir}/icons/hicolor/256x256/apps/%{name}.png
%{_datadir}/applications/%{name}.desktop
%{_datadir}/applications/sro-router.desktop
%{_datadir}/metainfo/%{name}.appdata.xml

%changelog
* Thu Dec 24 2026 DeveloperNatanz <https://github.com/halillcam/silkroad-linux-runtime> - 1.0.0-1
- Release v1.0.0 universal Linux packaging
