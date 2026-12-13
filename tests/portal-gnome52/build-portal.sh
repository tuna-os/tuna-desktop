#!/bin/sh
# Inside the portal-gnome52 container: build xdg-desktop-portal-gnome from
# upstream main (ScreenCast v6: PipeWireStreamAddedV2 and pipewire-serial,
# GNOME 52) into PREFIX as a DESTDIR staging root.
#
# Usage: build-portal.sh PREFIX
#
# Pinned by commit SHA and archive SHA-256 for both xdg-desktop-portal-gnome
# and its libgxdp meson subproject so meson builds offline-hermetically with
# --wrap-mode=nofallback.
set -eu
PREFIX="${1:?usage: build-portal.sh PREFIX}"
COMMIT=5026cf3f678c96a4ff5925e1ea8d9ed31e9cc315
TARBALL_SHA256=e09bdfc7c843a53cbf614ad814c71f1e0960650f24654adc4dea5d15be648b2d
LIBGXDP_COMMIT=df896e3412b749947bc6f62a91a1aac8e6b6d19b
LIBGXDP_SHA256=ec54cba652b26cce2468b3f03447fb8737506a8b73bd568114b1d978658ce360
URL="https://gitlab.gnome.org/GNOME/xdg-desktop-portal-gnome/-/archive/$COMMIT/xdg-desktop-portal-gnome-$COMMIT.tar.bz2"
LIBGXDP_URL="https://gitlab.gnome.org/GNOME/libgxdp/-/archive/$LIBGXDP_COMMIT/libgxdp-$LIBGXDP_COMMIT.tar.bz2"

work="$(mktemp -d)"
trap 'rm -rf "$work"' EXIT INT TERM
started="$(date +%s)"

curl --fail --location --silent --show-error --retry 3 --max-time 300 --output "$work/xdpg.tar.bz2" "$URL"
printf '%s  %s\n' "$TARBALL_SHA256" "$work/xdpg.tar.bz2" | sha256sum --check --status || {
    echo "build-portal.sh: xdg-desktop-portal-gnome tarball does not match pinned SHA-256" >&2
    exit 1
}
curl --fail --location --silent --show-error --retry 3 --max-time 300 --output "$work/libgxdp.tar.bz2" "$LIBGXDP_URL"
printf '%s  %s\n' "$LIBGXDP_SHA256" "$work/libgxdp.tar.bz2" | sha256sum --check --status || {
    echo "build-portal.sh: libgxdp tarball does not match pinned SHA-256" >&2
    exit 1
}

tar -xjf "$work/xdpg.tar.bz2" -C "$work"
source="$work/xdg-desktop-portal-gnome-$COMMIT"
tar -xjf "$work/libgxdp.tar.bz2" -C "$source/subprojects"
rm -rf "$source/subprojects/libgxdp"
mv "$source/subprojects/libgxdp-$LIBGXDP_COMMIT" "$source/subprojects/libgxdp"

grep -q 'pipewire-stream-added-v2' "$source/src/gnomescreencast.c"
grep -q 'pipewire-serial' "$source/src/gnomescreencast.c"

meson setup "$work/build" "$source" --prefix=/usr --libexecdir=libexec --buildtype=release \
    --wrap-mode=nofallback -Dsystemd=disabled
ninja -C "$work/build"
DESTDIR="$PREFIX" meson install -C "$work/build" --no-rebuild --quiet
cp "$source/COPYING" "$PREFIX/COPYING"

binary="$PREFIX/usr/libexec/xdg-desktop-portal-gnome"
test -x "$binary"
export COMMIT TARBALL_SHA256 URL LIBGXDP_COMMIT LIBGXDP_SHA256 LIBGXDP_URL binary
SECONDS_TAKEN="$(( $(date +%s) - started ))"
export SECONDS_TAKEN
python3 - "$PREFIX/tuna-portal-build.json" <<'PY'
import hashlib, json, os, platform, subprocess, sys
env = os.environ
bin_path = env["binary"]
receipt = {
    "scope": "test portal backend from GNOME main for the ScreenCast v5 gate only; never shipped",
    "commit": env["COMMIT"],
    "tarball_url": env["URL"],
    "tarball_sha256": env["TARBALL_SHA256"],
    "libgxdp_commit": env["LIBGXDP_COMMIT"],
    "libgxdp_tarball_url": env["LIBGXDP_URL"],
    "libgxdp_tarball_sha256": env["LIBGXDP_SHA256"],
    "binary_sha256": hashlib.sha256(open(bin_path, "rb").read()).hexdigest(),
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
printf 'xdg-desktop-portal-gnome (%s) built into %s in %s s\n' "$COMMIT" "$PREFIX" "$SECONDS_TAKEN"
