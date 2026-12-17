#!/bin/sh
# Inside the session-restore-gtk container: build GTK 4.23.2, the last GTK
# release with the public GtkApplication:support-save API (4.23.3 dropped
# it and deferred session save to GTK 4.26, gtk!10196), into PREFIX.
#
# Usage: build-gtk.sh PREFIX
#
# Pinned by release tag, tag commit and the release tarball's SHA-256
# (download.gnome.org's gtk-4.23.2.sha256sum). Only the library is built:
# no demos, tests, docs, introspection, X11, media or Vulkan. PREFIX gets
# lib64/libgtk-4.so*, the headers and pkg-config file the test client
# compiles against, COPYING, and tuna-gtk-build.json (the receipt). The
# library is never installed over the container's own GTK 4.24: clients
# pick it with LD_LIBRARY_PATH. Move the pin to GTK 4.26 when it ships.
set -eu
PREFIX="${1:?usage: build-gtk.sh PREFIX}"
VERSION=4.23.2
TAG_COMMIT=2796624a664a71c1e50bd204af45ebc41714598c
TARBALL_SHA256=36de8f85b30a9967cf9555a0717ed65046a196b9b3cda02dcf84c116a01ee602
URL="https://download.gnome.org/sources/gtk/4.23/gtk-$VERSION.tar.xz"
work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT INT TERM
started="$(date +%s)"
curl --fail --location --silent --show-error --retry 3 --max-time 300 --output "$work/gtk.tar.xz" "$URL"
printf '%s  %s\n' "$TARBALL_SHA256" "$work/gtk.tar.xz" | sha256sum --check --status || {
    echo "build-gtk.sh: gtk-$VERSION.tar.xz does not match its pinned SHA-256" >&2
    exit 1
}
tar -xJf "$work/gtk.tar.xz" -C "$work"
source="$work/gtk-$VERSION"
grep -q "version: '$VERSION'" "$source/meson.build"
meson setup "$work/build" "$source" --prefix="$PREFIX" --libdir=lib64 --buildtype=release \
    --wrap-mode=nofallback -Dx11-backend=false -Dwayland-backend=true -Dbroadway-backend=false \
    -Dmedia-gstreamer=disabled -Dprint-cups=disabled -Dprint-cpdb=disabled -Dvulkan=disabled \
    -Dcloudproviders=disabled -Dsysprof=disabled -Dtracker=disabled -Dcolord=disabled \
    -Daccesskit=disabled -Dintrospection=disabled -Ddocumentation=false -Dscreenshots=false \
    -Dman-pages=false -Dbuild-demos=false -Dbuild-testsuite=false -Dbuild-examples=false \
    -Dbuild-tests=false
ninja -C "$work/build"
meson install -C "$work/build" --quiet
cp "$source/COPYING" "$PREFIX/COPYING"
library="$(ls "$PREFIX"/lib64/libgtk-4.so.1.*)"
export VERSION TAG_COMMIT TARBALL_SHA256 URL library
SECONDS_TAKEN="$(( $(date +%s) - started ))"
export SECONDS_TAKEN
python3 - "$PREFIX/tuna-gtk-build.json" <<'PY'
import hashlib, json, os, platform, subprocess, sys
env = os.environ
lib = env["library"]
receipt = {
    "scope": "test toolkit for the session restore gate only; never shipped",
    "gtk_version": env["VERSION"],
    "gtk_tag": env["VERSION"],
    "gtk_tag_commit": env["TAG_COMMIT"],
    "tarball_url": env["URL"],
    "tarball_sha256": env["TARBALL_SHA256"],
    "library": os.path.basename(lib),
    "library_sha256": hashlib.sha256(open(lib, "rb").read()).hexdigest(),
    "build_seconds": int(env["SECONDS_TAKEN"]),
    "compiler": subprocess.check_output(["cc", "--version"], text=True).splitlines()[0],
    "os_release": open("/etc/os-release").read(),
    "machine": platform.machine(),
    "license": "LGPL-2.1-or-later; COPYING retained",
}
with open(sys.argv[1], "w") as fh:
    json.dump(receipt, fh, indent=2)
    fh.write("\n")
PY
printf 'GTK %s built into %s in %s s\n' "$VERSION" "$PREFIX" "$SECONDS_TAKEN"
