"""Pure logic for the published-image session-restore Corral journey (#1632)."""
import base64
import json
from pathlib import Path
import re
import shlex

APP_ID = "org.tuna.SessionRestoreJourney"
CLIENT_PATH = Path(__file__).with_name("corral_session_restore_client.py")
START_SIZE = [420, 300]
QT6_CANDIDATES = (
    "qt6ct",
    "qdbusviewer6",
    "kwrite",
    "kate",
    "konsole",
    "dolphin",
    "assistant6",
    "designer6",
    "linguist6",
)


def validate_args(args):
    """Return an error string if `--session-restore` conflicts with other flags."""
    if getattr(args, "upgrade_to", None):
        return "--session-restore cannot be combined with --upgrade-to"
    if getattr(args, "reuse", False) or getattr(args, "qualification_only", False):
        return "--session-restore needs a fresh install and its own steps; drop --reuse/--qualification-only"
    return None


def environment_conf_script(uid):
    """Enable `TUNA_COMPOSITOR_STATE` and `TUNA_WINDOW_TRACE` for the next user login."""
    state_path = f"/run/user/{int(uid)}/tuna-session-restore-state.json"
    return (
        "mkdir -p /run/environment.d && "
        f'printf "TUNA_WINDOW_TRACE=1\\nTUNA_COMPOSITOR_STATE={state_path}\\n" '
        "> /run/environment.d/90-tuna-session-restore.conf"
    )


def qt6_probe_script():
    """Shell snippet probing the installed image for Qt 6 Wayland and candidate Qt 6 apps."""
    candidates = " ".join(shlex.quote(name) for name in QT6_CANDIDATES)
    return (
        "echo '@@qt6-pkg'; "
        "if command -v pacman >/dev/null 2>&1; then "
        "pacman -Q qt6-base qt6-wayland 2>/dev/null || true; "
        "elif command -v rpm >/dev/null 2>&1; then "
        "rpm -q qt6-qtbase qt6-qtwayland 2>/dev/null || true; "
        "elif command -v dpkg-query >/dev/null 2>&1; then "
        "dpkg-query -W 'libqt6gui6*' 'qt6-wayland*' 2>/dev/null || true; "
        "fi; "
        "echo '@@qt6-apps'; "
        f"for app in {candidates}; do "
        "bin=$(command -v \"$app\" 2>/dev/null || true); "
        "[ -n \"$bin\" ] && [ -x \"$bin\" ] && echo \"$app:$bin\"; "
        "done; true"
    )


def parse_qt6_probe(raw):
    """Parse output of `qt6_probe_script()` into structured Qt 6 availability facts."""
    packages, apps = [], []
    section = None
    for line in (raw or "").splitlines():
        line = line.strip()
        if line == "@@qt6-pkg":
            section = "pkg"
        elif line == "@@qt6-apps":
            section = "apps"
        elif section == "pkg" and line:
            packages.append(line)
        elif section == "apps" and ":" in line:
            name, path = line.split(":", 1)
            apps.append({"name": name, "path": path})
    return {
        "packages": packages,
        "apps": apps,
        "present": bool(packages and apps),
        "chosen": apps[0] if apps else None,
    }


def stage_client_script(payload_dir, source_bytes=None):
    """Return shell command writing the test-payload client to `payload_dir`."""
    data = source_bytes if source_bytes is not None else CLIENT_PATH.read_bytes()
    b64 = base64.b64encode(data).decode("ascii")
    target = f"{payload_dir}/corral_session_restore_client.py"
    py_code = (
        f"import base64,pathlib; p=pathlib.Path({json.dumps(target)}); "
        f"p.write_bytes(base64.b64decode({json.dumps(b64)})); p.chmod(0o755)"
    )
    return f"mkdir -p {shlex.quote(payload_dir)} && python3 -c {shlex.quote(py_code)}"


def launch_client_command(
    unit_name,
    script_path,
    report_path,
    wayland_display,
    *,
    session_id=None,
    no_session=False,
    app_id=APP_ID,
):
    """Shell command launching the payload client inside its own systemd user scope."""
    if session_id and no_session:
        raise ValueError("session_id and no_session are mutually exclusive")
    argv = ["python3", script_path, "--report", report_path, "--app-id", app_id]
    if session_id:
        argv.extend(["--session", session_id])
    elif no_session:
        argv.append("--no-session")
    log_path = f"{report_path}.log"
    cmd = [
        "systemd-run",
        "--user",
        "--scope",
        f"--unit={unit_name}",
        f"--setenv=WAYLAND_DISPLAY={wayland_display}",
        "--",
        *argv,
    ]
    return f"nohup {shlex.join(cmd)} >{shlex.quote(log_path)} 2>&1 </dev/null &"


def launch_qt6_command(unit_name, bin_path, log_path, wayland_display):
    """Shell command launching a Qt 6 app inside its own systemd user scope."""
    cmd = [
        "systemd-run",
        "--user",
        "--scope",
        f"--unit={unit_name}",
        f"--setenv=WAYLAND_DISPLAY={wayland_display}",
        "--setenv=QT_QPA_PLATFORM=wayland",
        "--",
        bin_path,
    ]
    return f"nohup {shlex.join(cmd)} >{shlex.quote(log_path)} 2>&1 </dev/null &"


def matching_windows(state_doc, app_id=APP_ID, *, exclude_ids=()):
    """Return windows of `app_id` from `TUNA_COMPOSITOR_STATE`, sorted by window id."""
    excluded = set(exclude_ids)
    return sorted(
        (
            w
            for w in (state_doc or {}).get("windows", [])
            if w.get("app_id") == app_id and w.get("id") not in excluded
        ),
        key=lambda w: w["id"],
    )


def grip_point(rect, occluders=()):
    """Pick an unoccluded pointer drag point on `rect`, matching `tuna-session-restore-proof`."""
    x, y, w, h = rect
    candidates = (
        (x + 20, y + 20),
        (x + w - 40, y + 20),
        (x + 20, y + h - 40),
        (x + w - 40, y + h - 40),
        (x + w // 2, y + 20),
        (x + w // 2, y + h // 2),
    )
    for px, py in candidates:
        if not (x <= px < x + w and y <= py < y + h):
            continue
        if any(ox <= px < ox + ow and oy <= py < oy + oh for ox, oy, ow, oh in occluders):
            continue
        return (px, py)
    return (x + 20, y + 20)


def resize_corner_point(rect):
    """Bottom-right corner point within `CORNER_PX` for drag-resizing `rect`."""
    x, y, w, h = rect
    return (x + w - 8, y + h - 8)


def verify_store_session(store_doc, session_id, expected_main_rect, expected_aux_rect=None):
    """Validate `window-sessions.json` holds `session_id` with the expected geometry."""
    problems = []
    sessions = (store_doc or {}).get("sessions") or {}
    session = sessions.get(session_id)
    if not isinstance(session, dict):
        return [f"missing session {session_id} in window-sessions.json"]
    toplevels = session.get("toplevels") or {}
    main = toplevels.get("main")
    if not isinstance(main, dict):
        problems.append("missing 'main' toplevel in stored session")
    else:
        if main.get("floating-rect") != list(expected_main_rect):
            problems.append(
                f"stored main floating-rect {main.get('floating-rect')} != expected {list(expected_main_rect)}"
            )
    if expected_aux_rect is not None:
        aux = toplevels.get("aux")
        if not isinstance(aux, dict):
            problems.append("missing 'aux' toplevel in stored session")
        elif aux.get("floating-rect") != list(expected_aux_rect):
            problems.append(
                f"stored aux floating-rect {aux.get('floating-rect')} != expected {list(expected_aux_rect)}"
            )
    return problems


def first_event_index(events, prefix):
    return next((idx for idx, ev in enumerate(events) if ev.startswith(prefix)), None)


def verify_restored_report(report, expected_main_size):
    """Check a `--session` client's report JSON for proper xdg-session restoration."""
    events = (report or {}).get("events") or []
    problems = []
    if "session restored" not in events:
        problems.append("missing 'session restored' event")
    if "session created" in events:
        problems.append("unexpected 'session created' event on restore")
    for name in ("main", "aux"):
        restored_ev = f"restored {name}"
        if restored_ev not in events:
            problems.append(f"missing {restored_ev!r} event")
            continue
        cfg_idx = first_event_index(events, f"configure {name} ")
        if cfg_idx is None:
            problems.append(f"missing 'configure {name}' event")
        elif events.index(restored_ev) > cfg_idx:
            problems.append(f"{restored_ev!r} arrived after 'configure {name}'")
    cfg_main = first_event_index(events, "configure main ")
    if cfg_main is not None:
        want = f"configure main {expected_main_size[0]}x{expected_main_size[1]}"
        if events[cfg_main] != want:
            problems.append(f"first configure main was {events[cfg_main]!r}, expected {want!r}")
    return problems


def verify_negative_control(report, plain_windows, forbidden_main_rect):
    """Check `--no-session` run never opens/restores a session and places windows as usual."""
    events = (report or {}).get("events") or []
    problems = []
    session_events = [ev for ev in events if ev.startswith(("restored", "session"))]
    if session_events:
        problems.append(f"unexpected session events in negative control: {session_events}")
    if len(plain_windows) < 2:
        problems.append(f"expected 2 negative-control windows, got {len(plain_windows)}")
        return problems
    for win in plain_windows:
        rect = win.get("rect")
        if not rect or rect[2:] != START_SIZE:
            problems.append(f"negative-control window {win.get('id')} has size {rect[2:] if rect else None}, expected {START_SIZE}")
        if rect == list(forbidden_main_rect):
            problems.append(f"negative-control window {win.get('id')} matched restored rect {list(forbidden_main_rect)}")
    return problems


def shutdown_ordering_script(uid, scope_unit):
    """Shell snippet reading previous-boot shutdown ordering timestamps from journald."""
    return (
        "echo '@@journal-shutdown'; "
        f"journalctl -b -1 -o short-unix --no-pager -u user@{int(uid)}.service "
        f"-u {shlex.quote(scope_unit + '.scope')} 2>/dev/null "
        "| grep -E 'tuna-compositor|Deactivated|Stopped|"
        + re.escape(scope_unit)
        + "|user@' || true; "
        "echo '@@journal-compositor'; "
        f"journalctl -b -1 -o short-unix --no-pager _UID={int(uid)} 2>/dev/null "
        "| grep -E 'tuna-compositor|session manager|window session|"
        + re.escape(scope_unit)
        + "' | tail -n 80 || true"
    )


_UNIX_TS_RE = re.compile(r"^\s*(\d+\.\d+)\s+(.*)$")


def parse_shutdown_ordering(raw, before_store_stat=None, after_store_stat=None, scope_unit="tuna-sr-session-2"):
    """Extract scope vs compositor stop timestamps and classify shutdown write ordering."""
    scope_ts = None
    compositor_exit_ts = None
    reboot_sent_ts = None
    lines = []
    for line in (raw or "").splitlines():
        if line.startswith("@@"):
            continue
        m = _UNIX_TS_RE.match(line)
        if not m:
            continue
        ts = float(m.group(1))
        msg = m.group(2)
        lines.append({"ts": ts, "line": msg})
        if scope_unit in msg and any(tok in msg for tok in ("Deactivated", "Stopped", "Consumed")):
            scope_ts = ts if scope_ts is None else min(scope_ts, ts)
        if "tuna-compositor" in msg and "logind Reboot sent" in msg:
            reboot_sent_ts = ts
        if ("tuna-compositor" in msg or "tuna-session" in msg) and any(
            tok in msg for tok in ("ending the session", "exiting", "Stopped", "Deactivated", "window session")
        ):
            compositor_exit_ts = ts if compositor_exit_ts is None else max(compositor_exit_ts, ts)

    store_mtime_ts = (
        after_store_stat["mtime_ns"] / 1e9 if after_store_stat and after_store_stat.get("mtime_ns") else None
    )
    before_mtime = before_store_stat.get("mtime_ns") if before_store_stat else None
    after_mtime = after_store_stat.get("mtime_ns") if after_store_stat else None
    store_updated = after_mtime is not None and after_mtime != before_mtime

    if scope_ts is not None and compositor_exit_ts is not None:
        order = "scope_before_compositor" if scope_ts < compositor_exit_ts else "compositor_before_scope"
    elif scope_ts is not None and store_mtime_ts is not None:
        order = "scope_before_store_write" if scope_ts < store_mtime_ts else "store_write_before_scope"
    else:
        order = "unknown"

    return {
        "order": order,
        "scope_stopped_ts": scope_ts,
        "compositor_exit_ts": compositor_exit_ts,
        "reboot_sent_ts": reboot_sent_ts,
        "store_mtime_ts": store_mtime_ts,
        "store_updated": store_updated,
        "matched_lines": lines[-40:],
    }
