# Fedora COPR's make_srpm method (#1365) runs, as root in a minimal Fedora
# chroot with network access:
#   make -f .copr/Makefile srpm outdir=DIR spec=PATH
# VERSION=X.Y.Z[-beta.N|-rc.N] after `srpm` replaces the release tag on HEAD,
# for CI.
# The spec is always packaging/copr/tuna-desktop.spec; spec= is not used.
root := $(abspath $(dir $(lastword $(MAKEFILE_LIST)))/..)

# Only make's command line sets these: an assignment here beats a variable
# inherited from the environment, which must not replace the release tag.
outdir :=
VERSION :=

# The checkout may belong to another user, which git refuses by default;
# trust it for this target only, without writing to anyone's git config.
srpm: export GIT_CONFIG_COUNT := 1
srpm: export GIT_CONFIG_KEY_0 := safe.directory
srpm: export GIT_CONFIG_VALUE_0 := $(root)

.PHONY: srpm
srpm:
	@test -n "$(outdir)" || { echo "usage: make -f .copr/Makefile srpm outdir=DIR [VERSION=SEMVER]" >&2; exit 2; }
	{ command -v git && command -v rpmbuild && command -v python3 && command -v curl; } >/dev/null || dnf -y install git rpm-build python3 curl
	"$(root)/scripts/tuna-copr-srpm" "$(outdir)" $(if $(VERSION),--version "$(VERSION)")
