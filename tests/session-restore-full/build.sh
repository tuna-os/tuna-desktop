#!/usr/bin/env bash
# build.sh PREFIX PATCHES — inside the session-restore-full container: GTK
# and xdg-desktop-portal from their release tarballs with PATCHES applied,
# into PREFIX, GTK's demo app of the save and restore API, and the sandbox
# probe (session-probe.c).
set -euo pipefail
PREFIX="$1"
PATCHES="$2"
HERE="$(cd "$(dirname "$0")" && pwd)"
work="$(mktemp -d)"
cd "$work"
fetch() { # url sha256
    curl -fsSL --retry 3 -o "${1##*/}" "$1"
    echo "$2  ${1##*/}" | sha256sum -c -
    tar -xf "${1##*/}"
}
apply() { # dir series
    local p
    for p in "$PATCHES/$2"/*.patch; do
        patch -d "$1" -p1 --forward --fuzz=0 -i "$p"
    done
}
# The same tarball and checksum as Ohio's elements/tuna/gtk.bst.
fetch https://download.gnome.org/sources/gtk/4.24/gtk-4.24.1.tar.xz \
    e98abe720e16129c8c0f50761dee0a2e9ae2478055e31018f6cf977fcf6513e9
apply gtk-4.24.1 gtk-session-restore
meson setup gtk-build gtk-4.24.1 --prefix="$PREFIX" --libdir=lib64 -Dbuildtype=debugoptimized \
    -Dmedia-gstreamer=disabled -Dprint-cups=disabled -Dprint-cpdb=disabled -Dvulkan=disabled \
    -Dcloudproviders=disabled -Dsysprof=disabled -Dtracker=disabled -Dcolord=disabled -Daccesskit=disabled \
    -Dintrospection=disabled -Ddocumentation=false -Dman-pages=false -Dbuild-demos=false \
    -Dbuild-examples=false -Dbuild-tests=false -Dbuild-testsuite=false
ninja -C gtk-build install
# pkg-config's flags are meant to split.
# shellcheck disable=SC2046
cc -O1 -Wall -o "$PREFIX/bin/session-restore-demo" gtk-4.24.1/examples/session-restore.c \
    $(PKG_CONFIG_PATH="$PREFIX/lib64/pkgconfig" pkg-config --cflags --libs gtk4) "-Wl,-rpath,$PREFIX/lib64"
protocols="$(pkg-config --variable=pkgdatadir wayland-protocols)"
xml="$protocols/staging/xdg-session-management/xdg-session-management-v1.xml"
wayland-scanner client-header "$xml" xdg-session-management-v1-client-protocol.h
wayland-scanner private-code "$xml" protocol.c
# The protocol's toplevel requests name xdg_toplevel.
wayland-scanner private-code "$protocols/stable/xdg-shell/xdg-shell.xml" shell.c
# shellcheck disable=SC2046
cc -O1 -Wall -I. -o "$PREFIX/bin/session-probe" "$HERE/session-probe.c" protocol.c shell.c \
    $(pkg-config --cflags --libs wayland-client)
fetch https://github.com/flatpak/xdg-desktop-portal/releases/download/1.22.1/xdg-desktop-portal-1.22.1.tar.xz \
    d4879ddb3d65ff1a8f19187497e6f13dc5d267bcac404a5d501218be355753d3
apply xdg-desktop-portal-1.22.1 xdg-desktop-portal-save-restore
meson setup xdp-build xdg-desktop-portal-1.22.1 --prefix="$PREFIX" --libdir=lib64 \
    -Ddocumentation=disabled -Dman-pages=disabled -Dtests=disabled
ninja -C xdp-build install
