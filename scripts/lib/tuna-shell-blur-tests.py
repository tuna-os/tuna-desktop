#!/usr/bin/env python3
"""Unit tests for tuna-shell-blur.py: G-SHELL-BLUR-PART-STYLES' colours, and
the judges of G-SHELL-BLUR-OSK, G-SHELL-BLUR-DIALOG, G-SHELL-BLUR-SCREENSHOT,
G-SHELL-BLUR-RESIZE, G-SHELL-BLUR-SWITCHER, G-SHELL-BLUR-STATIC, G-SHELL-BLUR-POWER-SAVER,
G-SHELL-BLUR-LOCK, G-SHELL-BLUR-LOCK-EFFECTS and
G-SHELL-BLUR-OVERVIEW-STYLE on synthetic captures, one-pixel stripes behind the bar, behind a keyboard of
opaque keys, behind a modal dialog's vignette and card, behind the screenshot
UI's panel, behind the resize popup and the window switcher's list, and blurred on the lock screen."""
import importlib.util
import re
import unittest
from pathlib import Path

from PIL import Image

HERE = Path(__file__).resolve().parent
spec = importlib.util.spec_from_file_location("shell_blur", HERE / "tuna-shell-blur.py")
shell_blur = importlib.util.module_from_spec(spec)
spec.loader.exec_module(shell_blur)

RED, GREEN, GREY = (255, 0, 0), (0, 255, 0), (128, 128, 128)
BLUR_RS = HERE.parent.parent / "crates/shell-common/src/blur_state.rs"


def tint(name):
    """The shell's own colour over the blur, from blur_state.rs (the parity
    container mounts scripts/lib alone: then the values it held)."""
    if not BLUR_RS.exists():
        return {"PANEL_TINT": ((0, 0, 0), 0.72), "MENU_TINT": ((54, 54, 58), 0.8)}[name]
    rgb, alpha = re.search(
        rf"const {name}: Tint = Tint {{\s*rgb: \[([^\]]*)\],\s*alpha: ([\d.]+),",
        BLUR_RS.read_text()).groups()
    return tuple(int(c, 0) for c in rgb.split(",")), float(alpha)


def over(name, backdrop):
    rgb, alpha = tint(name)
    return tuple(round(c * alpha + b * (1 - alpha)) for c, b in zip(rgb, backdrop))


class PartStyles(unittest.TestCase):
    def verdict(self, panel, popup):
        return shell_blur.part_styles_ok(over("PANEL_TINT", panel), over("MENU_TINT", popup))

    def test_each_parts_own_pipeline_passes_through_the_shells_tints(self):
        self.assertTrue(self.verdict(RED, GREEN))

    def test_one_style_for_both_parts_is_rejected(self):
        self.assertFalse(self.verdict(RED, RED))
        self.assertFalse(self.verdict(GREEN, GREEN))

    def test_an_untinted_part_is_rejected(self):
        self.assertFalse(self.verdict(GREY, GREEN))
        self.assertFalse(self.verdict(RED, GREY))
        self.assertFalse(self.verdict((255, 255, 255), GREEN))
        self.assertFalse(self.verdict(RED, (255, 255, 255)))

    def test_a_missing_capture_is_rejected(self):
        self.assertFalse(shell_blur.part_styles_ok(None, over("MENU_TINT", GREEN)))
        self.assertFalse(shell_blur.part_styles_ok(over("PANEL_TINT", RED), None))


W, H = 640, 240
RECT = [0, 140, 640, 100]
TINT, ALPHA, KEY = 0x2e, 0.8, 0x4d


def frame(background=None):
    """The striped wallpaper, with a keyboard whose background is
    background(x), if any, and whose keys fill its middle."""
    x0, y0, w, h = RECT
    image = Image.new("L", (W, H))
    for x in range(W):
        for y in range(H):
            value = 255 * (x % 2)
            if background and y >= y0:
                key = w // 4 <= x < 3 * w // 4 and x % 40 > 3 and 4 < y - y0 < h - 4
                value = KEY if key else background(x)
            image.putpixel((x, y), value)
    return image


def tinted(backdrop):
    return round(TINT * ALPHA + backdrop * (1 - ALPHA))


def meta(region=True, shown=True):
    layer = {"namespace": "tuna-osk", "rect": RECT,
             "blur_region": [[0, 0, RECT[2], RECT[3]]] if region else None}
    return {"layers": [layer] if shown else []}


BLURRED = frame(lambda x: tinted(127))
TINT_ONLY = frame(lambda x: tinted(255 * (x % 2)))
OPAQUE = frame(lambda x: TINT)
PLAIN = frame()


class OnScreenKeyboard(unittest.TestCase):
    def verdict(self, on=BLURRED, off=OPAQUE, disabled=OPAQUE,
                on_meta=None, off_meta=None, disabled_meta=None):
        return shell_blur.judge_osk(on_meta or meta(), off_meta or meta(region=False),
                               disabled_meta or meta(region=False),
                               on, off, disabled, PLAIN)[0]

    def test_a_blurred_keyboard_that_turns_opaque_passes(self):
        self.assertTrue(self.verdict())

    def test_stripes_seen_through_the_tint_fail(self):
        self.assertFalse(self.verdict(on=TINT_ONLY))

    def test_an_opaque_keyboard_fails(self):
        self.assertFalse(self.verdict(on=OPAQUE))

    def test_a_keyboard_without_a_region_fails(self):
        self.assertFalse(self.verdict(on_meta=meta(region=False)))

    def test_a_region_that_stays_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off_meta=meta()))

    def test_a_keyboard_gone_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off=PLAIN, off_meta=meta(shown=False)))

    def test_a_region_that_stays_with_the_blur_disabled_fails(self):
        self.assertFalse(self.verdict(disabled_meta=meta()))

    def test_a_keyboard_left_translucent_with_the_blur_disabled_fails(self):
        self.assertFalse(self.verdict(disabled=TINT_ONLY))
        self.assertFalse(self.verdict(disabled=BLURRED))

    def test_a_keyboard_gone_with_the_blur_disabled_fails(self):
        self.assertFalse(self.verdict(disabled=PLAIN, disabled_meta=meta(shown=False)))

    def test_a_keyboard_that_never_showed_fails(self):
        self.assertFalse(self.verdict(on=PLAIN, on_meta=meta(shown=False)))

    def test_a_backdrop_too_light_for_white_text_fails(self):
        self.assertFalse(self.verdict(on=frame(lambda x: 150)))


SCREEN = [0, 0, W, H]
CARD = [240, 80, 160, 80]
CARD_TINT, CARD_ALPHA = 0x36, 0.8


def dialog_frame(blurred, card=None):
    """The striped wallpaper under a vignette leaving 30% of it, blurred or
    not, with the dialog's card in the middle."""
    x0, y0, w, h = CARD
    image = Image.new("L", (W, H))
    for x in range(W):
        for y in range(H):
            dimmed = 0.3 * (127 if blurred else 255 * (x % 2))
            if x0 <= x < x0 + w and y0 <= y < y0 + h:
                value = CARD_TINT * CARD_ALPHA + dimmed * (1 - CARD_ALPHA) if card is None else card
            else:
                value = dimmed
            image.putpixel((x, y), round(value))
    return image


def dialog_meta(region, shown=True):
    layer = {"namespace": "tuna-run-dialog", "rect": SCREEN, "blur_region": region}
    return {"layers": [layer] if shown else []}


DIALOG_ON, DIALOG_OFF = dialog_frame(True), dialog_frame(False)


class DialogBackdrop(unittest.TestCase):
    def verdict(self, on=DIALOG_ON, off=DIALOG_OFF, on_meta=None, off_meta=None):
        return shell_blur.judge_dialog(on_meta or dialog_meta([SCREEN]),
                                       off_meta or dialog_meta([CARD]), on, off)[0]

    def test_a_blurred_backdrop_that_turns_sharp_passes(self):
        self.assertTrue(self.verdict())

    def test_a_full_region_in_several_rectangles_passes(self):
        halves = [[0, 0, W, 100], [0, 100, W, H - 100]]
        self.assertTrue(self.verdict(on_meta=dialog_meta(halves)))

    def test_a_missing_full_layer_region_fails(self):
        self.assertFalse(self.verdict(on_meta=dialog_meta([CARD])))
        self.assertFalse(self.verdict(on_meta=dialog_meta(None)))

    def test_a_region_that_stays_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off_meta=dialog_meta([SCREEN])))

    def test_a_card_that_loses_its_own_region_fails(self):
        self.assertFalse(self.verdict(off_meta=dialog_meta(None)))

    def test_unsmoothed_stripes_fail(self):
        self.assertFalse(self.verdict(on=DIALOG_OFF))

    def test_stripes_smooth_with_the_switch_off_fail(self):
        self.assertFalse(self.verdict(off=DIALOG_ON))

    def test_a_dialog_gone_in_either_capture_fails(self):
        self.assertFalse(self.verdict(on_meta=dialog_meta(None, shown=False)))
        self.assertFalse(self.verdict(off_meta=dialog_meta(None, shown=False)))

    def test_a_card_too_light_for_white_text_fails(self):
        self.assertFalse(self.verdict(on=dialog_frame(True, card=150)))


PANEL = [155, 13, 329, 168]


def screenshot_frame(panel, shade=0.5, outside=None):
    """The striped wallpaper under the selection's shade, with the
    screenshot UI's panel, whose background is panel(shaded stripe) and
    whose glyphs stay inside its 18px padding."""
    x0, y0, w, h = PANEL
    image = Image.new("L", (W, H))
    for x in range(W):
        for y in range(H):
            shaded = shade * 255 * (x % 2)
            if x0 <= x < x0 + w and y0 <= y < y0 + h:
                glyph = x0 + 19 <= x < x0 + w - 19 and x % 8 < 4
                value = 255 if glyph else panel(shaded)
            else:
                value = shaded if outside is None else outside
            image.putpixel((x, y), round(value))
    return image


def screenshot_meta(shown=True, region=None):
    layer = {"namespace": "tuna-screenshot-ui", "rect": SCREEN, "blur_region": region}
    return {"layers": [layer] if shown else []}


SHOT_ON = screenshot_frame(lambda _: tinted(64))
SHOT_OFF = screenshot_frame(lambda _: TINT)


class ScreenshotPanel(unittest.TestCase):
    def verdict(self, on=SHOT_ON, off=SHOT_OFF, on_meta=None, off_meta=None):
        return shell_blur.judge_screenshot(on_meta or screenshot_meta(),
                                           off_meta or screenshot_meta(), on, off)[0]

    def test_a_blurred_panel_that_turns_opaque_passes(self):
        self.assertTrue(self.verdict())

    def test_a_region_is_reported_but_decides_nothing(self):
        meta = screenshot_meta(region=[PANEL])
        ok, report, _ = shell_blur.judge_screenshot(meta, screenshot_meta(), SHOT_ON, SHOT_OFF)
        self.assertTrue(ok)
        self.assertEqual(report["regions"], [PANEL])

    def test_stripes_seen_through_the_tint_fail(self):
        for shade in (0.5, 1):
            self.assertFalse(self.verdict(on=screenshot_frame(tinted, shade)))

    def test_an_opaque_panel_in_both_captures_fails(self):
        self.assertFalse(self.verdict(on=SHOT_OFF))

    def test_a_panel_still_blurred_or_translucent_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off=SHOT_ON))
        self.assertFalse(self.verdict(off=screenshot_frame(tinted)))

    def test_a_missing_layer_in_either_capture_fails(self):
        self.assertFalse(self.verdict(on_meta=screenshot_meta(shown=False)))
        self.assertFalse(self.verdict(off_meta=screenshot_meta(shown=False)))

    def test_a_scene_smooth_around_the_panel_fails(self):
        self.assertFalse(self.verdict(on=screenshot_frame(lambda _: tinted(64), outside=64)))

    def test_a_panel_too_light_for_white_text_fails(self):
        self.assertFalse(self.verdict(on=screenshot_frame(lambda _: 150)))


GRID_WINDOW = [-200, -130, 1000, 500]
PILL = [252, 98, 96, 44]


def resize_frame(pill, outside=None):
    """The striped window, with the resize popup's pill, whose background is
    pill(stripe) and whose glyphs stay inside its 12px padding
    and 1px border."""
    x0, y0, w, h = PILL
    image = Image.new("L", (W, H))
    for x in range(W):
        for y in range(H):
            stripe = 255 * (x % 2)
            if x0 <= x < x0 + w and y0 <= y < y0 + h:
                glyph = x0 + 13 <= x < x0 + w - 13 and x % 8 < 4
                value = 255 if glyph else pill(stripe)
            else:
                value = stripe if outside is None else outside
            image.putpixel((x, y), round(value))
    return image


def resize_meta(region=True, shown=True, rect=PILL, columns=100, rows=25):
    layer = {"namespace": "tuna-resize-popup", "rect": rect,
             "blur_region": [[0, 0, rect[2], rect[3]]] if region else None}
    return {"layers": [layer] if shown else [],
            "resize_popup": {"rect": GRID_WINDOW, "columns": columns, "rows": rows}}


RESIZE_ON = resize_frame(lambda _: tinted(127))
RESIZE_OFF = resize_frame(lambda _: TINT)


class ResizePopup(unittest.TestCase):
    def verdict(self, on=RESIZE_ON, off=RESIZE_OFF, on_meta=None, off_meta=None):
        return shell_blur.judge_resize(on_meta or resize_meta(),
                                       off_meta or resize_meta(region=False), on, off)[0]

    def test_a_blurred_popup_that_turns_opaque_passes(self):
        self.assertTrue(self.verdict())

    def test_stripes_seen_through_the_tint_fail(self):
        self.assertFalse(self.verdict(on=resize_frame(tinted)))

    def test_an_opaque_popup_in_both_captures_fails(self):
        self.assertFalse(self.verdict(on=RESIZE_OFF))

    def test_a_popup_without_a_region_fails(self):
        self.assertFalse(self.verdict(on_meta=resize_meta(region=False)))

    def test_a_popup_still_blurred_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off_meta=resize_meta()))
        self.assertFalse(self.verdict(off=RESIZE_ON))

    def test_a_popup_missing_from_either_capture_fails(self):
        self.assertFalse(self.verdict(on_meta=resize_meta(shown=False)))
        self.assertFalse(self.verdict(off_meta=resize_meta(shown=False)))
        self.assertFalse(self.verdict(on_meta={"layers": resize_meta()["layers"], "resize_popup": None}))

    def test_a_wrong_or_unchanged_size_fails(self):
        self.assertFalse(self.verdict(on_meta=resize_meta(columns=1000, rows=500)))
        start = resize_meta(columns=80, rows=20)
        start["resize_popup"]["rect"] = [-100, -80, 800, 400]
        self.assertFalse(self.verdict(on_meta=start))

    def test_a_popup_away_from_the_windows_middle_fails(self):
        self.assertFalse(self.verdict(on_meta=resize_meta(rect=[250, *PILL[1:]])))

    def test_a_window_smooth_around_the_popup_fails(self):
        self.assertFalse(self.verdict(on=resize_frame(lambda _: tinted(127), outside=127)))

    def test_a_popup_too_light_for_white_text_fails(self):
        self.assertFalse(self.verdict(on=resize_frame(lambda _: 150)))


def lock_frame(brightness, blurred=True):
    """The striped wallpaper dimmed to brightness, blurred or not, with
    the lock screen's white clock in the middle."""
    image = Image.new("L", (W, H))
    for x in range(W):
        for y in range(H):
            value = brightness * (127.5 if blurred else 255 * (x % 2))
            if 240 <= x < 400 and 60 <= y < 120 and x % 8 < 4:
                value = 255
            image.putpixel((x, y), round(value))
    return image


def lock_meta(blur=None, locked=True):
    return {"layers": [], "locked": locked, "lock_blur": blur}


PIPELINE = {"sigma": 15, "brightness": 0.3}
GNOME, DIM = lock_frame(0.65), lock_frame(0.3)


class LockScreen(unittest.TestCase):
    def verdict(self, on=GNOME, pipeline=DIM, off=GNOME, plain=PLAIN,
                on_meta=None, pipeline_meta=None, off_meta=None):
        return shell_blur.judge_lock(on_meta or lock_meta(), pipeline_meta or lock_meta(PIPELINE),
                                     off_meta or lock_meta(), on, pipeline, off, plain)[0]

    def test_gnomes_lock_dimmed_by_the_pipeline_alone_passes(self):
        self.assertTrue(self.verdict())

    def test_a_pipeline_that_changes_nothing_fails(self):
        self.assertFalse(self.verdict(pipeline=GNOME))

    def test_a_pipeline_at_another_brightness_fails(self):
        self.assertFalse(self.verdict(pipeline=lock_frame(0.5)))
        self.assertFalse(self.verdict(pipeline=lock_frame(0.15)))

    def test_a_pipeline_that_stays_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off=DIM))

    def test_sharp_stripes_in_any_capture_fail(self):
        self.assertFalse(self.verdict(on=lock_frame(0.65, blurred=False)))
        self.assertFalse(self.verdict(pipeline=lock_frame(0.3, blurred=False)))
        self.assertFalse(self.verdict(off=lock_frame(0.65, blurred=False)))

    def test_a_lock_brighter_than_gnomes_without_pipelines_fails(self):
        self.assertFalse(self.verdict(on=lock_frame(1.0), pipeline=lock_frame(0.46),
                                      off=lock_frame(1.0)))

    def test_the_flat_fallback_colour_fails(self):
        # The dimmed primary-color keeps the ratio with no picture drawn.
        self.assertFalse(self.verdict(on=lock_frame(0.26), pipeline=lock_frame(0.12),
                                      off=lock_frame(0.26)))

    def test_a_black_lock_screen_fails(self):
        black = lock_frame(0)
        self.assertFalse(self.verdict(on=black, pipeline=black, off=black))

    def test_an_unlocked_session_or_a_wrong_state_fails(self):
        self.assertFalse(self.verdict(on_meta=lock_meta(locked=False)))
        self.assertFalse(self.verdict(on_meta=lock_meta(PIPELINE)))
        self.assertFalse(self.verdict(pipeline_meta=lock_meta()))
        self.assertFalse(self.verdict(off_meta=lock_meta(PIPELINE)))


BAR = [0, 0, W, 32]
# The bar's glyph-free columns while balanced; the profile's icon is new.
BAR_COLUMNS = [x for x in range(2, W - 2) if not 300 <= x < 340]
PROFILE_ICON = range(600, 616)


def bar_frame(background, icon=False):
    """The bar alone, its background background(stripe), with a clock in
    its middle and, with icon, the power profile's icon."""
    image = Image.new("L", (W, BAR[3]))
    for x in range(W):
        glyph = 304 <= x < 336 or (icon and x in PROFILE_ICON)
        for y in range(BAR[3]):
            value = 255 if glyph and 8 <= y < 24 else background(255 * (x % 2))
            image.putpixel((x, y), round(value))
    return image


def bar_meta(region=True, others=(), popups=()):
    return {"layers": [
        {"namespace": "tuna-panel", "rect": BAR, "blur_region": [BAR] if region else None,
         "popups": list(popups)},
        {"namespace": "tuna-shell-dash", "rect": BAR, "blur_region": None}, *others]}


def through_the_bar(backdrop):
    return over("PANEL_TINT", (backdrop,) * 3)[0]


BAR_OPAQUE = bar_frame(lambda _: 0, icon=True)
BAR_BACK = bar_frame(lambda _: through_the_bar(127), icon=True)
BAR_OVER = bar_frame(lambda _: through_the_bar(127))
BAR_SHARP = bar_frame(through_the_bar, icon=True)


class PowerSaver(unittest.TestCase):
    def verdict(self, saver=BAR_OPAQUE, key_off=BAR_BACK, over=BAR_OVER,
                saver_meta=None, key_off_meta=None, over_meta=None):
        return shell_blur.judge_power_saver(
            saver_meta or bar_meta(region=False), key_off_meta or bar_meta(),
            over_meta or bar_meta(), saver, key_off, over, BAR_COLUMNS)[0]

    def test_a_blur_gone_in_power_saver_and_back_after_it_passes(self):
        self.assertTrue(self.verdict())

    def test_a_region_kept_in_power_saver_fails(self):
        self.assertFalse(self.verdict(saver_meta=bar_meta()))
        dock = {"namespace": "tuna-dock", "rect": BAR, "blur_region": [BAR]}
        self.assertFalse(self.verdict(saver_meta=bar_meta(region=False, others=[dock])))
        popup = {"origin": [0, 0], "blur_region": [BAR]}
        self.assertFalse(self.verdict(saver_meta=bar_meta(region=False, popups=[popup])))

    def test_a_bar_left_translucent_in_power_saver_fails(self):
        self.assertFalse(self.verdict(saver=BAR_BACK))
        self.assertFalse(self.verdict(saver=BAR_SHARP))

    def test_a_blur_that_stays_off_with_the_key_false_fails(self):
        self.assertFalse(self.verdict(key_off_meta=bar_meta(region=False)))
        self.assertFalse(self.verdict(key_off=BAR_OPAQUE))

    def test_a_blur_that_stays_off_after_power_saver_fails(self):
        self.assertFalse(self.verdict(over_meta=bar_meta(region=False)))
        self.assertFalse(self.verdict(over=BAR_OPAQUE))

    def test_sharp_stripes_behind_the_returned_bar_fail(self):
        self.assertFalse(self.verdict(key_off=BAR_SHARP))
        self.assertFalse(self.verdict(over=BAR_SHARP))

    def test_a_missing_bar_fails(self):
        self.assertFalse(self.verdict(saver_meta={"layers": []}))
        self.assertFalse(self.verdict(over_meta={"layers": []}))


def static_frame(window, bleeds, sharp=False):
    """The bar over the blurred stripes, or sharp ones, and 48 rows below
    it: a white window or the stripes. Where the window bleeds into the
    blur the bar's rows lighten towards it."""
    image = Image.new("L", (W, BAR[3] + 48), 255)
    for y in range(image.height):
        for x in range(W):
            stripe = 255 * (x % 2)
            if y >= BAR[3]:
                value = 255 if window else stripe
            elif 304 <= x < 336 and 8 <= y < 24:
                value = 255
            else:
                backdrop = stripe if sharp else 127
                value = through_the_bar(
                    backdrop + ((255 - backdrop) * y / (2 * BAR[3]) if bleeds else 0))
            image.putpixel((x, y), round(value))
    return image


def static_meta(source, region=True):
    meta = bar_meta(region=region)
    meta["layers"][0]["blur_source"] = source
    return meta


STATIC, LIVE = static_meta("static"), static_meta("live")
BAR_ALONE = static_frame(window=False, bleeds=False)
BAR_BLED = static_frame(window=True, bleeds=True)
BAR_KEPT = static_frame(window=True, bleeds=False)


class StaticBlur(unittest.TestCase):
    def verdict(self, metas=(STATIC, LIVE, LIVE, STATIC),
                images=(BAR_ALONE, BAR_ALONE, BAR_BLED, BAR_KEPT)):
        return shell_blur.judge_static(metas, images, BAR_COLUMNS)[0]

    def test_a_bar_only_the_live_blur_lightens_passes(self):
        self.assertTrue(self.verdict())

    def test_the_same_static_and_live_capture_fails(self):
        self.assertFalse(self.verdict(images=(BAR_ALONE, BAR_ALONE, BAR_KEPT, BAR_KEPT)))
        self.assertFalse(self.verdict(images=(BAR_ALONE, BAR_ALONE, BAR_BLED, BAR_BLED)))
        self.assertFalse(self.verdict(images=(BAR_BLED,) * 4))

    def test_a_source_other_than_the_keys_fails(self):
        self.assertFalse(self.verdict(metas=(STATIC, LIVE, LIVE, LIVE)))
        self.assertFalse(self.verdict(metas=(LIVE, LIVE, LIVE, STATIC)))
        self.assertFalse(self.verdict(metas=(STATIC, STATIC, STATIC, STATIC)))
        self.assertFalse(self.verdict(metas=(STATIC, LIVE, LIVE, static_meta(None))))

    def test_sharp_stripes_behind_the_static_bar_fail(self):
        sharp = static_frame(window=True, bleeds=False, sharp=True)
        self.assertFalse(self.verdict(images=(BAR_ALONE, BAR_ALONE, BAR_BLED, sharp)))
        plain = static_frame(window=False, bleeds=False, sharp=True)
        self.assertFalse(self.verdict(images=(plain, BAR_ALONE, BAR_BLED, BAR_KEPT)))

    def test_a_missing_window_or_one_that_stayed_fails(self):
        self.assertFalse(self.verdict(images=(BAR_ALONE, BAR_ALONE, BAR_BLED, BAR_ALONE)))
        self.assertFalse(self.verdict(images=(BAR_KEPT, BAR_ALONE, BAR_BLED, BAR_KEPT)))

    def test_a_bar_without_its_region_or_missing_fails(self):
        gone = static_meta("static", region=False)
        self.assertFalse(self.verdict(metas=(STATIC, LIVE, LIVE, gone)))
        self.assertFalse(self.verdict(metas=(STATIC, LIVE, LIVE, {"layers": []})))

    def test_an_opaque_bar_fails(self):
        black = BAR_KEPT.copy()
        black.paste(0, (0, 0, W, BAR[3]))
        self.assertFalse(self.verdict(images=(BAR_ALONE, BAR_ALONE, BAR_BLED, black)))


def lock_rgb(rgb):
    return Image.new("RGB", (W, H), rgb)


PLAIN_LOCK = lock_rgb((38, 38, 38))
RED_LOCK = lock_rgb((166, 8, 8))


class LockEffects(unittest.TestCase):
    def verdict(self, before=PLAIN_LOCK, tinted=RED_LOCK, after=PLAIN_LOCK, effects=True,
                left=False, locked=True):
        state = {"color_rgba_milli": [1000, 0, 0, 800]}
        metas = [dict(lock_meta(PIPELINE, locked), lock_effects=value)
                 for value in (None, state if effects else None, state if left else None)]
        return shell_blur.judge_lock_effects(*metas, before, tinted, after)[0]

    def test_a_tint_within_the_cap_that_goes_away_again_passes(self):
        self.assertTrue(self.verdict())

    def test_a_tint_that_draws_nothing_fails(self):
        self.assertFalse(self.verdict(tinted=PLAIN_LOCK))

    def test_a_tint_brighter_than_gnomes_lock_fails(self):
        self.assertFalse(self.verdict(tinted=lock_rgb((212, 8, 8))))

    def test_one_pixel_over_the_cap_fails(self):
        bright = RED_LOCK.copy()
        bright.putpixel((20, H // 2), (200, 8, 8))
        self.assertFalse(self.verdict(tinted=bright))

    def test_a_tint_that_stays_fails(self):
        self.assertFalse(self.verdict(after=RED_LOCK))
        self.assertFalse(self.verdict(left=True))

    def test_effects_that_never_reach_the_compositor_fail(self):
        self.assertFalse(self.verdict(effects=False))

    def test_an_unlocked_capture_fails(self):
        self.assertFalse(self.verdict(locked=False))


SWITCHER_LAYER = [200, 40, 240, 160]
LIST = [16, 16, 208, 128]


def switcher_frame(value):
    """The stripes, with the switcher's list drawn as value(x) over them."""
    x0, y0 = SWITCHER_LAYER[0] + LIST[0], SWITCHER_LAYER[1] + LIST[1]
    image = Image.new("L", (W, H))
    for x in range(W):
        for y in range(H):
            inside = x0 <= x < x0 + LIST[2] and y0 <= y < y0 + LIST[3]
            image.putpixel((x, y), round(value(x) if inside else 255 * (x % 2)))
    return image


def switcher_meta(region=True, icons=False, shown=True):
    layers = [
        {"namespace": "tuna-shell-switcher", "rect": SWITCHER_LAYER,
         "blur_region": [LIST] if region else None},
        {"namespace": "tuna-shell-switcher-icons", "rect": SWITCHER_LAYER,
         "blur_region": [LIST] if icons else None}]
    return {"layers": layers if shown else []}


LIST_BLURRED = switcher_frame(lambda x: tinted(127))
LIST_TINT_ONLY = switcher_frame(lambda x: tinted(255 * (x % 2)))
LIST_OPAQUE = switcher_frame(lambda x: TINT)


class WindowSwitcher(unittest.TestCase):
    def verdict(self, on=LIST_BLURRED, off=LIST_OPAQUE, on_meta=None, off_meta=None):
        return shell_blur.judge_switcher(on_meta or switcher_meta(),
                                         off_meta or switcher_meta(region=False), on, off)[0]

    def test_a_blurred_list_that_turns_opaque_passes(self):
        self.assertTrue(self.verdict())

    def test_stripes_seen_through_the_tint_fail(self):
        self.assertFalse(self.verdict(on=LIST_TINT_ONLY))
        self.assertFalse(self.verdict(on=LIST_OPAQUE))

    def test_a_list_without_a_region_fails(self):
        self.assertFalse(self.verdict(on_meta=switcher_meta(region=False)))

    def test_a_region_on_the_icons_fails(self):
        self.assertFalse(self.verdict(on_meta=switcher_meta(icons=True)))
        self.assertFalse(self.verdict(off_meta=switcher_meta(region=False, icons=True)))

    def test_a_region_that_stays_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off_meta=switcher_meta()))

    def test_a_list_left_translucent_with_the_switch_off_fails(self):
        self.assertFalse(self.verdict(off=LIST_BLURRED))

    def test_a_missing_switcher_fails(self):
        self.assertFalse(self.verdict(on_meta=switcher_meta(shown=False)))
        self.assertFalse(self.verdict(off_meta=switcher_meta(shown=False)))

    def test_a_backdrop_too_light_for_white_text_fails(self):
        self.assertFalse(self.verdict(on=switcher_frame(lambda x: 150)))


class OverviewStyle(unittest.TestCase):
    RECT = [20, 10, 370, 37]

    def verdict(self, light=219, dark=55, off=65, shown=True):
        metas, images = [], []
        for grey in (light, dark, off):
            layers = [{"namespace": "tuna-shell-overview", "rect": self.RECT}] if shown else []
            metas.append({"layers": layers})
            images.append(Image.new("L", (420, 60), grey))
        return shell_blur.judge_overview_style(metas, images)[0]

    def test_light_dark_and_gnomes_look_pass(self):
        self.assertTrue(self.verdict())

    def test_one_look_for_light_and_dark_is_rejected(self):
        self.assertFalse(self.verdict(light=55))
        self.assertFalse(self.verdict(dark=219))

    def test_a_style_left_on_with_the_override_off_is_rejected(self):
        self.assertFalse(self.verdict(off=55))
        self.assertFalse(self.verdict(off=219))

    def test_unreadable_text_is_rejected(self):
        # White text on the dark entry, dark text on the light one.
        self.assertFalse(self.verdict(dark=130, light=230))
        self.assertFalse(self.verdict(light=120, dark=20))

    def test_a_missing_search_entry_is_rejected(self):
        self.assertFalse(self.verdict(shown=False))


if __name__ == "__main__":
    unittest.main()
