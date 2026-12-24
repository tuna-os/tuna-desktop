"""Actual GNOME automatic-timezone stage on the original native desktop.

The fixture is GeoClue's documented static source, not GPS or a replacement
service. The positive operation is performed only by packaged gsd-datetime.

GNOME 51.1 keeps only the country code of its reverse lookup at
nominatim.gnome.org, which answers from the requester's IP geolocation and
ignores the coordinates. The guest therefore answers that lookup from an owned
loopback stub for the fixture's point, so the zone follows the fixture alone.
"""
from __future__ import annotations

import functools
import importlib.util
import json
import math
from pathlib import Path
import re
import time


MANUAL_ZONE = "Pacific/Auckland"
# What GNOME 51.1 derives for the fixture once the stub answers its country.
AUTOMATIC_ZONE = "America/New_York"
LATITUDE = 40.6893129
LONGITUDE = -74.0445531
# geocode-glib 3.26.4 geocode-location.c EARTH_RADIUS_KM.
EARTH_RADIUS_KM = 6372.795
NEGATIVE_SECONDS = 10
LOCATION_SECONDS = 30
PANEL_SECONDS = 10
CLOCK_TOLERANCE_SECONDS = 120
MONITOR_SECONDS = 45
# The schema default of night-light-last-coordinates: no location known.
NIGHT_LIGHT_SENTINEL = (91.0, 181.0)
NIGHT_LIGHT_RADIUS_METRES = 50000


def require(condition, message):
    if not condition:
        raise RuntimeError(message)


@functools.lru_cache(maxsize=1)
def clock_parser():
    """Reuse the existing Date & Time clock formats and stale-zone check."""
    source = Path(__file__).with_name("tuna-datetime-proof.py")
    spec = importlib.util.spec_from_file_location("tuna_autotz_clock_parser", source)
    if spec is None or spec.loader is None:
        raise RuntimeError("installed Date & Time clock parser unavailable")
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


def same_service(observed, original):
    fields = ("pid", "uid", "start_ticks", "exe", "exe_sha256",
              "package", "unique_owner", "unit")
    return (observed.get("active") is True
            and all(observed.get(field) == original.get(field) for field in fields)
            and all(original.get(field) is not None for field in fields))


def local_zone(observed, zone):
    timedate = observed.get("timedate", {})
    localtime = timedate.get("localtime", {})
    digest = localtime.get("sha256", "")
    return (timedate.get("zone") == zone
            and localtime.get("matches_zone") is True
            and isinstance(digest, str) and len(digest) == 64)


def location_distance(latitude, longitude):
    first, second = math.radians(LATITUDE), math.radians(latitude)
    delta_latitude = second - first
    delta_longitude = math.radians(longitude - LONGITUDE)
    haversine = (math.sin(delta_latitude / 2) ** 2
                 + math.cos(first) * math.cos(second)
                 * math.sin(delta_longitude / 2) ** 2)
    return 6371000 * 2 * math.asin(math.sqrt(min(1, max(0, haversine))))


def geocode_distance(latitude, longitude, other_latitude, other_longitude):
    """geocode-glib 3.26.4 geocode_location_get_distance_from(), in kilometres."""
    delta_latitude = math.radians(other_latitude - latitude)
    delta_longitude = math.radians(other_longitude - longitude)
    haversine = (math.sin(delta_latitude / 2) ** 2
                 + math.sin(delta_longitude / 2) ** 2
                 * math.cos(math.radians(latitude)) * math.cos(math.radians(other_latitude)))
    return EARTH_RADIUS_KM * 2 * math.atan2(math.sqrt(haversine), math.sqrt(1 - haversine))


def native_zone(provider, latitude, longitude):
    """GNOME 51.1 gsd-timezone-monitor.c find_timezone() over the guest's installed data.

    zone.tab and libgweather locations of the provider's country (all of them
    when none match) are ranked by distance from the daemon's location; the
    nearest zone wins. A tie between different zones is refused rather than
    resolved by list order.
    """
    country = provider.get("country_code")
    require(isinstance(country, str) and re.fullmatch("[A-Za-z]{2}", country) is not None,
            "reverse-geocode provider answer has no country code")
    rows = list(provider["tzdb"]["entries"]) + list(provider["gweather"]["entries"])
    for row in rows:
        require(isinstance(row, list) and len(row) == 4
                and (row[0] is None or isinstance(row[0], str))
                and isinstance(row[1], str) and row[1]
                and all(type(value) in (int, float) and math.isfinite(value) for value in row[2:]),
                "native timezone candidate is malformed")
    require(bool(provider["tzdb"]["entries"]), "installed zone.tab yielded no locations")
    filtered = [row for row in rows if row[0] is not None and row[0].lower() == country.lower()]
    ranked = sorted((geocode_distance(row[2], row[3], latitude, longitude), row[1])
                    for row in filtered or rows)
    nearest, zone = ranked[0]
    rival = next((distance for distance, other in ranked if other != zone), None)
    require(rival is None or rival - nearest > 1e-6,
            "nearest native timezone candidates tie; GNOME's choice would depend on list order")
    return zone


def stub_expectation(stub):
    """The stub serves the fixture's country, which must give the fixture's zone."""
    answer = stub.get("answer") or {}
    require(stub.get("host") == "nominatim.gnome.org" and stub.get("country_code") == "us"
            and (answer.get("address") or {}).get("country_code") == stub["country_code"],
            "geocode stub does not answer the fixture's United States country code")
    require(native_zone(stub, LATITUDE, LONGITUDE) == AUTOMATIC_ZONE,
            f"GNOME's zone for the stub's country at the fixture point is not {AUTOMATIC_ZONE}")
    addresses = set((stub.get("stub") or {}).get("addresses") or ())
    require(bool(addresses) and addresses <= {"127.0.0.1", "::1"}
            and bool(stub.get("resolution")) and set(stub["resolution"]) <= addresses,
            "nominatim.gnome.org does not resolve only to the loopback stub")
    require(stub.get("self_test") == {"stub": (stub.get("stub") or {}).get("nonce")},
            "geocode stub self-test did not reach the owned stub")
    return AUTOMATIC_ZONE


def fixture_geocode(observed, original, stub):
    """The original daemon's own reverse lookups the stub answered for its fixture location."""
    clients = datetime_location(observed)
    if not clients:
        return []
    radius = max(max(client["location"]["accuracy"] for client in clients), 100)
    matches = []
    for record in (observed.get("geocode_stub") or {}).get("requests", []):
        peer = record.get("peer") or {}
        query = record.get("query") or {}
        if (record.get("kind") != "request" or record.get("path") != "/reverse"
                or record.get("status") != 200 or record.get("nonce") != stub["stub"]["nonce"]
                or peer.get("attributed") is not True
                or any(peer.get(key) != original.get(key) for key in ("pid", "uid", "start_ticks"))
                or type(record.get("monotonic")) not in (int, float)
                or len(query.get("lat") or ()) != 1 or len(query.get("lon") or ()) != 1):
            continue
        try:
            latitude, longitude = float(query["lat"][0]), float(query["lon"][0])
            answer = json.loads(record["body"])
        except (TypeError, ValueError):
            continue
        if (not math.isfinite(latitude) or not math.isfinite(longitude)
                or location_distance(latitude, longitude) > radius
                or not isinstance(answer, dict)
                or (answer.get("address") or {}).get("country_code") != stub["country_code"]
                or native_zone(stub, latitude, longitude) != AUTOMATIC_ZONE):
            continue
        matches.append(record)
    return matches


def live_interval(observed):
    """Passive history is positive evidence only inside its original live interval."""
    monitor = observed.get("monitor") or {}
    if monitor.get("ready") is not True or monitor.get("live") is not True:
        return None
    interval = observed.get("geoclue", {}).get("interval_observation") or {}
    if (interval.get("source") != "passive-original-gsd-system-bus"
            or interval.get("semantics") != "observed-within-interval-not-current-properties"):
        return None
    liveness = monitor.get("liveness") or {}
    values = [interval.get(key) for key in ("started_monotonic", "acknowledged_monotonic",
                                           "observed_through_monotonic", "deadline_monotonic")]
    checked = liveness.get("checked_monotonic")
    if any(type(value) not in (int, float) or not math.isfinite(value)
           for value in (*values, checked)):
        return None
    started, acknowledged, through, deadline = values
    # The guest monitor admits `started + MONITOR_SECONDS - 1` as its deadline.
    # Bound it with that same float expression: `deadline - started` rounds and
    # can exceed the exact lifetime by one ulp, rejecting a genuine interval.
    if (liveness.get("started_monotonic") != started or liveness.get("deadline_monotonic") != deadline
            or not started <= acknowledged <= through <= checked < deadline
            or not deadline <= started + MONITOR_SECONDS - 1):
        return None
    return interval


def datetime_location(observed):
    """Admit the daemon's actual interval, never another or stale private client."""
    interval = live_interval(observed)
    if interval is None:
        return []
    matches = []
    for client in interval.get("clients", []):
        if (client.get("desktop_id") != "gnome-datetime-panel"
                or client.get("active") is not True
                or client.get("evidence_source") != "passive-original-gsd-system-bus"
                or client.get("observation_semantics") != "observed-within-interval-not-current-properties"
                or client.get("owner_pid") != observed.get("gsd", {}).get("pid")
                or client.get("owner_uid") != observed.get("gsd", {}).get("uid")
                or not isinstance(client.get("owner_bus_name"), str)
                or not client["owner_bus_name"].startswith(":")):
            continue
        location = client.get("location")
        if location is None:
            continue
        require(isinstance(location, dict), "actual GeoClue location payload is malformed")
        values = [location.get(field) for field in ("latitude", "longitude", "accuracy")]
        if any(isinstance(value, bool) or not isinstance(value, (int, float))
               or not math.isfinite(value) for value in values):
            continue
        latitude, longitude, accuracy = values
        # The daemon requests CITY accuracy. Admit the named point only within
        # the actual reported radius, capped at 50 km; do not demand unblurred
        # GPS precision from GeoClue's privacy-limited city-level client.
        if (not -90 <= latitude <= 90 or not -180 <= longitude <= 180
                or not 0 < accuracy <= 50000):
            continue
        if location_distance(latitude, longitude) <= max(accuracy, 100):
            matches.append(client)
    return matches


def daemon_timezone_call(observed, original, zone):
    interval = live_interval(observed)
    if interval is None:
        return []
    return [call for call in observed.get("timezone_calls", [])
            if call.get("zone") == zone
            and call.get("interactive") is True
            and isinstance(call.get("sender"), str)
            and call["sender"].startswith(":")
            and call.get("sender_pid") == original.get("pid")
            and call.get("sender_uid") == original.get("uid")
            and type(call.get("monotonic")) in (int, float)
            and interval["started_monotonic"] <= call["monotonic"]
            <= interval["observed_through_monotonic"]]


def registered_original_agent(observed):
    registration = observed.get("location_agent_registration") or {}
    exported = registration.get("original_shell_agent_export") or {}
    shell = observed.get("identity", {}).get("shell", {})
    return (registration.get("registered") is True
            and registration.get("registration_success_inferred_from_error_absence") is False
            and type(shell.get("pid")) is int and shell["pid"] > 1
            and exported.get("pid") == shell["pid"]
            and exported.get("uid") == shell.get("uid") == observed.get("gsd", {}).get("uid")
            and isinstance(exported.get("unique_owner"), str)
            and exported["unique_owner"].startswith(":"))


def positive_ready(observed, original, stub):
    calls = daemon_timezone_call(observed, original, AUTOMATIC_ZONE)
    lookups = fixture_geocode(observed, original, stub)
    return (observed.get("settings") == {"master": True, "automatic": True}
            and same_service(observed.get("gsd", {}), original)
            and registered_original_agent(observed)
            and local_zone(observed, AUTOMATIC_ZONE)
            and any(lookup["monotonic"] <= call["monotonic"] for lookup in lookups for call in calls))


def panel_reading(tree, epoch, zone, stale_zone=None):
    require(isinstance(epoch, (int, float)) and not isinstance(epoch, bool),
            "actual timedated epoch missing")
    parser = clock_parser()
    label, delta = parser.best_clock_delta(tree.get("nodes"), epoch, zone)
    stale_label, stale_delta = (parser.best_clock_delta(tree.get("nodes"), epoch, stale_zone)
                                if stale_zone else (None, None))
    return {"label": label, "delta_seconds": delta,
            "stale_label": stale_label, "stale_delta_seconds": stale_delta,
            "epoch": epoch, "zone": zone, "stale_zone": stale_zone}


def clock_matches(reading, exclude_stale=False):
    delta = reading.get("delta_seconds")
    stale = reading.get("stale_delta_seconds")
    return (delta is not None and delta <= CLOCK_TOLERANCE_SECONDS
            and (not exclude_stale
                 or (stale is not None and stale > CLOCK_TOLERANCE_SECONDS)))


def negative_sample(observed, baseline, original, master, automatic):
    require(observed.get("settings") == {"master": master, "automatic": automatic},
            "negative-control location/automatic settings did not take effect")
    require(same_service(observed.get("gsd", {}), original),
            "packaged datetime service changed or stopped during negative control")
    require(local_zone(observed, MANUAL_ZONE),
            "automatic timezone changed the manual zone while disabled")
    require(observed["timedate"]["localtime"]["sha256"]
            == baseline["timedate"]["localtime"]["sha256"],
            "/etc/localtime changed while automatic timezone was disabled")


def hold_manual(desktop, label, baseline, original, master, automatic):
    """Observe the entire fixed negative window; an early unchanged read is not a pass."""
    started = time.monotonic()
    samples = []
    while True:
        observed = desktop.guest("autotz", "snapshot")
        negative_sample(observed, baseline, original, master, automatic)
        samples.append({"elapsed_seconds": time.monotonic() - started, "observed": observed})
        desktop.retain(label + "-sample", samples[-1])
        if samples[-1]["elapsed_seconds"] >= NEGATIVE_SECONDS:
            break
        time.sleep(min(0.5, NEGATIVE_SECONDS - samples[-1]["elapsed_seconds"]))
    require(len(samples) >= 2, "negative-control window has no independent later sample")
    return {"duration_seconds": samples[-1]["elapsed_seconds"], "samples": samples}


def night_light_fix(observed):
    """A valid fix near the fixture; the client asks for city accuracy, so not the exact point."""
    values = (observed.get("latitude"), observed.get("longitude"))
    return (all(type(value) in (int, float) and math.isfinite(value) for value in values)
            and -90 <= values[0] <= 90 and -180 <= values[1] <= 180
            and location_distance(*values) <= NIGHT_LIGHT_RADIUS_METRES)


def night_light_read(desktop, result):
    observed = desktop.guest("autotz", "night-light-read")
    result["last_read"] = observed
    return observed


def night_light_seed(desktop, result):
    result["seed_attempted"] = True
    result["seed"] = desktop.guest("autotz", "night-light-seed")
    require((result["seed"].get("latitude"), result["seed"].get("longitude")) == NIGHT_LIGHT_SENTINEL,
            "night-light-last-coordinates did not take the sentinel")


def night_light_master_off(desktop, result):
    """Negative control: nothing may write the key while Location Services is off."""
    result["master_off"] = observed = night_light_read(desktop, result)
    require((observed.get("latitude"), observed.get("longitude")) == NIGHT_LIGHT_SENTINEL,
            "night-light-last-coordinates changed while Location Services was off")


def night_light_follow(desktop, result):
    observed = desktop.await_state(
        "night-light-geoclue-coordinates", lambda: night_light_read(desktop, result),
        night_light_fix, timeout=LOCATION_SECONDS)
    pid = (observed.get("color_service") or {}).get("pid")
    require(type(pid) is int and pid == observed.get("compositor_pid"),
            "org.gnome.SettingsDaemon.Color is not owned by the Tuna compositor")
    result["followed"] = observed


def night_light_restore(desktop, result):
    result["restored"] = desktop.guest("autotz", "night-light-restore")
    require(result["restored"].get("restored") is True,
            "original night-light-last-coordinates restoration was not verified")


def night_light_step(desktop, result, step):
    """Run one V-NIGHT-LIGHT-GEOCLUE step. Its failure never reaches V-AUTOTZ.

    A failed step skips the later ones, except the restore.
    """
    if result is None or (result.get("failures") and step is not night_light_restore):
        return
    try:
        step(desktop, result)
    except Exception as error:
        result.setdefault("failures", []).append(
            {"step": step.__name__, "type": type(error).__name__, "detail": str(error)})


def night_light_verdict(desktop, result):
    """Settle `qualified` and a one-line `detail`, then retain the result."""
    if result is None:
        return
    if result.get("seed_attempted"):
        night_light_step(desktop, result, night_light_restore)
    result["qualified"] = "followed" in result and not result.get("failures")
    night_light_step(desktop, result, night_light_retain)
    if result.get("failures"):
        result["qualified"] = False
        detail = "; ".join(f"{row['step']}: {row['type']}: {row['detail']}" for row in result["failures"])
        detail += f"; last read {result.get('last_read')}"
    elif result["qualified"]:
        detail = ("live GeoClue fix {latitude}, {longitude} reached night-light-last-coordinates through "
                  "the compositor; unchanged while Location Services was off").format(**result["followed"])
    else:
        detail = "the automatic-timezone stage stopped before the coordinates were awaited"
    result["detail"] = " ".join(detail.split())[:2000]


def night_light_retain(desktop, result):
    desktop.retain("night-light-geoclue-stage", result)


def run(desktop, *, manage_fixture=True, night_light=None):
    """Use the original boot; the Core profile may own the shared fixture.

    `night_light`, when given, is a dict that receives the separate
    V-NIGHT-LIGHT-GEOCLUE result, also when this stage raises.
    """
    result = {"scope": "actual-gsd-datetime-geoclue-static-source",
              "static_emulation_not_gps": True, "source_timezone": AUTOMATIC_ZONE,
              "manual_timezone": MANUAL_ZONE, "qualified": False,
              "fixture_restoration_owner": "stage" if manage_fixture else "profile",
              "profile_restoration_required": not manage_fixture}
    saved = False
    fixture_attempted = False
    stub_attempted = False
    failure = None
    cleanup_errors = []
    try:
        shell = desktop.shell_actor()
        original = desktop.guest("autotz", "save")
        saved = True
        result["original"] = original
        gsd = original["gsd"]
        require(gsd.get("active") is True and gsd.get("uid") == shell["uid"],
                "original user's packaged gsd-datetime is not active")
        desktop.guest("autotz", "configure", master=False, automatic=False)
        if manage_fixture:
            fixture_attempted = True
            result["fixture"] = desktop.guest("autotz", "fixture-prepare")
        else:
            result["fixture"] = desktop.guest("autotz", "fixture-observe")
        require(result["fixture"].get("prepared") is True,
                "official GeoClue static source was not admitted")
        baseline = desktop.guest("autotz", "manual-baseline")
        require(local_zone(baseline, MANUAL_ZONE), "manual negative-control zone not observed")
        require(same_service(baseline.get("gsd", {}), gsd),
                "manual baseline no longer has the original datetime daemon")
        result["manual_baseline"] = baseline
        baseline_tree = desktop.tree(shell)
        baseline_clock = panel_reading(baseline_tree, baseline["timedate"]["epoch"], MANUAL_ZONE)
        if not clock_matches(baseline_clock):
            def read_manual_clock():
                observed = desktop.guest("autotz", "snapshot")
                return panel_reading(desktop.tree(shell), observed["timedate"]["epoch"], MANUAL_ZONE)
            baseline_clock = desktop.await_state(
                "autotz-manual-panel-clock", read_manual_clock, clock_matches, timeout=PANEL_SECONDS)
        result["manual_clock"] = baseline_clock
        desktop.observe("autotz-manual-baseline", shell)
        night_light_step(desktop, night_light, night_light_seed)

        desktop.guest("autotz", "configure", master=False, automatic=True)
        result["master_off"] = hold_manual(
            desktop, "autotz-master-off", baseline, gsd, False, True)
        night_light_step(desktop, night_light, night_light_master_off)
        desktop.guest("autotz", "configure", master=True, automatic=False)
        result["automatic_off"] = hold_manual(
            desktop, "autotz-automatic-off", baseline, gsd, True, False)
        # Before the monitor starts: its fixed lifetime must not pay for this wait.
        night_light_step(desktop, night_light, night_light_follow)

        # The daemon's reverse lookup is answered for the fixture's point
        # alone, never from the runner's egress geolocation.
        stub_attempted = True
        stub = desktop.guest("autotz", "geocode-stub-start")
        result["geocode_stub"] = stub
        stub_expectation(stub)
        monitor = desktop.guest("autotz", "watch-start")
        require(monitor.get("monitor", {}).get("ready") is True,
                "actual timedate1 caller monitor did not acknowledge readiness")
        result["monitor"] = monitor
        desktop.guest("autotz", "configure", master=True, automatic=True)
        actual = desktop.await_state(
            "autotz-geoclue-daemon-timezone",
            lambda: desktop.guest("autotz", "snapshot"),
            lambda value: positive_ready(value, gsd, stub), timeout=LOCATION_SECONDS)
        result["automatic"] = actual

        def read_changed_clock():
            observed = desktop.guest("autotz", "snapshot")
            require(positive_ready(observed, gsd, stub),
                    "automatic-timezone provenance changed before clock observation")
            tree = desktop.tree(shell)
            return {"clock": panel_reading(tree, observed["timedate"]["epoch"],
                                           AUTOMATIC_ZONE, MANUAL_ZONE),
                    "snapshot": observed, "tree": tree}
        result["panel"] = desktop.await_state(
            "autotz-panel-follows-service", read_changed_clock,
            lambda value: clock_matches(value["clock"], exclude_stale=True),
            timeout=PANEL_SECONDS)
        result["frame"] = desktop.observe("autotz-automatic-new-york", shell)
    except Exception as error:
        failure = error
        result["failure"] = {"type": type(error).__name__, "detail": str(error)}
    finally:
        if saved:
            try:
                desktop.guest("autotz", "configure", master=False, automatic=False)
            except Exception as error:
                cleanup_errors.append({"operation": "disable-before-restore", "detail": str(error)})
        # Location Services is off again, so the feed cannot overwrite the restored key.
        night_light_verdict(desktop, night_light)
        if stub_attempted:
            try:
                stopped = desktop.guest("autotz", "geocode-stub-stop")
                result["geocode_stub_stopped"] = stopped
                require(stopped.get("started") is False
                        or (stopped.get("stopped") is True and stopped.get("hosts_restored") is True),
                        "geocode stub retirement and /etc/hosts restoration were not verified")
            except Exception as error:
                cleanup_errors.append({"operation": "geocode-stub-stop", "detail": str(error)})
        if fixture_attempted:
            try:
                # A dead or changed service must not prevent restoring owned
                # durable files. The fixture helper validates its saved nonce.
                restored = desktop.guest("autotz", "fixture-restore")
                result["fixture_restored"] = restored
                require(restored.get("restored") is True,
                        "original GeoClue files/service restoration was not verified")
            except Exception as error:
                cleanup_errors.append({"operation": "fixture-restore", "detail": str(error)})
        if saved and manage_fixture:
            try:
                restored = desktop.guest("autotz", "restore")
                result["settings_restored"] = restored
                require(restored.get("restored") is True,
                        "original timezone/settings restoration was not verified")
            except Exception as error:
                cleanup_errors.append({"operation": "settings-restore", "detail": str(error)})
        result["cleanup_errors"] = cleanup_errors
        result["qualified"] = failure is None and not cleanup_errors
        desktop.retain("automatic-timezone-stage", result)
    if failure is not None:
        raise RuntimeError("actual automatic-timezone stage failed; retained original evidence") from failure
    if cleanup_errors:
        raise RuntimeError("actual automatic-timezone fixture restoration failed: " + str(cleanup_errors))
    return result


def run_native(qmp, agent_factory, out, metadata, *, nonce=None, night_light=None):
    """Independent native clock consumer; no Core application inventory/gate."""
    from vm_native_desktop import NativeDesktop
    root = Path(__file__).resolve().parents[2]
    directory = root / "packaging/marlin/vm-lane"
    members = {
        "/usr/libexec/tuna-native-session/" + name: directory / "tuna-native-session" / name
        for name in ("native_session.py", "autotz_guest.py")}
    members.update({
        "/usr/libexec/tuna-native-session/" + name: directory / "core-apps" / name
        for name in ("autotz.py", "geoclue_fixture.py")})
    members["/usr/libexec/tuna-vm-lifecycle"] = directory / "tuna-vm-lifecycle"
    policy = "/usr/libexec/tuna-geoclue-agent-policy"
    published = metadata.get("acquisition") == "published"
    # A published image's policy helper is its package's own, so the receipt's
    # hash of it is the expected one; this checkout can be a later harness.
    shipped = {policy: metadata["member_sha256"][policy]} if published else {}
    if not published:
        members[policy] = root / "packaging/marlin/tuna-geoclue-agent-policy"
    desktop = NativeDesktop(qmp, agent_factory, out, metadata, action="autotz",
                            source_members=members, nonce=nonce)
    prepared = False
    failure = None
    result = None
    cleanup_errors = []
    try:
        prepared = True
        desktop.inventory = desktop.guest("desktop", "prepare")
        desktop.fixture = desktop.inventory["fixture"]
        if desktop.inventory["observer_sha256"] != {**desktop._observer_members, **shipped}:
            raise RuntimeError("actual standalone observer differs from admitted source/image")
        for role in ("compositor", "shell"):
            process = desktop.inventory["identity"][role]
            if metadata["member_sha256"].get(process["exe"]) != process["exe_sha256"]:
                raise RuntimeError("original native clock process differs from admitted package/image")
        desktop.retain("standalone-autotz-immutable-subject",
                       {"source": metadata, "inventory": desktop.inventory})
        result = run(desktop, night_light=night_light)
    except Exception as error:
        failure = error
    finally:
        if prepared:
            if desktop._uncertain is not None:
                cleanup_errors.append("original-VM-retirement-required-unconfirmed-guest-child")
            else:
                try:
                    desktop.retain("standalone-autotz-session-preserved", desktop.guest("desktop", "finish"))
                except Exception as error:
                    cleanup_errors.append(type(error).__name__)
        desktop.retain("standalone-autotz-result", {
            "automatic_timezone": result, "cleanup_errors": cleanup_errors,
            "qualified": failure is None and not cleanup_errors and result is not None
                         and result.get("qualified") is True,
            "failure_type": type(failure).__name__ if failure else None,
            "source": metadata, "installed_signed_release_qualified": False,
            "scope": f"independent-{'published-image' if published else 'current-build'}"
                     "-native-clock-not-whole359-or-Core397"})
    if failure is not None:
        raise RuntimeError("standalone native automatic timezone failed; original evidence retained") from failure
    if cleanup_errors:
        raise RuntimeError("standalone native clock session restoration/retirement failed")
    return result