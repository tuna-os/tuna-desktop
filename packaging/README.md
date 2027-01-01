# Packaging

| Target | Path | Built by |
|---|---|---|
| Flatpak that saves a transfer list on any GNOME computer (not published) | `packaging/flatpak/org.tunaos.TransferApp.yml` | Not in CI |
| Debian / Ubuntu `.deb` (Ubuntu 26.04) | `scripts/tuna-release` | CI `journey` job |
| Arch Linux package (TunaOS Marlin) | `packaging/arch/PKGBUILD` | CI `arch-package` job |
| AUR recipe `tuna-desktop-git` (not published yet) | `scripts/tuna-aur-recipe OUTDIR`, which derives it from `packaging/arch/PKGBUILD` | CI `aur-package` job, which builds it with `makepkg` and runs the nested smoke proof on the installed package (#1365) |
| Fedora COPR package (not published yet) | `packaging/copr/tuna-desktop.spec`; `.copr/Makefile` has COPR's `srpm` target, where `scripts/tuna-copr-srpm OUTDIR` writes the release tag's version into the source RPM's spec | CI `fedora-package` job, which builds the source RPM through that Makefile, rebuilds it and runs the nested smoke proof on the installed package (#1365) |
| Nix flake (`nix run .#nested`) | `flake.nix`, `flake.lock` | CI `nix-package` job, which runs the nested smoke proof and `runa/nix` on it |
| Marlin preview image | `packaging/marlin/Containerfile` | CI `marlin-image` job (main) |

All three stamp the version from the git tag, and every binary's
`--version` must match it; `crates/compositor/tests/release_contract.rs`
pins that for all three.

## TunaOS Marlin

Marlin (`ghcr.io/tuna-os/marlin`) is TunaOS's Arch Linux bootc variant
and Tuna Desktop's first platform. Its GNOME image ships GNOME 51, Tuna Desktop's
parity baseline. The preview image layers the Tuna Desktop package on
`marlin:gnome`, so baseline and candidate share one image family.

The preview image offers "Tuna Desktop (preview)" on the GDM login screen
beside GNOME: the DRM/KMS backend runs the hardware session (#52), the
lock screen unlocks through PAM (`/etc/pam.d/tuna-lock`, #62; fingerprint
through `/etc/pam.d/tuna-lock-fingerprint`), and the
power menu logs out back to GDM. A "Tuna Desktop (nested preview)" launcher
also opens Tuna Desktop in a window inside GNOME. Upstreaming a `marlin:tuna`
flavor to `tuna-os/tunaOS` (#69) follows once hardware runs in the VM
lane (#68) are green.

The Arch package, `.deb`, and RPM ship Runa (`runa-tuna`, ADR 0027) as the
desktop shell, with `tuna-settings`, and the deprecated `tuna-shell-gtk`. They
require Mesa's software Vulkan driver, lavapipe (`vulkan-swrast` on Arch, part of
`mesa-vulkan-drivers` elsewhere), so Runa also starts on a computer whose graphics
card has no Vulkan driver. Their builds run `runa/setup`,
which fetches Rune over the network. The legacy `tuna-shell-host` painter has been retired.
The `.deb` targets Ubuntu 26.04; Debian 13 requires a separate packaged
backport and installed-session qualification (see `docs/install.md`).

The `.deb` requires `libgtk-4-1 (>= 4.14)` (`tuna-shell-gtk` builds with
`gtk4`'s `v4_14` feature). Both packages require Python 3, the interpreter of the shipped
`/usr/libexec/tuna-geoclue-agent-policy` image-construction helper. GeoClue
is optional: the `.deb` recommends `geoclue-2.0` and the PKGBUILD lists
`geoclue` in `optdepends`. Without the service the shell's location agent
hides its panel indicator and the session otherwise runs normally. Flatpak
is optional too (suggested, or in `optdepends`): without it `tuna-transfer-app`
carries settings and no apps. An image
that runs the helper must install GeoClue itself, because the helper reads
GeoClue's packaged `/etc/geoclue/geoclue.conf`; the Marlin `Containerfile`
does so explicitly. The helper checks that file against the pacman, dpkg, rpm
or portage database. An image built without a package database (a
BuildStream image such as Ohio) runs it as
`TUNA_IMAGE_BUILD=1 tuna-geoclue-agent-policy --image-build-vendor --destdir "$DESTDIR"`
with GeoClue staged: it takes the build's own `geoclue.conf` as the vendor
default and writes `etc/geoclue/conf.d/00-tuna-desktop-agent.conf` and its
receipt below `$DESTDIR`. That mode is refused when a package database is
present.

The release builder uses `dpkg-deb --root-owner-group`. CI verifies original
archive ownership with `scripts/check-release-package`, then runs
`scripts/check-deb-clean-install` on a pristine `ubuntu:26.04` container
without recommendations. Installed GTK session and real greeter acceptance
are separate from this clean dependency and binary-version check.

Try the preview on a Marlin machine:

```sh
sudo bootc switch ghcr.io/tuna-os/tuna-desktop/marlin-tuna-preview:latest
```

## Upgrading from the former name

<!-- tuna-rename: keep-begin -->

The rename landed in #536; #505 tracks its compatibility transition. The
package is `tuna-desktop` (not `tuna`: Fedora ships an unrelated package),
with replacement/conflict/provision relations for `roost`. Those relations
do not migrate a saved login choice, user data or a running executable.

Fresh and upgraded packages temporarily retain exactly two regular legacy
paths: `/usr/share/wayland-sessions/roost.desktop` and
`/etc/pam.d/roost-lock`. The hidden session entry executes `tuna-session`;
it does **not** change GDM's remembered desktop-file name. Explicitly choose
**Tuna Desktop** at a later login and verify the next login remembers it.
The old PAM name remains necessary for an already-running pre-rename
compositor. Old binary symlinks and `ROOST_*` environment aliases stay removed.

The compositor startup guard adopts safe old-only settings with relative
links, including when the beta was installed but never launched. It stops
on conflicting or unsafe state instead of overwriting, merging or deleting
data. Debian conffiles, Arch backup files and Marlin deployments have
different preservation/recovery behavior; none is replaced with a cleanup
hook. Read the [upgrade and recovery guide](../docs/legacy-upgrade.md),
including its explicitly unqualified native routes and bridge-removal gates.
<!-- tuna-rename: keep-end -->

Other branches rename themselves with `scripts/rename-to-tuna`.
