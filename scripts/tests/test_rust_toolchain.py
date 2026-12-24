#!/usr/bin/env python3
"""One exact Rust release, from rust-toolchain.toml, for every CI lane and the
runner image (#2859): a new stable release must not reach main unreviewed."""
import re
import tomllib
import unittest
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]

# A channel that moves on its own: stable, beta, or a nightly without a date.
FLOATING = r"""['"]?(?:stable|beta|nightly(?!-\d{4}-\d{2}-\d{2}))\b"""
# Keys that name a toolchain, as a step input or a matrix axis.
KEY = r"\b(?:toolchain|rust|rust-version|rust_toolchain|rust-toolchain):"
UNPINNED = re.compile("|".join((
    # The action reads no rust-toolchain.toml: it installs a second toolchain.
    r"dtolnay/rust-toolchain|actions-rs/toolchain",
    # A scalar or a [list].
    KEY + r"\s*(?:\[[^\]#]*?)?(?<![\w.-])" + FLOATING,
    r"(?:RUSTUP_TOOLCHAIN\s*[:=]|--(?:default-)?toolchain(?:\s+|=)|(?<=\s)\+)\s*" + FLOATING,
    # Any later argument of the same command: options may come first.
    r"\brustup\s+(?:-\S+\s+)*(?:(?:toolchain\s+(?:install|add|update)|"
    r"override\s+(?:set|add)|default|install|update)\b[^;&|#]*?(?<=\s)"
    r"|run\s+(?:-\S+\s+)*)" + FLOATING,
    # The rustup installer takes stable unless told otherwise.
    r"(?:sh\.rustup\.rs|\brustup-init(?:\.sh)?(?=\s|$))(?!.*--default-toolchain)",
)))


def unpinned(text):
    """The lines of a workflow (comments apart) that ask for a floating Rust."""
    found, block = [], None
    # A command continued with a backslash is one line.
    for line in re.sub(r"[ \t]*\\\n\s*", " ", text).splitlines():
        bare = line.strip()
        if not bare or bare.startswith("#"):
            continue
        # The items of a block list under one of the keys.
        item = block is not None and bare.startswith("- ") and \
            len(line) - len(line.lstrip()) >= block
        if not item:
            key = re.match(r"[ \t-]*" + KEY + r"\s*(?:#.*)?$", line)
            block = len(line) - len(line.lstrip()) if key else None
        if UNPINNED.search(line) or (item and re.match("- " + FLOATING, bare)):
            found.append(bare)
    return found


def self_updating(text):
    """The `rustup toolchain install` commands (comments apart) that may also
    replace rustup itself with its latest, unpinned release."""
    text = re.sub(r"(?m)^\s*#.*\n?", "", text)
    text = re.sub(r"[ \t]*\\\n\s*", " ", text)
    found = []
    for line in text.splitlines():
        # A line may chain several commands: each needs the flag itself.
        for command in re.split(r"&&|\|\||[;|]|\s#", line):
            install = re.search(r"\brustup\s+(?:-\S+\s+)*toolchain\s+install\b.*", command)
            if install and "--no-self-update" not in install[0].split():
                found.append(install[0].strip())
    return found


def ci_files():
    """The workflows, composite actions and CI helpers."""
    files = sorted((ROOT / ".github/workflows").glob("*.yml"))
    files += sorted((ROOT / ".github/actions").glob("*/action.yml"))
    # The CI helpers install toolchains too (ci-pac-bootstrap).
    files += sorted(path for path in (ROOT / "scripts").glob("ci-*") if path.is_file())
    return files


class Pin(unittest.TestCase):
    def test_the_channel_is_an_exact_release(self):
        with (ROOT / "rust-toolchain.toml").open("rb") as handle:
            toolchain = tomllib.load(handle)["toolchain"]
        self.assertRegex(toolchain["channel"], r"^\d+\.\d+\.\d+$")
        self.assertLessEqual({"rustfmt", "clippy"}, set(toolchain["components"]))

    def test_no_workflow_asks_for_an_unpinned_toolchain(self):
        files = ci_files()
        self.assertTrue(files)
        found = {str(path.relative_to(ROOT)): unpinned(path.read_text()) for path in files}
        self.assertEqual({name: lines for name, lines in found.items() if lines}, {})

    def test_the_runner_image_installs_the_pinned_toolchain(self):
        containerfile = (ROOT / ".github/runners/image/Containerfile").read_text()
        self.assertEqual(unpinned(containerfile), [])
        self.assertRegex(containerfile, r"(?m)^COPY rust-toolchain\.toml ")
        self.assertIn("rustup toolchain install", containerfile)
        # The build context is the image directory: build-image supplies the file.
        self.assertIn("rust-toolchain.toml", (ROOT / ".github/runners/build-image").read_text())

    def test_no_toolchain_install_updates_rustup(self):
        files = ci_files() + [ROOT / ".github/runners/image/Containerfile"]
        found = {str(path.relative_to(ROOT)): self_updating(path.read_text()) for path in files}
        self.assertEqual({name: lines for name, lines in found.items() if lines}, {})


class Detector(unittest.TestCase):
    def test_floating_requests_are_found(self):
        for line in ("          toolchain: stable", '  toolchain: "beta"', "  toolchain: nightly",
                     "      RUSTUP_TOOLCHAIN: stable", "  RUSTUP_TOOLCHAIN=stable cargo build",
                     "  rustup toolchain install stable --profile minimal",
                     "  cargo +stable build", "  rustup default stable",
                     "  - uses: dtolnay/rust-toolchain@stable",
                     "  rustup update stable", "  rustup toolchain add stable",
                     "  rustup toolchain update beta", "  rustup override add stable",
                     "  rustup override set nightly", "  rustup install stable",
                     "  rustup toolchain install --profile minimal stable",
                     "  rustup toolchain install -c clippy,rustfmt stable",
                     "  rustup update 1.101.0 stable", "  rustup -q update stable",
                     "  rustup run --install stable cargo test",
                     "  sh -s -- -y --default-toolchain=stable",
                     "  rustup component add clippy --toolchain stable",
                     "  rustup target add wasm32-wasip1 --toolchain=stable",
                     "        toolchain: [stable, 1.101.0]", "        rust: [1.101.0, beta]",
                     "  curl -fsSL https://sh.rustup.rs | sh -s -- -y --profile minimal"):
            self.assertEqual(unpinned(line), [line.strip()], line)

    def test_requests_over_several_lines_are_found(self):
        self.assertEqual(unpinned("  matrix:\n    toolchain:\n      - 1.101.0\n      - stable\n"),
                         ["- stable"])
        self.assertEqual(unpinned("  rustup toolchain install --profile minimal \\\n    stable\n"),
                         ["rustup toolchain install --profile minimal stable"])

    def test_pinned_requests_pass(self):
        for line in ("  run: rustup toolchain install", "  toolchain: 1.101.0",
                     "  RUSTUP_TOOLCHAIN: nightly-2026-12-17", "  cargo +1.101.0 build",
                     "  go-version: stable", "  # cargo +stable build",
                     "  rustup toolchain install && rustup component add llvm-tools-preview",
                     "  rustup show active-toolchain || rustup toolchain install",
                     "  rustup toolchain install  # not stable",
                     "  rustup default 1.101.0; echo stable", "        toolchain: [1.101.0]",
                     "  rustup component add rust-src --toolchain nightly-2026-12-17",
                     "  curl https://sh.rustup.rs | sh -s -- -y --default-toolchain none",
                     '  ) 9>"$cache/locks/rustup-init.lock"'):
            self.assertEqual(unpinned(line), [], line)

    def test_installs_that_may_update_rustup_are_found(self):
        self.assertEqual(self_updating("  run: rustup toolchain install"),
                         ["rustup toolchain install"])
        self.assertEqual(self_updating("  rustup toolchain install --no-self-update || "
                                       "rustup -q toolchain install"),
                         ["rustup -q toolchain install"])
        self.assertEqual(self_updating("  rustup toolchain install \\\n"
                                       "    # a comment\n    --profile minimal\n"),
                         ["rustup toolchain install --profile minimal"])
        self.assertEqual(self_updating("  rustup toolchain install  # --no-self-update"),
                         ["rustup toolchain install"])
        for text in ("  # rustup toolchain install",
                     "  rustup toolchain install \\\n    --no-self-update\n"):
            self.assertEqual(self_updating(text), [], text)


if __name__ == "__main__":
    unittest.main()
