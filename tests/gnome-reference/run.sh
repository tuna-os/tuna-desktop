#!/bin/sh
# Inside the reference container: a headless GNOME 51 session running
# capture.js, with Tuna Desktop's proof stubs (power profiles, logind) on a
# private system bus, as the Tuna Desktop capture has.
set -eu
export XDG_RUNTIME_DIR=/tmp/xdg GREF_OUT=/out LANG=C.UTF-8
# As in a GNOME session: GNOME's schema overrides (dynamic workspaces...)
# apply only under this desktop name.
export XDG_CURRENT_DESKTOP=GNOME XDG_SESSION_DESKTOP=gnome
mkdir -p "$XDG_RUNTIME_DIR"
chmod 700 "$XDG_RUNTIME_DIR"
# The "needs GDM" notice would sit in every frame.
mkdir -p /root/.local/share/gnome-shell
touch /root/.local/share/gnome-shell/lock-warning-shown
# GNOME 51's icons and fonts, for the Tuna Desktop capture to render with
# (a host's older Adwaita lacks icons such as dark-mode-symbolic).
mkdir -p /out/share/icons /out/share/fonts
cp -r /usr/share/icons/Adwaita /usr/share/icons/hicolor /out/share/icons/
cp -r /usr/share/fonts/adwaita-sans-fonts /usr/share/fonts/adwaita-mono-fonts /out/share/fonts/
# GNOME Shell's settings schema, for hosts without gnome-shell.
mkdir -p /out/share/glib-2.0/schemas
cp /usr/share/glib-2.0/schemas/org.gnome.shell.gschema.xml /out/share/glib-2.0/schemas/
# The dash's favorites that GNOME 51's default list finds installed.
mkdir -p /out/share/applications
# Every installed app and GNOME's app-folder definitions, so Tuna Desktop's
# capture shows the same app grid.
cp /usr/share/applications/*.desktop /out/share/applications/
mkdir -p /out/share/desktop-directories
cp /usr/share/desktop-directories/*.directory /out/share/desktop-directories/
cp /usr/share/glib-2.0/schemas/org.gnome.desktop.app-folders.gschema.xml /out/share/glib-2.0/schemas/
# GNOME 51's interface keys (accent-color and friends) and the enums they
# use, so the Tuna Desktop capture reads the settings GNOME has.
cp /usr/share/glib-2.0/schemas/org.gnome.desktop.interface.gschema.xml \
    /usr/share/glib-2.0/schemas/org.gnome.desktop.enums.xml /out/share/glib-2.0/schemas/
# GNOME 51's default wallpapers, for the Tuna Desktop capture to show too.
cp /usr/share/backgrounds/gnome/adwaita-l.jxl /usr/share/backgrounds/gnome/adwaita-d.jxl /out/
mkdir -p /tmp/backlight
echo 500 >/tmp/backlight/brightness
echo 1000 >/tmp/backlight/max_brightness
dbus-daemon --session --address=unix:path=/tmp/sysbus --fork --nopidfile
export DBUS_SYSTEM_BUS_ADDRESS=unix:path=/tmp/sysbus
# GNOME Shell locks only under a display manager on systemd: the gdm
# stub answers its probe, and systemd's seat directory must exist.
mkdir -p /run/systemd/seats
# Only what GNOME's headless session can use, so Tuna Desktop's capture can run
# the same: power profiles and logind (its NetworkManager and BlueZ
# clients need more than the stubs offer).
TUNA_STUB_SERVICES=ppd,logind,gdm python3 /proof-lib/tuna-service-stubs.py /tmp/backlight >/tmp/stubs.log 2>&1 &
sleep 1
# GREF_SCRIPT picks the automation script: capture.js (still frames,
# animations off) or motion.js (window effects, animations on). GNOME
# inhibits animations without hardware rendering (main.js
# _shouldEnableAnimations); motion.js forces them on as GNOME's own
# gnome-shell-test-tool does, so llvmpipe shows hardware-session motion.
export GREF_SCRIPT="${GREF_SCRIPT:-capture.js}"
GREF_FLAGS=""
case "$GREF_SCRIPT" in motion.js | overview-motion.js | workspace-motion.js | workspace-swipe.js | swipe-motion.js | desktop-motion.js | transient-motion.js | popup-motion.js | message-motion.js | shield-motion.js | overview-transitions.js | overview-thumbnails.js | overview-drag.js | overview-dash.js | overview-hover-panel.js | pointer-a11y.js) GREF_FLAGS="--force-animations" ;; esac
export GREF_FLAGS
export GREF_TIMEOUT=240
# settings-scenes.js locks twice and waits out every provider and crossfade.
if [ "$GREF_SCRIPT" = settings-scenes.js ]; then
    GREF_TIMEOUT=600
fi
# orca.js records what Orca says in GNOME 51: speech-dispatcher, which Orca
# autospawns, gets one generic module whose "synthesis" appends the
# utterance to /out/spoken.log (the configuration of
# scripts/tuna-orca-speech-proof: UTF-8 throughout, no audio device).
# Its search for "probe" finds that proof's two apps, and its longer walk
# gets more time.
if [ "$GREF_SCRIPT" = orca.js ]; then
    GREF_TIMEOUT=600
    mkdir -p /root/.local/share/applications
    for app in "tuna-speech-probe:Speech Probe" "tuna-grid-probe:Grid Probe"; do
        printf '[Desktop Entry]\nType=Application\nName=%s\nExec=true\nIcon=utilities-terminal\n' \
            "${app#*:}" >"/root/.local/share/applications/${app%%:*}.desktop"
    done
    SPOKEN=/out/spoken.log
    : >"$SPOKEN"
    SD_CONF=/root/.config/speech-dispatcher
    mkdir -p "$SD_CONF/modules" /out/speechd
    cat >"$SD_CONF/speechd.conf" <<CONF
LogLevel 3
LogDir "/out/speechd"
AudioOutputMethod "alsa"
AddModule "tunalog" "sd_generic" "tunalog.conf"
DefaultModule tunalog
DefaultLanguage "en"
CONF
    cat >"$SD_CONF/modules/tunalog.conf" <<CONF
GenericExecuteSynth "printf '%s\\\\n' \\'\$DATA\\' >> $SPOKEN"
GenericLanguage "en" "en" "UTF-8"
GenericDefaultCharset "UTF-8"
AddVoice "en" "MALE1" "tuna"
DefaultVoice "tuna"
CONF
    printf 'pcm.!default { type null }\nctl.!default { type null }\n' >/root/.asoundrc
fi
# The desktop transitions call GNOME's screenshot service, and the screen
# transition its shell service, as the portal, by owning the portal backend's
# bus name. xdg-desktop-portal, which ibus
# activates, would start the real backend on that name first. Only this
# throwaway container loses the file.
if [ "$GREF_SCRIPT" = desktop-motion.js ] || [ "$GREF_SCRIPT" = shield-motion.js ]; then
    rm -f /usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.gnome.service
fi
# notifications.js: its two apps, where GNOME Shell reads them.
if [ "$GREF_SCRIPT" = notifications.js ]; then
    python3 -I /proof-lib/tuna-notify-capture-client.py apps /root/.local/share/applications
fi
# settings-scenes.js: the providers, apps and icon theme its scenes use, where
# GNOME Shell reads them.
if [ "$GREF_SCRIPT" = settings-scenes.js ]; then
    python3 -I /gref/settings-fixtures.py install
fi
status=0
# shellcheck disable=SC2016 # expands in the inner shell
dbus-run-session -- sh -c '
  case "$GREF_SCRIPT" in motion.js | overview-motion.js | workspace-motion.js | workspace-swipe.js | swipe-motion.js | desktop-motion.js | transient-motion.js | popup-motion.js | message-motion.js | shield-motion.js | overview-transitions.js | overview-thumbnails.js | overview-drag.js | overview-dash.js | overview-hover-panel.js | pointer-a11y.js) ;; *) gsettings set org.gnome.desktop.interface enable-animations false ;; esac
  gsettings set org.gnome.desktop.interface toolkit-accessibility true
  /usr/libexec/at-spi-bus-launcher --launch-immediately >/tmp/atspi.log 2>&1 &
  gsettings set org.gnome.shell welcome-dialog-last-shown-version "999"
  # Search shows apps only: the host and the image have different
  # search providers installed.
  gsettings set org.gnome.desktop.search-providers disable-external true
  # Date-menu frames are checked in pixels (tuna-menu-close-pixels.py
  # check-gnome), which needs a flat background unlike the menu.
  if [ "$GREF_SCRIPT" = transient-motion.js ]; then
      gsettings set org.gnome.desktop.background picture-options none
      gsettings set org.gnome.desktop.background color-shading-type solid
      gsettings set org.gnome.desktop.background primary-color "#3584e4"
  fi
  if [ "$GREF_SCRIPT" = settings-scenes.js ]; then
      python3 -I /gref/settings-fixtures.py serve >/out/settings-fixtures.log 2>&1 &
      sleep 1
  fi
  timeout "$GREF_TIMEOUT" gnome-shell --headless --wayland --virtual-monitor "${GREF_SIZE:-1280x800}" $GREF_FLAGS \
      --automation-script "/gref/$GREF_SCRIPT"
' || status=$?
echo "gnome-shell session exit status: $status (124 means timeout)"
cp /tmp/atspi.log /tmp/stubs.log /out/ 2>/dev/null || true
exit "$status"
