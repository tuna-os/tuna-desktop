"""Semantic validator controls, not installed-image or automatic-timezone evidence."""
import copy
import importlib.util
import hashlib
import json
import os
from pathlib import Path
import subprocess
import sys
import tempfile
import time
import unittest
from unittest import mock


SOURCE = Path(__file__).resolve().parents[1] / "lib" / "core_apps_autotz.py"
SPEC = importlib.util.spec_from_file_location("core_apps_autotz_controls", SOURCE)
AUTOTZ = importlib.util.module_from_spec(SPEC)
SPEC.loader.exec_module(AUTOTZ)

GUEST_SOURCE = (Path(__file__).resolve().parents[2] / "packaging" / "marlin"
                / "vm-lane" / "core-apps" / "autotz.py")
GUEST_SPEC = importlib.util.spec_from_file_location("guest_autotz_controls", GUEST_SOURCE)
GUEST = importlib.util.module_from_spec(GUEST_SPEC)
GUEST_SPEC.loader.exec_module(GUEST)

# Verbatim tzdata zone.tab rows, parsed by the guest's gsd tz.c port.
ZONE_TAB = "\n".join((
    "# tzdb timezone descriptions (deprecated version)",
    "CL\t-3327-07040\tAmerica/Santiago\tmost of Chile",
    "CL\t-5309-07055\tAmerica/Punta_Arenas\tMagallanes Region",
    "CL\t-2709-10926\tPacific/Easter\tEaster Island",
    "NZ\t-3652+17446\tPacific/Auckland\tmost of New Zealand",
    "NZ\t-4357-17633\tPacific/Chatham\tChatham Islands",
    "US\t+404251-0740023\tAmerica/New_York\tEastern (most areas)",
    "US\t+421953-0830245\tAmerica/Detroit\tEastern - MI (most areas)",
    "US\t+415100-0873900\tAmerica/Chicago\tCentral (most areas)",
)) + "\n"


NONCE = "0123456789abcdef0123456789abcdef"


def stub_receipt(country_code="us", entries=None, gweather=()):
    """A guest geocode-stub-start receipt for the fixture's point."""
    return {"host": "nominatim.gnome.org", "country_code": country_code,
            "answer": {"address": {"country_code": country_code}},
            "stub": {"nonce": NONCE, "addresses": ["127.0.0.1", "::1"]},
            "resolution": ["127.0.0.1", "::1"], "self_test": {"stub": NONCE},
            "tzdb": {"sha256": "e" * 64,
                     "entries": GUEST._zone_tab(ZONE_TAB) if entries is None else entries},
            "gweather": {"country_found": bool(gweather), "entries": list(gweather)}}


def lookup(latitude="40.689312899999999", longitude="-74.044553100000002", country_code="us"):
    """A stub log record of the original daemon's geocode-glib /reverse request."""
    return {"kind": "request", "nonce": NONCE, "monotonic": 108.5, "path": "/reverse",
            "query": {"lat": [latitude], "lon": [longitude], "format": ["json"],
                      "email": ["zeeshanak@gnome.org"], "addressdetails": ["1"]},
            "peer": {"attributed": True, "pid": 102, "uid": 1000, "start_ticks": 500,
                     "exe": "/usr/lib/gsd-datetime"},
            "status": 200, "body": json.dumps({"address": {"country_code": country_code}})}


def observation():
    daemon = {"active": True, "pid": 102, "uid": 1000, "start_ticks": 500,
              "exe": "/usr/lib/gsd-datetime", "exe_sha256": "a" * 64,
              "package": "gnome-settings-daemon 51.0", "unique_owner": ":1.51",
              "unit": "org.gnome.SettingsDaemon.Datetime.service"}
    client = {"desktop_id": "gnome-datetime-panel", "active": True,
              "owner_pid": 102, "owner_uid": 1000, "owner_bus_name": ":1.99",
              "evidence_source": "passive-original-gsd-system-bus",
              "observation_semantics": "observed-within-interval-not-current-properties",
              "location": {"latitude": 40.6893129, "longitude": -74.0445531, "accuracy": 1.83}}
    return {
        "settings": {"master": True, "automatic": True},
        "timedate": {"zone": "America/New_York",
                     "localtime": {"matches_zone": True, "sha256": "b" * 64}},
        "gsd": daemon,
        "identity": {"shell": {"pid": 101, "uid": 1000}},
        "location_agent_registration": {
            "registered": True, "registration_success_inferred_from_error_absence": False,
            "original_shell_agent_export": {"unique_owner": ":1.50", "pid": 101, "uid": 1000}},
        "monitor": {"ready": True, "live": True,
                    "liveness": {"started_monotonic": 100, "checked_monotonic": 110,
                                 "deadline_monotonic": 144}},
        "geoclue": {"clients": [], "interval_observation": {
            "source": "passive-original-gsd-system-bus",
            "semantics": "observed-within-interval-not-current-properties",
            "started_monotonic": 100, "acknowledged_monotonic": 101,
            "observed_through_monotonic": 110, "deadline_monotonic": 144,
            "events": [], "clients": [client]}},
        "timezone_calls": [{"zone": "America/New_York", "interactive": True,
                            "sender": ":1.99", "sender_pid": 102, "sender_uid": 1000,
                            "monotonic": 109}],
        "geocode_stub": {"requests": [lookup()]},
    }


STUB = stub_receipt()


class AutomaticTimezoneSemanticControls(unittest.TestCase):
    def setUp(self):
        self.value = observation()
        self.original = copy.deepcopy(self.value["gsd"])

    def test_complete_payload_is_admitted(self):
        self.assertTrue(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_no_registration_errors_does_not_prove_actual_agent_admission(self):
        self.value["location_agent_registration"] = {"records": []}
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_another_or_root_agent_cannot_replace_original_shell_registration(self):
        for field, changed in (("pid", 103), ("uid", 0), ("unique_owner", "gnome-shell")):
            with self.subTest(field=field):
                value = observation()
                value["location_agent_registration"]["original_shell_agent_export"][field] = changed
                self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_rejected_agent_cannot_be_replaced_with_a_matching_export(self):
        self.value["location_agent_registration"]["registered"] = False
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_root_timezone_write_cannot_stand_in_for_daemon(self):
        self.value["timezone_calls"][0]["sender_uid"] = 0
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_another_user_process_cannot_stand_in_for_daemon(self):
        self.value["timezone_calls"][0]["sender_pid"] = 103
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_daemon_restart_or_executable_change_invalidates_caller(self):
        for field, changed in (("start_ticks", 501), ("exe_sha256", "c" * 64),
                               ("unique_owner", ":1.52")):
            with self.subTest(field=field):
                value = observation()
                value["gsd"][field] = changed
                self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_timezone_string_without_matching_localtime_is_not_evidence(self):
        self.value["timedate"]["localtime"]["matches_zone"] = False
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_weather_client_is_not_datetime_client(self):
        self.value["geoclue"]["interval_observation"]["clients"][0]["desktop_id"] = "org.gnome.Weather"
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_matching_desktop_id_does_not_replace_actual_client_owner(self):
        for field, changed in (("owner_pid", 103), ("owner_uid", 0),
                               ("owner_bus_name", "gnome-datetime-panel"),
                               ("evidence_source", "observer-owned-GetAll")):
            with self.subTest(field=field):
                value = observation()
                value["geoclue"]["interval_observation"]["clients"][0][field] = changed
                self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_unready_location_is_not_a_pass_or_a_malformed_payload(self):
        self.value["geoclue"]["interval_observation"]["clients"][0]["location"] = None
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_inactive_or_stale_location_cannot_pass(self):
        for field, changed in (("active", False), ("desktop_id", "unrelated")):
            with self.subTest(field=field):
                value = observation()
                value["geoclue"]["interval_observation"]["clients"][0][field] = changed
                self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))
        self.value["geoclue"]["interval_observation"]["clients"][0]["location"]["longitude"] = 139.6503
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_unbounded_or_nonfinite_accuracy_cannot_pass(self):
        for accuracy in (0, -1, 50001, float("inf"), float("nan"), True):
            with self.subTest(accuracy=accuracy):
                value = observation()
                value["geoclue"]["interval_observation"]["clients"][0]["location"]["accuracy"] = accuracy
                self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_private_current_read_does_not_substitute_for_owner_bound_interval(self):
        interval = self.value["geoclue"].pop("interval_observation")
        self.value["geoclue"]["clients"] = interval["clients"]
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_interval_source_and_semantics_cannot_claim_current_private_properties(self):
        for field, changed in (("source", "observer-root-GetAll"),
                               ("semantics", "current-properties")):
            with self.subTest(field=field):
                value = observation()
                value["geoclue"]["interval_observation"][field] = changed
                self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_guest_computed_deadline_is_admitted_despite_float_rounding(self):
        # Monitor start instants from failing CI runs 43499426523 and 43472149760,
        # where `deadline - started` rounds to 44.000000000000014, and passing run
        # 43529695290, where it rounds to 43.999999999999986.
        for started in (97.618143743, 104.999872142, 107.361875501):
            with self.subTest(started=started):
                deadline = started + GUEST.MONITOR_SECONDS - 1
                value = observation()
                value["monitor"]["liveness"].update(
                    started_monotonic=started, checked_monotonic=started + 3,
                    deadline_monotonic=deadline)
                value["geoclue"]["interval_observation"].update(
                    started_monotonic=started, acknowledged_monotonic=started + 0.05,
                    observed_through_monotonic=started + 3, deadline_monotonic=deadline)
                value["timezone_calls"][0]["monotonic"] = started + 1
                value["geocode_stub"]["requests"][0]["monotonic"] = started + 0.5
                self.assertTrue(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_interval_longer_than_monitor_lifetime_is_rejected(self):
        started = 97.618143743
        deadline = started + GUEST.MONITOR_SECONDS - 1 + 1e-9
        self.value["monitor"]["liveness"].update(
            started_monotonic=started, checked_monotonic=started + 3, deadline_monotonic=deadline)
        self.value["geoclue"]["interval_observation"].update(
            started_monotonic=started, acknowledged_monotonic=started + 0.05,
            observed_through_monotonic=started + 3, deadline_monotonic=deadline)
        self.value["timezone_calls"][0]["monotonic"] = started + 1
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_no_method_call_means_no_automatic_positive(self):
        self.value["timezone_calls"] = []
        self.assertFalse(AUTOTZ.positive_ready(self.value, self.original, STUB))

    def test_negative_control_rejects_mutation_of_zone_or_localtime(self):
        baseline = observation()
        baseline["timedate"]["zone"] = AUTOTZ.MANUAL_ZONE
        baseline["settings"] = {"master": False, "automatic": True}
        AUTOTZ.negative_sample(baseline, baseline, self.original, False, True)
        for field, changed in (("zone", AUTOTZ.AUTOMATIC_ZONE),):
            observed = copy.deepcopy(baseline)
            observed["timedate"][field] = changed
            with self.assertRaisesRegex(RuntimeError, "manual zone"):
                AUTOTZ.negative_sample(observed, baseline, self.original, False, True)
        observed = copy.deepcopy(baseline)
        observed["timedate"]["localtime"]["sha256"] = "d" * 64
        with self.assertRaisesRegex(RuntimeError, "/etc/localtime"):
            AUTOTZ.negative_sample(observed, baseline, self.original, False, True)

    def test_old_zone_clock_must_be_excluded(self):
        self.assertFalse(AUTOTZ.clock_matches(
            {"delta_seconds": 25, "stale_delta_seconds": 30}, exclude_stale=True))
        self.assertTrue(AUTOTZ.clock_matches(
            {"delta_seconds": 25, "stale_delta_seconds": 3600}, exclude_stale=True))
        self.assertFalse(AUTOTZ.clock_matches(
            {"delta_seconds": 121, "stale_delta_seconds": 3600}, exclude_stale=True))


class GeocodeStubControls(unittest.TestCase):
    """The daemon's reverse lookup must be the stub's fixture answer; not native evidence."""

    def setUp(self):
        self.original = observation()["gsd"]

    def chilean_run(self):
        # Run 46200338200: the daemon held the fixture location, the real
        # nominatim.gnome.org answered Chile for the runner's egress, and
        # gsd-datetime called SetTimezone("America/Santiago").
        value = observation()
        value["geoclue"]["interval_observation"]["clients"][0]["location"] = {
            "latitude": 40.68246557554223, "longitude": -74.0445531, "accuracy": 3001.83}
        value["timedate"]["zone"] = "America/Santiago"
        value["timezone_calls"][0]["zone"] = "America/Santiago"
        value["geocode_stub"] = None
        return value

    def test_zone_tab_positions_follow_gsd_convert_pos(self):
        rows = {row[1]: row for row in GUEST._zone_tab(ZONE_TAB)}
        self.assertEqual(len(rows), 8)
        self.assertEqual(rows["America/New_York"][0], "US")
        self.assertAlmostEqual(rows["America/New_York"][2], 40 + 42 / 60 + 51 / 3600)
        self.assertAlmostEqual(rows["America/New_York"][3], -(74 + 0 / 60 + 23 / 3600))
        self.assertAlmostEqual(rows["America/Santiago"][2], -(33 + 27 / 60))
        self.assertAlmostEqual(rows["Pacific/Auckland"][3], 174 + 46 / 60)

    def test_proc_net_addresses_match_kernel_tables(self):
        import socket
        self.assertEqual(GUEST._proc_net_address(socket.AF_INET, "127.0.0.1", 443), "0100007F:01BB")
        self.assertEqual(GUEST._proc_net_address(socket.AF_INET6, "::1", 443),
                         "00000000000000000000000001000000:01BB")

    def test_stub_answer_is_the_fixture_country(self):
        with mock.patch.object(sys, "path", [str(GUEST_SOURCE.parent), *sys.path]):
            self.assertEqual(GUEST._stub_answer()["address"]["country_code"], "us")
            self.assertEqual(GUEST._fixture_distance(AUTOTZ.LATITUDE, AUTOTZ.LONGITUDE), 0)
            self.assertGreater(GUEST._fixture_distance(-33.45, -70.66), GUEST.STUB_RADIUS_METRES)
        self.assertEqual(AUTOTZ.stub_expectation(STUB), "America/New_York")

    def test_daemon_lookup_answered_by_the_stub_is_admitted(self):
        self.assertTrue(AUTOTZ.positive_ready(observation(), self.original, STUB))
        self.assertEqual(len(AUTOTZ.fixture_geocode(observation(), self.original, STUB)), 1)

    def test_failed_run_without_the_stub_is_rejected(self):
        self.assertFalse(AUTOTZ.positive_ready(self.chilean_run(), self.original, STUB))
        value = self.chilean_run()
        value["geocode_stub"] = {"requests": [lookup("40.682465575542231")]}
        self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_new_york_without_a_daemon_lookup_is_rejected(self):
        for requests in ([], None):
            value = observation()
            value["geocode_stub"] = None if requests is None else {"requests": requests}
            self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_lookup_by_another_process_or_unattributed_is_rejected(self):
        for field, changed in (("pid", 103), ("uid", 0), ("start_ticks", 501), ("attributed", False)):
            with self.subTest(field=field):
                value = observation()
                value["geocode_stub"]["requests"][0]["peer"][field] = changed
                self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_lookup_must_carry_the_daemon_fixture_location(self):
        for latitude, longitude in (("-33.45", "-70.66"), ("40.9", "-74.0445531"), ("nan", "0"),
                                    ("x", "-74.04")):
            with self.subTest(latitude=latitude):
                value = observation()
                value["geocode_stub"]["requests"][0] = lookup(latitude, longitude)
                self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_lookup_must_be_answered_with_the_fixture_country(self):
        value = observation()
        value["geocode_stub"]["requests"][0] = lookup(country_code="cl")
        self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))
        value = observation()
        value["geocode_stub"]["requests"][0]["status"] = 404
        self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_lookup_from_another_run_or_after_the_call_is_rejected(self):
        value = observation()
        value["geocode_stub"]["requests"][0]["nonce"] = "f" * 32
        self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))
        value = observation()
        value["geocode_stub"]["requests"][0]["monotonic"] = 109.5
        self.assertFalse(AUTOTZ.positive_ready(value, self.original, STUB))

    def test_stub_must_own_resolution_and_answer_its_self_test(self):
        for field, changed in (("resolution", ["151.101.1.91"]), ("resolution", []),
                               ("self_test", {"stub": "f" * 32}), ("country_code", "cl"),
                               ("host", "example.org")):
            with self.subTest(field=field, changed=changed):
                stub = stub_receipt()
                stub[field] = changed
                with self.assertRaises(RuntimeError):
                    AUTOTZ.stub_expectation(stub)

    def test_country_without_the_fixture_zone_is_refused(self):
        chicago = stub_receipt(entries=[["US", "America/Chicago", 41.85, -87.65]])
        with self.assertRaisesRegex(RuntimeError, "America/New_York"):
            AUTOTZ.stub_expectation(chicago)
        self.assertFalse(AUTOTZ.positive_ready(observation(), self.original, chicago))

    def test_unmatched_country_ranks_every_location(self):
        self.assertEqual(AUTOTZ.native_zone(stub_receipt("xx"), AUTOTZ.LATITUDE, AUTOTZ.LONGITUDE),
                         "America/New_York")
        self.assertEqual(AUTOTZ.native_zone(stub_receipt("cl"), AUTOTZ.LATITUDE, AUTOTZ.LONGITUDE),
                         "America/Santiago")

    def test_gweather_cities_join_the_country(self):
        city = ["US", "America/Indiana/Marengo", 40.6893, -74.0445]
        self.assertEqual(AUTOTZ.native_zone(stub_receipt(gweather=[city]),
                                            AUTOTZ.LATITUDE, AUTOTZ.LONGITUDE),
                         "America/Indiana/Marengo")
        city[0] = None
        self.assertEqual(AUTOTZ.native_zone(stub_receipt(gweather=[city]),
                                            AUTOTZ.LATITUDE, AUTOTZ.LONGITUDE),
                         "America/New_York")

    def test_tie_between_different_zones_is_refused(self):
        tied = stub_receipt(entries=[["US", "America/New_York", 40.0, -74.0],
                                     ["US", "America/Detroit", 40.0, -74.0]])
        with self.assertRaisesRegex(RuntimeError, "tie"):
            AUTOTZ.native_zone(tied, AUTOTZ.LATITUDE, AUTOTZ.LONGITUDE)
        same = stub_receipt(entries=[["US", "America/New_York", 40.0, -74.0]] * 2)
        self.assertEqual(AUTOTZ.native_zone(same, AUTOTZ.LATITUDE, AUTOTZ.LONGITUDE),
                         "America/New_York")

    def test_malformed_country_or_candidate_is_refused(self):
        for country in (None, "usa", "", 1):
            with self.subTest(country=country), self.assertRaisesRegex(RuntimeError, "country code"):
                AUTOTZ.native_zone(stub_receipt(country), AUTOTZ.LATITUDE, AUTOTZ.LONGITUDE)
        for row in (["US", "America/New_York", float("nan"), -74.0], ["US", "", 40.0, -74.0],
                    ["US", "America/New_York", True, -74.0], ["US", "America/New_York", 40.0]):
            with self.subTest(row=row), self.assertRaisesRegex(RuntimeError, "malformed"):
                AUTOTZ.native_zone(stub_receipt(entries=[row]), AUTOTZ.LATITUDE, AUTOTZ.LONGITUDE)


class HostsRestorationControls(unittest.TestCase):
    """Real temporary files for the stub's /etc/hosts redirect; not native evidence."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.hosts = Path(temporary.name) / "hosts"
        patch = mock.patch.object(GUEST, "HOSTS", self.hosts)
        patch.start()
        self.addCleanup(patch.stop)
        persist = mock.patch.object(GUEST, "_persist")
        persist.start()
        self.addCleanup(persist.stop)

    def test_original_bytes_and_mode_return(self):
        self.hosts.write_bytes(b"127.0.0.1 localhost")
        self.hosts.chmod(0o640)
        original = GUEST._file_state(self.hosts)
        state = {"geocode_stub": {"hosts_original": original}}
        GUEST._write_file(self.hosts, b"127.0.0.1 localhost\n127.0.0.1 nominatim.gnome.org\n",
                          0o644, original["uid"], original["gid"])
        GUEST._restore_hosts(None, state)
        self.assertEqual(self.hosts.read_bytes(), b"127.0.0.1 localhost")
        self.assertEqual(self.hosts.stat().st_mode & 0o777, 0o640)
        self.assertTrue(state["geocode_stub"]["hosts_restored"])

    def test_absent_original_is_removed_again(self):
        state = {"geocode_stub": {"hosts_original": GUEST._file_state(self.hosts)}}
        self.hosts.write_bytes(b"127.0.0.1 nominatim.gnome.org\n")
        GUEST._restore_hosts(None, state)
        self.assertFalse(self.hosts.exists())


class LocaltimeStateControls(unittest.TestCase):
    """Real temporary files and mocked D-Bus, not native timezone evidence."""

    def setUp(self):
        temporary = tempfile.TemporaryDirectory()
        self.addCleanup(temporary.cleanup)
        self.root = Path(temporary.name)
        self.localtime = self.root / "localtime"
        self.zones = self.root / "zoneinfo"
        for zone in ("UTC", "America/New_York", "Pacific/Auckland"):
            path = self.zones / zone
            path.parent.mkdir(parents=True, exist_ok=True)
            path.write_bytes(("fixture-zone:" + zone).encode())
        self.zone = "UTC"

        def path(value):
            return {"/etc/localtime": self.localtime,
                    "/usr/share/zoneinfo": self.zones}.get(str(value), Path(value))

        patches = (
            mock.patch.object(GUEST, "Path", side_effect=path),
            mock.patch.object(GUEST, "_call", side_effect=lambda *a, **k: ({"Timezone": self.zone},)),
            mock.patch.object(GUEST, "_digest",
                              side_effect=lambda p: hashlib.sha256(Path(p).read_bytes()).hexdigest()),
            mock.patch.object(GUEST, "_gio", return_value=(mock.Mock(), mock.Mock())),
        )
        for patch in patches:
            patch.start()
            self.addCleanup(patch.stop)
        self.context = object()
        self.state = {"original": {"timedate": self.snapshot(),
                                   "settings": {"master": False, "automatic": False}}}

    def snapshot(self):
        return GUEST._timedate(object())

    def set_timezone(self, context, argv, **kwargs):
        if argv[0] == "busctl":
            self.zone = argv[-2]
            self.localtime.unlink(missing_ok=True)
            self.localtime.symlink_to(self.zones / self.zone)

    def test_absent_localtime_saves_explicit_default_utc_without_fabricated_digest(self):
        self.assertEqual(self.snapshot()["localtime"],
                         {"present": False, "resolved": None,
                          "sha256": None, "matches_zone": False})
        self.assertEqual(self.snapshot()["zone"], "UTC")
        GUEST._digest.assert_not_called()

    def test_absence_cannot_prove_automatic_or_manual_zone(self):
        observed = observation()
        for zone in (AUTOTZ.MANUAL_ZONE, AUTOTZ.AUTOMATIC_ZONE):
            observed["timedate"] = dict(self.snapshot(), zone=zone)
            self.assertFalse(AUTOTZ.local_zone(observed, zone))
        self.assertFalse(AUTOTZ.positive_ready(observed, observed["gsd"], STUB))

    def test_absence_disagreeing_with_timedate1_fails(self):
        for zone in ("Etc/UTC", "America/New_York", "Pacific/Auckland"):
            self.zone = zone
            with self.subTest(zone=zone), self.assertRaisesRegex(RuntimeError, "disagrees"):
                self.snapshot()

    def test_dangling_symlink_is_not_implicit_utc(self):
        self.localtime.symlink_to(self.root / "missing-zone")
        with self.assertRaises(FileNotFoundError):
            self.snapshot()

    def test_missing_zoneinfo_is_still_fatal(self):
        self.localtime.write_bytes(b"fixture-zone:UTC")
        (self.zones / "UTC").unlink()
        with self.assertRaises(FileNotFoundError):
            self.snapshot()

    def test_unreadable_localtime_is_still_fatal(self):
        self.localtime.symlink_to(self.zones / "UTC")
        with mock.patch.object(GUEST, "_digest", side_effect=PermissionError):
            with self.assertRaises(PermissionError):
                self.snapshot()

    def test_present_symlink_and_regular_file_keep_real_hash_evidence(self):
        for zone in ("UTC", "America/New_York"):
            self.zone = zone
            for symlink in (True, False):
                self.localtime.unlink(missing_ok=True)
                if symlink:
                    self.localtime.symlink_to(self.zones / zone)
                else:
                    self.localtime.write_bytes((self.zones / zone).read_bytes())
                with self.subTest(zone=zone, symlink=symlink):
                    actual = self.snapshot()["localtime"]
                    self.assertTrue(actual["present"])
                    self.assertTrue(actual["matches_zone"])
                    self.assertEqual(actual["sha256"],
                                     hashlib.sha256((self.zones / zone).read_bytes()).hexdigest())
        self.localtime.write_bytes(b"wrong-zone")
        self.assertFalse(self.snapshot()["localtime"]["matches_zone"])

    def test_cleanup_restores_actual_absence_and_readback_after_utc_write(self):
        self.zone = "America/New_York"
        self.localtime.symlink_to(self.zones / self.zone)
        with mock.patch.object(GUEST, "_command", side_effect=self.set_timezone) as command, \
                mock.patch.object(GUEST, "_stop_monitor"), \
                mock.patch.object(GUEST, "_settings", return_value=self.state["original"]["settings"]), \
                mock.patch.object(GUEST, "_persist"), \
                mock.patch.object(GUEST, "_snapshot",
                                  side_effect=lambda *a, **k: {"timedate": self.snapshot()}):
            restored = GUEST._restore(self.context, self.root, self.state)
        self.assertTrue(restored["restored"])
        self.assertTrue(self.state["restore"]["restored"])
        self.assertEqual(restored["timedate"]["localtime"],
                         self.state["original"]["timedate"]["localtime"])
        self.assertFalse(self.localtime.exists())
        self.assertFalse(self.localtime.is_symlink())
        writes = [call.args[1] for call in command.call_args_list
                  if call.args[1][0] == "busctl"]
        self.assertEqual(len(writes), 1)
        self.assertEqual(writes[0][-3:], ["sb", "UTC", "false"])

    def test_cleanup_does_not_remove_an_original_explicit_utc_file(self):
        self.localtime.symlink_to(self.zones / "UTC")
        self.state["original"]["timedate"] = self.snapshot()
        with mock.patch.object(GUEST, "_command", side_effect=self.set_timezone):
            GUEST._restore_timezone(self.context, self.root, self.state)
        self.assertTrue(self.localtime.is_symlink())
        self.assertEqual(self.snapshot()["localtime"],
                         self.state["original"]["timedate"]["localtime"])

    def test_cleanup_already_absent_utc_needs_no_file_removal(self):
        with mock.patch.object(GUEST, "_command"):
            GUEST._restore_timezone(self.context, self.root, self.state)
        self.assertEqual(self.snapshot()["localtime"],
                         self.state["original"]["timedate"]["localtime"])

    def test_cleanup_wrong_returned_zone_cannot_remove_file(self):
        self.zone = "America/New_York"
        self.localtime.symlink_to(self.zones / self.zone)
        with mock.patch.object(GUEST, "_command"):
            with self.assertRaisesRegex(RuntimeError, "did not return to UTC"):
                GUEST._restore_timezone(self.context, self.root, self.state)
        self.assertEqual(self.localtime.resolve(), self.zones / self.zone)

    def test_cleanup_preserves_mismatched_file_and_reports_failure(self):
        def wrong_file(context, argv, **kwargs):
            if argv[0] == "busctl":
                self.localtime.write_bytes(b"not-the-utc-zone")

        with mock.patch.object(GUEST, "_command", side_effect=wrong_file), \
                mock.patch.object(GUEST, "_stop_monitor"), \
                mock.patch.object(GUEST, "_settings", return_value=self.state["original"]["settings"]), \
                mock.patch.object(GUEST, "_persist"):
            with self.assertRaisesRegex(RuntimeError, "restoration failed"):
                GUEST._restore(self.context, self.root, self.state)
        self.assertFalse(self.state["restore"]["restored"])
        self.assertEqual(self.localtime.read_bytes(), b"not-the-utc-zone")

    def test_failed_cleanup_write_cannot_remove_file_or_claim_restoration(self):
        self.localtime.symlink_to(self.zones / "America/New_York")
        with mock.patch.object(GUEST, "_command", side_effect=RuntimeError("write failed")):
            with self.assertRaisesRegex(RuntimeError, "write failed"):
                GUEST._restore_timezone(self.context, self.root, self.state)
        self.assertEqual(self.localtime.resolve(), self.zones / "America/New_York")


class OriginalMonitorLifetimeControls(unittest.TestCase):
    """Exercise real Linux processes/clock; these are not native-app receipts."""

    def setUp(self):
        self.child = subprocess.Popen(
            [sys.executable, "-u", "-c",
             "import os,sys; print('ready',flush=True); "
             "sys.stdin.readline(); os.execv('/usr/bin/sleep',['sleep','30'])",
             "--monitor", "a" * 32],
            stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True)
        self.addCleanup(self.stop_child)
        self.assertEqual(self.child.stdout.readline().strip(), "ready")
        actual = GUEST._proc_identity(self.child.pid)
        now = time.monotonic()
        self.monitor = {key: actual[key] for key in
                        ("pid", "start_ticks", "exe", "exe_device", "exe_inode", "argv")}
        self.monitor.update(nonce="a" * 32, boot_id=GUEST._boot(),
                            launch_monotonic=now - 0.01, lifetime_seconds=GUEST.MONITOR_SECONDS)
        self.ready = dict(self.monitor, ready=True, started_monotonic=now,
                          monotonic=now, deadline_monotonic=now + GUEST.MONITOR_SECONDS - 1)

    def stop_child(self):
        if self.child.poll() is None:
            self.child.kill()
        self.child.wait(timeout=5)
        self.child.stdin.close()
        self.child.stdout.close()

    def live(self):
        return GUEST._monitor_liveness(self.monitor, self.ready, expected_uid=os.geteuid())

    def test_original_process_is_live_only_inside_admitted_interval(self):
        result = self.live()
        self.assertEqual(result["process"]["pid"], self.child.pid)
        self.assertLess(result["checked_monotonic"], result["deadline_monotonic"])
        self.ready["deadline_monotonic"] = time.monotonic() + 0.02
        time.sleep(0.03)
        with self.assertRaisesRegex(RuntimeError, "deadline"):
            self.live()
        self.assertIsNone(self.child.poll())

    def test_fixed_lifetime_cannot_be_renewed_by_readiness(self):
        self.ready["deadline_monotonic"] += 1
        with self.assertRaisesRegex(RuntimeError, "deadline"):
            self.live()

    def test_persisted_readiness_cannot_admit_dead_original_process(self):
        self.child.kill()
        self.child.wait(timeout=5)
        with self.assertRaises((OSError, RuntimeError)):
            self.live()

    def test_same_pid_exec_replacement_is_not_original_monitor(self):
        self.child.stdin.write("exec\n")
        self.child.stdin.flush()
        deadline = time.monotonic() + 3
        while GUEST._proc_identity(self.child.pid)["exe"] == self.monitor["exe"]:
            if time.monotonic() >= deadline:
                self.fail("owned child did not perform its requested exec")
            time.sleep(0.005)
        with self.assertRaisesRegex(RuntimeError, "identity differs"):
            self.live()

    def test_reused_start_identity_and_foreign_uid_are_rejected(self):
        self.monitor["start_ticks"] += 1
        self.ready["start_ticks"] += 1
        with self.assertRaisesRegex(RuntimeError, "start_ticks"):
            self.live()
        self.monitor["start_ticks"] -= 1
        self.ready["start_ticks"] -= 1
        with self.assertRaisesRegex(RuntimeError, "UID"):
            GUEST._monitor_liveness(self.monitor, self.ready, expected_uid=os.geteuid() + 1)

    def test_other_nonce_or_missing_readiness_is_unevaluable(self):
        self.ready["nonce"] = "b" * 32
        with self.assertRaisesRegex(RuntimeError, "nonce"):
            self.live()
        with self.assertRaisesRegex(RuntimeError, "readiness"):
            GUEST._monitor_liveness(self.monitor, None, expected_uid=os.geteuid())
        with self.assertRaisesRegex(RuntimeError, "unevaluable"):
            GUEST._require_live_monitor(None)

    def test_retirement_denies_even_a_still_live_original_process(self):
        self.monitor["stopped"] = True
        self.assertIsNone(self.child.poll())
        with self.assertRaisesRegex(RuntimeError, "retired"):
            self.live()

    @unittest.skipUnless(os.geteuid() == 0, "production control files require root ownership")
    def test_ended_monitor_and_historical_client_do_not_replace_current_state(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            state = {"monitor": self.monitor, "nonce": self.monitor["nonce"],
                     "boot_id": self.monitor["boot_id"], "gsd": {"pid": 102, "uid": 1000}}
            GUEST._write_json(directory / "ready.json", self.ready)
            admitted = GUEST._monitor_status(directory, state)
            GUEST._require_live_monitor(admitted)
            current = {"clients": [{"path": "/client/1", "active": False}],
                       "errors": [{"operation": "GetAll", "error": "AccessDenied"}]}
            event = {"nonce": state["nonce"], "boot_id": state["boot_id"],
                     "service": None, "gsd_pid": 102, "gsd_uid": 1000,
                     "monotonic": time.monotonic(),
                     "clients": [{"path": "/client/1", "active": True}]}
            log = directory / "geoclue.jsonl"
            log.write_text(json.dumps(event) + "\n")
            log.chmod(0o600)
            observed = GUEST._merge_geoclue_observation(
                copy.deepcopy(current), directory, state, admitted)
            self.assertEqual(observed["clients"], current["clients"])
            self.assertEqual(observed["errors"], current["errors"])
            self.assertTrue(observed["interval_observation"]["clients"][0]["active"])
            self.assertEqual(observed["interval_observation"]["semantics"],
                             "observed-within-interval-not-current-properties")
            # An ended record wins even while the original process remains live.
            GUEST._write_json(directory / "monitor-ended.json", {"pid": self.child.pid})
            ended = GUEST._monitor_status(directory, state)
            with self.assertRaisesRegex(RuntimeError, "unevaluable"):
                GUEST._require_live_monitor(ended)
            with self.assertRaisesRegex(RuntimeError, "unevaluable"):
                GUEST._merge_geoclue_observation(copy.deepcopy(current), directory, state, ended)
            restored = GUEST._merge_geoclue_observation(
                copy.deepcopy(current), directory, state, ended, restoration=True)
            self.assertEqual(restored["clients"], current["clients"])
            self.assertEqual(restored["errors"], current["errors"])
            self.assertEqual(restored["historical_observation_events"], [event])
            self.assertNotIn("interval_observation", restored)

    @unittest.skipUnless(os.geteuid() == 0, "production monitor is root owned")
    def test_owned_pidfd_retirement_invalidates_persisted_ready_receipt(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            state = {"monitor": self.monitor, "nonce": self.monitor["nonce"],
                     "boot_id": self.monitor["boot_id"]}
            GUEST._write_json(directory / "ready.json", self.ready)
            GUEST._require_live_monitor(GUEST._monitor_status(directory, state))
            GUEST._stop_monitor(directory, state)
            self.child.wait(timeout=5)
            self.assertTrue(state["monitor"]["stopped"])
            self.assertTrue(GUEST._read_json(directory / "ready.json")["ready"])
            with self.assertRaisesRegex(RuntimeError, "unevaluable"):
                GUEST._require_live_monitor(GUEST._monitor_status(directory, state))

    def test_unevaluable_status_names_its_causal_origin(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            state = {"monitor": dict(self.monitor, nonce="b" * 32),
                     "nonce": "a" * 32, "boot_id": self.monitor["boot_id"]}
            status = GUEST._monitor_status(directory, state)
            self.assertFalse(status["live"])
            functions = [(site["module"], site["function"]) for site in status["unevaluable_sites"]]
            self.assertEqual(functions, [("autotz.py", "_monitor_status")])
            with self.assertRaisesRegex(RuntimeError, "unevaluable") as raised:
                GUEST._require_live_monitor(status)
            self.assertEqual(raised.exception.autotz_cause_sites, status["unevaluable_sites"])

    @unittest.skipUnless(os.geteuid() == 0, "production control files require root ownership")
    def test_dead_monitor_origin_is_the_liveness_check(self):
        impossible = int(Path("/proc/sys/kernel/pid_max").read_text().strip())
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            state = {"monitor": dict(self.monitor, pid=impossible),
                     "nonce": self.monitor["nonce"], "boot_id": self.monitor["boot_id"]}
            GUEST._write_json(directory / "ready.json", dict(self.ready, pid=impossible))
            status = GUEST._monitor_status(directory, state)
            self.assertFalse(status["live"])
            functions = [(site["module"], site["function"]) for site in status["unevaluable_sites"]]
            self.assertEqual(functions, [("autotz.py", "_monitor_status"),
                                         ("autotz.py", "_monitor_liveness")])

    @unittest.skipUnless(os.geteuid() == 0, "production control files require root ownership")
    def test_error_and_ended_deaths_raise_distinct_reasons(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            state = {"monitor": dict(self.monitor),
                     "nonce": self.monitor["nonce"], "boot_id": self.monitor["boot_id"]}
            GUEST._write_json(directory / "ready.json", dict(self.ready))
            GUEST._write_json(directory / "monitor-ended.json", {"epoch": 1.0})
            status = GUEST._monitor_status(directory, state)
            self.assertFalse(status["live"])
            self.assertEqual(status["unevaluable_reason"],
                             "owned monitor ended before its observation completed")
            GUEST._write_json(directory / "monitor-error.json", {"error": "boom", "epoch": 1.0})
            status = GUEST._monitor_status(directory, state)
            self.assertEqual(status["unevaluable_reason"], "owned monitor recorded an error")

    @unittest.skipUnless(os.geteuid() == 0, "production control files require root ownership")
    def test_traffic_tail_relays_last_records(self):
        with tempfile.TemporaryDirectory() as temporary:
            directory = Path(temporary)
            state = {"monitor": dict(self.monitor),
                     "nonce": self.monitor["nonce"], "boot_id": self.monitor["boot_id"]}
            GUEST._write_json(directory / "ready.json", dict(self.ready))
            log = directory / "monitor-traffic.jsonl"
            lines = [json.dumps({"in": True, "t": "call", "n": index}) for index in range(10)]
            lines.insert(3, "not-json{")
            log.write_text("\n".join(lines) + "\n")
            log.chmod(0o600)
            status = GUEST._monitor_status(directory, state)
            self.assertEqual([record["n"] for record in status["traffic_tail"]],
                             [3, 4, 5, 6, 7, 8, 9])
            with self.assertRaisesRegex(RuntimeError, "traffic_tail"):
                GUEST._require_live_monitor(dict(status, live=False))

    def test_failure_receipt_appends_validated_cause_sites(self):
        guest_dir = str(Path(GUEST.__file__).resolve().parent.parent / "tuna-native-session")
        sys.path.insert(0, guest_dir)
        try:
            import autotz_guest
        finally:
            sys.path.remove(guest_dir)
            sys.modules.pop("autotz_guest", None)
            sys.modules.pop("native_session", None)
        cause = [{"module": "autotz.py", "line": 490, "function": "_monitor_liveness"},
                 {"module": "autotz.py", "line": 655, "function": "_proc_identity"}]
        error = RuntimeError("unevaluable")
        error.autotz_cause_sites = cause
        receipt = autotz_guest.error_receipt(error, ["autotz", "configure"])
        self.assertEqual(receipt["sites"], cause)
        error = RuntimeError("unevaluable")
        error.autotz_cause_sites = cause + [{"module": "evil.py", "line": 1, "function": "f"},
                                            {"module": "autotz.py", "line": 0, "function": "f"},
                                            {"module": "autotz.py", "line": 1, "function": "bad-name!"},
                                            "not-a-site",
                                            {"module": "autotz.py", "line": 491, "function": "_monitor_status",
                                             "extra": 1}]
        receipt = autotz_guest.error_receipt(error, ["autotz", "watch-start"])
        self.assertEqual(receipt["sites"], cause)
        error = RuntimeError("unevaluable")
        error.autotz_cause_sites = [{"module": "autotz.py", "line": 100 + index,
                                     "function": "frame%d" % index} for index in range(5)]
        receipt = autotz_guest.error_receipt(error, ["autotz", "snapshot"])
        self.assertEqual(len(receipt["sites"]), 4)
        self.assertEqual(receipt["sites"][0]["line"], 101)

    def test_failure_receipt_carries_bounded_message(self):
        guest_dir = str(Path(GUEST.__file__).resolve().parent.parent / "tuna-native-session")
        sys.path.insert(0, guest_dir)
        try:
            import autotz_guest
        finally:
            sys.path.remove(guest_dir)
            sys.modules.pop("autotz_guest", None)
            sys.modules.pop("native_session", None)
        receipt = autotz_guest.error_receipt(RuntimeError("owned monitor recorded an error"),
                                             ["autotz", "configure"])
        self.assertEqual(receipt["exception_type"], "RuntimeError")
        self.assertEqual(receipt["message"], "owned monitor recorded an error")
        receipt = autotz_guest.error_receipt(RuntimeError("x" * 5000), ["autotz", "snapshot"])
        self.assertEqual(receipt["message"], "x" * 2000)


class FilterAction(unittest.TestCase):
    DESTINATIONS = {"org.freedesktop.timedate1", ":1.10"}
    GEO = {"org.freedesktop.GeoClue2", ":1.246"}
    OWNER = ":1.246"

    def decide(self, kind, sender=None, destination=None, path=None, interface=None, member=None):
        return GUEST._filter_action(kind, sender, destination, path, interface, member,
                                    self.DESTINATIONS, self.GEO, self.OWNER)

    def test_observation_traffic_is_queued(self):
        self.assertEqual(self.decide("call", sender=":1.815", destination=":1.246",
                                     path="/org/freedesktop/GeoClue2/Manager",
                                     interface="org.freedesktop.GeoClue2.Manager",
                                     member="GetClient"), "queue")
        self.assertEqual(self.decide("call", sender=":1.9", destination="org.freedesktop.timedate1",
                                     path="/org/freedesktop/timedate1",
                                     interface="org.freedesktop.timedate1",
                                     member="SetTimezone"), "queue")
        for kind in ("return", "error", "signal"):
            with self.subTest(kind=kind):
                self.assertEqual(self.decide(kind, sender=":1.246", destination=":1.815"), "queue")

    def test_unmatched_calls_are_dropped_before_dispatch(self):
        # Observed kill: the monitor passed the GeoClue Agent GetAll through
        # to GDBus dispatch, which auto-replied an error the bus kills for.
        self.assertEqual(self.decide("call", sender=":1.815", destination=":1.108",
                                     path="/org/freedesktop/GeoClue2/Agent",
                                     interface="org.freedesktop.DBus.Properties",
                                     member="GetAll"), "drop")
        self.assertEqual(self.decide("call", sender=":1.9", destination=":1.10",
                                     path="/org/freedesktop/timedate1",
                                     interface="org.freedesktop.timedate1",
                                     member="SetTime"), "drop")

    def test_bus_control_traffic_still_passes(self):
        self.assertEqual(self.decide("return", sender="org.freedesktop.DBus",
                                     destination=":1.814"), "pass")
        self.assertEqual(self.decide("signal", sender="org.freedesktop.DBus",
                                     destination=":1.814",
                                     path="/org/freedesktop/DBus",
                                     interface="org.freedesktop.DBus", member="NameLost"), "pass")
        self.assertEqual(self.decide("?", sender=":1.1"), "pass")


class NightLightDesktop:
    """A scripted desktop for run(): real host logic, not a live GeoClue daemon."""

    def __init__(self, *, fix=(40.7, -74.0), master_off=(91.0, 181.0), owner=77, broken=()):
        self.fix, self.master_off, self.owner, self.broken = fix, master_off, owner, set(broken)
        self.calls, self.retained = [], {}
        self.settings = {"master": False, "automatic": False}
        self.zone = AUTOTZ.MANUAL_ZONE

    def shell_actor(self):
        return {"uid": 1000}

    def tree(self, actor):
        return {"nodes": []}

    def observe(self, label, actor=None):
        return {"label": label}

    def retain(self, label, value):
        if label in self.broken:
            raise OSError("evidence disk full")
        self.retained[label] = copy.deepcopy(value)

    def await_state(self, label, read, predicate, timeout=10):
        if timeout not in (10, 30, 180):
            raise ValueError("readiness budget must be explicitly designed")
        value = read()
        if not predicate(value):
            raise TimeoutError("actual readiness absolute deadline expired: " + label)
        return value

    def guest(self, domain, operation, **arguments):
        self.calls.append(operation)
        if operation in self.broken:
            raise RuntimeError("guest " + operation + " failed\nsecond line")
        if operation == "configure":
            self.settings = arguments
            if arguments == {"master": True, "automatic": True}:
                self.zone = AUTOTZ.AUTOMATIC_ZONE
        if operation == "night-light-seed":
            return {"latitude": 91.0, "longitude": 181.0}
        if operation == "night-light-read":
            latitude, longitude = self.fix if self.settings["master"] else self.master_off
            return {"latitude": latitude, "longitude": longitude,
                    "color_service": {"unique_owner": ":1.9", "pid": self.owner}, "compositor_pid": 77}
        if operation == "night-light-restore":
            return {"restored": True}
        if operation == "geocode-stub-start":
            return copy.deepcopy(STUB)
        value = observation()
        value.update(settings=dict(self.settings), prepared=True, restored=True, stopped=True,
                     hosts_restored=True)
        value["timedate"].update(zone=self.zone, epoch=1000)
        return value


class NightLightGeoclueControls(unittest.TestCase):
    """V-NIGHT-LIGHT-GEOCLUE's host verdict and its isolation from V-AUTOTZ."""

    def stage(self, desktop, night_light=None):
        ticks = iter(range(0, 100000, 20))
        reading = {"delta_seconds": 0, "stale_delta_seconds": 9999}
        with mock.patch.object(AUTOTZ, "panel_reading", return_value=reading), \
                mock.patch.object(AUTOTZ, "NEGATIVE_SECONDS", 30), \
                mock.patch.object(AUTOTZ.time, "monotonic", side_effect=lambda: next(ticks)), \
                mock.patch.object(AUTOTZ.time, "sleep"):
            return AUTOTZ.run(desktop, night_light=night_light)

    def failed(self, desktop):
        """V-AUTOTZ still qualifies while the Night Light result fails."""
        night_light = {}
        self.assertTrue(self.stage(desktop, night_light)["qualified"])
        self.assertIs(night_light["qualified"], False)
        self.assertNotIn("\n", night_light["detail"])
        self.assertIn("night-light-restore", desktop.calls)
        return night_light

    def test_fix_near_the_fixture_passes_with_its_negative_control(self):
        desktop, night_light = NightLightDesktop(), {}
        self.assertTrue(self.stage(desktop, night_light)["qualified"])
        self.assertIs(night_light["qualified"], True, night_light)
        self.assertIs(desktop.retained["night-light-geoclue-stage"]["qualified"], True)
        calls = desktop.calls
        self.assertLess(calls.index("manual-baseline"), calls.index("night-light-seed"))
        reads = [index for index, call in enumerate(calls) if call == "night-light-read"]
        self.assertEqual(len(reads), 2)
        self.assertLess(reads[1], calls.index("geocode-stub-start"))
        # The feed is off again before the saved value returns.
        self.assertEqual(calls[calls.index("night-light-restore") - 1], "configure")

    def test_without_the_keyword_no_night_light_operation_runs(self):
        desktop = NightLightDesktop()
        self.assertTrue(self.stage(desktop)["qualified"])
        self.assertFalse([call for call in desktop.calls if call.startswith("night-light")])
        self.assertNotIn("night-light-geoclue-stage", desktop.retained)

    def test_sentinel_far_or_nonfinite_coordinates_fail(self):
        for fix in ((91.0, 181.0), (51.5, -0.12), (float("nan"), -74.0), (40.7, float("inf")),
                    (True, -74.0), ("40.7", -74.0), (None, None)):
            with self.subTest(fix=fix):
                night_light = self.failed(NightLightDesktop(fix=fix))
                self.assertIn("night-light-geoclue-coordinates", night_light["detail"])
                self.assertIn(repr(fix[0]), night_light["detail"])

    def test_another_color_service_owner_fails(self):
        self.assertIn("org.gnome.SettingsDaemon.Color",
                      self.failed(NightLightDesktop(owner=78))["detail"])

    def test_key_changed_while_master_is_off_fails(self):
        desktop = NightLightDesktop(master_off=(40.7, -74.0))
        self.assertIn("Location Services", self.failed(desktop)["detail"])
        self.assertEqual(desktop.calls.count("night-light-read"), 1)

    def test_every_guest_failure_stays_in_the_night_light_result(self):
        for operation in ("night-light-seed", "night-light-read", "night-light-restore"):
            with self.subTest(operation=operation):
                self.failed(NightLightDesktop(broken={operation}))

    def test_unretained_evidence_does_not_pass(self):
        self.failed(NightLightDesktop(broken={"night-light-geoclue-stage"}))

    def test_timezone_failure_keeps_an_obtained_night_light_result(self):
        desktop, night_light = NightLightDesktop(broken={"watch-start"}), {}
        with self.assertRaisesRegex(RuntimeError, "automatic-timezone stage failed"):
            self.stage(desktop, night_light)
        self.assertIs(night_light["qualified"], True, night_light)

    def test_timezone_failure_before_the_poll_is_not_a_pass(self):
        desktop, night_light = NightLightDesktop(broken={"manual-baseline"}), {}
        with self.assertRaises(RuntimeError):
            self.stage(desktop, night_light)
        self.assertIs(night_light["qualified"], False)
        self.assertNotIn("night-light-restore", desktop.calls)

    def test_failure_message_names_cause_type_and_single_line_detail(self):
        desktop, night_light = NightLightDesktop(broken={"watch-start"}), {}
        with self.assertRaises(RuntimeError) as raised:
            self.stage(desktop, night_light)
        message = str(raised.exception)
        self.assertIn("automatic-timezone stage failed", message)
        self.assertIn("RuntimeError", message)
        self.assertIn("guest watch-start failed second line", message)
        self.assertNotIn("\n", message)
        self.assertIsInstance(raised.exception.__cause__, RuntimeError)
        retained = desktop.retained["automatic-timezone-stage"]
        self.assertEqual(retained["failure"],
                         {"type": "RuntimeError",
                          "detail": "guest watch-start failed\nsecond line"})
        self.assertEqual(retained["cleanup_errors"], [])

    def test_failure_message_truncates_long_detail_to_300_chars(self):
        desktop, night_light = NightLightDesktop(), {}

        def boom(domain, operation, **arguments):
            if operation == "watch-start":
                raise ValueError("v" * 500 + "\nsecond line")
            return NightLightDesktop.guest(desktop, domain, operation, **arguments)

        desktop.guest = boom
        with self.assertRaises(RuntimeError) as raised:
            self.stage(desktop, night_light)
        message = str(raised.exception)
        self.assertIn("ValueError", message)
        self.assertIn("v" * 300, message)
        self.assertNotIn("v" * 301, message)
        self.assertNotIn("\n", message)

    def test_passing_run_result_is_unchanged(self):
        desktop, night_light = NightLightDesktop(), {}
        result = self.stage(desktop, night_light)
        self.assertTrue(result["qualified"])
        self.assertNotIn("failure", result)
        self.assertEqual(result["cleanup_errors"], [])


class NightLightGuestControls(unittest.TestCase):
    """The guest operations over a mocked gsettings and session bus."""

    def setUp(self):
        self.value = "(12.5, -7.25)"
        self.ignore_set = False
        self.state = {"commands": []}
        self.saved = []
        patches = (
            mock.patch.object(GUEST, "_load", side_effect=lambda context: (Path("/run/x"), self.state)),
            mock.patch.object(GUEST, "_persist",
                              side_effect=lambda directory, state: self.saved.append(copy.deepcopy(state))),
            mock.patch.object(GUEST, "_user_bus", side_effect=self.bus),
        )
        for patch in patches:
            patch.start()
            self.addCleanup(patch.stop)
        self.context = mock.Mock(uid=1000)
        self.context.user.side_effect = self.user
        self.context.identity.return_value = {"compositor": {"pid": 77}}

    def user(self, argv, timeout=15, check=True):
        self.assertEqual(argv[2:4], ["org.gnome.settings-daemon.plugins.color",
                                     "night-light-last-coordinates"])
        if argv[1] == "set":
            # The original must be durable before the key first changes.
            self.assertEqual(self.saved[-1]["night_light_original"], "(12.5, -7.25)")
            if not self.ignore_set:
                self.value = argv[4]
        return subprocess.CompletedProcess(argv, 0, self.value + "\n", "")

    def bus(self, context, method, name, signature):
        if method == "GetNameOwner":
            self.assertEqual((name, signature), ("org.gnome.SettingsDaemon.Color", "s"))
            return ":1.9"
        self.assertEqual((method, name, signature), ("GetConnectionUnixProcessID", ":1.9", "u"))
        return 77

    def dispatch(self, operation):
        return GUEST.dispatch(operation, {}, self.context)

    def test_seed_read_and_restore_round_trip(self):
        self.assertEqual(self.dispatch("night-light-seed"), {"latitude": 91.0, "longitude": 181.0})
        # A second seed must not save the sentinel as the original.
        self.dispatch("night-light-seed")
        self.value = "(40.689312899999999, -74.044553100000002)"
        observed = self.dispatch("night-light-read")
        self.assertEqual((observed["latitude"], observed["longitude"]), (40.6893129, -74.0445531))
        self.assertEqual(observed["color_service"]["pid"], observed["compositor_pid"])
        self.assertIs(self.dispatch("night-light-restore")["restored"], True)
        self.assertEqual(self.value, "(12.5, -7.25)")

    def test_unapplied_writes_are_reported(self):
        self.ignore_set = True
        with self.assertRaisesRegex(RuntimeError, "sentinel"):
            self.dispatch("night-light-seed")
        self.value = "(1.0, 2.0)"
        with self.assertRaisesRegex(RuntimeError, "restored"):
            self.dispatch("night-light-restore")

    def test_restore_without_a_saved_value_fails(self):
        with self.assertRaisesRegex(RuntimeError, "never saved"):
            self.dispatch("night-light-restore")

    def test_malformed_or_nonfinite_output_is_rejected(self):
        for value in ("", "nothing", "(1.0,)", "(1.0, 2.0, 3.0)", "(nan, 2.0)", "(1.0, inf)",
                      "(1e999, 2.0)", "[1.0, 2.0]", "(1.0, 2.0) x", "(1.0, 'a')"):
            with self.subTest(value=value):
                self.value = value
                with self.assertRaises(RuntimeError):
                    self.dispatch("night-light-read")
        self.value = "(1e-05, -2.0)"
        self.assertEqual(self.dispatch("night-light-read")["latitude"], 1e-05)

    def test_operations_take_no_arguments(self):
        for operation in ("night-light-seed", "night-light-read", "night-light-restore"):
            with self.assertRaises(ValueError):
                GUEST.dispatch(operation, {"latitude": 1}, self.context)


class NativeConsumerAcquisition(unittest.TestCase):
    """run_native's evidence says which image it ran on; no VM."""
    POLICY = "/usr/libexec/tuna-geoclue-agent-policy"

    def consume(self, metadata, observed_policy):
        retained = {}

        class Desktop:
            _uncertain = None

            def __init__(self, qmp, factory, out, metadata, *, action, source_members, nonce):
                self._observer_members = {name: "source" for name in source_members}

            def retain(self, label, value):
                retained[label] = value

            def guest(self, domain, operation):
                if operation != "prepare":
                    return {}
                return {"fixture": "f", "observer_sha256": {**self._observer_members, NativeConsumerAcquisition.POLICY: observed_policy},
                        "identity": {role: {"exe": role, "exe_sha256": role} for role in ("compositor", "shell")}}
        native = mock.Mock(NativeDesktop=Desktop)
        with mock.patch.dict(sys.modules, {"vm_native_desktop": native}), \
                mock.patch.object(AUTOTZ, "run", return_value={"qualified": True}):
            try:
                AUTOTZ.run_native(None, None, None, metadata)
            except RuntimeError:
                pass
        return retained["standalone-autotz-result"]

    def test_scope_names_the_acquired_image(self):
        members = {"compositor": "compositor", "shell": "shell"}
        source = self.consume({"member_sha256": members}, "source")
        self.assertEqual((source["qualified"], source["scope"]),
                         (True, "independent-current-build-native-clock-not-whole359-or-Core397"))
        published = {"acquisition": "published", "member_sha256": {**members, self.POLICY: "image"}}
        result = self.consume(published, "image")
        self.assertTrue(result["qualified"])
        self.assertEqual(result["scope"], "independent-published-image-native-clock-not-whole359-or-Core397")
        # The published policy helper is the image's own, bound to its receipt;
        # the source-built one is still compared with the checkout's.
        self.assertFalse(self.consume(published, "other")["qualified"])
        self.assertFalse(self.consume({"member_sha256": members}, "image")["qualified"])

class StandaloneObserverImports(unittest.TestCase):
    """The monitor and geocode stub run autotz.py as their own processes."""

    def test_installed_copy_finds_native_session_without_the_dispatcher(self):
        with tempfile.TemporaryDirectory() as temporary:
            root = Path(temporary)
            for source, installed in ((GUEST_SOURCE, "tuna-core-apps/autotz.py"),
                                      (GUEST_SOURCE.parents[1] / "tuna-native-session/native_session.py",
                                       "tuna-native-session/native_session.py")):
                (root / installed).parent.mkdir(exist_ok=True)
                (root / installed).write_bytes(source.read_bytes())
            script = root / "tuna-core-apps/autotz.py"
            probe = ("import runpy, sys; module = runpy.run_path(sys.argv[1]); "
                     "print(module['_digest'](__import__('pathlib').Path(sys.argv[1])))")
            result = subprocess.run([sys.executable, "-I", "-c", probe, str(script)],
                                    capture_output=True, text=True, timeout=30)
            self.assertEqual(result.returncode, 0, result.stderr)
            self.assertEqual(result.stdout.strip(), hashlib.sha256(script.read_bytes()).hexdigest())


if __name__ == "__main__":
    unittest.main()
