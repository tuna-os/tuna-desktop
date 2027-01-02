# Fedora COPR spec for Tuna Desktop (#1365). On a release tag, build the
# source RPM as COPR does, then rebuild it:
#   make -f .copr/Makefile srpm outdir="$PWD/srpm"
#   sudo dnf builddep srpm/*.src.rpm && rpmbuild --rebuild srpm/*.src.rpm
# Needs the GNOME 51 libraries (Fedora 45 updates). scripts/tuna-copr-srpm
# replaces the semver line below with the tag's version in the source RPM's
# copy, so every `--version` matches; a define would not reach the rebuild.
# The fallback version is only for building this file directly.
%global semver %{?tuna_semver}%{!?tuna_semver:1.0.0-beta.3}
%global rpmver %(echo %{semver} | sed 's/-/~/')
%global debug_package %{nil}
# With no debug package, rpm strips what Fedora's default -Cdebuginfo=2 makes,
# and Runa's fat LTO runs out of memory on it (16 GB, #3827).
%global rustflags_debuginfo 0

Name:           tuna-desktop
Version:        %{rpmver}
Release:        1%{?dist}
Summary:        GNOME-style Wayland desktop session in Rust (v1 beta)
# The noise cancellation model is Apache-2.0, RNNoise BSD-3-Clause.
License:        GPL-3.0-or-later AND Apache-2.0 AND BSD-3-Clause
URL:            https://github.com/tuna-os/tuna-desktop
Source0:        %{url}/archive/v%{semver}/tuna-desktop-%{semver}.tar.gz
# The noise cancellation model; scripts/tuna-mic-model checks it.
Source1:        https://raw.githubusercontent.com/ceva-ip/DPDFNet/afa8292f3b8083c3daadd06dbcfe4ff877dd3172/optimized_inference/models/dpdfnet2_48khz_hr/weights.f32#/dpdfnet2_48khz_hr.f32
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
# runa/setup fetches Rune and patches it.
BuildRequires:  git-core
BuildRequires:  clang-devel
BuildRequires:  pkgconf-pkg-config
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
BuildRequires:  glib2-devel
BuildRequires:  pam-devel
BuildRequires:  librsvg2-devel
BuildRequires:  libX11-devel
BuildRequires:  libXfixes-devel
BuildRequires:  libXi-devel
BuildRequires:  libsecret-devel
BuildRequires:  libcanberra-devel
BuildRequires:  gstreamer1-devel
BuildRequires:  gstreamer1-plugins-base-devel

Requires:       python3
Requires:       gnome-session
Requires:       gnome-settings-daemon
Requires:       colord
Requires:       seatd
Requires:       pipewire
Requires:       libcanberra-gtk3
# Draw Runa, the shell. The drivers include Mesa's software one, so that a
# computer whose graphics card has none gets a desktop too.
Requires:       vulkan-loader
Requires:       mesa-vulkan-drivers
# Only recommended by libcanberra since Fedora 45. Without it event sounds
# miss the sound server and the System Sounds level in GNOME Settings.
Requires:       libcanberra-backend-pulse
# The D-Bus filter of extensions that declare dbus-talk, in-tree ones
# included; without it they do not start.
Requires:       xdg-dbus-proxy
# tuna-assisted's encoder and tuna-assist-app's decoder (#1825, ADR 0028):
# videoconvert (base), vp8enc and vp8dec (good).
Requires:       gstreamer1-plugins-base
Requires:       gstreamer1-plugins-good
# Its video source, pipewiresrc.
Requires:       pipewire-gstreamer
# v4l2-ctl, for Settings' Webcam panel.
Requires:       v4l-utils
Recommends:     geoclue2
Recommends:     xorg-x11-server-Xwayland
Recommends:     xdg-desktop-portal-gnome
Recommends:     gnome-keyring
# Logging in with a security key (docs/login-passkeys.md). Settings offers it
# only with these, so they come along.
Recommends:     pam-u2f
Recommends:     pamu2fcfg
Recommends:     fido2-tools
# FUSE is optional: only the cloud drive's placeholders (tuna-clouddrive
# --placeholders, opt-in) need it, and the service runs without it.
Recommends:     fuse3
Suggests:       orca
Suggests:       gdm
# The apps in tuna-transfer-app's list for a new computer.
Suggests:       flatpak

%description
Tuna Desktop is a GNOME-style Wayland desktop session: a Smithay
compositor, a shell drawn with Rune, and a login screen, written in Rust.

%prep
%autosetup -n tuna-desktop-%{semver}

%build
export TUNA_VERSION="v%{semver}"
cargo fetch --locked
cargo build --frozen --release \
    -p tuna-compositor -p tuna-wallpaper-svg -p tuna-shell-host -p tuna-shell-gtk \
    -p tuna-x11-frames -p tuna-greeter -p tuna-extension-ports -p tuna-extensions-app -p tuna-identityd -p tuna-mcp -p tuna-dictation -p tuna-crash-agent -p tuna-portal-accounts -p tuna-clouddrive -p tuna-assisted -p tuna-assist-app -p tuna-transfer-app -p tuna-read-aloud -p tuna-login-passkeys -p tuna-speaker-dsp -p tuna-mic-dsp
# The default shell, Runa (ADR 0027), and its settings app: a workspace of its own.
runa/setup
cargo build --locked --release --manifest-path runa/Cargo.toml --target-dir target/runa
install -m0755 target/runa/release/runa-tuna target/runa/release/tuna-settings target/release/

%check
for bin in tuna-compositor tuna-session runa-tuna tuna-settings tuna-shell-gtk tuna-ibus-bridge tuna-wallpaper-svg tuna-x11-frames tuna-greeter tuna-identityd tuna-mcp tuna-dictation-engine tuna-crash-agent tuna-portal-accounts tuna-clouddrive tuna-assisted tuna-assist-app tuna-transfer-app tuna-read-aloud; do
    reported=$(target/release/$bin --version | awk '{print $NF}')
    test "$reported" = "%{semver}" || { echo "$bin reports $reported" >&2; exit 1; }
done

%install
for bin in tuna-compositor tuna-session runa-tuna tuna-settings tuna-shell-gtk tuna-ibus-bridge tuna-wallpaper-svg tuna-x11-frames tuna-greeter tuna-extensions tuna-identityd tuna-mcp tuna-crash-agent tuna-portal-accounts tuna-clouddrive tuna-assisted tuna-assist-app tuna-transfer-app tuna-read-aloud; do
    install -Dpm0755 target/release/$bin %{buildroot}%{_bindir}/$bin
done
# The coding-agent MCP server's skill (#1914, docs/agent-tools.md); no
# agent's configuration is touched.
install -Dpm0644 share/tuna-desktop/agent-skill/tuna-desktop/SKILL.md %{buildroot}%{_datadir}/tuna-desktop/agent-skill/tuna-desktop/SKILL.md
install -Dpm0755 share/tuna-desktop/agent-skill/tuna-desktop/scripts/portal-screenshot.py %{buildroot}%{_datadir}/tuna-desktop/agent-skill/tuna-desktop/scripts/portal-screenshot.py
install -Dpm0644 share/wayland-sessions/tuna.desktop %{buildroot}%{_datadir}/wayland-sessions/tuna.desktop
# tuna-rename: keep-begin
install -Dpm0644 share/compat/wayland-sessions/roost.desktop %{buildroot}%{_datadir}/wayland-sessions/roost.desktop
# tuna-rename: keep-end
install -Dpm0644 share/systemd/user/tuna-session.target %{buildroot}%{_userunitdir}/tuna-session.target
install -Dpm0644 share/systemd/user/tuna-greeter.service %{buildroot}%{_userunitdir}/tuna-greeter.service
install -Dpm0644 share/systemd/user/tuna-identityd.service %{buildroot}%{_userunitdir}/tuna-identityd.service
# Attended help pairing (#1825, ADR 0023): D-Bus activated, nothing enables it.
install -Dpm0644 share/systemd/user/tuna-assisted.service %{buildroot}%{_userunitdir}/tuna-assisted.service
install -Dpm0644 share/dbus-1/services/org.tunaos.Assist1.service %{buildroot}%{_datadir}/dbus-1/services/org.tunaos.Assist1.service
# The host's app for it (ADR 0028 step 5b), hidden from the app grid.
install -Dpm0644 share/applications/org.tunaos.AssistApp.desktop %{buildroot}%{_datadir}/applications/org.tunaos.AssistApp.desktop
# The app that takes a list of apps and settings to a new computer (#3569, ADR 0036).
install -Dpm0644 share/applications/org.tunaos.TransferApp.desktop %{buildroot}%{_datadir}/applications/org.tunaos.TransferApp.desktop
install -Dpm0644 share/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg
# The cloud drive service (#1977, ADR 0020): nothing enables or starts it.
install -Dpm0644 share/systemd/user/tuna-clouddrive.service %{buildroot}%{_userunitdir}/tuna-clouddrive.service
install -Dpm0644 share/systemd/user/tuna-read-aloud.service %{buildroot}%{_userunitdir}/tuna-read-aloud.service
install -Dpm0644 share/dbus-1/services/org.tuna.ReadAloud.service %{buildroot}%{_datadir}/dbus-1/services/org.tuna.ReadAloud.service
install -Dpm0644 share/glib-2.0/schemas/org.tuna.speech.gschema.xml %{buildroot}%{_datadir}/glib-2.0/schemas/org.tuna.speech.gschema.xml
install -Dpm0644 share/systemd/user/tuna-crash-agent.service %{buildroot}%{_userunitdir}/tuna-crash-agent.service
install -Dpm0644 share/systemd/user/tuna-portal-accounts.service %{buildroot}%{_userunitdir}/tuna-portal-accounts.service
install -Dpm0644 share/systemd/user/tuna-initial-setup.service %{buildroot}%{_userunitdir}/tuna-initial-setup.service
install -Dpm0644 share/initial-setup/gnome-initial-setup.conf %{buildroot}%{_datadir}/tuna-desktop/initial-setup/gnome-initial-setup.conf
install -Dpm0644 share/gnome-control-center/keybindings/50-tuna-shell.xml %{buildroot}%{_datadir}/gnome-control-center/keybindings/50-tuna-shell.xml
install -Dpm0644 share/switchblade/providers.d/tuna-desktop.toml %{buildroot}%{_datadir}/switchblade/providers.d/tuna-desktop.toml
# The Extensions window, its ports, manifests, schemas and icons (docs/extensions.md).
# Without it Runa has no Settings in the app grid or quick settings, unless
# GNOME Settings is installed. runa/setup fetched it.
install -Dpm0644 runa/.deps/rune-adwaita/apps/tuna-settings/data/org.tunaos.Settings.desktop %{buildroot}%{_datadir}/applications/org.tunaos.Settings.desktop
# What polkit asks before Settings' Disk Encryption page changes anything.
install -Dpm0644 runa/.deps/rune-adwaita/apps/tuna-settings/data/org.tunaos.settings.disk.policy %{buildroot}%{_datadir}/polkit-1/actions/org.tunaos.settings.disk.policy
# Sets cameras up again as they are connected, in Runa's session.
install -Dpm0644 runa/.deps/rune-adwaita/apps/tuna-settings/data/org.tunaos.Settings.Camera.desktop %{buildroot}%{_sysconfdir}/xdg/autostart/org.tunaos.Settings.Camera.desktop
install -Dpm0644 share/applications/org.tuna.Extensions.desktop %{buildroot}%{_datadir}/applications/org.tuna.Extensions.desktop
install -Dpm0644 share/icons/hicolor/scalable/apps/org.tuna.Extensions.svg %{buildroot}%{_datadir}/icons/hicolor/scalable/apps/org.tuna.Extensions.svg
install -Dpm0644 share/applications/org.tuna.CloudDrive.desktop %{buildroot}%{_datadir}/applications/org.tuna.CloudDrive.desktop
install -Dpm0644 share/applications/org.tuna.CloudDrive.Open.desktop %{buildroot}%{_datadir}/applications/org.tuna.CloudDrive.Open.desktop
install -Dpm0644 share/mime/packages/org.tuna.CloudDrive.xml %{buildroot}%{_datadir}/mime/packages/org.tuna.CloudDrive.xml
install -Dpm0644 share/gnome-shell/search-providers/org.tuna.Extensions.search-provider.ini %{buildroot}%{_datadir}/gnome-shell/search-providers/org.tuna.Extensions.search-provider.ini
install -Dpm0644 share/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini %{buildroot}%{_datadir}/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini
install -Dpm0644 share/dbus-1/services/org.tuna.Extensions.service %{buildroot}%{_datadir}/dbus-1/services/org.tuna.Extensions.service
for port in target/release/tuna-ext-*; do
    [ -x "$port" ] && [ -f "$port" ] || continue
    install -Dpm0755 "$port" %{buildroot}%{_libexecdir}/tuna-extensions/${port##*/}
done
for f in share/tuna/extensions/*.toml share/tuna/extensions/schemas/*.gschema.xml; do
    [ -e "$f" ] || continue
    install -Dpm0644 "$f" %{buildroot}%{_datadir}/tuna/extensions/${f#share/tuna/extensions/}
done
if [ -d %{buildroot}%{_datadir}/tuna/extensions/schemas ]; then
    glib-compile-schemas --strict %{buildroot}%{_datadir}/tuna/extensions/schemas
fi
install -Dpm0644 share/nautilus-python/extensions/tuna-clouddrive.py %{buildroot}%{_datadir}/nautilus-python/extensions/tuna-clouddrive.py
install -Dpm0644 share/dbus-1/services/org.tunaos.Identity1.service %{buildroot}%{_datadir}/dbus-1/services/org.tunaos.Identity1.service
install -Dpm0644 share/dbus-1/services/org.tunaos.portal.Accounts.service %{buildroot}%{_datadir}/dbus-1/services/org.tunaos.portal.Accounts.service
install -Dpm0644 share/greeter/gnome-login.session.conf %{buildroot}%{_datadir}/tuna-desktop/greeter/gnome-login.session.conf
# The early tray watcher (P-TR-01): items started before the shell
# activate org.kde.StatusNotifierWatcher; the shell adopts them.
install -Dpm0644 share/dbus-1/services/org.kde.StatusNotifierWatcher.service %{buildroot}%{_datadir}/dbus-1/services/org.kde.StatusNotifierWatcher.service
install -Dpm0644 share/xdg-desktop-portal/portals/tuna.portal %{buildroot}%{_datadir}/xdg-desktop-portal/portals/tuna.portal
install -Dpm0644 packaging/marlin/tuna-portals.conf %{buildroot}%{_datadir}/xdg-desktop-portal/tuna-portals.conf
install -Dpm0644 share/glib-2.0/schemas/org.tuna.shell.gschema.xml %{buildroot}%{_datadir}/glib-2.0/schemas/org.tuna.shell.gschema.xml
# The compressor for built-in speakers (docs/speaker-compression.md), a plugin
# that Runa has PipeWire load.
install -Dpm0755 target/release/libtuna_speaker_dsp.so %{buildroot}%{_libexecdir}/tuna-audio/libtuna_speaker_dsp.so
# Noise cancellation for microphones (docs/noise-cancellation.md): the same, and
# its model beside it.
install -Dpm0755 target/release/libtuna_mic_dsp.so %{buildroot}%{_libexecdir}/tuna-audio/libtuna_mic_dsp.so
TUNA_MIC_MODEL_SRC=%{_sourcedir} scripts/tuna-mic-model %{buildroot}%{_libexecdir}/tuna-audio
# The opt-in dictation input method (#1915, docs/dictation.md).
install -Dpm0755 target/release/tuna-dictation-engine %{buildroot}%{_libexecdir}/tuna-dictation-engine
install -Dpm0644 share/ibus/component/tuna-dictation.xml %{buildroot}%{_datadir}/ibus/component/tuna-dictation.xml
install -Dpm0644 share/glib-2.0/schemas/org.tuna.dictation.gschema.xml %{buildroot}%{_datadir}/glib-2.0/schemas/org.tuna.dictation.gschema.xml
install -Dpm0755 packaging/marlin/tuna-geoclue-agent-policy %{buildroot}%{_libexecdir}/tuna-geoclue-agent-policy
install -d %{buildroot}%{_datadir}/tuna-desktop/icons
cp -a share/tuna-desktop/icons/. %{buildroot}%{_datadir}/tuna-desktop/icons/
install -Dpm0644 share/pam.d/tuna-lock %{buildroot}%{_sysconfdir}/pam.d/tuna-lock
install -Dpm0644 share/pam.d/tuna-lock-fingerprint %{buildroot}%{_sysconfdir}/pam.d/tuna-lock-fingerprint
# Logging in with a security key: a vendor file, which one in /etc/pam.d
# replaces, and what changes its list and follows deleted users.
install -Dpm0644 share/pam.d/gdm-passkey %{buildroot}%{_prefix}/lib/pam.d/gdm-passkey
install -Dpm0755 target/release/tuna-login-passkeys %{buildroot}%{_libexecdir}/tuna-login-passkeys
install -Dpm0644 share/polkit-1/actions/org.tuna.LoginPasskeys.policy %{buildroot}%{_datadir}/polkit-1/actions/org.tuna.LoginPasskeys.policy
install -Dpm0755 share/shadow-maint/userdel-post.d/50-tuna-login-passkeys %{buildroot}%{_sysconfdir}/shadow-maint/userdel-post.d/50-tuna-login-passkeys
# Smart-card unlock runs tuna-lock-smartcard (pam_sss, #366).
install -Dpm0644 share/pam.d/tuna-lock-smartcard %{buildroot}%{_sysconfdir}/pam.d/tuna-lock-smartcard
# tuna-rename: keep-begin
install -Dpm0644 share/compat/pam.d/roost-lock %{buildroot}%{_sysconfdir}/pam.d/roost-lock
# tuna-rename: keep-end
install -Dpm0644 docs/nested-session.md %{buildroot}%{_docdir}/%{name}/nested-session.md
# The opt-in drop-in of the cloud drive's placeholders: documentation, which
# nothing installs into place.
install -Dpm0644 share/systemd/user/tuna-clouddrive.service.d-example/placeholders.conf %{buildroot}%{_datadir}/%{name}/examples/tuna-clouddrive/placeholders.conf

%posttrans
glib-compile-schemas %{_datadir}/glib-2.0/schemas &>/dev/null || :

%postun
glib-compile-schemas %{_datadir}/glib-2.0/schemas &>/dev/null || :

%files
%license LICENSE
%doc %{_docdir}/%{name}/nested-session.md
%{_bindir}/tuna-*
%{_bindir}/runa-tuna
%{_datadir}/wayland-sessions/tuna.desktop
# tuna-rename: keep-begin
%{_datadir}/wayland-sessions/roost.desktop
# tuna-rename: keep-end
%{_userunitdir}/tuna-session.target
%{_userunitdir}/tuna-greeter.service
%{_userunitdir}/tuna-initial-setup.service
%{_datadir}/applications/org.tunaos.Settings.desktop
%{_datadir}/polkit-1/actions/org.tunaos.settings.disk.policy
%{_datadir}/applications/org.tuna.Extensions.desktop
%{_datadir}/icons/hicolor/scalable/apps/org.tuna.Extensions.svg
%{_datadir}/applications/org.tuna.CloudDrive.desktop
%{_datadir}/applications/org.tuna.CloudDrive.Open.desktop
%{_datadir}/mime/packages/org.tuna.CloudDrive.xml
%{_datadir}/gnome-shell/search-providers/org.tuna.Extensions.search-provider.ini
%{_datadir}/gnome-shell/search-providers/org.tuna.CloudDrive.search-provider.ini
%{_datadir}/dbus-1/services/org.tuna.Extensions.service
%{_datadir}/gnome-control-center/keybindings/50-tuna-shell.xml
%{_datadir}/switchblade/providers.d/tuna-desktop.toml
%{_datadir}/nautilus-python/extensions/tuna-clouddrive.py
%{_datadir}/tuna/
%{_libexecdir}/tuna-extensions/
%{_datadir}/dbus-1/services/org.kde.StatusNotifierWatcher.service
%{_userunitdir}/tuna-identityd.service
%{_userunitdir}/tuna-assisted.service
%{_datadir}/dbus-1/services/org.tunaos.Assist1.service
%{_datadir}/applications/org.tunaos.AssistApp.desktop
%{_datadir}/applications/org.tunaos.TransferApp.desktop
%{_datadir}/icons/hicolor/scalable/apps/org.tunaos.TransferApp.svg
%{_userunitdir}/tuna-clouddrive.service
%{_userunitdir}/tuna-crash-agent.service
%{_userunitdir}/tuna-read-aloud.service
%{_userunitdir}/tuna-portal-accounts.service
%{_datadir}/dbus-1/services/org.tunaos.Identity1.service
%{_datadir}/dbus-1/services/org.tuna.ReadAloud.service
%{_datadir}/dbus-1/services/org.tunaos.portal.Accounts.service
%{_datadir}/tuna-desktop/
%{_datadir}/xdg-desktop-portal/portals/tuna.portal
%{_datadir}/xdg-desktop-portal/tuna-portals.conf
%{_datadir}/glib-2.0/schemas/org.tuna.shell.gschema.xml
%{_datadir}/glib-2.0/schemas/org.tuna.dictation.gschema.xml
%{_datadir}/glib-2.0/schemas/org.tuna.speech.gschema.xml
%{_datadir}/ibus/component/tuna-dictation.xml
%{_libexecdir}/tuna-dictation-engine
%{_libexecdir}/tuna-audio/
%{_libexecdir}/tuna-geoclue-agent-policy
%config(noreplace) %{_sysconfdir}/pam.d/tuna-lock
%config(noreplace) %{_sysconfdir}/pam.d/tuna-lock-fingerprint
%config(noreplace) %{_sysconfdir}/pam.d/tuna-lock-smartcard
%{_prefix}/lib/pam.d/gdm-passkey
%{_libexecdir}/tuna-login-passkeys
%{_datadir}/polkit-1/actions/org.tuna.LoginPasskeys.policy
%config(noreplace) %{_sysconfdir}/shadow-maint/userdel-post.d/50-tuna-login-passkeys
# tuna-rename: keep-begin
%config(noreplace) %{_sysconfdir}/pam.d/roost-lock
%config(noreplace) %{_sysconfdir}/xdg/autostart/org.tunaos.Settings.Camera.desktop
# tuna-rename: keep-end

%changelog
* Tue Dec 01 2026 Tuna Desktop contributors - 1.0.0~beta.3-1
- Initial COPR spec (#1365)
