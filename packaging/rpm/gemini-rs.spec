Name:           gemini-rs
Version:        0.1.2
Release:        1%{?dist}
Summary:        100% Rust desktop client & hardware-aware launcher for Google Gemini

License:        MIT
URL:            https://github.com/JoaoZaokk/gemini-rs
Source0:        gemini-rs
Source1:        gemini-rs.desktop
Source2:        gemini-rs.svg
Source3:        LICENSE
Source4:        gemini-rs.png

AutoReqProv:    no
Suggests:       google-chrome-stable
Suggests:       chromium
Suggests:       microsoft-edge-stable
Suggests:       brave-browser

%description
gemini-rs is a 100% Rust desktop client and hardware-aware launcher for Google
Gemini (https://gemini.google.com/app). It detects CPU/RAM/VRAM/PSI hardware
tiers, runs system Chromium browsers in honest --app= mode (or optional CEF),
enforces single-instance Unix socket IPC, and supports tray & Wayland global
shortcuts. Built for universal x86_64 baseline portability (zero AVX-512).

%prep
cp -p %{SOURCE3} LICENSE

%build
# Pre-built static x86_64-unknown-linux-musl binary

%install
install -Dm755 %{SOURCE0} %{buildroot}%{_bindir}/gemini-rs
install -Dm644 %{SOURCE1} %{buildroot}%{_datadir}/applications/gemini-rs.desktop
install -Dm644 %{SOURCE2} %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/gemini-rs.svg
install -Dm644 %{SOURCE4} %{buildroot}%{_datadir}/icons/hicolor/256x256/apps/gemini-rs.png
install -Dm644 %{SOURCE3} %{buildroot}%{_licensedir}/%{name}/LICENSE

%files
%license LICENSE
%{_bindir}/gemini-rs
%{_datadir}/applications/gemini-rs.desktop
%{_datadir}/icons/hicolor/scalable/apps/gemini-rs.svg
%{_datadir}/icons/hicolor/256x256/apps/gemini-rs.png

%changelog
* Tue Dec 08 2026 JoaoZaokk <joaozaogb@gmail.com> - 0.1.2-1
- Fix Wayland/COSMIC/GNOME/KDE dock icon matching (StartupWMClass=chrome-gemini.google.com__app-Default)
* Tue Dec 08 2026 JoaoZaokk <joaozaogb@gmail.com> - 0.1.1-1
- Use real Gemini icon (SVG + 256x256 PNG + 32x32 tray) and Name=Gemini
* Tue Dec 08 2026 JoaoZaokk <joaozaogb@gmail.com> - 0.1.0-1
- Initial release with hardware tier probing, Chromium --app= backend, and optional CEF
