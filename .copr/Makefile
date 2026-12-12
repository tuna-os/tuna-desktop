# Fedora COPR make_srpm entry point (#1365).
# COPR invokes: make -f .copr/Makefile srpm outdir=<dir> spec=<spec>
outdir ?= .
spec ?= packaging/copr/tuna-desktop.spec

.PHONY: srpm
srpm:
	@set -eu; \
	command -v cargo >/dev/null 2>&1 || dnf -y install cargo; \
	tag="$$(git describe --tags --exact-match --match 'v[0-9]*' HEAD 2>/dev/null || true)"; \
	if [ -n "$$tag" ]; then \
		semver="$${tag#v}"; \
	else \
		semver="$$(awk -F= '/^_semver=/{print $$2}' packaging/arch/PKGBUILD)"; \
	fi; \
	work="$$(mktemp -d)"; \
	trap 'rm -rf "$$work"' EXIT; \
	mkdir -p "$$work/sources" "$(outdir)"; \
	git archive --format=tar.gz --prefix="tuna-desktop-$$semver/" HEAD \
		-o "$$work/sources/tuna-desktop-$$semver.tar.gz"; \
	mkdir -p "$$work/stage"; \
	cp Cargo.toml Cargo.lock "$$work/stage/"; \
	cp -a crates third-party "$$work/stage/"; \
	cargo vendor --locked --manifest-path "$$work/stage/Cargo.toml" "$$work/stage/vendor" >/dev/null; \
	tar -C "$$work/stage" -czf "$$work/sources/tuna-desktop-$$semver-vendor.tar.gz" vendor; \
	rpmbuild -bs --with vendored \
		--define "tuna_semver $$semver" \
		--define "_sourcedir $$work/sources" \
		--define "_srcrpmdir $(outdir)" \
		"$(spec)"
