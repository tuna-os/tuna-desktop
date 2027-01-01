#!/usr/bin/env bash
# gnome-app.sh DIR — inside the session-restore-full container, with the
# repository at /src: the save and restore demo, with the patched GTK bundled,
# built by flatpak-builder into DIR/app on Flathub's GNOME runtime, which is
# installed system-wide.
set -euo pipefail
DIR="$1"
dnf -y --setopt=install_weak_deps=False install flatpak-builder git-core
flatpak remote-add --system --if-not-exists flathub https://dl.flathub.org/repo/flathub.flatpakrepo
flatpak-builder --system --install-deps-from=flathub --disable-rofiles-fuse --force-clean \
    --state-dir="$DIR/builder" "$DIR/app" /src/tests/session-restore-full/org.gtk.SessionRestoreExample.json
# Flatpak ships the debug files apart. What is left is what an app grows by.
rm -rf "$DIR/app/files/lib/debug" "$DIR/app/files/lib/source"
echo 'Size of the bundled GTK:'
du -ah --max-depth=3 "$DIR/app/files" | sort -h | tail -n 15
