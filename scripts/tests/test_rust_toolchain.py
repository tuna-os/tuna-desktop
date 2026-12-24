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
UNPINNED = re.compile(
    # The action reads no rust-toolchain.toml: it installs a second toolchain.
    r"dtolnay/rust-toolchain|actions-rs/toolchain|"
    r"(?:\btoolchain:|RUSTUP_TOOLCHAIN\s*[:=]|--default-toolchain|(?<=\s)\+|"
    r"\brustup\s+(?:toolchain\s+install|default|override\s+set|run|install))"
    r"\s*" + FLOATING
)


def unpinned(text):
    """The lines of a workflow (comments apart) that ask for a floating Rust."""
    return [line.strip() for line in text.splitlines()
            if not line.lstrip().startswith("#") and UNPINNED.search(line)]


class Pin(unittest.TestCase):
    def test_the_channel_is_an_exact_release(self):
        with (ROOT / "rust-toolchain.toml").open("rb") as handle:
            toolchain = tomllib.load(handle)["toolchain"]
        self.assertRegex(toolchain["channel"], r"^\d+\.\d+\.\d+$")
        self.assertLessEqual({"rustfmt", "clippy"}, set(toolchain["components"]))

    def test_no_workflow_asks_for_an_unpinned_toolchain(self):
        files = sorted((ROOT / ".github/workflows").glob("*.yml"))
        files += sorted((ROOT / ".github/actions").glob("*/action.yml"))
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


class Detector(unittest.TestCase):
    def test_floating_requests_are_found(self):
        for line in ("          toolchain: stable", '  toolchain: "beta"', "  toolchain: nightly",
                     "      RUSTUP_TOOLCHAIN: stable", "  RUSTUP_TOOLCHAIN=stable cargo build",
                     "  rustup toolchain install stable --profile minimal",
                     "  cargo +stable build", "  rustup default stable",
                     "  - uses: dtolnay/rust-toolchain@stable"):
            self.assertEqual(unpinned(line), [line.strip()], line)

    def test_pinned_requests_pass(self):
        for line in ("  run: rustup toolchain install", "  toolchain: 1.101.0",
                     "  RUSTUP_TOOLCHAIN: nightly-2026-12-17", "  cargo +1.101.0 build",
                     "  go-version: stable", "  # cargo +stable build"):
            self.assertEqual(unpinned(line), [], line)


if __name__ == "__main__":
    unittest.main()
