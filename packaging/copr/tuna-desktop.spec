# Fedora COPR spec for Tuna Desktop (#1365). Build from a release tag:
#   rpmbuild -ba packaging/copr/tuna-desktop.spec --define 'tuna_semver 1.0.0-beta.3'
# Needs the GNOME 51 libraries (Fedora 45 updates). The version is stamped
# from the tag like packaging/arch/PKGBUILD, so every `--version` matches.
%bcond_with vendored

%global semver %{?tuna_semver}%{!?tuna_semver:1.0.0-beta.3}
%global rpmver %(echo %{semver} | sed 's/-/~/')
%global debug_package %{nil}

Name:           tuna-desktop
Version:        %{rpmver}
Release:        1%{?dist}
Summary:        GNOME-style Wayland desktop session in Rust (v1 beta)
License:        GPL-3.0-or-later
URL:            https://github.com/tuna-os/tuna-desktop
Source0:        %{url}/archive/v%{semver}/tuna-desktop-%{semver}.tar.gz
%if %{with vendored}
Source1:        tuna-desktop-%{semver}-vendor.tar.gz
%endif
# tuna-rename: keep-begin
Provides:       roost = %{version}-%{release}
# tuna-rename: keep-end
# tuna-rename: keep-begin
Obsoletes:      roost
# tuna-rename: keep-end
# tuna-rename: keep-begin
Conflicts:      roost
# tuna-rename: keep-end

BuildRequires:  cargo
BuildRequires:  rust
BuildRequires:  clang
BuildRequires:  clang-devel
BuildRequires:  git
BuildRequires:  pkgconf-pkg-config
BuildRequires:  systemd-rpm-macros
BuildRequires:  libseat-devel
BuildRequires:  libinput-devel
BuildRequires:  systemd-devel
BuildRequires:  mesa-libgbm-devel
BuildRequires:  libdrm-devel
BuildRequires:  libxkbcommon-devel
BuildRequires:  libxkbcommon-x11-devel
BuildRequires:  pipewire-devel
BuildRequires:  fontconfig-devel
BuildRequires:  gtk4-devel
BuildRequires:  gtk4-layer-shell-devel
BuildRequires:  libadwaita-devel
BuildRequires:  libgweather4-devel
BuildRequires:  glib2
BuildRequires:  glib2-devel
BuildRequires:  gdk-pixbuf2-devel
BuildRequires:  pam-devel
BuildRequires:  librsvg2-devel
BuildRequires:  libX11-devel
BuildRequires:  libXfixes-devel
BuildRequires:  libXi-devel
BuildRequires:  libsecret-devel
BuildRequires:  libcanberra-devel

Requires:       python3
Requires:       gnome-session
Requires:       gnome-settings-daemon
Requires:       colord
Requires:       gnome-color-manager
Requires:       dbus-daemon
Requires:       seatd
Requires:       pipewire
Requires:       gtk4
Requires:       gtk4-layer-shell
Requires:       libadwaita
Requires:       libgweather4
Requires:       librsvg2
Requires:       glycin-libs
Requires:       adwaita-fonts-all
Requires:       sound-theme-freedesktop
Requires:       mesa-dri-drivers
Requires:       libglvnd-egl
Requires:       libglvnd-gles
Requires:       libxkbcommon-x11
Recommends:     geoclue2
Recommends:     xorg-x11-server-Xwayland
Recommends:     xdg-desktop-portal-gnome
Recommends:     gnome-keyring
Recommends:     ibus
Recommends:     pipewire-gstreamer
Recommends:     gstreamer1-plugins-good
Suggests:       orca
Suggests:       gdm

%description
Tuna Desktop is a GNOME-style Wayland desktop session: a Smithay
compositor, a GTK4/libadwaita shell and a login screen, written in Rust.

%prep
%autosetup -n tuna-desktop-%{semver}
%if %{with vendored}
tar -xzf %{SOURCE1}
mkdir -p .cargo
cat >> .cargo/config.toml <<'EOF'
[source.crates-io]
replace-with = "vendored-sources"
[source.vendored-sources]
directory = "vendor"
EOF
%endif

%build
export TUNA_VERSION="v%{semver}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-target}"
%if %{without vendored}
cargo fetch --locked
%endif
cargo build --frozen --release \
    -p tuna-compositor -p tuna-wallpaper-svg -p tuna-shell-host -p tuna-shell-gtk \
    -p tuna-x11-frames -p tuna-greeter -p tuna-extension-ports -p tuna-identityd

%check
target="${CARGO_TARGET_DIR:-target}/release"
for bin in tuna-compositor tuna-session tuna-shell-host tuna-shell-gtk tuna-ibus-bridge tuna-wallpaper-svg tuna-x11-frames tuna-greeter tuna-identityd; do
    reported=$("$target/$bin" --version | awk '{print $NF}')
    test "$reported" = "%{semver}" || { echo "$bin reports $reported" >&2; exit 1; }
done

%install
target="${CARGO_TARGET_DIR:-target}/release"
for bin in tuna-compositor tuna-session tuna-shell-host tuna-shell-gtk tuna-ibus-bridge tuna-wallpaper-svg tuna-x11-frames tuna-greeter tuna-extensions tuna-identityd; do
    install -Dpm0755 "$target/$bin" %{buildroot}%{_bindir}/$bin
done
install -Dpm0644 share/applications/org.tuna.Extensions.desktop %{buildroot}%{_datadir}/applications/org.tuna.Extensions.desktop
for port in "$target"/tuna-ext-*; do
    [ -x "$port" ] && [ -f "$port" ] || continue
    install -Dpm0755 "$port" "%{buildroot}%{_libexecdir}/tuna-extensions/${port##*/}"
done
for manifest in share/tuna/extensions/*.toml; do
    [ -e "$manifest" ] || continue
    install -Dpm0644 "$manifest" "%{buildroot}%{_datadir}/tuna/extensions/${manifest##*/}"
done
for schema in share/tuna/extensions/schemas/*.gschema.xml; do
    [ -e "$schema" ] || continue
    install -Dpm0644 "$schema" "%{buildroot}%{_datadir}/tuna/extensions/schemas/${schema##*/}"
done
if [ -d "%{buildroot}%{_datadir}/tuna/extensions/schemas" ]; then
    glib-compile-schemas --strict "%{buildroot}%{_datadir}/tuna/extensions/schemas"
fi
install -d %{buildroot}%{_datadir}/tuna/extensions/icons
cp -a share/tuna/extensions/icons/. %{buildroot}%{_datadir}/tuna/extensions/icons/
install -Dpm0644 share/wayland-sessions/tuna.desktop %{buildroot}%{_datadir}/wayland-sessions/tuna.desktop
# tuna-rename: keep-begin
install -Dpm0644 share/compat/wayland-sessions/roost.desktop %{buildroot}%{_datadir}/wayland-sessions/roost.desktop
# tuna-rename: keep-end
install -Dpm0644 share/systemd/user/tuna-session.target %{buildroot}%{_userunitdir}/tuna-session.target
install -Dpm0644 share/systemd/user/tuna-greeter.service %{buildroot}%{_userunitdir}/tuna-greeter.service
install -Dpm0644 share/systemd/user/tuna-initial-setup.service %{buildroot}%{_userunitdir}/tuna-initial-setup.service
install -Dpm0644 share/systemd/user/tuna-identityd.service %{buildroot}%{_userunitdir}/tuna-identityd.service
install -Dpm0644 share/dbus-1/services/org.tunaos.Identity1.service %{buildroot}%{_datadir}/dbus-1/services/org.tunaos.Identity1.service
install -Dpm0644 share/greeter/gnome-login.session.conf %{buildroot}%{_datadir}/tuna-desktop/greeter/gnome-login.session.conf
install -Dpm0644 share/initial-setup/gnome-initial-setup.conf %{buildroot}%{_datadir}/tuna-desktop/initial-setup/gnome-initial-setup.conf
# The early tray watcher (P-TR-01): items started before the shell
# activate org.kde.StatusNotifierWatcher; the shell adopts them.
install -Dpm0644 share/dbus-1/services/org.kde.StatusNotifierWatcher.service %{buildroot}%{_datadir}/dbus-1/services/org.kde.StatusNotifierWatcher.service
install -Dpm0644 share/xdg-desktop-portal/portals/tuna.portal %{buildroot}%{_datadir}/xdg-desktop-portal/portals/tuna.portal
install -Dpm0644 packaging/marlin/tuna-portals.conf %{buildroot}%{_datadir}/xdg-desktop-portal/tuna-portals.conf
install -Dpm0644 share/glib-2.0/schemas/org.tuna.shell.gschema.xml %{buildroot}%{_datadir}/glib-2.0/schemas/org.tuna.shell.gschema.xml
install -Dpm0644 share/gnome-control-center/keybindings/50-tuna-shell.xml %{buildroot}%{_datadir}/gnome-control-center/keybindings/50-tuna-shell.xml
install -Dpm0755 packaging/marlin/tuna-geoclue-agent-policy %{buildroot}%{_libexecdir}/tuna-geoclue-agent-policy
install -d %{buildroot}%{_datadir}/tuna-desktop/icons
cp -a share/tuna-desktop/icons/. %{buildroot}%{_datadir}/tuna-desktop/icons/
install -Dpm0644 share/pam.d/tuna-lock %{buildroot}%{_sysconfdir}/pam.d/tuna-lock
install -Dpm0644 share/pam.d/tuna-lock-fingerprint %{buildroot}%{_sysconfdir}/pam.d/tuna-lock-fingerprint
install -Dpm0644 share/pam.d/tuna-lock-smartcard %{buildroot}%{_sysconfdir}/pam.d/tuna-lock-smartcard
# tuna-rename: keep-begin
install -Dpm0644 share/compat/pam.d/roost-lock %{buildroot}%{_sysconfdir}/pam.d/roost-lock
# tuna-rename: keep-end
install -Dpm0644 docs/nested-session.md %{buildroot}%{_docdir}/%{name}/nested-session.md

%posttrans
glib-compile-schemas %{_datadir}/glib-2.0/schemas &>/dev/null || :

%postun
glib-compile-schemas %{_datadir}/glib-2.0/schemas &>/dev/null || :

%files
%license LICENSE
%doc %{_docdir}/%{name}/nested-session.md
%{_bindir}/tuna-*
%{_datadir}/applications/org.tuna.Extensions.desktop
%{_libexecdir}/tuna-extensions/
%{_datadir}/tuna/
%{_datadir}/wayland-sessions/tuna.desktop
# tuna-rename: keep-begin
%{_datadir}/wayland-sessions/roost.desktop
# tuna-rename: keep-end
%{_userunitdir}/tuna-session.target
%{_userunitdir}/tuna-greeter.service
%{_userunitdir}/tuna-initial-setup.service
%{_datadir}/dbus-1/services/org.kde.StatusNotifierWatcher.service
%{_userunitdir}/tuna-identityd.service
%{_datadir}/dbus-1/services/org.tunaos.Identity1.service
%{_datadir}/tuna-desktop/
%{_datadir}/xdg-desktop-portal/portals/tuna.portal
%{_datadir}/xdg-desktop-portal/tuna-portals.conf
%{_datadir}/glib-2.0/schemas/org.tuna.shell.gschema.xml
%{_datadir}/gnome-control-center/keybindings/50-tuna-shell.xml
%{_libexecdir}/tuna-geoclue-agent-policy
%config(noreplace) %{_sysconfdir}/pam.d/tuna-lock
%config(noreplace) %{_sysconfdir}/pam.d/tuna-lock-fingerprint
%config(noreplace) %{_sysconfdir}/pam.d/tuna-lock-smartcard
# tuna-rename: keep-begin
%config(noreplace) %{_sysconfdir}/pam.d/roost-lock
# tuna-rename: keep-end

%changelog
* Tue Dec 01 2026 Tuna Desktop contributors - 1.0.0~beta.3-1
- Initial COPR spec (#1365)
