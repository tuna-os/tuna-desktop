#!/usr/bin/env python3
"""Unit tests of scripts/tuna-drm-dual's checks (scripts/lib/drm_dual.py)
and of the KMS readbacks (scripts/lib/drm_kms_readback.py's kernel ABI,
scripts/lib/drm_cursor_plane.py for tuna-drm-smoke's D-CURSOR-PLANE,
scripts/lib/drm_primary_plane.py for its D-DIRECT-SCANOUT,
scripts/lib/drm_async_flip.py for its D-TEARING-CONTROL), and of the
main-loop stall its D-CURSOR-STALL and D-CURSOR-CONSTRAINED ask for
(scripts/lib/drm_main_loop_stall.sh).

Each gate check runs on the passing shape and on what the old behaviour
(or a regression of it) produces, which must fail. They do not
substitute for the real two-output vkms run in the drm-smoke lane.
"""
import ctypes
import errno
from pathlib import Path
import subprocess
import sys
import tempfile
import unittest

ROOT = Path(__file__).resolve().parents[2]
sys.path.insert(0, str(ROOT / "scripts/lib"))
import drm_async_flip as async_flip  # noqa: E402
import drm_cursor_plane as cursor  # noqa: E402
import drm_primary_plane as primary  # noqa: E402
import drm_dual as dual  # noqa: E402
import drm_kms_readback as kms  # noqa: E402


def row(name, crtc, mode="1024x768", refresh=60, connection="connected", enabled=True, active=True, fb=50):
    """A drm_kms_readback.py row as the kernel reports it."""
    if crtc is None:
        return {"connector": name, "connection": connection, "crtc": None, "enabled": False,
                "active": False, "fb": 0, "mode": None, "refresh": None, "position": None}
    return {"connector": name, "connection": connection, "crtc": crtc, "enabled": enabled,
            "active": active, "fb": fb if active else 0, "mode": mode if enabled else None,
            "refresh": refresh if enabled else None, "position": [0, 0]}


# /sys/kernel/debug/dri/N/state on vkms with the cursor plane in use,
# partly off the screen's top left.
DEBUGFS_STATE = """\
plane[33]: plane-0
\tcrtc=crtc-0
\tfb=44
\t\tallocated by = tuna-compositor
\t\tformat=XR24 little-endian (0x34325258)
\t\tsize=1024x768
\t\tlayers:
\t\t\tsize[0]=1024x768
\t\t\tpitch[0]=4352
\t\t\tobj[0]:
\t\t\t\tname=0
\t\t\t\tsize=3342336
\t\t\toffset[0]=0
\tcrtc-pos=1024x768+0+0
\tsrc-pos=1024.000000x768.000000+0.000000+0.000000
\trotation=1
plane[35]: plane-1
\tcrtc=crtc-0
\tfb=46
\t\tallocated by = tuna-compositor
\t\tsize=512x512
\tcrtc-pos=512x512-4+97
\tsrc-pos=512.000000x512.000000+0.000000+0.000000
crtc[37]: crtc-0
\tenable=1
\tactive=1
\tplane_mask=3
connector[39]: Virtual-1
\tcrtc=crtc-0
"""


class CursorPlane(unittest.TestCase):
    def test_reads_the_cursor_plane_not_the_primary(self):
        self.assertEqual(cursor.cursor_planes([35], DEBUGFS_STATE),
                         [{"plane": 35, "crtc": "crtc-0", "fb": 46, "position": [-4, 97]}])

    def test_a_hidden_plane_has_no_framebuffer(self):
        hidden = DEBUGFS_STATE.replace("\tcrtc=crtc-0\n\tfb=46", "\tcrtc=(null)\n\tfb=0")
        self.assertEqual(cursor.cursor_planes([35], hidden)[0]["fb"], 0)
        self.assertIsNone(cursor.cursor_planes([35], hidden)[0]["crtc"])

    def test_reads_the_primary_planes_framebuffer_not_the_cursors(self):
        self.assertEqual(primary.primary_planes([33], DEBUGFS_STATE),
                         [{"plane": 33, "crtc": "crtc-0", "fb": 44, "size": [1024, 768], "pitch": 4352}])
        for ids in ([], [99]):
            with self.assertRaises(ValueError):
                primary.primary_planes(ids, DEBUGFS_STATE)

    def test_reads_every_overlay_plane_and_accepts_an_idle_one(self):
        idle = DEBUGFS_STATE.replace("\tcrtc=crtc-0\n\tfb=46", "\tcrtc=(null)\n\tfb=0")
        self.assertEqual(primary.overlay_planes([35], idle),
                         [{"plane": 35, "crtc": None, "fb": 0, "size": [512, 512], "pitch": None}])
        with self.assertRaisesRegex(ValueError, "overlay"):
            primary.overlay_planes([], DEBUGFS_STATE)

    def test_a_missing_cursor_plane_is_an_error(self):
        for ids in ([], [99]):
            with self.assertRaises(ValueError):
                cursor.cursor_planes(ids, DEBUGFS_STATE)

    def test_plane_resources_ioctl_matches_the_kernel(self):
        self.assertEqual(ctypes.sizeof(cursor.PlaneRes), 16)
        self.assertEqual(cursor.GETPLANERESOURCES, 0xC01064B5)


class KernelAbi(unittest.TestCase):
    def test_struct_sizes_match_drm_mode_h(self):
        self.assertEqual(ctypes.sizeof(kms.ModeInfo), 68)
        self.assertEqual(ctypes.sizeof(kms.Crtc), 104)
        self.assertEqual(ctypes.sizeof(kms.Encoder), 20)
        self.assertEqual(ctypes.sizeof(kms.Connector), 80)
        self.assertEqual(ctypes.sizeof(kms.CardRes), 64)
        self.assertEqual(ctypes.sizeof(kms.SetClientCap), 16)

    def test_ioctl_numbers_match_the_kernel(self):
        # Values of DRM_IOCTL_MODE_* and DRM_IOCTL_SET_CLIENT_CAP on x86_64.
        self.assertEqual(kms.GETCRTC, 0xC06864A1)
        self.assertEqual(kms.GETENCODER, 0xC01464A6)
        self.assertEqual(kms.GETCONNECTOR, 0xC05064A7)
        self.assertEqual(kms.GETRESOURCES, 0xC04064A0)
        self.assertEqual(kms.SET_CLIENT_CAP, 0x4010640D)

    def test_mode_and_connector_names(self):
        mode = kms.ModeInfo(hdisplay=1680, vdisplay=1050, vrefresh=60)
        self.assertEqual(kms.mode_name(mode), "1680x1050")
        mode.flags = 0x10
        self.assertEqual(kms.mode_name(mode), "1680x1050i")
        self.assertEqual(kms.connector_name(15, 2), "Virtual-2")
        self.assertEqual(kms.connector_name(11, 1), "HDMI-A-1")

    def test_readback_refuses_a_missing_card(self):
        result = subprocess.run([sys.executable, str(ROOT / "scripts/lib/drm_kms_readback.py"),
                                 "/nonexistent/card"], capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)


class Configfs(unittest.TestCase):
    def test_two_connected_pipes_then_enable(self):
        script = dual.configfs_script("/sys/kernel/config/vkms/tuna-dual", 2)
        lines = script.splitlines()
        self.assertEqual(lines[-1], 'echo 1 > "$C/enabled"')
        for i in (0, 1):
            self.assertIn(f'echo 1 > "$C/connectors/connector{i}/status"', lines)
            self.assertIn(f'ln -s "$C/crtcs/crtc{i}" "$C/encoders/encoder{i}/possible_crtcs"', lines)
        self.assertNotIn("connector2", script)

    def test_apply_config_shape(self):
        self.assertEqual(dual.apply_config([(0, 0, 1, True, [("Virtual-2", "1024x768@60.000"),
                                                              ("Virtual-3", "1024x768@60.000")])]),
                         [(0, 0, 1.0, 0, True, [("Virtual-2", "1024x768@60.000", {}),
                                                ("Virtual-3", "1024x768@60.000", {})])])


GNOME_STATE = (7, [
    (("Virtual-2", "unknown", "unknown", "unknown"), [
        ("1024x768@60.004", 1024, 768, 60.004, 1.0, [1.0, 1.254901960784314], {"is-current": True, "is-preferred": True}),
        ("1680x1050@59.954", 1680, 1050, 59.954, 1.0, [1.0, 1.25, 1.5, 1.75, 2.0], {}),
        ("1920x1080@60.000", 1920, 1080, 60.0, 1.0, [1.0, 1.25, 1.5, 1.7777777777777777, 2.0], {}),
        ("1920x1080i@60.000", 1920, 1080, 60.0, 1.0, [1.0, 1.25, 2.0], {"is-interlaced": True}),
    ], {}),
    (("Virtual-3", "unknown", "unknown", "unknown"), [
        ("1024x768@60.004", 1024, 768, 60.004, 1.0, [1.0, 1.254901960784314], {"is-current": True}),
    ], {}),
], [], {})


class Modes(unittest.TestCase):
    def test_current_modes(self):
        self.assertEqual(dual.current_modes(GNOME_STATE), {
            "Virtual-2": ("1024x768@60.004", 1024, 768, [1.0, 1.254901960784314]),
            "Virtual-3": ("1024x768@60.004", 1024, 768, [1.0, 1.254901960784314]),
        })

    def test_mixed_mode_is_the_smallest_with_scale_two_and_a_fraction(self):
        self.assertEqual(dual.mixed_scale_mode(GNOME_STATE[1][0][1]),
                         ("1680x1050@59.954", 1680, 1050, 59.954, 1.25))
        # vkms's 1024x768 default offers no scale 2 (under 800x480 logical).
        self.assertIsNone(dual.mixed_scale_mode(GNOME_STATE[1][0][1][:1]))

    def test_fractional_scale_needs_an_integral_layout(self):
        self.assertAlmostEqual(dual.fractional_scale(1024, 768, [1.0, 1.254901960784314]), 1.254901960784314)
        self.assertIsNone(dual.fractional_scale(1024, 768, [1.0, 1.3, 2.0]))
        # smithay sends round(scale * 120) (wayland/fractional_scale).
        self.assertEqual(dual.wire_scale(1.254901960784314), 151 / 120)
        self.assertEqual(dual.wire_scale(1.25), 1.25)


class Kms(unittest.TestCase):
    def test_extended(self):
        good = [row("Virtual-2", 40), row("Virtual-3", 41)]
        self.assertEqual(dual.check_extended(good, {"Virtual-2": "1024x768", "Virtual-3": "1024x768"}), [])
        self.assertTrue(dual.check_extended([row("Virtual-2", 40), row("Virtual-3", None)],
                                            {"Virtual-2": "1024x768", "Virtual-3": "1024x768"}))
        self.assertTrue(dual.check_extended([row("Virtual-2", 40), row("Virtual-3", 40)],
                                            {"Virtual-2": "1024x768", "Virtual-3": "1024x768"}))
        self.assertTrue(dual.check_extended(good, {"Virtual-2": "1680x1050"}))

    def test_mirror(self):
        self.assertEqual(dual.check_mirrored([row("Virtual-2", 40), row("Virtual-3", 41)],
                                             "Virtual-2", "Virtual-3"), [])
        # Old behaviour: the clone left dark, or lit in another mode.
        self.assertTrue(dual.check_mirrored([row("Virtual-2", 40), row("Virtual-3", None)],
                                            "Virtual-2", "Virtual-3"))
        self.assertTrue(dual.check_mirrored([row("Virtual-2", 40), row("Virtual-3", 41, mode="800x600")],
                                            "Virtual-2", "Virtual-3"))
        self.assertTrue(dual.check_mirrored([row("Virtual-2", 40), row("Virtual-3", 41, refresh=75)],
                                            "Virtual-2", "Virtual-3"))
        # A CRTC on but without a framebuffer is not scanning out.
        self.assertTrue(dual.check_mirrored([row("Virtual-2", 40), row("Virtual-3", 41, fb=0)],
                                            "Virtual-2", "Virtual-3"))

    def test_disabled(self):
        self.assertEqual(dual.check_disabled([row("Virtual-2", 40), row("Virtual-3", None)],
                                             "Virtual-3", ["Virtual-2"]), [])
        # A CRTC kept but switched off also counts as off.
        self.assertEqual(dual.check_disabled([row("Virtual-2", 40), row("Virtual-3", 41, enabled=False, active=False)],
                                             "Virtual-3", ["Virtual-2"]), [])
        # Old behaviour: the disabled monitor kept scanning out.
        self.assertTrue(dual.check_disabled([row("Virtual-2", 40), row("Virtual-3", 41)],
                                            "Virtual-3", ["Virtual-2"]))
        # Only blanked (DPMS off) is not disabled.
        self.assertTrue(dual.check_disabled([row("Virtual-2", 40), row("Virtual-3", 41, active=False)],
                                            "Virtual-3", ["Virtual-2"]))
        # Disabling must not take the other output down, nor be an unplug.
        self.assertTrue(dual.check_disabled([row("Virtual-2", None), row("Virtual-3", None)],
                                            "Virtual-3", ["Virtual-2"]))
        self.assertTrue(dual.check_disabled([row("Virtual-2", 40), row("Virtual-3", None, connection="disconnected")],
                                            "Virtual-3", ["Virtual-2"]))


def state(outputs=None, monitors=None, windows=None, throttled=(), active=2):
    return {
        "outputs": outputs or [
            {"name": "Virtual-2", "primary": True, "rect": [0, 0, 1024, 768]},
            {"name": "Virtual-3", "primary": False, "rect": [1024, 0, 1024, 768]},
        ],
        "display_config": {"monitors": monitors or []},
        "windows": windows or [],
        "throttled_windows": list(throttled),
        "active_workspace": active,
    }


class Layout(unittest.TestCase):
    def test_outputs_and_display_config(self):
        s = state(monitors=[{"connector": "Virtual-2", "position": [0, 0], "mirrors": None},
                            {"connector": "Virtual-3", "position": [0, 0], "mirrors": "Virtual-2"}])
        self.assertEqual(dual.check_display_config(s, {"Virtual-2": ([0, 0], None),
                                                       "Virtual-3": ([0, 0], "Virtual-2")}), [])
        self.assertTrue(dual.check_display_config(s, {"Virtual-2": ([0, 0], None),
                                                      "Virtual-3": (None, None)}))
        self.assertEqual(dual.check_outputs(s, {"Virtual-2": [0, 0, 1024, 768],
                                                "Virtual-3": [1024, 0, 1024, 768]}), [])
        self.assertTrue(dual.check_outputs(s, {"Virtual-2": [0, 0, 1024, 768]}))

    MIRROR_XML = """<monitors version="2"><configuration>
<logicalmonitor><x>0</x><y>0</y><scale>1</scale><primary>yes</primary>
<monitor><monitorspec><connector>Virtual-2</connector><vendor>Tuna Desktop</vendor></monitorspec></monitor>
<monitor><monitorspec><connector>Virtual-3</connector><vendor>Tuna Desktop</vendor></monitorspec></monitor>
</logicalmonitor></configuration></monitors>"""
    DISABLED_XML = """<monitors version="2"><configuration>
<logicalmonitor><x>0</x><y>0</y><scale>1</scale><primary>yes</primary>
<monitor><monitorspec><connector>Virtual-2</connector></monitorspec></monitor></logicalmonitor>
<disabled><monitorspec><connector>Virtual-3</connector></monitorspec></disabled>
</configuration></monitors>"""
    EXTENDED_XML = """<monitors version="2"><configuration>
<logicalmonitor><x>0</x><y>0</y><scale>1</scale><primary>yes</primary>
<monitor><monitorspec><connector>Virtual-2</connector></monitorspec></monitor></logicalmonitor>
<logicalmonitor><x>1024</x><y>0</y><scale>1</scale>
<monitor><monitorspec><connector>Virtual-3</connector></monitorspec></monitor></logicalmonitor>
</configuration></monitors>"""

    def test_kept_layouts(self):
        both = ["Virtual-2", "Virtual-3"]
        self.assertEqual(dual.check_kept(self.MIRROR_XML, mirrored=both, connectors=both), [])
        self.assertEqual(dual.check_kept(self.DISABLED_XML, disabled="Virtual-3", connectors=both), [])
        # Old behaviour: the change saved as an extended layout, or for
        # another monitor set, does not count.
        self.assertTrue(dual.check_kept(self.EXTENDED_XML, mirrored=both, connectors=both))
        self.assertTrue(dual.check_kept(self.EXTENDED_XML, disabled="Virtual-3", connectors=both))
        self.assertTrue(dual.check_kept(self.MIRROR_XML, disabled="Virtual-3", connectors=both))
        self.assertTrue(dual.check_kept(self.DISABLED_XML, disabled="Virtual-3", connectors=["Virtual-2"]))

    def test_kept_for_lease(self):
        both = ["Virtual-2", "Virtual-3"]
        leased = self.DISABLED_XML.replace(
            "</configuration>", "<forlease><monitorspec><connector>Virtual-3</connector></monitorspec></forlease>"
            "</configuration>")
        kept = {"disabled": "Virtual-3", "connectors": both}
        self.assertEqual(dual.check_kept(leased, for_lease=["Virtual-3"], **kept), [])
        # Old behaviour: the flag was not saved; and a stray one is noticed.
        self.assertTrue(dual.check_kept(self.DISABLED_XML, for_lease=["Virtual-3"], **kept))
        self.assertTrue(dual.check_kept(leased, **kept))

    def test_lease_flags_and_offers(self):
        reply = (1, [(("Virtual-2", "", "", ""), [], {"is-for-lease": False}),
                     (("Virtual-3", "", "", ""), [], {"is-for-lease": True})], [], {})
        self.assertEqual(dual.lease_flags(reply), {"Virtual-2": False, "Virtual-3": True})

        def event(*names, **changes):
            device = {"version": 1, "drm_fd": True, "released": False,
                      "connectors": [{"name": name} for name in names]}
            return {"event": "devices", "devices": [device | changes]}
        self.assertEqual(dual.check_offered(event("Virtual-3"), ["Virtual-3"]), [])
        self.assertEqual(dual.check_offered(event(), []), [])
        # Old behaviour: a configured monitor was never offered.
        self.assertTrue(dual.check_offered(event(), ["Virtual-3"]))
        self.assertTrue(dual.check_offered(event("Virtual-2", "Virtual-3"), ["Virtual-3"]))
        self.assertTrue(dual.check_offered(event(drm_fd=False), []))
        self.assertTrue(dual.check_offered({"event": "devices", "devices": []}, []))


class Windows(unittest.TestCase):
    def test_overlap_picks_the_output_and_the_primary_on_ties(self):
        s = state()
        self.assertEqual(dual.output_overlapping_most([916, 40, 360, 240], s), "Virtual-3")
        self.assertEqual(dual.output_overlapping_most([772, 40, 360, 240], s), "Virtual-2")
        self.assertEqual(dual.output_overlapping_most([844, 40, 360, 240], s), "Virtual-2")
        self.assertTrue(dual.spans([916, 40, 360, 240], s, "Virtual-2", "Virtual-3"))
        self.assertFalse(dual.spans([100, 40, 360, 240], s, "Virtual-2", "Virtual-3"))
        self.assertIsNone(dual.output_overlapping_most([5000, 0, 10, 10], s))

    def test_client_scale(self):
        self.assertEqual(dual.check_client_scale(151 / 120, 1.254901960784314), [])
        self.assertEqual(dual.check_client_scale(1.25, 1.25), [])
        self.assertEqual(dual.check_client_scale(2.0, 2.0), [])
        # Old behaviour: a spanning window kept the primary's scale.
        self.assertTrue(dual.check_client_scale(1.25, 2.0))
        self.assertTrue(dual.check_client_scale(None, 2.0))
        # GTK without wp_fractional_scale rounds up to the integer scale.
        self.assertTrue(dual.check_client_scale(2.0, 1.254901960784314))

    def test_pointer(self):
        self.assertEqual(dual.check_pointer([180.5, 120.25], [1096.5, 160.25], [916, 40, 360, 240]), [])
        # Physical (scale 2) coordinates instead of logical ones.
        self.assertTrue(dual.check_pointer([361.0, 240.5], [1096.5, 160.25], [916, 40, 360, 240]))
        self.assertTrue(dual.check_pointer(None, [1096.5, 160.25], [916, 40, 360, 240]))

    def test_workspace_split(self):
        p = {"id": 1, "workspace": 2, "rect": [100, 100, 360, 240]}
        s_sticky = {"id": 2, "workspace": 3, "rect": [1200, 100, 360, 240]}
        good = state(windows=[p, s_sticky], throttled=[1], active=3)
        self.assertEqual(dual.check_workspace_split(good, 1, 2, True), [])
        # Old behaviour: the secondary-output window stays on its
        # workspace and hides with the primary's.
        old = state(windows=[p, dict(s_sticky, workspace=2)], throttled=[1, 2], active=3)
        self.assertTrue(dual.check_workspace_split(old, 1, 2, True))
        # Or it reports the active workspace but is still throttled.
        self.assertTrue(dual.check_workspace_split(state(windows=[p, s_sticky], throttled=[1, 2], active=3),
                                                   1, 2, True))
        # With workspaces on every output it must hide.
        self.assertEqual(dual.check_workspace_split(old, 1, 2, False), [])
        self.assertTrue(dual.check_workspace_split(good, 1, 2, False))
        # The primary window still shown fails either way.
        self.assertTrue(dual.check_workspace_split(state(windows=[dict(p, workspace=3), s_sticky], active=3),
                                                   1, 2, True))

    def test_carried_window_lands_on_the_active_workspace(self):
        carried = state(windows=[{"id": 2, "workspace": 3, "rect": [80, 120, 360, 240]}], active=3)
        self.assertEqual(dual.check_window_on(carried, 2, output="Virtual-2", workspace=3, hidden=False), [])
        # Old behaviour: back on the workspace it opened on.
        stale = state(windows=[{"id": 2, "workspace": 2, "rect": [80, 120, 360, 240]}], throttled=[2], active=3)
        self.assertTrue(dual.check_window_on(stale, 2, output="Virtual-2", workspace=3, hidden=False))
        self.assertTrue(dual.check_window_on(carried, 2, output="Virtual-3"))
        self.assertTrue(dual.check_window_on(carried, 9))

    def test_frame_rates(self):
        self.assertEqual(dual.check_frame_rate("S", 150, 3, True, 10, 3), [])
        self.assertTrue(dual.check_frame_rate("S", 4, 3, True, 10, 3))
        self.assertEqual(dual.check_frame_rate("P", 3, 3, False, 10, 3), [])
        self.assertTrue(dual.check_frame_rate("P", 150, 3, False, 10, 3))

    @staticmethod
    def heartbeats(rate_at, start=50.0, seconds=8.0):
        """A client's beats (ten a second) drawing at rate_at(t) frames/s."""
        beats, frames, t, owed = [], 0, start, 0.0
        while t <= start + seconds:
            owed += rate_at(t) * 0.1
            frames += int(owed)
            owed -= int(owed)
            beats.append({"t": round(t, 3), "frames": frames})
            t += 0.1
        return beats

    def test_rates_count_after_the_switch_settles(self):
        switch_end = 52.0
        # The CI run's shape (run 44873094927, client S): full rate through
        # the slide, the callbacks owed from it trickling in for a moment,
        # then HIDDEN_FRAME_INTERVAL's one frame a second.
        def hidden_after(t):
            if t < switch_end:
                return 60
            if t < switch_end + 0.15:
                return 40
            return 1
        beats = self.heartbeats(hidden_after)
        # Counting straight from the switch (the old window) takes in the
        # tail and fails a throttled window.
        from_switch = dual.frames_between(beats, switch_end - 0.1, switch_end + 2.9)
        self.assertTrue(dual.check_frame_rate("S", from_switch, 3, False, 10, 3))
        # The settled window counts only the hidden rate.
        settled = dual.frames_between(beats, switch_end + 1.5, switch_end + 4.5)
        self.assertLessEqual(settled, 4)
        self.assertEqual(dual.check_frame_rate("S", settled, 3, False, 10, 3), [])
        # A window that is not throttled at all still fails, settled or not.
        unthrottled = self.heartbeats(lambda t: 60)
        frames = dual.frames_between(unthrottled, switch_end + 1.5, switch_end + 4.5)
        self.assertGreater(frames, 150)
        self.assertTrue(dual.check_frame_rate("S", frames, 3, False, 10, 3))
        # So does one throttled only to a few frames a second.
        slow = self.heartbeats(lambda t: 6)
        self.assertTrue(dual.check_frame_rate(
            "S", dual.frames_between(slow, switch_end + 1.5, switch_end + 4.5), 3, False, 10, 3))
        # And a shown window must keep its rate in the same window.
        self.assertEqual(dual.check_frame_rate("P", frames, 3, True, 10, 3), [])

    def test_a_window_the_beats_do_not_cover_is_no_count(self):
        beats = self.heartbeats(lambda t: 60, seconds=2.0)
        self.assertIsNone(dual.frames_between(beats, 49.0, 51.0))
        self.assertIsNone(dual.frames_between(beats, 50.5, 55.0))
        self.assertIsNotNone(dual.frames_between(beats, 50.5, 51.9))


def picture(width, height, channels=4, fill=(30, 60, 90), marker=None):
    """Pixel bytes as GdkPixbuf hands them over, with an optional marker
    rectangle (x, y, w, h) in dual.MARKER_RGB; rows padded to 4 bytes."""
    rowstride = (width * channels + 3) & ~3
    data = bytearray(rowstride * height)
    for y in range(height):
        for x in range(width):
            inside = marker and marker[0] <= x < marker[0] + marker[2] and marker[1] <= y < marker[1] + marker[3]
            i = y * rowstride + x * channels
            data[i:i + 3] = bytes(dual.MARKER_RGB if inside else fill)
            if channels == 4:
                data[i + 3] = 255
    return bytes(data), rowstride


class Screenshot(unittest.TestCase):
    MONITORS = {"Virtual-1": [0, 0, 1024, 768], "Virtual-2": [1024, 0, 800, 600]}

    @staticmethod
    def layers(*rects, namespace=dual.SCREENSHOT_NAMESPACE):
        return {"layers": [{"namespace": "tuna-panel", "rect": [0, 0, 1024, 32]}]
                + [{"namespace": namespace, "rect": list(r)} for r in rects]}

    def test_one_overlay_per_monitor(self):
        both = self.layers([1024, 0, 800, 600], [0, 0, 1024, 768])
        self.assertEqual(dual.check_screenshot_layers(both, self.MONITORS), [])
        # Old behaviour: one overlay, on the primary or on the pointer's
        # monitor, and nothing over the other.
        for old, bare in (([0, 0, 1024, 768], "Virtual-2"), ([1024, 0, 800, 600], "Virtual-1")):
            problems = dual.check_screenshot_layers(self.layers(old), self.MONITORS)
            self.assertEqual(len(problems), 1)
            self.assertIn(f"none over {bare}", problems[0])
        # An overlay the size of the wrong monitor, or one too many.
        self.assertTrue(dual.check_screenshot_layers(
            self.layers([0, 0, 1024, 768], [1024, 0, 1024, 768]), self.MONITORS))
        self.assertTrue(dual.check_screenshot_layers(
            self.layers([0, 0, 1024, 768], [1024, 0, 800, 600], [0, 0, 1024, 768]), self.MONITORS))
        self.assertTrue(dual.check_screenshot_layers(self.layers(), self.MONITORS))
        # Closed: none left.
        self.assertEqual(dual.check_no_screenshot_layers(self.layers()), [])
        self.assertTrue(dual.check_no_screenshot_layers(self.layers([0, 0, 1024, 768])))

    def test_marker_share(self):
        for channels in (3, 4):
            plain, stride = picture(64, 40, channels)
            self.assertEqual(dual.color_share(plain, 64, 40, stride, channels, dual.MARKER_RGB), 0.0)
            half, stride = picture(64, 40, channels, marker=(0, 0, 32, 40))
            self.assertAlmostEqual(dual.color_share(half, 64, 40, stride, channels, dual.MARKER_RGB), 0.5)
        # Near misses: a pinkish or purple desktop is not the marker.
        pink, stride = picture(16, 16, fill=(255, 40, 255))
        self.assertEqual(dual.color_share(pink, 16, 16, stride, 4, dual.MARKER_RGB, step=1), 0.0)
        close, stride = picture(16, 16, fill=(250, 5, 252))
        self.assertEqual(dual.color_share(close, 16, 16, stride, 4, dual.MARKER_RGB, step=1), 1.0)

    def test_capture_is_the_selected_output_alone_at_its_scale(self):
        a, b = (1024, 768), (1600, 1200)
        self.assertEqual(dual.check_capture("primary-first", a, 0.0, a, False), [])
        self.assertEqual(dual.check_capture("right-twice", b, 0.18, b, True), [])
        # Old behaviour: Screen saves the one frozen canvas, the primary's,
        # whatever Right selected, so B's capture is A's size with no marker.
        old = dual.check_capture("right-twice", a, 0.0, b, True)
        self.assertEqual(len(old), 2)
        self.assertIn("not the selected output's 1600x1200", old[0])
        self.assertIn("not the output showing it", old[1])
        # B in logical rather than physical pixels (its scale lost).
        self.assertTrue(dual.check_capture("right-twice", (800, 600), 0.18, b, True))
        # The whole desktop rather than one monitor.
        self.assertTrue(dual.check_capture("primary-first", (1824, 768), 0.07, a, False))
        # A's size but B's pixels (the marker shows on A's capture).
        self.assertTrue(dual.check_capture("left-before-escape", a, 0.1, a, False))


class Magnifier(unittest.TestCase):
    """D-MAGNIFIER-MULTI: A at scale 1, B at scale 2 to its right."""
    A, B = "Virtual-1", "Virtual-2"
    FRAMES = {A: {"offset": (0, 0), "scale": 1, "size": (1024, 768)},
              B: {"offset": (1024, 0), "scale": 2, "size": (1600, 1200)}}
    WINDOW = [1244, 180, 360, 240]  # centred on B
    POINTER = [1388, 276]  # over it: (728, 552) in B's physical pixels

    def regions(self, pointer=None, active=True, **changes):
        """The state document while both outputs zoom around `pointer`."""
        pointer = pointer or self.POINTER
        regions = {name: {"viewport": [0, 0, *frame["size"]], "mag": 2.0,
                          "center": list(dual.expected_center(pointer, frame, 2))}
                   for name, frame in self.FRAMES.items()}
        for name, change in changes.items():
            regions[{"a": self.A, "b": self.B}[name]].update(change)
        return {"pointer_position": pointer, "magnifier": {"active": active, "regions": regions}}

    def test_center_is_the_pointer_in_physical_pixels_kept_inside(self):
        self.assertEqual(dual.expected_center(self.POINTER, self.FRAMES[self.B], 2), (728, 552))
        # A holds its right edge, the nearest to a pointer on B.
        self.assertEqual(dual.expected_center(self.POINTER, self.FRAMES[self.A], 2), (768, 276))
        # The pointer on A: B holds its left edge.
        self.assertEqual(dual.expected_center([400, 300], self.FRAMES[self.A], 2), (400, 300))
        self.assertEqual(dual.expected_center([400, 20], self.FRAMES[self.B], 2), (400, 300))

    def test_every_output_zooms_its_own_region(self):
        def problems(state):
            return dual.check_magnifier_regions(state, self.FRAMES, 2)
        self.assertEqual(problems(self.regions()), [])
        self.assertEqual(problems(self.regions([400, 300])), [])
        # One region spanning both outputs, as GNOME's over its stage.
        spanning = self.regions()
        spanning["magnifier"]["regions"] = {
            self.A: {"viewport": [0, 0, 1824, 768], "mag": 2.0, "center": [1368, 276]}}
        self.assertTrue(problems(spanning))
        both = self.regions(a={"viewport": [0, 0, 2624, 1200]}, b={"viewport": [0, 0, 2624, 1200]})
        self.assertEqual(len(problems(both)), 2)
        # B in logical pixels, or its centre at A's scale or global.
        self.assertTrue(problems(self.regions(b={"viewport": [0, 0, 800, 600]})))
        self.assertTrue(problems(self.regions(b={"center": [400, 300]})))
        self.assertTrue(problems(self.regions(b={"center": [1200, 552]})))
        # A follows the pointer past its edge, or keeps its middle.
        self.assertTrue(problems(self.regions(a={"center": [1388, 276]})))
        self.assertTrue(problems(self.regions(a={"center": [512, 384]})))
        # Still easing, a stale pointer, off, or nothing reported.
        self.assertTrue(problems(self.regions(b={"mag": 1.6})))
        self.assertTrue(problems(self.regions() | {"pointer_position": [1500, 400]}))
        self.assertTrue(problems(self.regions(active=False)))
        self.assertTrue(problems({}))

    def test_magnifier_off_leaves_no_region(self):
        self.assertEqual(dual.check_magnifier_off({"magnifier": {"active": False, "regions": {}}}), [])
        self.assertTrue(dual.check_magnifier_off(self.regions()))
        self.assertTrue(dual.check_magnifier_off(self.regions(active=False)))
        self.assertTrue(dual.check_magnifier_off({}))

    def test_marker_rectangle(self):
        a, b = self.FRAMES[self.A], self.FRAMES[self.B]
        self.assertEqual(dual.marker_rect(self.WINDOW, b), [440, 360, 720, 480])
        # Around (728, 552) at 2: the right side runs past the output.
        self.assertEqual(dual.marker_rect(self.WINDOW, b, (728, 552), 2), [224, 216, 1376, 960])
        # Nothing of it on A, zoomed or not.
        self.assertIsNone(dual.marker_rect(self.WINDOW, a))
        self.assertIsNone(dual.marker_rect(self.WINDOW, a, (768, 276), 2))
        # On A at scale 1.
        self.assertEqual(dual.marker_rect([300, 230, 360, 240], a, (444, 326), 2), [224, 192, 720, 480])

    def test_color_box(self):
        for channels in (3, 4):
            plain, stride = picture(63, 40, channels)
            self.assertIsNone(dual.color_box(plain, 63, 40, stride, channels, dual.MARKER_RGB))
            marked, stride = picture(63, 40, channels, marker=(5, 7, 31, 20))
            # GdkPixbuf's last row may end without its padding.
            marked = marked[:39 * stride + 63 * channels]
            self.assertEqual(dual.color_box(marked, 63, 40, stride, channels, dual.MARKER_RGB),
                             ([5, 7, 31, 20], 1.0))
        dot, stride = picture(63, 40, marker=(62, 39, 1, 1))
        self.assertEqual(dual.color_box(dot, 63, 40, stride, 4, dual.MARKER_RGB), ([62, 39, 1, 1], 1.0))
        close, stride = picture(16, 16, fill=(250, 5, 252))
        self.assertEqual(dual.color_box(close, 16, 16, stride, 4, dual.MARKER_RGB), ([0, 0, 16, 16], 1.0))
        pink, stride = picture(16, 16, fill=(255, 40, 255))
        self.assertIsNone(dual.color_box(pink, 16, 16, stride, 4, dual.MARKER_RGB))

    def test_captures_show_the_marker_where_the_zoom_puts_it(self):
        a, b = self.FRAMES[self.A], self.FRAMES[self.B]
        want = dual.marker_rect(self.WINDOW, b, (728, 552), 2)

        def problems(found, size=b["size"], frame=b, rect=want):
            return dual.check_marker_box("zoomed", size, found, frame, rect)
        self.assertEqual(problems((want, 1.0)), [])
        # Texture filtering softens an edge by a pixel or two.
        self.assertEqual(problems(([226, 218, 1374, 956], 1.0)), [])
        # An unmagnified capture.
        self.assertTrue(problems((dual.marker_rect(self.WINDOW, b), 1.0)))
        # The other output's scale: half the size.
        self.assertTrue(problems((dual.marker_rect(self.WINDOW, b | {"scale": 1}, (364, 276), 2), 1.0)))
        # The right size around the wrong centre.
        self.assertTrue(problems((dual.marker_rect(self.WINDOW, b, (800, 600), 2), 1.0)))
        # Stray pixels spanning the right box, no marker, a logical-size file.
        self.assertTrue(problems((want, 0.4)))
        self.assertTrue(problems(None))
        self.assertTrue(problems((want, 1.0), size=(800, 600)))
        # The other output: its own size and not one marker pixel.
        self.assertEqual(problems(None, a["size"], a, None), [])
        self.assertTrue(problems(([1020, 300, 1, 1], 1.0), a["size"], a, None))
        self.assertTrue(problems(None, b["size"], a, None))


def timeline(seconds, rates, start=100.0, step=0.004):
    """drm_kms_readback.py --sample output: each connector flipping at
    rates[name](t) per second (0 for a still output), sampled every 4 ms."""
    samples, fbs, next_flip = [], {n: 1 for n in rates}, {n: start for n in rates}
    t = start
    while t < start + seconds:
        for name, rate in rates.items():
            r = rate(t)
            if r and t >= next_flip[name]:
                fbs[name] = 3 - fbs[name]
                next_flip[name] += 1.0 / r
            elif not r:
                next_flip[name] = t
        samples.append([t, dict(fbs)])
        t += step
    return {"crtcs": {n: 40 + i for i, n in enumerate(rates)}, "samples": samples}


def sliding(press, rate=60, length=0.25):
    return lambda t: rate if press <= t < press + length else 0


class Slide(unittest.TestCase):
    PRESS = 100.5

    def test_flips_count_framebuffer_changes(self):
        sampled = timeline(1.0, {"A": lambda t: 60, "B": lambda t: 0})
        self.assertIn(dual.flips(sampled, "A"), range(56, 63))
        self.assertEqual(dual.flips(sampled, "B"), 0)
        self.assertIn(dual.flips(sampled, "A", 100.0, 100.5), range(26, 33))

    def test_only_the_primary_slides(self):
        good = timeline(2.0, {"A": sliding(self.PRESS), "B": lambda t: 0})
        self.assertEqual(dual.check_slide_only_on(good, "A", "B", self.PRESS, 5), [])
        # Old behaviour / regression: the still output repaints too.
        both = timeline(2.0, {"A": sliding(self.PRESS), "B": sliding(self.PRESS)})
        self.assertTrue(dual.check_slide_only_on(both, "A", "B", self.PRESS, 5))
        # Or the switch never slid the primary.
        none = timeline(2.0, {"A": lambda t: 0, "B": lambda t: 0})
        self.assertTrue(dual.check_slide_only_on(none, "A", "B", self.PRESS, 5))
        # A connector the sampler never saw cannot pass as still.
        self.assertTrue(dual.check_slide_only_on(good, "A", "Virtual-9", self.PRESS, 5))

    def test_a_busy_secondary_keeps_its_frame_clock(self):
        press = 100.0 + 1.3
        steady = timeline(2.6, {"A": sliding(press), "B": lambda t: 60})
        problems, before, during = dual.check_no_stall(steady, "B", press, (press - 1.15, press - 0.05))
        self.assertEqual(problems, [])
        self.assertGreater(before, 50)
        # Old behaviour / regression: B stalls while A slides.
        stalled = timeline(2.6, {"A": sliding(press), "B": lambda t: 10 if press <= t < press + 1 else 60})
        self.assertTrue(dual.check_no_stall(stalled, "B", press, (press - 1.15, press - 0.05))[0])
        # No busy baseline is no proof.
        idle = timeline(2.6, {"A": sliding(press), "B": lambda t: 0})
        self.assertTrue(dual.check_no_stall(idle, "B", press, (press - 1.15, press - 0.05))[0])
        # A sample that ends before the window would undercount: refused.
        short = timeline(1.8, {"A": sliding(press), "B": lambda t: 60})
        self.assertTrue(dual.check_no_stall(short, "B", press, (press - 1.15, press - 0.05))[0])
        self.assertTrue(dual.check_slide_only_on(timeline(1.8, {"A": sliding(press), "B": lambda t: 0}),
                                                 "A", "B", press, 5))

    def test_slide_distance_is_the_primarys(self):
        width = 1024
        distance = width + dual.SLIDE_SPACING
        flight = [{"position": 0.2, "to_slot": 1.0, "target_dx": round(0.8 * distance)},
                  {"position": 0.7, "to_slot": 1.0, "target_dx": round(0.3 * distance)},
                  {"position": 1.0, "to_slot": 1.0, "target_dx": 0}]
        self.assertEqual(dual.check_slide_distance(flight, width, 2048), [])
        # Old behaviour / regression: the strip spans the whole desktop.
        union = [{"position": 0.2, "to_slot": 1.0, "target_dx": round(0.8 * (2048 + dual.SLIDE_SPACING))}]
        self.assertTrue(dual.check_slide_distance(union, width, 2048))
        self.assertTrue(dual.check_slide_distance([], width, 2048))
        self.assertTrue(dual.check_slide_distance([{"position": 1.0, "to_slot": 1.0, "target_dx": 0}], width, 2048))

    def test_every_output_slides_by_its_own_width(self):
        widths = {"A": 1024, "B": 800}
        ok = [{"per_output": {"A": 1124, "B": 900}}]
        self.assertEqual(dual.check_per_output_distance(ok, widths), [])
        # Regression: every output moved by the primary's distance.
        bad = [{"per_output": {"A": 1124, "B": 1124}}]
        self.assertTrue(dual.check_per_output_distance(bad, widths))
        self.assertTrue(dual.check_per_output_distance([None, {}], widths))
        press = 101.0
        both = timeline(2.5, {"A": sliding(press), "B": sliding(press)})
        self.assertEqual(dual.check_slide_every(both, ["A", "B"], press, 5), [])
        only_a = timeline(2.5, {"A": sliding(press), "B": lambda t: 0})
        self.assertTrue(dual.check_slide_every(only_a, ["A", "B"], press, 5))

    def test_differing_width_layout(self):
        mode_a = ("1024x768@60.000", 1024, 768, 60.0, True, [1.0], {})
        mode_b_diff = ("800x600@60.000", 800, 600, 60.0, False, [1.0], {})
        mode_b_mixed = ("1600x1200@60.000", 1600, 1200, 60.0, False, [1.0, 1.25, 2.0], {})
        xml, widths = dual.differing_width_layout("A", 1024, 768, 60.0, "B", [mode_a, mode_b_diff])
        self.assertEqual(widths, {"A": 1024, "B": 800})
        self.assertIn("<width>800</width>", xml)
        # When scale 1 has only the primary's width (1600), fall back to scale 2 (800).
        xml_mixed, widths_mixed = dual.differing_width_layout("A", 1600, 1200, 60.0, "B", [mode_b_mixed])
        self.assertEqual(widths_mixed, {"A": 1600, "B": 800})
        self.assertIn("<scale>2</scale>", xml_mixed)
        self.assertIsNone(dual.differing_width_layout("A", 1024, 768, 60.0, "B", [mode_a]))

    def test_popup_on_the_primary(self):
        on_a = state()
        on_a["layers"] = [{"namespace": "tuna-workspace-popup", "rect": [462, 650, 100, 50]}]
        self.assertEqual(dual.check_popup_on(on_a, "Virtual-2"), [])
        # Old behaviour / regression: the popup follows the pointer to B.
        on_b = state()
        on_b["layers"] = [{"namespace": "tuna-workspace-popup", "rect": [1486, 650, 100, 50]}]
        self.assertTrue(dual.check_popup_on(on_b, "Virtual-2"))
        straddling = state()
        straddling["layers"] = [{"namespace": "tuna-workspace-popup", "rect": [1000, 650, 100, 50]}]
        self.assertTrue(dual.check_popup_on(straddling, "Virtual-2"))
        self.assertTrue(dual.check_popup_on(state(), "Virtual-2"))

    def test_pie_timer_on_the_pointers_output(self):
        # state(): Virtual-2 at the origin, Virtual-3 to its right.
        def dwelling(rect, pos):
            return state() | {"pointer_position": pos,
                              "layers": [{"namespace": "tuna-pointer-a11y", "rect": rect}]}
        on_b = dwelling([1536 - 60, 324, 120, 120], [1536, 384])
        self.assertEqual(dual.check_pie(on_b, "Virtual-3"), [])
        # Within the dwell threshold the running pie stays where it began.
        self.assertEqual(dual.check_pie(dwelling([1482, 324, 120, 120], [1536, 384]), "Virtual-3"), [])
        # Old behaviour: the primary's surface, at its right edge or at the
        # pointer's local position.
        self.assertTrue(dual.check_pie(dwelling([904, 324, 120, 120], [1536, 384]), "Virtual-3"))
        self.assertTrue(dual.check_pie(dwelling([452, 324, 120, 120], [1536, 384]), "Virtual-3"))
        # On the right output, away from the pointer.
        self.assertTrue(dual.check_pie(dwelling([1100, 100, 120, 120], [1536, 384]), "Virtual-3"))
        self.assertTrue(dual.check_pie(state() | {"pointer_position": [1536, 384]}, "Virtual-3"))
        self.assertTrue(dual.check_pie(dwelling([1476, 324, 120, 120], None), "Virtual-3"))

    def test_gesture_crosshair_on_the_pointers_output(self):
        def reading(gesture=True, name="crosshair", source="gesture", pos=(1536, 384)):
            return state() | {"pointer_position": list(pos), "cursor": {"name": name, "source": source},
                              "input_aids": {"pointer": {"gesture": gesture}}}
        self.assertEqual(dual.check_gesture_crosshair(reading(), "Virtual-3"), [])
        # Old behaviour: the client's cursor stays while the direction is read.
        self.assertTrue(dual.check_gesture_crosshair(reading(name="default", source="client"), "Virtual-3"))
        # A client's own crosshair is not the gesture's.
        self.assertTrue(dual.check_gesture_crosshair(reading(source="client"), "Virtual-3"))
        self.assertTrue(dual.check_gesture_crosshair(reading(gesture=False), "Virtual-3"))
        self.assertTrue(dual.check_gesture_crosshair(reading(pos=(500, 384)), "Virtual-3"))
        # The state is null while locked.
        self.assertTrue(dual.check_gesture_crosshair(state() | {"input_aids": None, "cursor": None}, "Virtual-3"))


class Swipe(unittest.TestCase):
    HELD = {"active": True, "fingers": 3, "orientation": "horizontal"}

    def held(self, position=0.25, dx=None, scroll=None, **swipe):
        flight = None if dx is None else {"following": True, "position": position, "strip": [0, 1],
                                          "window_dx": dx}
        return {"touchpad_swipe": self.HELD | swipe, "active_workspace": 0,
                "workspace_slide": {"in_flight": flight}, "overview_motion": {"scroll": scroll}}

    def test_a_swipe_over_the_secondary_moves_nothing(self):
        self.assertEqual(dual.check_swipe_ignored(self.held(), 0), [])
        # Regression: the primary's strip, or the overview's, follows it.
        self.assertTrue(dual.check_swipe_ignored(self.held(dx={"1": -281, "2": 0}), 0))
        self.assertTrue(dual.check_swipe_ignored(self.held(scroll={"held": True}), 0))
        self.assertTrue(dual.check_swipe_ignored(self.held(), 1))
        # A swipe libinput never delivered is no proof that it was ignored.
        self.assertTrue(dual.check_swipe_ignored(self.held(active=False), 0))
        self.assertTrue(dual.check_swipe_ignored(self.held(orientation=None), 0))
        self.assertTrue(dual.check_swipe_ignored({}, 0))

    def test_a_held_swipe_draws_the_strip_part_way(self):
        good = self.held(dx={"1": -281, "2": 0})
        self.assertEqual(dual.check_swipe_held(good, 0, {1: 1024}, [2]), [])
        every = self.held(dx={"1": -281, "2": -225})
        self.assertEqual(dual.check_swipe_held(every, 0, {1: 1024, 2: 800}), [])
        # Regression: the secondary's window moves along, or by the
        # primary's width, or the strip never moved.
        self.assertTrue(dual.check_swipe_held(every, 0, {1: 1024}, [2]))
        self.assertTrue(dual.check_swipe_held(self.held(dx={"1": -281, "2": -281}), 0, {1: 1024, 2: 800}))
        self.assertTrue(dual.check_swipe_held(self.held(), 0, {1: 1024}))
        self.assertTrue(dual.check_swipe_held(self.held(position=0.0, dx={"1": 0}), 0, {1: 1024}))

    def test_a_right_to_left_strip_moves_right(self):
        mirrored, old = self.held(dx={"1": 281}), self.held(dx={"1": -281})
        self.assertEqual(dual.check_swipe_held(mirrored, 0, {1: 1024}, rtl=True), [])
        # Old behaviour: the strip ran left to right whatever the direction.
        self.assertTrue(dual.check_swipe_held(old, 0, {1: 1024}, rtl=True))
        self.assertTrue(dual.check_swipe_held(mirrored, 0, {1: 1024}))

    def test_a_right_to_left_overview_moves_right(self):
        def overview(cards, thumbnails, **scroll):
            row = lambda xs: [{"workspace": w, "rect": [x, 100, 50, 40]} for w, x in enumerate(xs)]
            held = {"held": True, "position": 0.4, "workspaces": [0, 1, 2, 3]} | scroll
            return self.held(scroll=held) | {"workspace_cards": row(cards), "thumbnails": row(thumbnails)}
        thumbs = [600, 550, 500, 450]
        check = dual.check_overview_swipe_right_to_left
        self.assertEqual(check(overview([500, -100, -700], thumbs), 0, 200), [])
        # Regressions: cards or thumbnails left to right, the row moving
        # left, or nothing held.
        self.assertTrue(check(overview([500, 1100, 1700], thumbs), 0, 200))
        self.assertTrue(check(overview([500, -100, -700], thumbs[::-1]), 0, 200))
        self.assertTrue(check(overview([100, -500, -1100], thumbs), 0, 200))
        self.assertTrue(check(overview([500, -100], thumbs, held=False), 0, 200))
        self.assertTrue(check(self.held(), 0, 200))

    def test_a_right_to_left_app_grid_row(self):
        def grid(xs=(700, 500, 300, 100), **changed):
            return {"touchpad_swipe": {"active": False}, "overview_open": True, "overview_app_grid": True,
                    "overview_state": 2.0, "active_workspace": 0,
                    "layers": [{"namespace": "tuna-shell-appgrid", "rect": [0, 232, 1024, 400]}],
                    "workspace_cards": [{"workspace": w, "rect": [x, 100, 150, 90]}
                                        for w, x in enumerate(xs)]} | changed
        check = dual.check_app_grid_right_to_left
        self.assertEqual(check(grid(), 0, 4), [])
        # Regressions: the row runs left to right, or lacks a workspace.
        self.assertTrue(check(grid((100, 300, 500, 700)), 0, 4))
        self.assertTrue(check(grid((700, 500, 300)), 0, 4))
        # Still the window picker, or on the way to the app grid.
        self.assertTrue(check(grid(overview_open=False), 0, 4))
        self.assertTrue(check(grid(overview_state=1), 0, 4))
        self.assertTrue(check(grid(overview_app_grid=False), 0, 4))
        self.assertTrue(check(grid(layers=[{"namespace": "tuna-shell-dash"}]), 0, 4))
        self.assertTrue(check(grid(touchpad_swipe={"active": True}), 0, 4))
        # The swipe up switched workspace.
        self.assertTrue(check(grid(active_workspace=1), 0, 4))
        self.assertTrue(check({}, 0, 4))


class Sampler(unittest.TestCase):
    def test_sample_is_refused_without_a_card(self):
        result = subprocess.run([sys.executable, str(ROOT / "scripts/lib/drm_kms_readback.py"),
                                 "--sample", "0.1", "4", "/nonexistent/card"], capture_output=True, text=True)
        self.assertNotEqual(result.returncode, 0)


class AsyncFlip(unittest.TestCase):
    def test_a_capability_is_what_the_kernel_answers(self):
        self.assertEqual(async_flip.GET_CAP, 0xC010640C)

        def kernel(answers):
            def ioctl(_fd, request, cap):
                self.assertEqual(request, async_flip.GET_CAP)
                if cap.capability not in answers:
                    raise OSError(errno.EINVAL, "unknown capability")
                cap.value = answers[cap.capability]
            return ioctl

        legacy, atomic = async_flip.DRM_CAP_ASYNC_PAGE_FLIP, async_flip.DRM_CAP_ATOMIC_ASYNC_PAGE_FLIP
        old = kernel({legacy: 1})
        self.assertTrue(async_flip.capable(3, legacy, old))
        self.assertFalse(async_flip.capable(3, atomic, old))
        self.assertFalse(async_flip.capable(3, atomic, kernel({atomic: 0})))

        def denied(*_):
            raise OSError(errno.EACCES, "denied")
        with self.assertRaises(OSError):
            async_flip.capable(3, atomic, denied)


class MainLoopStall(unittest.TestCase):
    """The log keeps the lines of every earlier stall, so only new ones count."""

    BEGIN = "tuna-compositor: proof: main loop stall begin 3000\n"
    END = "tuna-compositor: proof: main loop stall end\n"

    def sh(self, log, script):
        """`script` with the helpers, a log holding `log` and a live compositor."""
        with tempfile.TemporaryDirectory() as directory:
            path = Path(directory)
            (path / "log").write_text(log)
            return subprocess.run(
                ["sh", "-euc", f"""
. "{ROOT}/scripts/lib/drm_main_loop_stall.sh"
STALL_LOG="$1/log" STALL_FILE="$1/request" COMP_PID=$$
say() {{ printf '%s' "$1" >>"$STALL_LOG"; }}
# sh -e ignores a failing "! command".
no() {{ if "$@"; then echo "unexpected success: $*"; exit 1; fi; }}
{script}""", "sh", directory, self.BEGIN, self.END],
                capture_output=True, text=True, timeout=30)

    def assert_sh(self, log, script):
        result = self.sh(log, script)
        self.assertEqual(result.returncode, 0, result.stdout + result.stderr)

    def test_a_stall_is_requested_begins_and_ends(self):
        self.assert_sh("", """
(sleep 0.3; say "$2") &
stall_start 3000 5
[ "$(cat "$STALL_FILE")" = 3000 ]
[ ! -e "$STALL_FILE.new" ]
no stall_over
say "$3"
stall_over
stall_wait_end 1
""")

    def test_the_lines_of_an_earlier_stall_do_not_count(self):
        earlier = self.BEGIN + self.END
        self.assert_sh(earlier, "no stall_start 3000 0")
        self.assert_sh(earlier, """
(sleep 0.3; say "$2") &
stall_start 3000 5
no stall_over
no stall_wait_end 0
say "$3"
stall_over
""")

    def test_a_stall_of_another_length_is_not_the_one_asked_for(self):
        self.assert_sh("", """
say "$2"
no stall_start 500 0
""")

    def test_a_dead_compositor_ends_the_wait_at_once(self):
        self.assert_sh("", """
true &
COMP_PID=$!
wait "$COMP_PID"
no stall_start 3000 60
""")


if __name__ == "__main__":
    unittest.main()
