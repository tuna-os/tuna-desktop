"""What a session-restore run left behind: the window-session store and the
compositor's log (P-SY-08, #1632). Shared by the installed journey and
`scripts/tuna-session-restore-proof`, which holds these checks to the real
compositor's output (G-SESSION-RESTORE-ORDER).
"""
import re

# `state` in the store: none and floating windows are shown at `floating-rect`,
# the others at `tiled-rect` (`WindowState`, crates/compositor/src/xdg_session.rs).
FLOATING_STATES = (0, 1)


def stored_rect(toplevel):
    """`(key, rect)` a stored toplevel was last shown at."""
    key = "floating-rect" if toplevel.get("state") in FLOATING_STATES else "tiled-rect"
    return key, toplevel.get(key)


def verify_store_session(store_doc, session_id, expected_main_rect, expected_aux_rect=None):
    """Validate `window-sessions.json` holds `session_id` with the geometry last on screen."""
    problems = []
    sessions = (store_doc or {}).get("sessions") or {}
    session = sessions.get(session_id)
    if not isinstance(session, dict):
        return [f"missing session {session_id} in window-sessions.json"]
    toplevels = session.get("toplevels") or {}
    for name, expected in (("main", expected_main_rect), ("aux", expected_aux_rect)):
        if expected is None:
            continue
        toplevel = toplevels.get(name)
        if not isinstance(toplevel, dict):
            problems.append(f"missing {name!r} toplevel in stored session")
            continue
        key, rect = stored_rect(toplevel)
        if rect != list(expected):
            problems.append(f"stored {name} {key} {rect} != expected {list(expected)}")
    return problems


_UNIX_TS_RE = re.compile(r"^\s*(\d+\.\d+)\s+(.*)$")
# What the compositor says about window sessions: at its exit (runtime.rs) and
# when a client leaves with windows open (xdg_session.rs).
# G-SESSION-RESTORE-ORDER holds the real output to these.
_SAVED_RE = re.compile(r"window sessions saved at exit: (\d+) open windows")
_LEFT_RE = re.compile(r"a client left its window session: (\d+) open windows not recorded")
_SESSION_SCOPE_RE = re.compile(r"\btuna-session-[A-Za-z0-9]+-\d+\.scope\b")
_STOPPED = ("Deactivated", "Stopped", "Consumed")


def store_shows_exit_recording(before_store, after_store, session_id, main_rect, aux_rect):
    """Whether the two stores show that the compositor recorded the open windows as it exited.

    An open window's rectangle is written only when the window closes or when the
    compositor exits and still holds it; a client that leaves first leaves it
    unrecorded, and the journey's client closes no window. So a layout missing
    from the store just before the reboot and present after it was recorded at
    the exit, before the client left.
    """
    if not session_id or main_rect is None or aux_rect is None:
        return False
    before, after = (before_store or {}).get("doc"), (after_store or {}).get("doc")
    session = ((before or {}).get("sessions") or {}).get(session_id) or {}
    main = (session.get("toplevels") or {}).get("main")
    if not main or stored_rect(main)[1] is None:
        return False
    # `main` itself must have been elsewhere: `aux` alone does not count.
    return (bool(verify_store_session(before, session_id, main_rect))
            and not verify_store_session(after, session_id, main_rect, aux_rect))


def parse_shutdown_ordering(raw, before_store_stat=None, after_store_stat=None, scope_unit="tuna-sr-session-2",
                            session_id=None, main_rect=None, aux_rect=None):
    """Classify who went first at reboot, the apps or the compositor.

    The same boot also holds the journey's logout, so only lines after the
    compositor asked logind to reboot count. The compositor's own lines decide:
    windows it still held at exit were recorded, windows whose client left
    before that were not. Scope timestamps alone cannot show that the apps went
    first, since losing their display also ends them.

    An image from before those lines can still show the order through its store:
    given the session id and the layout on screen before the reboot, the two
    stores decide when the journal says nothing. `basis` names the evidence used.
    """
    entries = []
    for line in (raw or "").splitlines():
        m = _UNIX_TS_RE.match(line)
        if m:
            entries.append((float(m.group(1)), m.group(2)))
    entries.sort(key=lambda entry: entry[0])
    reboot_sent_ts = next((ts for ts, msg in reversed(entries) if "logind Reboot sent" in msg), None)

    scope_ts = session_scope_ts = saved_ts = recorded = None
    left = 0
    # The journal query's two sections can both hold a line.
    for ts, msg in dict.fromkeys(entries):
        if reboot_sent_ts is None or ts < reboot_sent_ts:
            continue
        stopped = any(token in msg for token in _STOPPED)
        if stopped and scope_unit in msg and scope_ts is None:
            scope_ts = ts
        if stopped and _SESSION_SCOPE_RE.search(msg) and session_scope_ts is None:
            session_scope_ts = ts
        if saved_ts is None and (m := _LEFT_RE.search(msg)):
            left += int(m.group(1))
        if saved_ts is None and (m := _SAVED_RE.search(msg)):
            saved_ts, recorded = ts, int(m.group(1))

    if left:
        order = "scope_before_compositor"
    elif recorded:
        order = "compositor_before_scope"
    elif saved_ts is None and None not in (scope_ts, session_scope_ts) and session_scope_ts < scope_ts:
        # An image from before the compositor reported its exit.
        order = "compositor_before_scope"
    else:
        order = "unknown"
    basis = None if order == "unknown" else "journal"
    # An exit line that recorded nothing is journal evidence too, and without the
    # reboot request no line can be placed after it: the store decides neither.
    if (order == "unknown" and reboot_sent_ts is not None and saved_ts is None
            and store_shows_exit_recording(before_store_stat, after_store_stat, session_id, main_rect, aux_rect)):
        order, basis = "compositor_before_scope", "store"

    before_mtime = (before_store_stat or {}).get("mtime_ns")
    after_mtime = (after_store_stat or {}).get("mtime_ns")
    return {
        "order": order,
        "basis": basis,
        "scope_stopped_ts": scope_ts,
        "compositor_exit_ts": saved_ts if saved_ts is not None else session_scope_ts,
        "recorded_at_exit": recorded,
        "left_unrecorded": left,
        "reboot_sent_ts": reboot_sent_ts,
        "store_mtime_ts": after_mtime / 1e9 if after_mtime else None,
        "store_updated": after_mtime is not None and after_mtime != before_mtime,
        "matched_lines": [{"ts": ts, "line": msg} for ts, msg in entries[-40:]],
    }
