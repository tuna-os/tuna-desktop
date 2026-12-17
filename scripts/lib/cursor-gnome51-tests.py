#!/usr/bin/env python3
"""The GNOME 51 cursor comparison rejects every way the drawn cursor can differ."""
import importlib.util
from pathlib import Path
import unittest
from PIL import Image

spec = importlib.util.spec_from_file_location("cursor_gnome51", Path(__file__).with_name("cursor-gnome51.py"))
proof = importlib.util.module_from_spec(spec)
spec.loader.exec_module(proof)
REFERENCES = Path(__file__).resolve().parents[2] / "tests/gnome-reference/cursor"
BACKGROUND = (143, 63, 208)


class CursorGnome51Tests(unittest.TestCase):
    def capture(self, reference, at=(40, 40), offset=(0, 0)):
        image = Image.new("RGB", (120, 120), BACKGROUND)
        image.paste(proof.expected(reference, BACKGROUND),
                    (at[0] + offset[0], at[1] + offset[1]))
        return image

    def reference(self, key="default-1"):
        return Image.open(REFERENCES / f"cursor-{key}.png")

    def test_gnome_sprite_drawn_at_its_hotspot_passes(self):
        for key, hot in [("default-1", (8, 7)), ("text-2", (30, 30))]:
            reference = self.reference(key)
            capture = self.capture(reference)
            receipt = proof.verify(capture, 40 + hot[0], 40 + hot[1], reference, hot, BACKGROUND, 2)
            self.assertEqual(receipt["max_difference"], 0)

    def test_displaced_sprite_fails(self):
        reference = self.reference()
        for offset in [(1, 0), (0, 1)]:
            with self.assertRaises(AssertionError):
                proof.verify(self.capture(reference, offset=offset), 48, 47, reference, (8, 7), BACKGROUND, 2)

    def test_another_rasterization_fails(self):
        reference = self.reference()
        capture = self.capture(reference)
        # The arrow's tip, as resvg left it uncovered (#1523): 3 levels off.
        r, g, b = capture.getpixel((47, 46))
        capture.putpixel((47, 46), (r, g, max(0, b - 3)))
        with self.assertRaises(AssertionError):
            proof.verify(capture, 48, 47, reference, (8, 7), BACKGROUND, 2)

    def test_larger_image_fails(self):
        reference = self.reference()
        capture = self.capture(reference)
        capture.putpixel((40 + 32, 50), (0, 0, 0))
        with self.assertRaises(AssertionError):
            proof.verify(capture, 48, 47, reference, (8, 7), BACKGROUND, 2)

    def test_manifest_covers_every_reference(self):
        import hashlib
        import json
        manifest = json.loads((REFERENCES / "manifest.json").read_text())
        pngs = sorted(p.name for p in REFERENCES.glob("*.png"))
        self.assertEqual(pngs, sorted(f"cursor-{key}.png" for key in manifest["shapes"]))
        for key, entry in manifest["shapes"].items():
            data = (REFERENCES / f"cursor-{key}.png").read_bytes()
            self.assertEqual(hashlib.sha256(data).hexdigest(), entry["sha256"], key)
            with Image.open(REFERENCES / f"cursor-{key}.png") as image:
                self.assertEqual(list(image.size), [entry["width"], entry["height"]])


if __name__ == "__main__":
    unittest.main()
