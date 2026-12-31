"""Normal-desktop principal operations for five GNOME media/device consumers.

No app is launched through a command line, MPRIS, GSettings or a private bus.
Prepared payloads and emulated backend settings are controls, not app receipts.
"""
from __future__ import annotations

import base64
import re
import time


TITLE = "Tuna Media Control"
PALETTE = ((255, 0, 0), (0, 255, 0), (0, 0, 255),
           (255, 255, 0), (255, 0, 255), (0, 255, 255))


CAMERA_UNITS = ("pipewire.socket", "pipewire-pulse.socket", "pipewire-pulse.service",
                "pipewire.service", "wireplumber.service")


def _require(condition, message):
    if not condition:
        raise RuntimeError(message)


def _nodes(tree):
    return [n for n in tree["nodes"] if n["showing"]]


def _contains(tree, text):
    return any(text in str(n.get("name", "")) or text in str(n.get("text", ""))
               for n in _nodes(tree))


def _wait_text(d, actor, label, text, timeout=10):
    return d.await_state(label, lambda: d.tree(actor), lambda t: _contains(t, text), timeout=timeout)


def _actions(tree, names):
    candidates = [n for n in _nodes(tree) if n["name"] in names and n["sensitive"]
                  and n["role"] in ("push button", "toggle button", "button", "menu button",
                                    "menu item", "radio menu item", "check menu item")]
    # A GtkMenuButton is a button holding a same-named toggle button; only
    # the toggle has an accessible action (run 46173659269). Keep the leaf.
    paths = [n["path"] for n in candidates]
    return [n for n in candidates
            if not any(other != n["path"] and other[:len(n["path"])] == n["path"] for other in paths)]


def _not_unique(names, tree):
    """The failure naming how many matches `tree` held; the leg's report then
    says what was on screen."""
    found = "no tree was read" if tree is None else "matches: " + str(len(_actions(tree, names)))
    failure = RuntimeError("no unique real native action: " + repr(names) + "; " + found)
    failure.last_observation = tree
    return failure


def _button(d, actor, names):
    if isinstance(names, str):
        names = (names,)
    tree = d.tree(actor)
    candidates = _actions(tree, names)
    if len(candidates) != 1:
        raise _not_unique(names, tree)
    node = candidates[0]
    d.press(actor, node["name"], role=node["role"])
    return node


def _alert_button(d, actor, name):
    """Press the open alert's own `name`: the window behind it has a Close too
    (run 52969015499: "('Close',); matches: 2")."""
    tree = d.tree(actor)
    alerts = [n["path"] for n in _nodes(tree) if n["role"] == "alert"]
    candidates = [n for n in _actions(tree, (name,))
                  if any(n["path"][:len(path)] == path for path in alerts)]
    if len(candidates) != 1:
        raise _not_unique((name,), tree)
    d.press_observed(actor, tree, candidates[0])
    return candidates[0]


def _showtime_button(d, actor, name):
    """Reveal Showtime's transport controls and press one of them, once.

    Showtime hides them about 2 s after the last pointer motion or focus
    move, so one look after a slow check can miss a control that is merely
    hidden, the likely cause of run 51399409689's missing Pause. Moving the
    focus reveals them; a second Tab covers controls that hid again before a
    read. The press uses the observation that found the button, as another
    read could come after the controls hid.
    """
    names = (name,)
    for last in (False, True):
        d.keys("tab")
        try:
            tree = d.await_state("showtime-revealed-" + name, lambda: d.tree(actor),
                                 lambda t: len(_actions(t, names)) == 1)
            break
        except TimeoutError as error:
            if last:
                raise _not_unique(names, getattr(error, "last_observation", None)) from error
    node = _actions(tree, names)[0]
    d.press_observed(actor, tree, node)
    return node


def _entry(d, actor):
    entries = [n for n in _nodes(d.tree(actor)) if n["editable"]
               and n["sensitive"] and n["focused"] and n.get("text") is not None]
    _require(len(entries) == 1, "no unique actual focused editable media control")
    return entries[0]


def _write_entry(d, actor, value):
    node = _entry(d, actor)
    d.click_path(actor, node["path"])
    d.keys("ctrl", "a")
    d.keys("backspace")
    if value:
        d.type_ascii(value)
    # The accessible text follows the typed keys asynchronously (run
    # 46166901130: Music's search read "Tuna Media Contro" right after its
    # last key went in), so wait for the exact text in the focused control.
    return d.await_state("media-exact-focused-edit", lambda: _entry(d, actor),
                         lambda after: after["text"] == value)


def _monitor(d, actor, label, playing):
    result = d.guest("media", "monitor", app=actor["id"], pid=actor["pid"],
                     start_ticks=actor["start_ticks"], label=label)
    if not (result["matches_tones"] if playing else result["silence"]):
        # The measurement goes first: CI annotations cut the message short.
        expected = "tones" if playing else "silence"
        raise RuntimeError(f"monitor {label} expected {expected}, rms={result.get('rms')!r} "
                           f"tones={result.get('tone_amplitudes')!r}; native decoded output failed "
                           f"independent monitor payload: {result!r}")
    if playing:
        _require(len(result["active_sink_inputs"]) == 1,
                 "principal playback has no unique PID-bound output stream")
    return result


def _no_editable_interface(d, actor, explanation):
    tree = d.tree(actor)
    editable = [n for n in tree["nodes"] if n["editable"] and n["sensitive"]]
    _require(not editable, "an actual editable interface exists; IME cannot be waived")
    source = {
        "org.gnome.Decibels": "https://github.com/GNOME/decibels/blob/main/src/window.ts",
        "org.gnome.Showtime": "https://github.com/GNOME/showtime/blob/main/showtime/gtk/window.blp",
        "org.gnome.Snapshot": "https://github.com/GNOME/snapshot/blob/main/data/resources/ui/camera_controls.ui",
    }[actor["id"]]
    return {"scope": "original-app", "app_id": actor["id"], "consumer_actor": actor,
            "app_interface": "not-applicable", "reason": explanation, "source": source, "live_tree": tree,
            "live_showing_roles": sorted(set(n["role"] for n in _nodes(tree))),
            "file_chooser_is_separate_consumer": True}


def _chooser_ime(d, actor, source, label):
    d.keys("ctrl", "o")
    picker = d.file_picker(actor)
    d.keys("ctrl", "l")
    field = _entry(d, picker)
    ime = d.ime(picker, field["name"], field_path=field["path"])
    d.keys("ctrl", "a")
    d.keys("ctrl", "c")
    copied = d.clipboard()
    _require(base64.b64decode(copied["base64"]).decode("utf-8") == "你好",
             "native chooser did not consume the actual IME committed text")
    _write_entry(d, picker, source)
    _button(d, picker, "Close")
    d.select(actor)
    return {"scope": "portal-only", "consumer_actor": picker, "original_app_input_qualified": False,
            "ime": ime, "independent_clipboard": copied,
            "cancel_preserved_playback": _monitor(d, actor, label + "-after-cancel", True)}


def _default_consumer(d, source, label, app_id, search_name):
    admitted = d.start(app_id, search_name)
    opened = d.open_default(source)
    target = opened["actor"]
    _require(opened["default_handler"].removesuffix(".desktop") == target["id"],
             "Files Enter did not reach the actual installed MIME default handler")
    _require(target["id"] in ("org.gnome.Decibels", "org.gnome.Showtime", "org.gnome.Music"),
             "actual MIME default has no media-domain payload validator: " + target["id"])
    if target["id"] == "org.gnome.Showtime":
        d.keys("tab")
    _wait_text(d, target, label + "-transport", "Pause", timeout=30)
    payload = (_video(d, target, label) if source.endswith(".webm")
               else _monitor(d, target, label + "-monitor", True))
    press = _showtime_button if target["id"] == "org.gnome.Showtime" else _button
    press(d, target, "Pause")
    stopped = _monitor(d, target, label + "-closed-stream-silence", False)
    d.close(target)
    if (admitted["pid"], admitted["window_id"]) != (target["pid"], target["window_id"]):
        d.close(admitted)
    return {"native_files_default": opened, "actual_default_payload": payload,
            "native_transport_stopped_before_retirement": stopped}


def _frame_image(frame_path, bounds):
    from PIL import Image
    with Image.open(frame_path) as source:
        image = source.convert("RGB")
    if bounds is not None:
        _require(len(bounds) == 4 and all(type(v) is int for v in bounds), "invalid actual frame bounds")
        x, y, width, height = bounds
        _require(0 <= x < x+width <= image.width and 0 <= y < y+height <= image.height,
                 "actual actor bounds escape the captured frame")
        image = image.crop((x, y, x+width, y+height))
    return image


def video_pixels(frame_path, bounds=None):
    """Locate ordered codec bars and a filled payload-sized white component."""
    image = _frame_image(frame_path, bounds)
    def color(pixel):
        bits = tuple(255 if channel > 180 else 0 if channel < 75 else -1 for channel in pixel)
        return PALETTE.index(bits) if bits in PALETTE else -1
    candidates = []
    for y in range(10, image.height - 10, 8):
        runs = []
        start, previous = 0, color(image.getpixel((0, y)))
        for x in range(1, image.width):
            current = color(image.getpixel((x, y)))
            if current != previous:
                if x - start >= 16 and previous >= 0:
                    runs.append((previous, start, x))
                start, previous = x, current
        if image.width - start >= 16 and previous >= 0:
            runs.append((previous, start, image.width))
        for index in range(len(runs) - 5):
            group = runs[index:index+6]
            widths = [right-left for _,left,right in group]
            if ([r[0] for r in group] == list(range(6)) and max(widths) / min(widths) < 1.15
                    and all(group[i+1][1] - group[i][2] <= 8 for i in range(5))):
                candidates.append((group[0][1], y, group[-1][2], sum(widths)))
    _require(len(candidates) >= 5, "native video frame lacks rendered ordered codec color payload")
    left, _, right, _ = max(candidates, key=lambda c: c[3])
    same = [c for c in candidates if abs(c[0]-left) < 5 and abs(c[2]-right) < 5]
    top, bottom = min(c[1] for c in same), max(c[1] for c in same)
    _require(bottom - top > 80, "rendered color payload has insufficient actual area")
    # Showtime draws its .shade gradient (style.css: alpha(black, 0.1)
    # through 0.15 over the middle band) across the video while its
    # transport controls show, so the encoded white square renders as
    # neutral grey 216-229 (run 46216224335: 219-229), not near 255.
    white = {(x, y) for y in range(top + 3, bottom - 2, 3)
             for x in range(left + 3, right - 3, 3)
             if min(image.getpixel((x, y))) > 200
             and max(image.getpixel((x, y))) - min(image.getpixel((x, y))) < 16}
    expected_size = (right-left) * 48 / 648
    squares = []
    while white:
        seed = white.pop()
        component, pending = [seed], [seed]
        while pending:
            x, y = pending.pop()
            for adjacent in ((x-3,y), (x+3,y), (x,y-3), (x,y+3)):
                if adjacent in white:
                    white.remove(adjacent)
                    component.append(adjacent)
                    pending.append(adjacent)
        xs, ys = [p[0] for p in component], [p[1] for p in component]
        width, height = max(xs)-min(xs)+3, max(ys)-min(ys)+3
        if (expected_size*.75 <= width <= expected_size*1.25 and
                expected_size*.75 <= height <= expected_size*1.25 and
                len(component)*9/(width*height) > .85):
            squares.append(component)
    _require(len(squares) == 1, "no unique rendered filled moving square of the encoded dimensions")
    square = squares[0]
    return {"frame_path": str(frame_path), "frame_bounds": bounds,
            "bars_bounds": [left, top, right, bottom],
            "square_center": [sum(p[0] for p in square)/len(square),
                              sum(p[1] for p in square)/len(square)], "white_samples": len(square)}


def vivid_gallery_pixels(frame_path, bounds=None):
    """Find the saved Vivid image in the real gallery, not a generic image label."""
    image = _frame_image(frame_path, bounds)
    palette = ((255,255,0), (0,255,255), (0,255,0), (255,0,255), (255,0,0), (0,0,255))
    rows = []
    for y in range(8, image.height - 8, 8):
        runs = []
        start, previous = 0, None
        for x in range(image.width):
            pixel = image.getpixel((x, y))
            bits = tuple(255 if c > 180 else 0 if c < 75 else -1 for c in pixel)
            current = palette.index(bits) if bits in palette else None
            if current != previous:
                if previous is not None and x - start >= 20:
                    runs.append((previous, start, x))
                start, previous = x, current
        for index in range(len(runs)-5):
            group = runs[index:index+6]
            widths = [r-l for _,l,r in group]
            if ([n for n,_,_ in group] in (list(range(6)), list(reversed(range(6))))
                    and sum(widths) >= 240 and max(widths)/min(widths) < 1.2
                    and all(group[i+1][1] - group[i][2] < 8 for i in range(5))):
                rows.append((y, group[0][1], group[-1][2]))
    return {"matches": len(rows) >= 9 and max((r[0] for r in rows), default=0)
            - min((r[0] for r in rows), default=0) >= 64,
            "ordered_payload_rows": rows, "frame_path": str(frame_path)}


def _video(d, actor, label):
    d.keys("tab")  # Source-defined move-focus reveals real Showtime transport controls.
    first = d.observe(label + "-frame-a", actor)
    a = video_pixels(first["frame_path"], first["frame_bounds"])
    # The independent real monitor capture also gives the clock time for movement;
    # there is no source decode masquerading as a rendered application frame.
    sound = _monitor(d, actor, label + "-sound", True)
    second = d.observe(label + "-frame-b", actor)
    _require(first["frame_bounds"] == second["frame_bounds"],
             "window movement/resize cannot substitute for decoded video motion")
    b = video_pixels(second["frame_path"], second["frame_bounds"])
    _require(abs(a["square_center"][0] - b["square_center"][0]) > 10,
             "video color payload is frozen, not actually playing")
    return {"frames": [a, b], "monitor": sound}


def _playback_probe(d, actor, label, video=False):
    press = _showtime_button if video else _button
    press(d, actor, "Pause")
    paused = _monitor(d, actor, label + "-paused", False)
    press(d, actor, "Play")
    playing = _video(d, actor, label) if video else _monitor(d, actor, label + "-playing", True)
    return {"pause": paused, "play": playing, "observation": d.observe(label, actor)}


def _codec_negative(d, actor, path, title, label):
    d.open_file(actor, path, cancel_first=True)
    ui = _wait_text(d, actor, label, title, timeout=30)
    audio = _monitor(d, actor, label + "-silent", False)
    return {"ui": ui, "monitor": audio, "source": path, "status": "failed-source-observed"}


def _audio_service_cycle(d, actor, source, label, search):
    before = _monitor(d, actor, label + "-before", True)
    stopped = d.guest("media", "audio-service", mode="stop")
    try:
        title = ("File Cannot Be Played" if actor["id"] == "org.gnome.Decibels"
                 else "Unable to Play Video")
        failed = _wait_text(d, actor, label + "-service-unavailable", title, timeout=30)
        disconnected = d.guest("media", "audio-service-observe", app=actor["id"],
                               pid=actor["pid"], start_ticks=actor["start_ticks"])
        _require(disconnected["no_running_original_audio_stream"],
                 "original app still has a running audio output during the claimed outage")
    finally:
        restored = d.guest("media", "audio-service", mode="restore")
    replacement = d.restart(actor, search)
    d.open_file(replacement, source, cancel_first=True)
    reopened = d.await_state(label + "-reopened", lambda: d.tree(replacement),
                             lambda t: _contains(t, "Pause") or (
                                 replacement["id"] == "org.gnome.Showtime" and _contains(t, "Resume")),
                             timeout=30)
    if not _contains(reopened, "Pause"):
        # Showtime's first source in a window restores a position of a minute
        # or more saved when the previous window quit, paused behind its
        # Resume/Start Again choice, instead of playing (showtime 50.1.1
        # widgets/window.py _setup_pipeline_source, main.py save_play_position).
        # A user resumes.
        _button(d, replacement, "Resume")
        _wait_text(d, replacement, label + "-resumed", "Pause", timeout=30)
    consumer = _monitor(d, replacement, label + "-recovered", True)
    return replacement, {"baseline": before, "service_loss": stopped, "app_during_loss": failed,
                         "actual_disconnected_output": disconnected, "service_restore": restored,
                         "native_recovered_output": consumer}


def _decibels(d, fixtures):
    default = _default_consumer(d, fixtures["audio"], "audio-default", "org.gnome.Decibels", "Audio Player")
    actor = d.start("org.gnome.Decibels", "Audio Player")
    d.open_file(actor, fixtures["audio"], cancel_first=True)
    _wait_text(d, actor, "decibels-title", TITLE, timeout=30)
    evidence = {"principal": _playback_probe(d, actor, "decibels-principal"),
                "default_handler": default, "prepared_control": fixtures["audio_control"]}
    evidence["corrupt_source"] = _codec_negative(d, actor, d.fixture + "/media/broken.ogg",
                                                 "File Cannot Be Played", "decibels-corrupt")
    d.open_file(actor, fixtures["audio"], cancel_first=True)
    _wait_text(d, actor, "decibels-playing-again", "Pause", timeout=30)
    actor, evidence["service"] = _audio_service_cycle(d, actor, fixtures["audio"], "decibels-pulse", "Audio Player")
    evidence["ime"] = _no_editable_interface(d, actor,
        "Decibels window/player source and live native player tree expose no editable text; "
        "the Open action uses a separately owned native file chooser, not an app field.")
    evidence["portal_filename_ime"] = _chooser_ime(d, actor, fixtures["audio"], "decibels-chooser-ime")
    latest = [actor]
    def probe(current, phase):
        return _playback_probe(d, current, "decibels-" + phase)
    def restarted(current, phase):
        latest[0] = current
        reset = _wait_text(d, current, "decibels-empty-restart", "Open", timeout=10)
        _require(not _contains(reset, TITLE), "Decibels unexpectedly retained a frontend stream")
        # Reopen the persisted actual codec file through the original native
        # chooser; no stream/preference persistence is invented for Decibels.
        d.open_file(current, fixtures["audio"], cancel_first=True)
        _wait_text(d, current, "decibels-restart-title", TITLE, timeout=30)
        return {"expected_empty_reset": reset, "persisted_file_native_reopen": probe(current, phase)}
    evidence["crosscut"] = d.crosscut(actor, probe, restart_probe=restarted)
    _button(d, latest[0], "Pause")
    evidence["retirement_silence"] = _monitor(d, latest[0], "decibels-final-silence", False)
    return d.result(latest[0], "native-vorbis-decode-and-monitor", evidence,
                    ime_applicability=evidence["ime"], installed_signed_release_qualified=False)


def _music_search(d, actor, query):
    # Open search as a user does, by typing (window.py _on_key_press, a
    # capture-phase controller): only that sets the search view's text,
    # without which an empty result never shows "No Results Found"
    # (searchview.py _check_visibility); Ctrl+F leaves it empty.
    fields = [n for n in _nodes(d.tree(actor)) if n["editable"] and n["sensitive"]]
    if not fields:
        _require(bool(query), "Music search opens by typing its first character")
        # Typing opens search only once the search view exists, created with
        # the Albums/Artists/Playlists views when songs become available
        # (window.py _switch_to_player_view); until then the key is dropped.
        d.await_state("music-views-ready", lambda: d.tree(actor),
                      lambda t: any(n["name"] == "Albums" and n["role"] in ("page tab", "toggle button", "radio button", "button")
                                    for n in _nodes(t)), timeout=30)
        d.type_ascii(query[0])
        d.await_state("music-search-opened", lambda: d.tree(actor),
                      lambda t: any(n["editable"] and n["sensitive"] and n["focused"] for n in _nodes(t)))
        node = _entry(d, actor)
    else:
        _require(len(fields) == 1, "ambiguous Music search input")
        d.click_path(actor, fields[0]["path"])
        node = _entry(d, actor)
    _write_entry(d, actor, query)
    return node


def _song_rows(tree):
    return [n for n in _nodes(tree) if n["name"] == TITLE and n["role"] == "label"
            and any(a["role"] in ("list item", "list row", "table row") for a in n["ancestors"])]


def _song_play(d, actor, label):
    # Music 51 matches the typed text as given against case-folded titles
    # (search_songs.rq: CONTAINS(tracker:case-fold(title), ~name)), so
    # "Tuna Media Control" finds nothing (run 46182010858: "No Search
    # Started" for 30 s); the lowercase text a user types finds the song.
    _music_search(d, actor, TITLE.casefold())
    # The search entry itself holds TITLE; wait for the result row, which
    # Music lists only once its search ran (run 46173659269 still showed
    # "No Search Started" when the entry text alone satisfied the wait).
    tree = d.await_state(label + "-indexed-song", lambda: d.tree(actor), _song_rows, timeout=30)
    labels = _song_rows(tree)
    _require(len(labels) == 1, "indexed song does not have a unique actual library row")
    d.click_path(actor, labels[0]["path"])
    _wait_text(d, actor, label + "-started", "Pause", timeout=30)
    return _monitor(d, actor, label + "-monitor", True)


def _music(d, fixtures):
    actor = d.start("org.gnome.Music", "Music")
    indexed = d.await_state("music-real-index", lambda: d.guest("media", "library"),
                            lambda r: r["matches_metadata"], timeout=30)
    evidence = {"index": indexed, "principal": _song_play(d, actor, "music-principal"),
                "prepared_control": fixtures["audio_control"]}
    _button(d, actor, "Star")
    _wait_text(d, actor, "music-favorite", "Unstar")
    field = _music_search(d, actor, "")
    evidence["ime"] = {"scope": "original-app", "consumer_actor": actor,
                       "composition": d.ime(actor, field["name"], field_path=field["path"])}
    d.keys("ctrl", "a")
    d.keys("ctrl", "c")
    copied = d.clipboard()
    _require(base64.b64decode(copied["base64"]).decode("utf-8") == "你好",
             "Music's original search field did not consume the IME commit")
    evidence["ime"]["clipboard_consumer"] = copied
    evidence["ime"]["native_search_result"] = _wait_text(
        d, actor, "music-ime-search-consumer", "No Results Found", timeout=30)
    _write_entry(d, actor, "Tuna definitely absent " + d.nonce)
    evidence["negative_search"] = _wait_text(d, actor, "music-absent-search", "No Results Found", timeout=30)
    _song_play(d, actor, "music-restored-query")
    stopped = d.guest("media", "index-service", mode="stop")
    try:
        actor = d.restart(actor, "Music")
        failed = _wait_text(d, actor, "music-index-service-loss", "could not connect to Tracker", timeout=30)
        silent = _monitor(d, actor, "music-no-index-output", False)
    finally:
        restored = d.guest("media", "index-service", mode="restore")
    actor = d.restart(actor, "Music")
    recovered = _song_play(d, actor, "music-service-recovered")
    evidence["service"] = {"stop": stopped, "native_unavailable": failed, "silent": silent,
                           "restore": restored, "real_reindexed_consumer": recovered}
    latest = [actor]
    def probe(current, phase):
        _music_search(d, current, TITLE.casefold())
        _wait_text(d, current, "music-favorite-" + phase, "Unstar", timeout=30)
        return {"favorite_and_metadata": d.observe("music-content-" + phase, current),
                "transport": _playback_probe(d, current, "music-" + phase),
                "index": d.guest("media", "library")}
    def restarted(current, phase):
        latest[0] = current
        consumer = _song_play(d, current, "music-" + phase + "-reopen")
        return {"native_persistent_favorite": probe(current, phase), "consumer": consumer}
    evidence["crosscut"] = d.crosscut(actor, probe, restart_probe=restarted)
    _button(d, latest[0], "Pause")
    evidence["retirement_silence"] = _monitor(d, latest[0], "music-final-silence", False)
    return d.result(latest[0], "native-indexed-metadata-favorite-and-playback", evidence,
                    installed_signed_release_qualified=False)


def _seek(d, actor, read, label, button, direction):
    """Press Showtime's 10 s seek `button`; await a position only that jump explains.

    Playback runs on between the baseline read and the press (run
    46302219572: 171.09 s read, Go Back 10 Seconds pressed about 3 s later,
    164.35 s read next), so the reads' wall-clock bounds stand in for the
    play in between: a seek back lands below the baseline and at least 9 s
    under the most the clip could have advanced; a seek forward lands at
    least 9 s past the least it could have.
    """
    began = time.monotonic()
    baseline = read()["position_us"]
    read_end = time.monotonic()
    d.keys("tab")
    _button(d, actor, button)
    def sample():
        start = time.monotonic()
        row = read()
        return dict(row, played_bounds_us=[round((start - read_end) * 1e6), round((time.monotonic() - began) * 1e6)])
    def jumped(row):
        least, most = row["played_bounds_us"]
        if direction < 0:
            return row["position_us"] < baseline and row["position_us"] <= baseline + most - 9_000_000
        return row["position_us"] >= baseline + least + 9_000_000
    return d.await_state(label, sample, jumped, timeout=10)


def _showtime_reopened(d, actor):
    """Play the source a Showtime window was just given again.

    A window starts only its first source by itself: play_video() pauses,
    and the source-setup handler that unpauses disconnects after its first
    run (showtime window.py _setup_pipeline_source). A user presses Play.
    Keyboard focus keeps the auto-hiding controls revealed, as for Pause below.

    A source that had played for a minute or more before another one
    replaced it comes back behind the Resume/Start Again choice, with a
    "Pause" transport and no "Play" (run 52011199767, 1:30 saved,
    `01322-failed-showtime-reopened-paused.json`): the window had played the
    fixture through the slow picker checks before the broken file replaced
    it. A user resumes. That only fades the choice out (showtime 50.1
    widgets/window.py _set_overlay_revealed), so its buttons stay in the
    accessibility tree (run 52674836701), and "Pause" also shows while the
    video waits behind it: an advancing position proves the resume.
    """
    d.keys("tab")
    reopened = d.await_state("showtime-reopened-paused", lambda: d.tree(actor),
                             lambda t: _contains(t, "Resume") or any(
                                 n["name"] == "Play" and n["sensitive"]
                                 and n["role"] in ("push button", "button", "toggle button")
                                 for n in _nodes(t)), timeout=30)
    if _contains(reopened, "Resume"):
        _button(d, actor, "Resume")
        def position():
            return d.guest("media", "showtime-position", pid=actor["pid"],
                           start_ticks=actor["start_ticks"])["position_us"]
        first = position()
        d.await_state("showtime-resumed", lambda: {"tree": d.tree(actor), "position_us": position()},
                      lambda row: _contains(row["tree"], "Pause") and row["position_us"] >= first + 1_000_000,
                      timeout=30)
        return
    _showtime_button(d, actor, "Play")
    _wait_text(d, actor, "showtime-resumed", "Pause", timeout=30)


def _showtime(d, fixtures):
    default = _default_consumer(d, fixtures["video"], "video-default", "org.gnome.Showtime", "Video Player")
    actor = d.start("org.gnome.Showtime", "Video Player")
    d.open_file(actor, fixtures["video"], cancel_first=True)
    _wait_text(d, actor, "showtime-decoded", "Pause", timeout=30)
    evidence = {"principal": _video(d, actor, "showtime-principal"), "default_handler": default,
                "prepared_control": fixtures["video_control"]}
    evidence["corrupt_source"] = _codec_negative(d, actor, d.fixture + "/media/broken.webm",
                                                 "Unable to Play Video", "showtime-corrupt")
    d.open_file(actor, fixtures["video"], cancel_first=True)
    _showtime_reopened(d, actor)
    actor, evidence["service"] = _audio_service_cycle(d, actor, fixtures["video"], "showtime-pulse", "Video Player")
    evidence["ime"] = _no_editable_interface(d, actor,
        "Showtime's native window source and live tree expose video/transport/options without "
        "an editable app text field; its Gtk.FileDialog is a separate native consumer.")
    evidence["portal_filename_ime"] = _chooser_ime(d, actor, fixtures["video"], "showtime-chooser-ime")
    latest = [actor]
    expected_resume = [None]
    def position(current):
        return d.guest("media", "showtime-position", pid=current["pid"], start_ticks=current["start_ticks"])
    def rewind(current, label):
        # Back to at most 1:40 of the 3:00 fixture.
        for step in range(20):
            if position(current)["position_us"] <= 100_000_000:
                break
            _seek(d, current, lambda: position(current), label + str(step), "Go Back 10 Seconds", -1)
    def probe(current, phase):
        # Every probe's presses and captures need clip left: in runs 51920681093,
        # 51919576076 and 51909605761 one reached 2:56 or later, and the clip
        # ran out under it.
        rewind(current, "showtime-" + phase + "-rewind-")
        ended = None
        if not _contains(d.tree(current), "Pause"):
            # The 3:00 fixture can run out while the crosscut locks the
            # session (run 46244760650: 2:37 before the lock, 0:00 and
            # paused after unlock): at its end a window pauses and seeks to
            # the start (showtime window.py _on_end_of_stream). Only that
            # state is replayed; a pause anywhere else still fails below.
            ended = position(current)
            _require(ended["position_us"] < 1_000_000, "Showtime paused mid-video, not at its end of stream")
            _showtime_button(d, current, "Play")
            _wait_text(d, current, "showtime-" + phase + "-replayed", "Pause", timeout=30)
        observed = _playback_probe(d, current, "showtime-" + phase, video=True)
        if ended is not None:
            observed["end_of_stream_replay"] = ended
        if phase == "after-unlock":
            # The real app only offers saved-position restore after sixty seconds.
            # Each intentional 10s seek has its own independent owner-bound readback.
            # The fixture keeps playing through the earlier phases, so the
            # checkpoint is first brought back to at most 1:40: run 46285973263
            # paused at 2:53, and the restarted window, resumed there, reached
            # the end of the 3:00 fixture during its own probe (silent monitor).
            rewind(current, "showtime-native-seek-back-")
            for step in range(7):
                if position(current)["position_us"] >= 70_000_000:
                    break
                _seek(d, current, lambda: position(current), "showtime-native-seek-" + str(step),
                      "Go Forward 10 Seconds", 1)
            _showtime_button(d, current, "Pause")
            expected_resume[0] = position(current)["position_us"]
            _require(expected_resume[0] >= 60_000_000, "native seek did not reach resumable position")
            _require(expected_resume[0] <= 120_000_000, "native seek left too little of the fixture for the restart probe")
            observed["paused_resume_checkpoint"] = expected_resume[0]
            observed["checkpoint_monitor"] = _monitor(d, current, "showtime-checkpoint-silent", False)
        return observed
    def restarted(current, phase):
        latest[0] = current
        reset = _wait_text(d, current, "showtime-empty-restart", "Watch Videos")
        d.open_file(current, fixtures["video"], cancel_first=True)
        _wait_text(d, current, "showtime-native-resume-choice", "Resume", timeout=30)
        history = d.guest("media", "showtime-history", pid=current["pid"], start_ticks=current["start_ticks"])
        _require(expected_resume[0] is not None and
                 abs(history["saved_position_ns"] / 1000 - expected_resume[0]) < 250_000 and
                 abs(history["position_us"] - expected_resume[0]) < 250_000,
                 "native reopened consumer did not restore the exact saved playback checkpoint")
        _button(d, current, "Resume")
        _wait_text(d, current, "showtime-restart-playing", "Pause", timeout=30)
        return {"reset": reset, "native_persisted_history_and_restored_seek": history,
                "persisted_codec_consumer": probe(current, phase)}
    evidence["crosscut"] = d.crosscut(actor, probe, restart_probe=restarted)
    _showtime_button(d, latest[0], "Pause")
    evidence["retirement_silence"] = _monitor(d, latest[0], "showtime-final-silence", False)
    return d.result(latest[0], "native-vp8-vorbis-render-motion-and-monitor", evidence,
                    ime_applicability=evidence["ime"], installed_signed_release_qualified=False)


def _camera_inventory(d):
    return d.guest("media", "camera-files", mode="inventory")["files"]


def _camera_shot(d, actor, phase, pattern="bars"):
    before = _camera_inventory(d)
    _button(d, actor, "Take Picture")
    d.await_state("camera-new-file-" + phase, lambda: _camera_inventory(d),
                  lambda files: len(set(files) - set(before)) == 1, timeout=30)
    d.await_state("camera-shutter-completed-" + phase, lambda: d.tree(actor),
                  lambda t: any(n["name"] == "Take Picture" and n["sensitive"] for n in _nodes(t)),
                  timeout=30)
    measured = d.guest("media", "camera-files", mode=pattern, after=before)
    return {"native_shutter_frame": d.observe("camera-" + phase, actor), "actual_photo": measured}


def _camera_denied(d, actor, label):
    # A successful live Vivid/PipeWire baseline is established before revoke;
    # the initial Deny is additionally paired with a later actual grant baseline.
    tree = _wait_text(d, actor, label, "Missing Camera Permission", timeout=30)
    shutter = [n for n in _nodes(tree) if n["name"] == "Take Picture" and n["sensitive"]]
    _require(not shutter, "camera denial left a usable native shutter")
    return {"frame": d.observe(label, actor), "photos": _camera_inventory(d)}


def _check_llvmpipe_crash(record, main_pid):
    """Require the exact Mesa llvmpipe dma-buf use-after-unmap signature.

    SIGSEGV in runtime-generated llvmpipe shader code, the fault inside a
    camera buffer plane in the hole its munmap left, the main thread in
    gdk_texture_downloader inside libgallium. Anything else is not the
    recorded crash.

    When the journal carries the backtrace text that signature is checked
    in full. This image's journal carries no coredump backtraces on some
    boots (the data leg already records this: runs 46353596886 and
    46362878272 read ready=true with an empty coredump_message after
    30 s of polls), so a crash whose text never arrives is checked
    against the core's own structured evidence instead: the faulting
    thread's stack top returns into the same anonymous r-x mapping the
    rip sits in, and the audit lines name llvmpipe worker threads. The
    fault landing inside a Vivid camera buffer plane is what makes
    either form the recorded crash rather than any other SIGSEGV: a
    genuine Snapshot defect faults at a low address or inside a mapped
    library, not at a camera-plane offset in an unmapped hole.
    """
    stacks = {}
    for block in record["journal"]["coredump_message"].split("Stack trace of thread ")[1:]:
        thread, _, frames = block.partition(":")
        stacks[thread.strip()] = frames
    faulting = stacks.get(str(record["core"]["faulting_thread"]), "").strip().splitlines()
    main = stacks.get(str(main_pid), "")
    rip = record["faulting_rip_mapping"]
    common = (record["journal"]["exe"] == "/usr/bin/snapshot" and record["journal"]["signal"] == 11
              and record["core"]["signal"]["signo"] == 11
              and rip.get("anonymous") is not None and rip.get("perm") == "rx"
              and record["unmapped_buffer_plane"] is not None)
    if stacks:
        _require(common
                 and len(faulting) > 1 and "(n/a + 0x0)" in faulting[0] and "libgallium" in faulting[1]
                 and "gdk_texture_downloader_download_into" in main and "libgallium" in main,
                 "Snapshot crash is not the recorded llvmpipe dma-buf use-after-unmap")
        return
    qwords = record["core"].get("stack_qwords") or []
    top = qwords[0]["mapping"] if qwords else {}
    llvmpipe_thread = any('comm="llvmpipe-' in line for line in record["journal"]["app_messages"])
    _require(common and top.get("anonymous") == rip.get("anonymous") and top.get("perm") == "rx"
             and llvmpipe_thread,
             "Snapshot crash is not the recorded llvmpipe dma-buf use-after-unmap")


# Each leg-wide crash is the same upstream race, hit at a different step.
MAX_LLVMPIPE_CRASHES = 4


def _crashed_again(guard):
    return RuntimeError("Snapshot crashed again after %d llvmpipe relaunch(es)" % len(guard["crashes"]))


def _launch_crash(d, guard, failed):
    """The new recorded crash behind a failed Snapshot launch, or None.

    One that is past the leg's cap raises, so that it fails by its name
    rather than as the launch deadline it caused (run 51936931350). A read
    that fails names nothing: the launch error stands, with the read error
    as its note. A core already recorded is not new.
    """
    try:
        record = d.guest("media", "camera-launch-crash")
    except Exception as unread:
        failed.add_note("launch crash core unread: " + repr(unread)[:2000])
        return None
    # The newest stored core may still be one already relaunched after.
    if not record.get("ready") or record["journal"]["pid"] in (
            seen["journal"]["pid"] for seen in guard["crashes"]):
        return None
    _check_llvmpipe_crash(record, record["journal"]["pid"])
    if len(guard["crashes"]) >= MAX_LLVMPIPE_CRASHES:
        raise _crashed_again(guard) from failed
    return record


def _snapshot_start(d, guard, _retried=False):
    """Start Snapshot, absorbing a characterised launch-time llvmpipe crash.

    A launch that dies to the recorded dma-buf use-after-unmap before owning
    its bus (run 46384884068: SIGSEGV right after window 57 mapped, so
    discover polls application-bus-not-owned until one poll also hits the
    guest-exec retirement race) relaunches once, exactly like a mid-run
    crash. No stored matching crash, a second crash in the same start, or
    one past the leg's cap fails the leg.
    """
    try:
        return d.start("org.gnome.Snapshot", "Camera")
    except Exception as failed:
        record = _launch_crash(d, guard, failed)
        if record is None:
            raise
        if _retried:
            raise RuntimeError("Snapshot crashed again after its llvmpipe relaunch") from failed
        guard["crashes"].append(record)
        return _snapshot_start(d, guard, _retried=True)


def _snapshot_restart(d, guard, actor):
    """Restart Snapshot; a crash that took the old process is relaunched once."""
    try:
        return d.restart(actor, "Camera")
    except Exception as failed:
        try:
            departed = d.guest("desktop", "departed", actor=actor)["original_process_departed"]
        except Exception as unread:
            failed.add_note("departure unread: " + repr(unread)[:2000])
            raise failed
        if departed is not True:
            raise
        record = _launch_crash(d, guard, failed)
        if record is None or record["journal"]["pid"] == actor["pid"]:
            raise
        guard["crashes"].append(record)
        return _snapshot_start(d, guard, _retried=True)


def _llvmpipe_crash(d, guard, actor, failed):
    """A Mesa llvmpipe crash a leg's Snapshot may take, or None.

    On software GL GTK draws Snapshot's camera dma-bufs through its EGL
    downloader. PipeWire exports Vivid's buffers read-only, so llvmpipe
    imports them through dri_sw's per-map mmap, and it munmaps a texture
    on the next sampler bind while a queued scene still samples it
    (docs/upstream-reports/mesa-llvmpipe-dmabuf-unmap.md). That crash is
    recorded by its exact signature: SIGSEGV in runtime-generated
    llvmpipe shader code, the fault inside a camera buffer plane in the
    hole its munmap left, the main thread in gdk_texture_downloader inside
    libgallium. Anything else, a core already recorded, or one past the
    leg's cap fails the leg. A read that fails names no crash: the run's
    own error stands, with the read error as its note.
    """
    try:
        if not d.guest("desktop", "departed", actor=actor)["original_process_departed"]:
            return None
        record = d.await_state("snapshot-crash-record",
                               lambda: d.guest("media", "camera-crash", pid=actor["pid"],
                                               start_ticks=actor["start_ticks"]),
                               lambda value: value["ready"], timeout=30)
    except Exception as unread:
        failed.add_note("crash record unread: " + repr(unread)[:2000])
        return None
    _check_llvmpipe_crash(record, actor["pid"])
    _require(actor["pid"] not in (seen["journal"]["pid"] for seen in guard["crashes"])
             and len(guard["crashes"]) < MAX_LLVMPIPE_CRASHES,
             "Snapshot crashed again after its llvmpipe relaunches")
    guard["crashes"].append(record)
    return record


def _streaming(d, guard, live, run):
    """run(actor, relaunched) on a streaming Snapshot; a llvmpipe crash relaunches it once."""
    try:
        return run(live[0], False)
    except Exception as failed:
        if _llvmpipe_crash(d, guard, live[0], failed) is None:
            raise
    live[0] = _snapshot_start(d, guard)
    return run(live[0], True)


def _grant(d, actor, relaunched):
    """Answer the camera prompt, or, relaunched after a crash, read the grant it stored."""
    if not relaunched:
        return d.portal(actor, interface="Camera", response="grant")
    return {"relaunched_after_llvmpipe_crash": True,
            "permission_store": d.guest("desktop", "camera-permission", actor=actor)}


def _normal_camera_page(tree):
    """The shutter as before the loss, and no message of any kind."""
    return (any(n["name"] == "Take Picture" and n["sensitive"] for n in _nodes(tree))
            and not any(n["role"] == "label" and n["name"] for n in _nodes(tree)))


class _LossReads:
    """Every look at Snapshot's page from the stop to the verdict.

    A five-second toast can only be missed between the start of one tree read
    and the end of the next, so that is the gap kept. A read that fails
    leaves the gap open until one succeeds.
    """

    def __init__(self, d, actor, since):
        self.d, self.actor, self.last_start = d, actor, since
        self.longest_gap = 0.0
        self.toast = self.other = None

    def look(self, tree):
        if _contains(tree, "Could not play camera stream"):
            self.toast = self.toast or tree
        elif not _normal_camera_page(tree):
            self.other = self.other or tree
        return tree

    def tree(self):
        started = time.monotonic()
        tree = self.d.tree(self.actor)
        self.longest_gap = max(self.longest_gap, time.monotonic() - self.last_start)
        self.last_start = started
        return self.look(tree)

    def after(self, call):
        """call(), followed by a tree read whether or not it failed."""
        try:
            return call()
        finally:
            try:
                self.tree()
            except Exception:
                pass  # the next successful read measures the gap


def _camera_silent_disconnect(d, actor, photos, reads, diagnostic):
    """Require the exact upstream gap: the stream died and Snapshot was told nothing.

    pipewiresrc posts no bus message when the daemon connection drops
    (docs/upstream-reports/pipewire-gst-src-silent-disconnect.md), so
    aperture stays Ready and Snapshot has nothing to toast (run
    51859607353: two identical frames 31 s apart and the same normal
    controls in every read). Anything else raises.
    """
    outage = reads.after(lambda: _camera_outage_held(d))
    _require([row["Id"] for row in outage["units"]] == list(CAMERA_UNITS),
             "not every camera unit was reported: " + repr(outage["units"]))
    departed = reads.after(lambda: d.guest("desktop", "departed", actor=actor))
    _require(departed["original_process_departed"] is False, "the Snapshot that lost the stream departed")
    process = diagnostic["snapshot"]
    main = [row["state"] for row in process["threads"] if row["tid"] == actor["pid"]]
    _require(main in (["S"], ["R"]), "Snapshot main thread is not running or idle: " + repr(main))
    # Without this the journal is empty whether or not an error was logged.
    _require(process["output_in_journal"] is True, "Snapshot output does not reach the journal")
    _require(not process.get("journal_unreadable")
             and not re.search(r"(?i)error|critical|panic|fail|could not", process["journal"]),
             "Snapshot journal is unreadable or holds an error: " + process["journal"][-2000:])
    # A live viewfinder would turn white, and Vivid's clock overlay would move.
    before = reads.after(lambda: d.observe("camera-pipewire-silent-before-pattern", actor))
    reads.after(lambda: d.guest("media", "camera-pattern", mode="white"))
    try:
        after = reads.after(lambda: d.observe("camera-pipewire-silent-after-pattern", actor))
    finally:
        reads.after(lambda: d.guest("media", "camera-pattern", mode="bars"))
    reads.look(before)
    reads.look(after)
    _require(vivid_gallery_pixels(before["frame_path"], before["frame_bounds"])["matches"],
             "the stopped viewfinder does not hold the Vivid bars")
    _require(before["frame_bounds"] == after["frame_bounds"]
             and _frame_image(before["frame_path"], before["frame_bounds"]).tobytes()
             == _frame_image(after["frame_path"], after["frame_bounds"]).tobytes(),
             "the viewfinder is still moving")
    _require(reads.after(lambda: _camera_inventory(d)) == photos, "a photo was written during the outage")
    # Answered by the app's own main loop, so it is not hung. It also closes the last gap.
    tree = reads.tree()
    _require(reads.other is None, "Snapshot shows another message or page for the lost stream")
    _require(reads.longest_gap < 5,
             "tree reads left room for a five-second toast: %.1f s" % reads.longest_gap)
    return {"outage": outage, "longest_read_gap_sec": reads.longest_gap, "snapshot": process,
            "native_tree": tree, "frame_before_pattern_change": before,
            "frame_after_pattern_change": after}


def _camera_stream_lost(d, actor, photos=None, since=None, journal_since=None):
    """Wait for Snapshot to report the lost stream, keeping what was on screen.

    Returns the toast as native_no_stream, however late it was read, or, only
    for the characterised upstream silent disconnect,
    native_silent_disconnect. Run 51460800990 read no tree at all here, so
    take a frame while the five-second toast can still be up, and on failure
    keep the unit states, a second frame, and Snapshot's thread states and
    journal, reading the tree between all of them.
    """
    reads = _LossReads(d, actor, time.monotonic() if since is None else since)
    d.observe("camera-pipewire-loss-after-stop")
    try:
        return {"native_no_stream": d.await_state(
            "camera-real-pipewire-loss", reads.tree,
            lambda tree: _contains(tree, "Could not play camera stream"), timeout=30)}
    except Exception as expired:
        evidence, silent = {}, None
        try:
            reads.tree()
        except Exception:
            pass
        for key, read in (("services", lambda: d.guest("media", "camera-service", mode="status")),
                          ("frame", lambda: d.observe("camera-pipewire-loss-expired")),
                          ("snapshot", lambda: d.guest("media", "camera-process", pid=actor["pid"],
                                                       since=journal_since))):
            try:
                evidence[key] = reads.after(read)
            except Exception as error:
                evidence[key] = repr(error)[:2000]
        if isinstance(expired, TimeoutError) and reads.toast is None:
            try:
                silent = _camera_silent_disconnect(d, actor, photos, reads, evidence)
            except Exception as error:
                evidence["silent_disconnect_rejected"] = repr(error)[:2000]
        d.retain("camera-pipewire-loss-diagnostic", evidence)
        if isinstance(expired, TimeoutError) and reads.toast is not None:
            return {"native_no_stream": reads.toast}
        if silent is None:
            raise
        return {"native_silent_disconnect": silent}


def _camera_outage_held(d):
    """The stream stayed unavailable only if nothing restarted the backend."""
    status = d.guest("media", "camera-service", mode="status")
    _require(all(row["ActiveState"] == "inactive" for row in status["units"]),
             "PipeWire came back during the camera loss proof: " + repr(status["units"]))
    return status


def _camera(d):
    device = d.guest("media", "camera-device", mode="prepare")
    d.guest("media", "camera-pattern", mode="bars")
    d.guest("media", "camera-permission", action="delete")
    guard = {"crashes": []}
    actor = _snapshot_start(d, guard)
    initial_files = _camera_inventory(d)
    denied_reply = d.portal(actor, interface="Camera", response="deny")
    denied = _camera_denied(d, actor, "camera-portal-denied")
    _require(_camera_inventory(d) == initial_files, "denied camera request produced a photo")
    d.guest("media", "camera-permission", action="delete")
    live = [_snapshot_restart(d, guard, actor)]
    def granted(actor, relaunched):
        reply = _grant(d, actor, relaunched)
        _wait_text(d, actor, "camera-granted-shutter", "Take Picture", timeout=30)
        if relaunched:
            d.guest("media", "camera-pattern", mode="bars")
        principal = _camera_shot(d, actor, "principal")
        d.guest("media", "camera-pattern", mode="white")
        control = _camera_shot(d, actor, "white-control", pattern="white")
        d.guest("media", "camera-pattern", mode="bars")
        return {"portal_grant": reply, "principal": principal, "independent_pattern_control": control}
    evidence = {"device": device, "portal_deny": {"reply": denied_reply, "native": denied},
                **_streaming(d, guard, live, granted)}
    revoked = d.guest("media", "camera-permission", action="set", value="no")
    actor = _snapshot_restart(d, guard, live[0])
    before = _camera_inventory(d)
    native_revoked = _camera_denied(d, actor, "camera-revoked")
    _require(_camera_inventory(d) == before, "revoked camera permission produced a photo")
    evidence["revoke"] = {"permission_store": revoked, "native": native_revoked}
    d.guest("media", "camera-permission", action="delete")
    live[0] = _snapshot_restart(d, guard, actor)
    def regranted(actor, relaunched):
        reply = _grant(d, actor, relaunched)
        _wait_text(d, actor, "camera-regrant-shutter", "Take Picture", timeout=30)
        shot = _camera_shot(d, actor, "regrant")
        # Release the live app's PipeWire fd before owned module removal; the next
        # real frontend observes absence.  No pre-existing/physical module is touched.
        d.close(actor)
        return {"regrant": reply, "regrant_consumer": shot}
    evidence.update(_streaming(d, guard, live, regranted))
    before_device_loss = _camera_inventory(d)
    missing = d.guest("media", "camera-device", mode="remove")
    try:
        actor = _snapshot_start(d, guard)
        ui = _wait_text(d, actor, "camera-device-lost", "No Camera Found", timeout=30)
        _require(_camera_inventory(d) == before_device_loss,
                 "absent camera device produced an unexpected native image")
        d.close(actor)
    finally:
        restored = d.guest("media", "camera-device", mode="restore")
        d.guest("media", "camera-pattern", mode="bars")
    # The Snapshot that will lose its stream logs to the journal.
    d.guest("media", "camera-capture", mode="install")
    live[0] = _snapshot_start(d, guard)
    def recovered(actor, relaunched):
        _wait_text(d, actor, "camera-device-recovered", "Take Picture", timeout=30)
        return {"consumer": _camera_shot(d, actor, "device-recovered"),
                "baseline": _camera_shot(d, actor, "pipewire-baseline")}
    recovery = _streaming(d, guard, live, recovered)
    evidence["device_loss"] = {"removed": missing, "native": ui, "restored": restored,
                               "consumer": recovery["consumer"]}
    service_baseline = recovery["baseline"]
    actor = live[0]
    before_service_loss = _camera_inventory(d)
    stop_requested = time.monotonic()
    stopped = d.guest("media", "camera-service", mode="stop")
    try:
        # Snapshot 51 keeps its camera page, shutter included, when the
        # stream fails: aperture's viewfinder goes to Error and camera.rs
        # update_state toasts "Could not play camera stream" (an AdwToast,
        # five seconds). A press then reaches aperture's take_picture,
        # which refuses outside Ready (viewfinder.rs CaptureError::NotReady):
        # window.rs toasts "Could not take picture", and the shutter it
        # disabled before the attempt stays disabled, as it is re-enabled
        # only once a picture is stored (camera.rs take_picture).
        # pipewiresrc may instead stop without any bus error: the
        # viewfinder then stays Ready, nothing is toasted, and
        # _camera_stream_lost must prove that exact gap.
        loss = _camera_stream_lost(d, actor, photos=before_service_loss, since=stop_requested,
                                   journal_since=stopped["stopped_at"])
        _button(d, actor, "Take Picture")
        refused = d.await_state("camera-pipewire-loss-shutter-refused", lambda: d.tree(actor),
            lambda t: not any(n["name"] == "Take Picture" and n["sensitive"] for n in _nodes(t)), timeout=30)
        no_output = _camera_inventory(d)
        _require(no_output == before_service_loss, "unavailable PipeWire produced unexpected camera output")
        outage = _camera_outage_held(d)
    finally:
        service_restore = d.guest("media", "camera-service", mode="restore")
        d.guest("media", "camera-capture", mode="restore")
    # The Snapshot that goes through the scale change logs to the journal
    # too: it exited there without a core, and /dev/null kept the reason.
    d.guest("media", "camera-capture", mode="install")
    live[0] = _snapshot_restart(d, guard, actor)
    def restored_service(actor, relaunched):
        _wait_text(d, actor, "camera-pipewire-restored", "Take Picture", timeout=30)
        consumer = _camera_shot(d, actor, "pipewire-restored")
        ime = _no_editable_interface(
            d, actor, "Snapshot camera interface has picture/video/QR mode, shutter, camera choice "
            "and gallery; no user-editable caption/name/search exists in the verified live camera tree.")
        return {"consumer": consumer, "ime": ime}
    restoration = _streaming(d, guard, live, restored_service)
    evidence["service_loss"] = {"baseline": service_baseline, "stop": stopped,
        **loss, "shutter_refused": refused, "output_inventory": no_output,
        "outage_held": outage,
        "restore": service_restore, "native_consumer": restoration["consumer"]}
    evidence["ime"] = restoration["ime"]
    def probe(current, phase):
        return _camera_shot(d, current, phase)
    def restarted(current, phase):
        live[0] = current
        _wait_text(d, current, "camera-restart-shutter", "Take Picture", timeout=30)
        # Gallery is the native persisted-image consumer, not a generated source.
        # Its button is swapped in and enabled only once the gallery has
        # loaded an item, asynchronously (camera_controls.rs, gallery.rs).
        d.await_state("camera-gallery-ready", lambda: d.tree(current),
                      lambda t: any(n["name"] == "Open Gallery" and n["sensitive"] for n in _nodes(t)), timeout=30)
        _button(d, current, "Open Gallery")
        gallery = d.await_state("camera-persistent-gallery",
            lambda: d.observe("camera-persistent-gallery-frame", current),
            lambda observation: vivid_gallery_pixels(
                observation["frame_path"], observation["frame_bounds"])["matches"], timeout=30)
        persisted_pixels = vivid_gallery_pixels(gallery["frame_path"], gallery["frame_bounds"])
        # Its Back button, not Escape: Snapshot binds Escape on the gallery
        # widget, so it only works with the keyboard focus inside, and a
        # button pressed through accessibility leaves none
        # (run 52849614327; GNOME Snapshot 51 gallery.rs).
        _button(d, current, "Back")
        _wait_text(d, current, "camera-back-from-gallery", "Take Picture")
        return {"gallery": gallery, "actual_persisted_pixels": persisted_pixels,
                "new_native_capture": probe(current, phase)}
    def crosscut(actor, relaunched):
        if relaunched:
            _wait_text(d, actor, "camera-crosscut-relaunch-shutter", "Take Picture", timeout=30)
        return d.crosscut(actor, probe, restart_probe=restarted,
                          restart=lambda current, search: _snapshot_restart(d, guard, current))
    evidence["crosscut"] = _streaming(d, guard, live, crosscut)
    d.guest("media", "camera-capture", mode="restore")
    evidence["llvmpipe_dmabuf_unmap_crashes"] = guard["crashes"]
    evidence["llvmpipe_dmabuf_unmap_crash"] = guard["crashes"][0] if guard["crashes"] else None
    return d.result(live[0], "native-portal-vivid-capture-pattern-controls", evidence,
                    ime_applicability=evidence["ime"], physical_camera_qualified=False,
                    installed_signed_release_qualified=False)


def _focus_preference(d, actor, predicate, label):
    """Navigate the real dialog, including rows below its scroll viewport."""
    for _ in range(48):
        tree = d.tree(actor)
        focused = [node for node in tree["nodes"] if node["focused"] and node["sensitive"]
                   and predicate(node)]
        if len(focused) == 1:
            return focused[0]
        _require(len(focused) == 0, "ambiguous focused scanner preference: " + label)
        d.keys("tab")
    raise RuntimeError("native scanner preference not reached: " + label)


def _scanner_ime(d, actor):
    # PreferencesDialog has real GtkEntry controls. A portal-only filename
    # composition cannot waive them merely because the main scan canvas has none.
    original = d.guest("media", "scanner-preferences")
    _require(original["postproc-enabled"] is False,
             "refusing to execute a pre-existing postprocessing configuration")
    _require(original["postproc-arguments"].isascii(),
             "original arguments cannot be restored with the ordinary ASCII fixture control")
    d.keys("ctrl", "comma")
    def under(node, title):
        return node["name"] == title or any(title in parent["name"] for parent in node["ancestors"])
    _focus_preference(d, actor, lambda n: under(n, "Image Resolution"), "Image Resolution")
    d.keys("ret")
    d.keys("home")
    d.keys("ret")
    d.await_state("scanner-native-75-dpi-selection",
        lambda: d.guest("media", "scanner-preferences"), lambda value: value["photo-dpi"] == 75)
    _focus_preference(d, actor, lambda n: under(n, "Page Size"), "Page Size")
    d.keys("ret")
    d.keys("home")
    d.keys("ret")
    d.await_state("scanner-native-automatic-page-selection",
        lambda: d.guest("media", "scanner-preferences"),
        lambda value: value["paper-width"] == value["paper-height"] == 0)
    enabled = _focus_preference(d, actor,
        lambda n: n["role"] == "switch" and under(n, "Enable Postprocessing"),
        "Enable Postprocessing")
    # Simple Scan 50 restores this switch with gtk_switch_set_state() alone
    # (preferences-dialog.vala), keeping the .ui's active=True, which AT-SPI
    # reports as checked while the stored setting (False, required above)
    # keeps postprocessing off. Space flips :active, and each flip's
    # state-set handler writes postproc-enabled: a checked switch turns off
    # first, then on.
    if enabled["checked"]:
        d.keys("spc")
        d.await_state("scanner-postprocessing-switch-off", lambda: d.tree(actor),
            lambda t: any(n["path"] == enabled["path"] and not n["checked"] for n in _nodes(t)))
        _require(d.guest("media", "scanner-preferences")["postproc-enabled"] is False,
                 "turning the postprocessing switch off enabled postprocessing")
    d.keys("spc")
    d.await_state("scanner-postprocessing-enabled",
        lambda: d.guest("media", "scanner-preferences"), lambda value: value["postproc-enabled"] is True)
    try:
        entry = _focus_preference(d, actor,
            lambda n: n["editable"] and under(n, "Script arguments"), "Script arguments")
        proof = d.ime(actor, entry["name"], field_path=entry["path"])
        consumed = d.await_state("scanner-original-preference-ime-consumer",
            lambda: d.guest("media", "scanner-preferences"),
            lambda value: value["postproc-arguments"] == "你好")
    finally:
        _focus_preference(d, actor,
            lambda n: n["editable"] and under(n, "Script arguments"), "Script arguments")
        d.keys("ctrl", "a")
        d.keys("backspace")
        if original["postproc-arguments"]:
            d.type_ascii(original["postproc-arguments"])
        d.await_state("scanner-original-arguments-restored",
            lambda: d.guest("media", "scanner-preferences"),
            lambda value: value["postproc-arguments"] == original["postproc-arguments"])
        switch = _focus_preference(d, actor,
            lambda n: n["role"] == "switch" and under(n, "Enable Postprocessing"),
            "Enable Postprocessing")
        if switch["checked"]:
            d.keys("spc")
        d.await_state("scanner-postprocessing-disabled-before-any-export",
            lambda: d.guest("media", "scanner-preferences"),
            lambda value: value["postproc-enabled"] is False)
        d.keys("esc")
    return {"original_app_composition": proof, "actual_settings_consumer": consumed,
            "original_preferences": original,
            "restored_before_scan": d.guest("media", "scanner-preferences")}


def _scanner_save(d, actor, relative, cancel_first=False, ime=False):
    target = d.fixture + "/media/" + relative
    chooser = d.save_file(actor, target, cancel_first=cancel_first, ime=ime)
    completed = _wait_text(d, actor, "scanner-native-save-completed-" + relative,
                           "Document Saved", timeout=30)
    payload = d.guest("media", "scan-export", relative=relative)
    backend = d.guest("media", "scanner-backend", pid=actor["pid"], start_ticks=actor["start_ticks"])
    return {"chooser": chooser, "native_export": payload, "consumed_packaged_backend": backend,
            "original_app_save_completed": completed,
            "frame": d.observe("scanner-" + relative.replace(".", "-"), actor)}


def _scan(d, actor, phase):
    # Ctrl+1 is the source-defined single-page native scan action; no scanimage
    # process creates a principal output.  Exported pixels must be test backend RGB.
    d.keys("ctrl", "1")
    d.await_state("scanner-page-ready-" + phase, lambda: d.tree(actor),
                  lambda t: any(n["name"] == "Export" and n["sensitive"] for n in _nodes(t))
                  and not any(n["name"] == "Stop" and n["sensitive"] for n in _nodes(t)), timeout=30)
    return _scanner_save(d, actor, "scan-" + phase + ".png")


def _scanner(d):
    d.guest("media", "sane", mode="ready")
    actor = d.start("org.gnome.SimpleScan", "Document Scanner")
    _wait_text(d, actor, "scanner-real-backend", "Ready to Scan", timeout=30)
    evidence = {"ime": _scanner_ime(d, actor)}
    _button(d, actor, "Scan Options")
    _button(d, actor, "Text")
    d.keys("esc")
    d.await_state("scanner-real-text-preference-control",
        lambda: d.guest("media", "scanner-preferences"), lambda value: value["document-type"] == "text")
    _button(d, actor, "Scan Options")
    _button(d, actor, "Image")
    d.keys("esc")
    d.await_state("scanner-real-image-preference-write",
        lambda: d.guest("media", "scanner-preferences"), lambda value: value["document-type"] == "photo")
    evidence["principal"] = _scan(d, actor, "principal")
    evidence["pdf"] = _scanner_save(d, actor, "scan-principal.pdf", cancel_first=True, ime=True)
    evidence["portal_filename_ime"] = {"scope": "portal-only", "original_app_input_qualified": False,
                                      "native_picker": evidence["pdf"]["chooser"]}
    d.close(actor)
    missing = d.guest("media", "sane", mode="missing")
    try:
        actor = d.start("org.gnome.SimpleScan", "Document Scanner")
        absent = _wait_text(d, actor, "scanner-device-missing", "No Scanners Detected", timeout=30)
        d.close(actor)
        io_control = d.guest("media", "sane", mode="io-error")
        actor = d.start("org.gnome.SimpleScan", "Document Scanner")
        _wait_text(d, actor, "scanner-error-device-present", "Ready to Scan", timeout=30)
        d.keys("ctrl", "1")
        io_error = _wait_text(d, actor, "scanner-consumed-io-error", "Failed to scan", timeout=30)
        _alert_button(d, actor, "Close")
        _require(not any(n["name"] == "Export" and n["sensitive"] for n in _nodes(d.tree(actor))),
                 "failed SANE read left an exportable principal page")
        d.close(actor)
    finally:
        restored = d.guest("media", "sane", mode="ready")
    actor = d.start("org.gnome.SimpleScan", "Document Scanner")
    _wait_text(d, actor, "scanner-service-restored", "Ready to Scan", timeout=30)
    evidence["negative_backend"] = {"missing": missing, "native_missing": absent,
                                    "read_error_control": io_control, "native_read_error": io_error,
                                    "restored": restored}
    latest = [actor]
    def probe(current, phase):
        # New document keeps a single exact raster in every native export.
        d.keys("ctrl", "n")
        return _scan(d, current, phase)
    def restarted(current, phase):
        latest[0] = current
        _wait_text(d, current, "scanner-persisted-ready", "Ready to Scan", timeout=30)
        _button(d, current, "Scan Options")
        tree = d.tree(current)
        image = [n for n in _nodes(tree) if n["name"] == "Image" and (n["checked"] or n["selected"])]
        _require(len(image) == 1, "scanner Image preference did not persist across frontend restart")
        d.keys("esc")
        return {"persisted_image_preference": tree, "real_scanned_consumer": probe(current, phase)}
    evidence["crosscut"] = d.crosscut(actor, probe, restart_probe=restarted)
    return d.result(latest[0], "native-sane-test-consumer-raster-and-pdf", evidence,
                    physical_scanner_qualified=False, installed_signed_release_qualified=False)


def run(desktop):
    """Execute this leg's complete native consumers; any unmet obligation fails full28.

    Two legs run this domain (core_apps_legs.LEGS): each boot prepares its own
    fixtures and drives only the applications it is assigned.
    """
    d = desktop
    try:
        fixtures = d.guest("media", "prepare-inventory")
        fixtures["audio_control"] = d.guest("media", "prepare-audio")
        fixtures["video_control"] = d.guest("media", "prepare-video")
        journeys = (("org.gnome.Decibels", lambda: _decibels(d, fixtures)),
                    ("org.gnome.Music", lambda: _music(d, fixtures)),
                    ("org.gnome.Showtime", lambda: _showtime(d, fixtures)),
                    ("org.gnome.Snapshot", lambda: _camera(d)),
                    ("org.gnome.SimpleScan", lambda: _scanner(d)))
        return [journey() for app, journey in journeys if app in d.assigned]
    except Exception as error:
        d.retain("media-original-consumer-failure", {"error": str(error)})
        # Failure cleanup is explicitly not a native close or persistence proof.
        # Release only the parent's exact admitted user processes before unloading
        # the wholly owned Vivid module. Uncertain transport retirement stays fatal.
        d.retain("media-failed-frontends-retired", d.retire_frontends())
        # A consumer that crashed leaves only a core; its fault and code are
        # the evidence for the crash's owner (media.py _crash_reports).
        try:
            d.retain("media-crash-reports", d.guest("media", "crash-reports"))
        except Exception as report_error:
            d.retain("media-crash-reports-unavailable", {"error": str(report_error)})
        raise
    finally:
        d.guest("media", "cleanup")
