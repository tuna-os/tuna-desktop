"""Real Core-app operations on the existing QMP/QGA native VM lifecycle.

This is a DEV/component consumer of the existing immutable-image admission. It
cannot produce signed-release qualification, and it never replaces a missing
native operation with a launch or desired-state record.
"""
import base64
import importlib
import math
from pathlib import Path
import subprocess
import sys
import unicodedata
import time

import core_apps_legs
from vm_native_desktop import LegBudgetExhausted, NativeDesktop, PointerTargetGone

# A leg job is killed at 60 minutes, without a receipt, after about 12 minutes
# to a logged-in session. Run 51399409689's data leg ended that way and named
# no cause. The leg stops itself first, with time left to restore its fixtures
# and write its report.
LEG_BUDGET_SECONDS = 40 * 60

# Domains undo their own effects in `finally` blocks, before `Desktop.run`
# reaches its cleanup: those guest operations still run on a spent budget.
RESTORATIONS = frozenset((
    'cleanup', 'dav-stop', 'dconf-restore', 'finish', 'fixture-restore', 'geocode-stub-stop',
    'ime-monitor-stop', 'location-restore', 'location-watch-stop', 'night-light-restore',
    'permission-restore', 'restore', 'retire-frontends', 'service-restore', 'stop-endpoint'))


def _restores(request):
    """Whether a guest request only puts back what the leg itself changed."""
    operation, arguments = request.get('operation'), request.get('arguments', {})
    return (operation in RESTORATIONS or arguments.get('mode') == 'restore'
            or (operation == 'display-scale' and arguments.get('scale') == 1.0)
            or (operation == 'ime-engine' and arguments.get('select') is False))


def _caused_by(error, cause):
    """Whether `error` is `cause` or was raised while handling it."""
    pending, seen = [error], set()
    while pending:
        current = pending.pop()
        if current is None or id(current) in seen:
            continue
        if current is cause:
            return True
        seen.add(id(current))
        pending += [current.__cause__, current.__context__]
    return False


PLAIN_KEYS = {' ': 'spc', '\n': 'ret', '\r': 'ret', '\t': 'tab', '-': 'minus', '=': 'equal',
              '[': 'bracket_left', ']': 'bracket_right', '\\': 'backslash', ';': 'semicolon',
              "'": 'apostrophe', ',': 'comma', '.': 'dot', '/': 'slash', '`': 'grave_accent'}
SHIFTED_KEYS = {'!': '1', '@': '2', '#': '3', '$': '4', '%': '5', '^': '6', '&': '7', '*': '8',
                '(': '9', ')': '0', '_': 'minus', '+': 'equal', '{': 'bracket_left',
                '}': 'bracket_right', '|': 'backslash', ':': 'semicolon', '"': 'apostrophe',
                '<': 'comma', '>': 'dot', '?': 'slash', '~': 'grave_accent'}
GUEST_MODULES = ('guest', 'native', 'basic', 'data', 'media', 'system', 'web', 'autotz', 'geoclue_fixture')


def _normalize_preedit_field(crop):
    """Return the field capture as dark ink on its light background.

    Run 46118838058 broke both assumptions the isolation below relies on.
    Connections' dark popover holds light ink on a dark field, so no
    pixel was dark ink; the polarity is fixed by inverting a capture
    whose dominant colour is dark. Text Editor's field is the whole text
    view, and the engine's candidate popup (another surface, composited
    over it) filled the crop with dark ink whose candidate row OCR'd as
    你好吗3你4尼5呢. Glyph strokes, underlines, carets and focus rings
    are a few pixels thick; only a foreign surface holds a 9x9 solid
    block off the background, so every connected non-background region
    holding one is painted out by its bounding box. Returns the
    normalized RGB image and its background luminance.
    """
    from PIL import ImageDraw, ImageFilter, ImageOps
    field = crop.convert('RGB')
    histogram = field.convert('L').histogram()
    background = max(range(256), key=histogram.__getitem__)
    if background < 128:
        field = ImageOps.invert(field)
        background = 255 - background
    width, height = field.size
    foreign = field.convert('L').point(lambda value: 255 if abs(value - background) > 40 else 0)
    mask = foreign.load()
    core = foreign.filter(ImageFilter.MinFilter(9)).load()
    seen = set()
    boxes = []
    for y in range(height):
        for x in range(width):
            if not core[x, y] or (x, y) in seen:
                continue
            seen.add((x, y))
            stack = [(x, y)]
            left, top, right, bottom = x, y, x, y
            while stack:
                px, py = stack.pop()
                left, top = min(left, px), min(top, py)
                right, bottom = max(right, px), max(bottom, py)
                for nx in range(px - 1, px + 2):
                    for ny in range(py - 1, py + 2):
                        if 0 <= nx < width and 0 <= ny < height and (nx, ny) not in seen and mask[nx, ny]:
                            seen.add((nx, ny))
                            stack.append((nx, ny))
            # Two pixels of margin take the surface's antialiased edge.
            boxes.append((left - 2, top - 2, right + 2, bottom + 2))
    draw = ImageDraw.Draw(field)
    for box in boxes:
        draw.rectangle(box, fill=(background,) * 3)
    return field, background


def _isolate_preedit_ink(crop):
    """Crop an IME field capture down to the composition's own ink.

    The entry crop carries decorations tesseract cannot survive: the
    search icon, the clear button, a detached widget border below the
    text, Pango's composition underline (which merges with CJK glyph
    bottoms at this size), and the blinking text caret (round-1004: the
    full-entry crop OCR'd as latin garbage while the field visibly
    showed the exact preedit, a caret-blink frame broke the first
    isolation attempt, and Calculator's border plus caret-merged glyphs
    broke the second). The underline spans the composition width, so it
    locates the text without any geometry constants, but only when
    glyph ink sits directly above it: a dominant run underlines the
    composition, while a border underlines whitespace. Caret columns
    hugging the composition edge are excluded so a caret merged with
    the last glyph cannot corrupt the OCR read, and the region is
    tripled into tesseract's operating envelope for small CJK. Caret-only
    rows (at most two adjacent dark pixels top or bottom) are trimmed
    so blink frames isolate identically, and a white quiet zone is added
    for the line finder. Returns None when no composition underline is
    found so the caller falls back to the whole crop; the exact-equality
    OCR gate is unchanged. Isolation is best-effort sensor preparation,
    never load-bearing: any inspection failure also falls back to the
    whole crop.
    """
    try:
        import colorsys
        from collections import Counter
        from PIL import Image, ImageFilter, ImageOps
        crop, background = _normalize_preedit_field(crop)
        gray = crop.convert('L')
        width, height = gray.size
        ink = gray.load()
        color = crop.convert('RGB').load()
        # Text and its composition underline are drawn in the neutral text
        # colour; a focus ring is the accent colour. WebKit draws its entry's
        # ring two rows below the underline, and its accent blue is darker
        # than the ink threshold, so the ring bottom passed for the
        # composition underline (run 45936499585, Epiphany). The threshold
        # follows the background: GtkSourceView draws its composition
        # underline at luminance 153, which a fixed 150 missed (run
        # 46118838058, Text Editor). `tone` is None for that neutral ink,
        # or the hue bins of a chromatic ink chosen below.
        tone = None

        def hue_bin(red, green, blue):
            return int(colorsys.rgb_to_hsv(red / 255, green / 255, blue / 255)[0] * 36) % 36

        def dark(x, y, margin=80):
            red, green, blue = color[x, y]
            if ink[x, y] >= background - margin:
                return False
            if tone is None:
                return max(red, green, blue) - min(red, green, blue) < 64
            return max(red, green, blue) - min(red, green, blue) >= 64 and hue_bin(red, green, blue) in tone

        def runs_in(line):
            runs = []
            x = 0
            while x < width:
                if dark(x, line):
                    start = x
                    while x < width and dark(x, line):
                        x += 1
                    runs.append((start, x - 1))
                else:
                    x += 1
            return runs

        def dominant(line):
            runs = runs_in(line)
            if not runs:
                return None
            longest = max(stop - start + 1 for start, stop in runs)
            total = sum(stop - start + 1 for start, stop in runs)
            if longest >= 12 and longest >= 0.9 * total:
                return max(runs, key=lambda row: row[1] - row[0])
            return None

        # A GTK entry in the error state draws its text, composition
        # underline and caret in the error colour (Calendar's empty
        # required Title row, run 46222754387: red 你好 over a red
        # underline). Without any neutral underline the ink is the
        # capture's dominant chromatic hue instead.
        if not any(dominant(line) for line in range(height)):
            hues = Counter(hue_bin(*color[x, y]) for y in range(height) for x in range(width)
                           if ink[x, y] < background - 80 and max(color[x, y]) - min(color[x, y]) >= 64)
            if hues:
                peak = hues.most_common(1)[0][0]
                tone = {(peak - 1) % 36, peak, (peak + 1) % 36}

        rows = [y for y in range(height) if any(dark(x, y) for x in range(width))]
        if not rows:
            return None
        span = None
        anchor = None
        for line in reversed(rows):
            run = dominant(line)
            if run is None:
                continue
            # The composition's glyphs sit directly above its underline;
            # a widget border has only whitespace (or the caret) above it.
            # Only ink overlapping the run's own columns vouches: far-away
            # decorations must not admit a stranger's underline. Caret-only
            # rows cannot vouch: they hold at most two pixels.
            start, stop = run
            above = [y for y in rows if line - 4 <= y < line and dominant(y) is None
                     and sum(1 for x in range(start, stop + 1) if dark(x, y)) >= 3]
            if above and max(x for y in above for x in range(start, stop + 1) if dark(x, y)) - min(
                    x for y in above for x in range(start, stop + 1) if dark(x, y)) >= 2:
                span = run
                anchor = above + [line]
                break
        if span is None:
            for line in rows[-3:]:
                if dominant(line) is not None:
                    span = dominant(line)
                    break
        if span is None:
            return None
        # An anchored span expands only through composition rows, so a
        # detached full-width border cannot drag the cluster sideways; the
        # legacy fallback keeps the historical whole-capture expansion.
        expansion = rows if anchor is None else anchor
        columns = {x for x in range(width) if any(dark(x, y) for y in expansion)}
        left, right = span
        while left - 1 in columns:
            left -= 1
        while right + 1 in columns:
            right += 1
        in_range = {y for y in rows if any(dark(x, y) for x in range(left, right + 1))}
        if anchor is None:
            inner = sorted(in_range)
        else:
            # The composition block is one connected run around the span;
            # rows past a wider whitespace gap belong to other widgets.
            # The anchor already holds the span line itself.
            inner = set(anchor)
            while True:
                frontier = {y for y in in_range if y not in inner
                            and any(abs(y - z) <= 2 for z in inner)}
                if not frontier:
                    break
                inner |= frontier
            inner = sorted(inner)
        # A caret is a full-height one-or-two-pixel column; glyph strokes
        # never span the whole block. An edge caret is not composition ink.
        line_like = {y for y in inner if sum(
            1 for x in range(left, right + 1) if dark(x, y)) >= 0.9 * (right - left + 1)}
        cover = [y for y in inner if y not in line_like]
        if cover:
            # A caret between pixel columns is antialiased into a faint
            # column, lighter than glyph ink: Fonts' caret after 好 stayed
            # in the region and its stroke closed 子 into 彐, OCR'd as 你妇
            # (run 46268981841). Caret columns are found by any ink.
            caret = [x for x in range(left, right + 1)
                     if sum(1 for y in cover if dark(x, y, 30)) >= 0.85 * len(cover)
                     and all(dark(x, y, 30) for y in (cover[0], cover[-1]))]
            groups = []
            for x in caret:
                if groups and x == groups[-1][1] + 1:
                    groups[-1][1] += 1
                else:
                    groups.append([x, x])
            for low, high in groups:
                if high - low + 1 <= 2:
                    if low == left:
                        left = high + 1
                    elif high == right:
                        right = low - 1
        while len(inner) > 1:
            top = [x for x in range(left, right + 1) if dark(x, inner[0])]
            if len(top) <= 2 and (not top or max(top) - min(top) <= 1):
                inner.pop(0)
            else:
                break
        while len(inner) > 1:
            bottom = [x for x in range(left, right + 1) if dark(x, inner[-1])]
            if len(bottom) <= 2 and (not bottom or max(bottom) - min(bottom) <= 1):
                inner.pop()
            else:
                break
        if not inner or left > right:
            return None
        region = crop.crop((left, inner[0], right + 1, inner[-1] + 1))
        # NEAREST preserves the exact pixel topology, then a one-pixel
        # blur re-antialiases the block steps into stroke gradients the
        # line finder expects: smooth upscalers smear the composition
        # underline into neighboring glyph bottoms at this size and
        # tesseract misreads the merge (round-1004 Fonts ev20: 你妇).
        # Doubling still left Papers' 13 px 好 reading as 妇 (run
        # 46216224335); tripled, every retained capture reads exactly.
        region = region.resize((region.width * 3, region.height * 3), Image.NEAREST)
        region = region.filter(ImageFilter.GaussianBlur(1))
        return ImageOps.expand(region.convert('L'), border=10, fill='white')
    except Exception:
        return None


class Desktop(NativeDesktop):
    # The leg budget runs only inside run(), up to its cleanup.
    _run_began = _budget_ends = _budget_spent = None
    # [application, since, {kind of guest call: [calls, seconds]}], run() only.
    _spans = None
    _last_step = 'none'
    _announced = ()

    def __init__(self, qmp, agent_factory, out, metadata, select_mouse, nonce=None,
                 auth_records=None, auth_refusal=None, *, leg):
        if leg not in core_apps_legs.LEGS:
            raise ValueError('declared native Core leg required')
        self.leg = leg
        self.assigned = None
        self.timezone = None
        root = Path(__file__).resolve().parents[2]
        source_members = {
            '/usr/libexec/tuna-core-apps/' + name + '.py':
                root / 'packaging/marlin/vm-lane/core-apps' / (name + '.py')
            for name in GUEST_MODULES}
        source_members.update({
            '/usr/libexec/' + name: root / 'packaging/marlin/vm-lane' / name
            for name in ('tuna-core-apps-install', 'tuna-vm-lifecycle')})
        source_members['/usr/libexec/tuna-geoclue-agent-policy'] = root / 'packaging/marlin/tuna-geoclue-agent-policy'
        source_members['/usr/libexec/tuna-native-session/native_session.py'] = (
            root / 'packaging/marlin/vm-lane/tuna-native-session/native_session.py')
        super().__init__(qmp, agent_factory, out, metadata, action='core-apps',
                         source_members=source_members, nonce=nonce)
        self._select_mouse = select_mouse
        if auth_records is None or auth_refusal is None:
            raise ValueError('existing real native PAM milestone observers required')
        self._auth_records, self._auth_refusal = auth_records, auth_refusal
        self._results = []
        self._cuts = {}
        self._ime = {}
        self._actors = {}

    def _within_budget(self, step):
        """Refuse `step` once the leg budget is spent, with one lasting error."""
        if self._budget_ends is None:
            return
        if self._budget_spent is None:
            now = time.monotonic()
            if now < self._budget_ends:
                return
            self._budget_spent = LegBudgetExhausted(
                'native Core leg budget of %d s exhausted after %d s, before %s; last operation: %s' % (
                    LEG_BUDGET_SECONDS, now - self._run_began, step, self._last_step))
        raise self._budget_spent

    def _execute(self, action, arguments, label, request):
        if not _restores(request):
            self._within_budget(label)
            self._last_step = label
        began = time.monotonic()
        try:
            return super()._execute(action, arguments, label, request)
        finally:
            if self._spans is not None:
                total = self._spans[-1][2].setdefault(label, [0, 0])
                total[0] += 1
                total[1] += time.monotonic() - began

    def await_state(self, label, read, predicate, timeout=10):
        def within_budget():
            self._within_budget('readiness ' + label)
            self._last_step = 'readiness ' + label
            return read()
        return super().await_state(label, within_budget, predicate, timeout=timeout)

    def _announce(self, app_id, event):
        """One flushed job-log line, so a leg killed mid-application still shows where."""
        if event == 'started' and self._spans is not None:
            self._spans.append([app_id, time.monotonic(), {}])
        if self._run_began is not None:
            print('native Core: %s %s at %d s' % (app_id, event, time.monotonic() - self._run_began), flush=True)

    def _time_profile(self):
        """Where the leg's time went, per application and per kind of guest call.

        An application's time runs from its first start to the next one's, so
        it covers what its journey does in other applications. What is not in
        a guest call is host work: waits, QEMU frames and input.
        """
        ends = [span[1] for span in self._spans[1:]] + [time.monotonic()]
        applications = []
        for (app, since, totals), until in zip(self._spans, ends):
            kinds = [{'kind': kind, 'calls': calls, 'seconds': round(seconds, 1)}
                     for kind, (calls, seconds) in sorted(totals.items(), key=lambda row: (-row[1][1], row[0]))]
            row = {'app': app, 'seconds': round(until - since, 1),
                   'guest_calls': sum(calls for calls, _ in totals.values()),
                   'guest_seconds': round(sum(seconds for _, seconds in totals.values()), 1), 'kinds': kinds}
            applications.append(row)
            print('native Core time: %s %d s, of which %d s in %d guest calls' % (
                app, row['seconds'], row['guest_seconds'], row['guest_calls']))
            for kind in kinds:
                print('native Core time: %s %s: %d calls, %d s' % (
                    app, kind['kind'], kind['calls'], kind['seconds']))
        sys.stdout.flush()
        self.retain('core-apps-time-profile', {'leg': self.leg, 'applications': applications})

    def lifecycle(self, action):
        if action not in ('capture-input', 'lock'):
            raise ValueError('unsupported existing lifecycle action')
        return self._execute(action, (), 'lifecycle-' + action, {'action': action})



    def keys(self, *keys):
        self.state()
        self.qmp.keys(*keys)

    def type_ascii(self, text):
        self.state()
        self._type_ascii_keys(text)

    def _type_locked_ascii(self, text):
        if self.state(unlocked=False)['locked'] is not True:
            raise RuntimeError('lock negative/password input requires the actual locked desktop')
        self._type_ascii_keys(text)

    def _type_ascii_keys(self, text):
        if not isinstance(text, str) or not text.isascii() or '\x00' in text:
            raise ValueError('physical QMP typing accepts actual ASCII keys only; Unicode needs real IME')
        if any(not (character.isalnum() or character in PLAIN_KEYS or character in SHIFTED_KEYS)
               for character in text):
            raise ValueError('unsupported ASCII control cannot be typed as an application payload')
        for character in text:
            if 'A' <= character <= 'Z':
                self.qmp.keys('shift', character.lower())
            elif character.isalnum():
                self.qmp.keys(character)
            elif character in PLAIN_KEYS:
                self.qmp.keys(PLAIN_KEYS[character])
            else:
                self.qmp.keys('shift', SHIFTED_KEYS[character])

    def _window(self, actor, state):
        found = [row for row in state['windows'] if row['id'] == actor['window_id']]
        if len(found) != 1:
            raise RuntimeError('original native surface not uniquely mapped')
        return found[0]

    @staticmethod
    def _web_document(tree, node):
        """The outermost web document holding `node` and its host widget, or None.

        WebKit reports a page's extents in its web view's coordinates
        (contentsToWindow is the root view), not the window's: Epiphany's
        document is [0, 0, 1024, 722] inside a view widget at [0, 46, 1024,
        722] (the header bar above it), and its payload entry [171, 167,
        193, 24] was drawn 46 px lower (run 45936499585). The host is the
        nearest ancestor of the document with extents, the toolkit widget
        that places the view in the window.
        """
        by_path = {tuple(row['path']): row for row in tree['nodes']}
        path = node['path']
        for depth in range(1, len(path) + 1):
            document = by_path.get(tuple(path[:depth]))
            if document is not None and document['role'] == 'document web':
                break
        else:
            return None
        for above in range(depth - 1, 0, -1):
            host = by_path.get(tuple(path[:above]))
            if host is not None and host['bounds'] is not None:
                return document, host
        raise RuntimeError('original web view host extents unavailable')

    def _extents_origin(self, actor, tree, node):
        """Output point of (0, 0) in the coordinates of `node`'s AT-SPI extents.

        `rect` is the xdg window geometry and `buffer_rect` the committed
        surface, client shadows included. The toolkit decides which of the
        two its window coordinates start at, and the actor's own frame shows
        it: GTK 4 sums widget bounds up to the GtkWindow, whose border box
        is the window geometry (gtk_at_spi_translate_coordinates_from_
        accessible), so Fonts' frame is [0, 0, 800, 600] for an 800x600 rect
        in an 850x650 surface (run 45936499585); Connections' welcome window
        reports a 710x601 frame, its whole surface, for a 658x549 rect (run
        44850865831). Mapping GTK 4 extents through the surface put every
        click and field crop 25 px up and left of the drawn widget. Widgets
        inside a popover report extents in the popover's own surface
        (`_popover_origin`). Web content is further placed by its view
        (`_web_document`).
        """
        window = self._window(actor, tree['state'])
        frames = [row for row in tree['nodes'] if row['object_path'] == actor.get('a11y_scope')]
        if len(frames) != 1 or frames[0]['bounds'] is None:
            raise RuntimeError('original accessible frame extents unavailable')
        popover = self._popover_origin(tree, window, frames[0], node)
        if popover is not None:
            left, top = popover
        else:
            x, y, width, height = frames[0]['bounds']
            for rect in (window['rect'], window.get('buffer_rect')):
                if rect is not None and (rect[2], rect[3]) == (width, height):
                    left, top = rect[0] - x, rect[1] - y
                    break
            else:
                raise RuntimeError('accessible frame is neither the window geometry nor its surface')
        web = self._web_document(tree, node)
        if web is not None:
            _, host = web
            left += host['bounds'][0]
            top += host['bounds'][1]
        return left, top

    @staticmethod
    def _popover_origin(tree, window, frame, node):
        """Output point of a popover's (0, 0) when `node` lies in one, else None.

        A GTK 4 popover is its own surface and its widgets' extents start
        at it: Connections' address popover is a [0, 0, 425, 324] panel
        under the window frame with its entry at [35, 78] (run
        46095497198), nowhere near the window's (35, 78). That surface is
        an xdg popup or, for Connections' popover, a subsurface of the
        toplevel: run 46102176916 exported no popup for it, and a nested
        WAYLAND_DEBUG trace shows get_subsurface for its 410x296 buffer.
        The compositor exports each window's placed popups and mapped
        subsurfaces; the outermost ancestor at the origin whose size is one
        popup's geometry or buffer, or one subsurface's, is the popover,
        and that rectangle's corner is its (0, 0).

        A GTK 3 menu's items do not start at such a root. System Monitor's
        context menu accessible is [98, 134, 242, 398] and its items are
        [121, 277, ...] in the same surface coordinates, while the placed
        popup is geometry [336, 186, 196, 352] with buffer [313, 165, 242,
        398] (run 47248814982): the buffer's corner minus the menu's origin
        is the toplevel surface origin. Mapping the item through the window
        geometry instead put the pointer on Set Affinity… (opening that
        dialog) whenever Change Priority was clicked. For such a tree the
        outermost ancestor that exactly fills a placed popup or subsurface
        rectangle supplies the same origin, whether its extents are
        geometry- or buffer-relative.

        A third form keeps the toplevel surface's coordinates without
        exactly filling any placed rectangle. Weather's location popover
        (run 47981407963) reports its containers at [114, 102, 402, 346]
        and [137, 123, 356, 300]: the surface origin [321, 182] carries
        their corners exactly onto the placed popup's buffer corner
        [435, 284] and geometry corner [458, 305], but each container is
        6 px shorter than its surface (the 402x352 buffer, the 356x306
        geometry), so the exact-size match misses both. An ancestor whose
        width is a placed surface's, whose height falls short of it by no
        more than that inset, and whose corner the surface origin carries
        onto the surface's corner proves the subtree shares the surface's
        coordinates; its origin is the surface origin.
        """
        surfaces = [[popup['rect'], popup.get('buffer_rect')] for popup in window.get('popups') or ()]
        surfaces += [[rect] for rect in window.get('subsurfaces') or ()]
        by_path = {tuple(row['path']): row for row in tree['nodes']}
        placements = None
        for depth in range(len(frame['path']) + 1, len(node['path']) + 1):
            ancestor = by_path.get(tuple(node['path'][:depth]))
            if ancestor is None or ancestor['bounds'] is None:
                continue
            size = tuple(ancestor['bounds'][2:])
            matches = [rect for rects in surfaces
                       for rect in [next((rect for rect in rects
                                          if rect is not None and rect[2] > 0 and rect[3] > 0
                                          and tuple(rect[2:]) == size), None)]
                       if rect is not None]
            if len(matches) > 1:
                raise RuntimeError('accessible popover matches more than one placed popup or subsurface')
            if matches:
                if ancestor['bounds'][:2] == [0, 0]:
                    return matches[0][0], matches[0][1]
                if placements is None:
                    placements = []
                placements.append((ancestor, matches[0]))
        # No accessible root at the origin: the GTK 3 menu form. The first
        # (outermost) ancestor wholly covered by its matching rectangle
        # places every item below it in that surface's coordinates.
        for ancestor, rect in placements or ():
            x, y, width, height = ancestor['bounds']
            if (node['bounds'] is not None
                    and x <= node['bounds'][0] and y <= node['bounds'][1]
                    and node['bounds'][0] + node['bounds'][2] <= x + width
                    and node['bounds'][1] + node['bounds'][3] <= y + height):
                return rect[0] - x, rect[1] - y
        # No exact-size placement either: the surface-coordinate form. The
        # surface origin is the buffer's corner (the geometry's when the
        # window exports no buffer) in the frame's coordinates.
        surface = window.get('buffer_rect') or window['rect']
        origin = (surface[0] - frame['bounds'][0], surface[1] - frame['bounds'][1])
        for depth in range(len(frame['path']) + 1, len(node['path']) + 1):
            ancestor = by_path.get(tuple(node['path'][:depth]))
            if ancestor is None or ancestor['bounds'] is None or node['bounds'] is None:
                continue
            x, y, width, height = ancestor['bounds']
            aligned = any(rect is not None and rect[2] == width and 0 <= rect[3] - height <= 8
                          and (rect[0] - x, rect[1] - y) == origin
                          for rects in surfaces for rect in rects)
            if (aligned and x <= node['bounds'][0] and y <= node['bounds'][1]
                    and node['bounds'][0] + node['bounds'][2] <= x + width
                    and node['bounds'][1] + node['bounds'][3] <= y + height):
                return origin
        return None



    def _dismiss_welcome(self):
        # The first-login welcome dialog (#1196) is a modal layer-shell
        # surface (namespace tuna-welcome) over a fresh profile: it eats
        # the Meta key and the search typing, so the overview never opens
        # and the first app of every leg times out in desktop-search
        # (run 48939053334: basic, media and web all died there with
        # completed_apps empty). Escape is the user's own dismissal, the
        # same one the welcome proof drives; the dialog's shown-version
        # key is already written, so it does not return this boot.
        def welcome_up(value):
            return any(row.get('namespace') == 'tuna-welcome'
                       for row in value.get('layers') or ())
        if not welcome_up(self.state()):
            return
        self.keys('esc')
        self.await_state('welcome-dismissed', self.state,
                         lambda value: not welcome_up(value))

    def start(self, app_id, search_name):
        if app_id not in self.inventory['apps']:
            raise ValueError('app outside actual installed native Core inventory')
        # Files also opens default handlers in legs that do not own it, and
        # every application restarts: only an owned one's first start counts.
        if self._run_began is not None and app_id in (self.assigned or ()) and app_id not in self._announced:
            self._announced += (app_id,)
            self._announce(app_id, 'started')
        self._dismiss_welcome()
        before = self.state()
        # A login opens the overview, and since #2595 Escape on the welcome
        # dialog leaves it open. Meta would close it, and the search below
        # would type into the bare desktop (run 51452332841, all five legs).
        if not before['overview_open']:
            self.keys('meta_l')
        # Overview search is an unranked substring match over name, id,
        # generic name and keywords, so a display name hits whichever entry
        # sorts first: "Document Viewer" launched the image's own Evince
        # instead of Papers (run 42374827253). The desktop id is the one
        # query only the intended entry matches; search_name stays the
        # human label recorded on the actor.
        self.type_ascii(app_id)
        self.await_state('desktop-search-' + app_id,
                         self.state, lambda value: value['overview_open'])
        self.keys('ret')
        launched = self.await_state('normal-launch-' + app_id, self.state,
                                    lambda value: not value['overview_open'] and any(
                                        row['app_id'] == app_id for row in value['windows']))
        windows = [row for row in launched['windows'] if row['app_id'] == app_id]
        focused = [row for row in windows if row['id'] == launched['focused']]
        new = [row for row in windows if row['id'] not in {old['id'] for old in before['windows']}]
        selected = focused or new or windows
        if len(selected) != 1:
            raise RuntimeError('normal desktop activation did not identify one original app window')
        actor = self.await_state('native-owner-' + app_id,
                                 lambda: self.guest('desktop', 'discover', app_id=app_id,
                                                    window_id=selected[0]['id']),
                                 lambda value: value.get('pid') is not None)
        actor['search_name'] = search_name
        self._actors[app_id] = actor
        self.retain('desktop-launch-' + app_id, {'before': before, 'actor': actor,
                                                'normal_desktop_input': True})
        self.observe('launched-' + app_id, actor)
        return actor


    @staticmethod
    def _matches(tree, name, role=None, actionable=False):
        return [node for node in tree['nodes'] if node['showing'] and node['name'] == name
                and (role is None or node['role'] == role)
                and (not actionable or (node['sensitive'] and node['role'] != 'label'))]

    def _node(self, actor, name, role=None, actionable=False):
        tree = self.tree(actor)
        matches = self._matches(tree, name, role, actionable)
        if len(matches) != 1:
            self.retain('ambiguous-control', {'actor': actor, 'name': name, 'role': role,
                                              'matches': matches, 'tree': tree})
            raise RuntimeError('actual accessible control not unique')
        return tree, matches[0]

    def press(self, actor, name, role=None):
        tree, node = self._node(actor, name, role, actionable=True)
        return self.press_observed(actor, tree, node)

    def press_observed(self, actor, tree, node):
        """Press `node` of an observation already taken, without a new read.

        A read of the shell while its consent prompt is up can fail (runs
        46173659269, 46196257385: the tree right after the observed prompt
        exited 1), so the prompt's own observation supplies the control.
        """
        if node not in self._matches(tree, node['name'], node['role'], actionable=True):
            raise RuntimeError('observed control is not a live actionable node of its observation')
        result = self.guest('desktop', 'press', actor=actor, path=node['path'])
        self.retain('native-action', {'actor': actor, 'before': tree, 'node': node,
                                      'result': result, 'action_not_replayed': True})
        return result

    def click(self, actor, name, role=None):
        tree, node = self._node(actor, name, role, actionable=True)
        return self._point(actor, tree, node, 0.5, 0.5)

    def click_revealed(self, actor, name, role=None):
        """Click a control after scrolling it into its pane's view, as a user does.

        A scrolled pane maps all its content, so a row below the visible
        part reads as showing and sensitive while no pointer reaches it.
        Some rows also offer no accessible action of their own: Calendar's
        Delete Event is an AdwButtonRow (gcal-event-editor-dialog.blp),
        a GtkListBoxRow, which GTK gives only the widget's muxer actions
        (gtkatspiaction.c gtk_atspi_get_action_vtable), and its press failed
        in run 46285973263 with the row at y 749-793 under an editor pane
        ending at 742. The wheel over the pane brings the control in, a few
        notches per read, and the pointer then clicks it, which activates
        the row (row-activated → AdwButtonRow::activated).
        """
        def revealed(tree):
            matches = self._matches(tree, name, role, actionable=True)
            if len(matches) != 1:
                return False
            node = matches[0]
            if self._in_viewport(tree, node):
                return True
            panes = [other for other in tree['nodes'] if other.get('role') == 'scroll pane' and other.get('bounds')
                     and len(other['path']) < len(node['path']) and node['path'][:len(other['path'])] == other['path']]
            pane = max(panes, key=lambda other: len(other['path']))
            middle = node['bounds'][1] + node['bounds'][3] / 2
            button = 'wheel-up' if middle < pane['bounds'][1] else 'wheel-down'
            self.wheel(actor, tree, pane, button)
            return False
        self.await_state('control-revealed', lambda: self.tree(actor), revealed, timeout=30)
        return self.click(actor, name, role)

    def click_path(self, actor, path):
        return self.click_at(actor, path, 0.5, 0.5)

    def click_at(self, actor, path, x_fraction, y_fraction, button='left'):
        if not (0 < x_fraction < 1 and 0 < y_fraction < 1):
            raise ValueError('actual point must lie strictly inside the observed widget')
        tree = self.tree(actor)
        found = [node for node in tree['nodes'] if node['path'] == list(path)]
        if len(found) != 1 or not found[0]['showing'] or not found[0]['sensitive']:
            raise PointerTargetGone('actual pointer target no longer showing/sensitive')
        return self._point(actor, tree, found[0], x_fraction, y_fraction, button)

    def _move_to(self, actor, tree, node, fx, fy):
        bounds = node['bounds']
        if bounds is None or bounds[2] <= 0 or bounds[3] <= 0:
            raise RuntimeError('actual accessible pointer rectangle unavailable')
        if actor.get('kind') == 'shell':
            origin = self.guest('desktop', 'shell-origin', actor=actor, path=node['path'])
            x, y = origin['x'] + bounds[0] + bounds[2] * fx, origin['y'] + bounds[1] + bounds[3] * fy
        else:
            left, top = self._extents_origin(actor, tree, node)
            x = left + bounds[0] + bounds[2] * fx
            y = top + bounds[1] + bounds[3] * fy
        return self._pointer_to(x, y)

    def _pointer_to(self, x, y):
        """Move the real pointer to the output's logical point (x, y)."""
        x, y = int(x * self.scale), int(y * self.scale)
        if not (0 <= x < self.width and 0 <= y < self.height):
            raise RuntimeError('actual native pointer point outside admitted output')
        selected = self._select_mouse(self.qmp, False)
        self.qmp.cmd('input-send-event', events=[
            {'type': 'abs', 'data': {'axis': 'x', 'value': round(x * 32767 / (self.width - 1))}},
            {'type': 'abs', 'data': {'axis': 'y', 'value': round(y * 32767 / (self.height - 1))}}])
        return x, y, selected

    def _point(self, actor, tree, node, fx, fy, button='left'):
        # QMP InputButton: 'right' is the secondary button that opens
        # context menus (GDK_BUTTON_SECONDARY).
        if button not in ('left', 'right'):
            raise ValueError('unsupported actual pointer button')
        x, y, selected = self._move_to(actor, tree, node, fx, fy)
        # Separate transactions avoid the observed PS/2/tablet old-position race.
        time.sleep(0.08)
        self.qmp.cmd('input-send-event', events=[{'type': 'btn', 'data': {'down': True, 'button': button}}])
        time.sleep(0.08)
        self.qmp.cmd('input-send-event', events=[{'type': 'btn', 'data': {'down': False, 'button': button}}])
        return {'actor': actor, 'node': node, 'point': [x, y], 'mouse': selected, 'button': button}

    def rest_pointer(self, actor, tree, node):
        """Move the real pointer onto an observed widget's center, unpressed."""
        x, y, selected = self._move_to(actor, tree, node, 0.5, 0.5)
        return {'actor': actor, 'node': node, 'point': [x, y], 'mouse': selected}

    def wheel(self, actor, tree, node, button):
        """Turn the wheel three notches with the pointer resting on `node`."""
        self.rest_pointer(actor, tree, node)
        for _ in range(3):
            time.sleep(0.08)
            self.qmp.cmd('input-send-event', events=[{'type': 'btn', 'data': {'down': True, 'button': button}}])
            self.qmp.cmd('input-send-event', events=[{'type': 'btn', 'data': {'down': False, 'button': button}}])

    def cross_into(self, actor, tree, outside, inside):
        """Move the real pointer onto `outside`, then into `inside`.

        A toolkit merges motions it reads together (GTK 3 motion
        compression), which would skip `outside` and with it the crossing.
        The pointer stays on `outside` until a read of the app reports it
        there, so `inside` receives a real enter.
        """
        self.rest_pointer(actor, tree, outside)
        self.await_state('pointer-outside', lambda: self.tree(actor),
                         lambda value: self._pointer_rests_on(actor, value, outside))
        return self.rest_pointer(actor, tree, inside)

    def _pointer_rests_on(self, actor, tree, node):
        """Whether the compositor's own pointer lies inside an observed widget."""
        position, bounds = tree['state'].get('pointer_position'), node['bounds']
        if position is None or bounds is None:
            return False
        origin = self._extents_origin(actor, tree, node)
        left, top = origin[0] + bounds[0], origin[1] + bounds[1]
        return left <= position[0] < left + bounds[2] and top <= position[1] < top + bounds[3]

    def _clear_web_field(self, actor, tree, path):
        """Move a pointer resting on a web page's entry off it, unpressed.

        The compositor draws the pointer into the frame. GTK hides it from a
        field being typed into, WebKit does not: with the I-beam left on
        Epiphany's entry by the #1288 click, its lower serif can share the
        composition underline's row, which then no longer reads as an
        underline, and the whole entry goes to OCR (#2626).
        """
        node = next(node for node in tree['nodes'] if node['path'] == path)
        if self._web_document(tree, node) is None or not self._pointer_rests_on(actor, tree, node):
            return
        left, top = self._extents_origin(actor, tree, node)
        x, y, width, _ = node['bounds']
        # Above, as the candidate popup opens below; 48 px, twice the default
        # cursor size, keeps the whole pointer image off the field.
        self._pointer_to(left + x + width / 2, top + y - 48)
        self.await_state('pointer-off-ime-field', lambda: self.tree(actor),
                         lambda value: any(row['path'] == path and row['focused']
                                           and not self._pointer_rests_on(actor, value, row)
                                           for row in value['nodes']))

    def _field_pixels(self, actor, tree, node):
        if node['bounds'] is None:
            raise RuntimeError('original actual editable field has no bounds')
        origin_x, origin_y = self._extents_origin(actor, tree, node)
        x, y, width, height = node['bounds']
        # GTK 4 counts a centred entry's margin twice in the extents of the
        # GtkText inside it: in the Save dialog's choices bar the field read
        # 17 px below where it was drawn (run 52903984024). A child the size
        # of its parent can only be drawn where its parent is.
        parent = [row['bounds'] for row in tree['nodes'] if row.get('path') == node.get('path', [])[:-1]]
        if (len(parent) == 1 and parent[0] is not None and parent[0] != node['bounds']
                and (parent[0][0], parent[0][2], parent[0][3]) == (x, width, height)
                and self._web_document(tree, node) is None):
            y = parent[0][1]
        left = math.floor((origin_x + x) * self.scale)
        top = math.floor((origin_y + y) * self.scale)
        right = math.ceil((origin_x + x + width) * self.scale)
        bottom = math.ceil((origin_y + y + height) * self.scale)
        if not (0 <= left < right <= self.width and 0 <= top < bottom <= self.height):
            raise RuntimeError('original actual editable field is clipped outside the output')
        return left, top, right - left, bottom - top

    def replace(self, actor, name, text, role='text'):
        self.click(actor, name, role)
        self.keys('ctrl', 'a')
        self.type_ascii(text)
        return self.await_state('focused-exact-edit', lambda: self.tree(actor),
                                lambda value: any(node['focused'] and node['text'] == text
                                                  for node in value['nodes']))

    def text(self, actor, name=None, role=None):
        tree = self.tree(actor)
        nodes = [node for node in tree['nodes'] if node['showing'] and node['text'] is not None
                 and (name is None or node['name'] == name) and (role is None or node['role'] == role)]
        if len(nodes) != 1:
            raise RuntimeError('actual accessible text not unique')
        return nodes[0]['text']

    def select(self, actor):
        state = self.state()
        window = self._window(actor, state)
        if state['focused'] == actor['window_id'] and not any(
                row['window_id'] == actor['window_id'] and row['actual_keyboard_focus'] is True
                for row in state['native_keyboard_windows']):
            # Marker/seat split: the marker can restore (post-unlock it
            # does) while seat keyboard focus stays nowhere, and every
            # focus-pinned observation then fails. Step away so the
            # cycle below restores both through the validated
            # switcher; switcher-consumed keys never reach client
            # emission counters.
            self.keys('alt', 'tab')
            state = self.state()
        if state['focused'] != actor['window_id']:
            x, y, width, height = window['rect']
            if width <= 0 or height <= 0:
                raise RuntimeError('original app is not visibly selectable')
            # A tapped Alt+Tab only alternates between the two most recent
            # apps (altTab.js: releasing Alt selects the entry Tab reached),
            # so run 46295257436 never reached Settings behind Weather and
            # Maps. Each attempt holds Alt and steps one entry further.
            for steps in range(1, len(state['windows']) + 1):
                self._switch(steps)
                state = self.state()
                if state['focused'] == actor['window_id']:
                    break
            else:
                raise RuntimeError('actual switcher did not restore original app focus')
        # The selected app must stay observable, but one walk can fail
        # while its tree churns: the just-restarted Epiphany's first walk
        # exited nonzero while its page loaded (run 46118838058). Only the
        # node count is retained; tree() already keeps each full walk.
        self.await_state('selected-app-observable', lambda: {'nodes': len(self.tree(actor)['nodes'])},
                         lambda value: value['nodes'] > 0)
        return state

    def _switch(self, steps):
        """Hold Alt, press Tab `steps` times, release Alt."""
        self.state()
        def key(name, down):
            self.qmp.cmd('input-send-event', events=[{'type': 'key', 'data': {
                'down': down, 'key': {'type': 'qcode', 'data': name}}}])
            time.sleep(0.05)
        key('alt', True)
        try:
            for _ in range(steps):
                key('tab', True)
                key('tab', False)
        finally:
            key('alt', False)

    def clipboard(self, mime='text/plain;charset=utf-8'):
        return self.guest('desktop', 'clipboard', mime=mime)

    def file_picker(self, actor):
        return self.await_state('original-native-file-picker',
                                lambda: self.guest('desktop', 'picker', actor=actor),
                                lambda value: value.get('pid') is not None)

    def enter_location(self, window, directory, label='picker-exact-directory-location'):
        """Open a directory through a native Files-style location entry.

        The entry is a GtkEntryCompletion. Typing `<dir>/` pops that
        directory's children up in a list below it, the list selects whichever
        row the pointer rests on (hover selection), and Return with a selected
        row replaces the text with that row and is consumed: the entry never
        activates. The pointer stayed where the previous chooser's file cell
        was clicked, inside that list, so Return turned `<fixture>/` into
        `<fixture>/web/` and opened nothing: Papers' chooser kept its empty
        start folder (runs 42384050579, 42390576348, 42395487640: Folder is
        Empty), and Loupe's later choosers passed only because they already
        started in the fixture. Rest the pointer on the entry, count only
        reads the compositor reports it there, and require Return to close
        the entry.

        A directory with one child instead completes inline as a selected
        suffix: remove it and accept only text that stays exact across
        consecutive reads.
        """
        expected = str(directory).rstrip('/') + '/'
        self.keys('ctrl', 'l')
        self.type_ascii(expected)
        def typed(value):
            return [node for node in value['nodes'] if node['focused']
                    and isinstance(node['text'], str) and node['text'].startswith(expected)]
        entry = self.await_state(label + '-entry', lambda: self.tree(window),
                                 lambda value: len(typed(value)) == 1)
        self.rest_pointer(window, entry, typed(entry)[0])
        exact = [0]
        def location_settled(value):
            nodes = typed(value)
            texts = [node['text'] for node in nodes]
            if texts == [expected] and self._pointer_rests_on(window, value, nodes[0]):
                exact[0] += 1
            else:
                exact[0] = 0
                if texts and texts != [expected]:
                    self.keys('delete')
            return exact[0] >= 3
        self.await_state(label, lambda: self.tree(window), location_settled, timeout=30)
        self.keys('ret')
        self.await_state(label + '-return-closed-entry', lambda: self.tree(window),
                         lambda value: not typed(value))

    def _prepare_picker(self, actor, path, save=False):
        if not str(path).startswith(self.fixture + '/'):
            raise ValueError('normal picker must select owned actual fixture content')
        relative = str(Path(path).relative_to(self.fixture))
        info = self.guest('desktop', 'files', paths=[relative])['files'][0]
        directory = bool(info.get('directory'))
        if not save and not info['exists']:
            raise ValueError('real Open content must exist before the caller operation')
        target = Path(path) if directory else Path(path).parent
        picker = self.file_picker(actor)
        self.enter_location(picker, target)
        if save:
            # Nautilus 51's chooser shows the save name as an "Edit File Name"
            # button and its "File Name" entry only transiently: the entry
            # hides once focus leaves it (on_filename_entry_focus_leave), and
            # the location entry above just took focus (run 46155322618: no
            # "File Name" text left). Ctrl+E is the chooser's own binding
            # back into the entry (chooser.focus-entry).
            self.keys('ctrl', 'e')
            self.await_state('picker-filename-entry', lambda: self.tree(picker),
                             lambda value: any(node['showing'] and node['role'] == 'text'
                                               and node['name'] == 'File Name' for node in value['nodes']))
            self.replace(picker, 'File Name', Path(path).name)
        elif not directory:
            basename = Path(path).name
            def cells(value):
                return [node for node in value['nodes'] if node['showing'] and node['role'] == 'table cell'
                        and node['name'] in (basename, basename + '. File')]
            def revealed(value):
                # The chooser's grid builds cells only for the rows it has
                # room for: Decibels' chooser showed twelve of the media
                # folder's recordings and never tone.ogg below them (run
                # 46095497198). Scroll the view, as a user would, by less
                # than its height per read until the cell's center is in it.
                views = [node for node in value['nodes'] if node['showing'] and node['role'] == 'table'
                         and node['name'] == 'Content View' and node['bounds'] is not None]
                found = cells(value)
                if len(views) != 1:
                    return bool(found)
                top, height = views[0]['bounds'][1], views[0]['bounds'][3]
                if len(found) == 1 and found[0]['bounds'] is not None:
                    middle = found[0]['bounds'][1] + found[0]['bounds'][3] / 2
                    if top <= middle < top + height:
                        return True
                    button = 'wheel-up' if middle < top else 'wheel-down'
                elif found:
                    return True
                else:
                    button = 'wheel-down'
                self.rest_pointer(picker, value, views[0])
                for _ in range(3):
                    time.sleep(0.08)
                    self.qmp.cmd('input-send-event', events=[{'type': 'btn', 'data': {'down': True, 'button': button}}])
                    self.qmp.cmd('input-send-event', events=[{'type': 'btn', 'data': {'down': False, 'button': button}}])
                return False
            try:
                tree = self.await_state('picker-actual-content-cell', lambda: self.tree(picker),
                                        revealed, timeout=30)
            except TimeoutError:
                self._picker_listing_diagnostic(picker)
                raise
            found = cells(tree)
            if len(found) != 1:
                raise RuntimeError('actual native chooser content cell not unique')
            self.click_path(picker, found[0]['path'])
            # The grid rebinds its cell widgets as it scrolls, so the chosen
            # file keeps its name, not its accessible path (run 46102176916:
            # tone.ogg selected and focused under a new path).
            self.await_state('picker-actual-selected-content', lambda: self.tree(picker),
                             lambda value: [node['name'] for node in cells(value) if node['selected']]
                             == [found[0]['name']])
        return picker

    def _picker_listing_diagnostic(self, picker):
        """Ground truth for a chooser that lists no content cell.

        An empty listing is ambiguous between a wrong folder and the app's
        own filter hiding the file (run 42390576348: Papers' chooser read
        Folder is Empty). Retain the pixels, then the filter menu's options
        and its pixels. The chooser's other named toggles are not filters:
        run 42395487640 retained `Show Options` beside `All Documents`, so
        the menu was never opened. Best effort only: the original timeout
        still fails.
        """
        try:
            self.observe('picker-content-cell-missing', picker)
            tree = self.tree(picker)
            filters = [node for node in tree['nodes'] if node['showing'] and node['role'] == 'toggle button'
                       and node['sensitive'] and node['name'] not in (
                           '', 'Search Current Folder', 'View Options', 'Search Everywhere',
                           'Show Options', 'Current Folder Menu')]
            self.retain('picker-filter-candidates', {'candidates': filters})
            if len(filters) == 1:
                self.click_path(picker, filters[0]['path'])
                self.retain('picker-filter-options', self.tree(picker))
                self.observe('picker-filter-options-open', picker)
                self.keys('esc')
        except Exception as error:
            self.retain('picker-diagnostic-error', {'error_type': type(error).__name__})

    def _accept_picker(self, actor, picker, path, save):
        if not save:
            # The ordinary keyboard accept gesture for an open dialog is
            # Return on the focused file cell (row activation opens the
            # selection); this file chooser offers no default button, so
            # there is no locale-independent default control to press.
            # Dismissal plus caller focus proves the acceptance.
            self.keys('ret')
            self.await_state('picker-caller-focus-restored', self.state,
                             lambda value: value['focused'] == actor['window_id']
                             and not any(row['id'] == picker['window_id'] for row in value['windows']))
            return {'picker': picker, 'path': str(path), 'save': save,
                    'accepted_via': 'keyboard-row-activation',
                    'caller': self.tree(actor), 'consent': 'actual-native-accept'}
        # GTK 4 exports no AT-SPI IS_DEFAULT state (gtkatspicontext.c maps
        # none), so the chooser's default Save button is never observable as
        # the default. Its File Name entry activates that default
        # (activates-default: true, default-widget: accept_button), so Return
        # in the focused, exact name is the ordinary keyboard accept.
        name = Path(path).name
        def focused_name(value):
            return [node for node in value['nodes'] if node['showing'] and node['focused']
                    and node['role'] == 'text' and node['name'] == 'File Name' and node['text'] == name]
        tree = self.await_state('picker-focused-save-name', lambda: self.tree(picker),
                                lambda value: len(focused_name(value)) == 1)
        entry = focused_name(tree)[0]
        self.keys('ret')
        self.await_state('picker-caller-focus-restored', self.state,
                         lambda value: value['focused'] == actor['window_id']
                         and not any(row['id'] == picker['window_id'] for row in value['windows']))
        return {'picker': picker, 'path': str(path), 'save': save,
                'accepted_via': 'keyboard-name-entry-activates-default', 'accepted_name_entry': entry,
                'caller': self.tree(actor), 'consent': 'actual-native-accept'}

    def _choose(self, actor, path, save=False):
        picker = self._prepare_picker(actor, path, save)
        return self._accept_picker(actor, picker, path, save)

    def choose_file(self, actor, path, cancel_first=False):
        if cancel_first:
            raise ValueError('already-open chooser cancel must be reopened by its actual domain control')
        return self._choose(actor, path)

    def open_file(self, actor, path, cancel_first=True):
        self.select(actor)
        before = self.observe('before-native-open', actor)
        cancelled = None
        if cancel_first:
            self.keys('ctrl', 'o')
            picker = self._prepare_picker(actor, path)
            cancelled = self.observe('native-open-selected-before-cancel', picker)
            self.press(picker, 'Close')
            self.await_state('open-cancel-original-caller', self.state,
                             lambda value: value['focused'] == actor['window_id'])
            self.observe('native-open-cancelled', actor)
        self.keys('ctrl', 'o')
        return {'before': before, 'cancel_tested': cancel_first, 'cancelled_selection': cancelled,
                'accepted': self._choose(actor, path)}

    def save_file(self, actor, path, cancel_first=True, ime=False):
        self.select(actor)
        relative = str(Path(path).relative_to(self.fixture))
        before = self.guest('desktop', 'files', paths=[relative])
        if before['files'][0]['exists']:
            raise ValueError('new Save destination required for no-output cancel control')
        portal_ime = None
        cancelled = None
        if cancel_first:
            self.keys('ctrl', 's')
            picker = self._prepare_picker(actor, path, save=True)
            if ime:
                _, field = self._node(picker, 'File Name', 'text')
                portal_ime = self.ime(picker, field['name'], field_path=field['path'])
            cancelled = self.observe('native-save-selected-before-cancel', picker)
            self.press(picker, 'Close')
            actual = self.guest('desktop', 'files', paths=[relative])
            if actual != before:
                raise RuntimeError('Save cancellation created/modified destination')
        self.keys('ctrl', 's')
        return {'cancel_tested': cancel_first, 'before': before, 'cancelled_selection': cancelled,
                'portal_ime': portal_ime, 'accepted': self._choose(actor, path, save=True)}

    def portal(self, actor, interface='Camera', response='deny', **options):
        if interface == 'FileChooser':
            if response != 'accept' or not options.get('save') or 'path' not in options:
                raise ValueError('explicit already-open native Save picker acceptance required')
            return self._choose(actor, options['path'], save=True)
        if interface != 'Camera' or response not in ('deny', 'grant'):
            raise ValueError('unknown actual portal UI control')
        dialog = self.guest('desktop', 'portal', actor=actor, interface=interface)
        before = self.observe('camera-consent-original-provider', dialog)
        # Runa's labels for a question without its own (runa/src/access.rs), which are also
        # xdg-desktop-portal-gtk's (access.c handle_access_dialog), as run 46251591807's Camera
        # prompt showed. Runa's buttons count only once the question has been seen for a second.
        time.sleep(2)
        self.press(dialog, 'Deny Access' if response == 'deny' else 'Grant Access')
        after = self.await_state('camera-native-consent-completed', self.state,
                                 lambda value: value['focused'] == actor['window_id'])
        actual_response = self.await_state('original-camera-request-response',
            lambda: self.guest('desktop', 'camera-response', actor=actor,
                              request_path=dialog['backend_request']['body'][0]),
            lambda value: value.get('ready') is True)
        if (actual_response['response_code'] == 0) != (response == 'grant'):
            raise RuntimeError('real Camera Request response differs from actual native consent choice')
        return {'requester': actor, 'provider': dialog, 'response': response,
                'before': before, 'after': after, 'actual_request_response': actual_response,
                'permission_store': self.guest('desktop', 'camera-permission', actor=actor)}

    def open_default(self, path, attention=None):
        """Open `path` from Files with its default handler.

        `attention`, the handler's app name, says the handler is already
        running and is refused focus for the window it presents: it must
        demand attention, and its notification is activated (`attention`).
        """
        default = self.guest('desktop', 'default-handler', path=str(path))
        files = self.start('org.gnome.Nautilus', 'Files')
        self.enter_location(files, Path(path).parent, label='files-exact-directory-location')
        basename = Path(path).name
        # Nautilus exposes file cells as "<name>. File" (directories as
        # "<name>. Folder"); the bare name alone never matches. Same
        # spellings as the data-profile Files cell lookup.
        spellings = (basename, basename + '. File', basename + '. Folder')
        def shown(value):
            return any(node['showing'] and node['name'] in spellings and self._in_viewport(value, node)
                       for node in value['nodes'])
        # The grid exposes only the cells it has realized, and Files keeps
        # a folder scrolled to its last selection: tone.ogg's rows showed
        # while moving-control.webm sorted above them (run 46196257385). As a
        # keyboard user does, Home goes to the first file and Page Down pages
        # on, one page per read that still lacks it.
        paging = iter([('home',)] + [('pgdn',)] * 24)
        def read():
            value = self.tree(files)
            loaded = any(node['showing'] and node['role'] in ('table cell', 'list item', 'icon')
                         and node['name'].endswith(('. File', '. Folder')) for node in value['nodes'])
            if loaded and not shown(value):
                step = next(paging, None)
                if step is not None:
                    self.keys(*step)
            return value
        tree = self.await_state('default-file-visible', read, shown, timeout=30)
        cells = [node for node in tree['nodes'] if node['showing'] and node['name'] in spellings
                 and node['role'] in ('table cell', 'list item', 'icon') and self._in_viewport(tree, node)]
        if len(cells) != 1:
            raise RuntimeError('actual Files default-handler selected cell not unique')
        self.click_path(files, cells[0]['path'])
        self.await_state('default-file-selected', lambda: self.tree(files),
                         lambda value: any(node['path'] == cells[0]['path'] and node['selected']
                                           for node in value['nodes']))
        self.keys('ret')
        target_id = default['default_handler'].removesuffix('.desktop')
        demanded = None
        if attention is not None:
            demanded = self.attention(self._actors[target_id], attention, files)
        target = self.await_state('actual-default-consumer',
                                 lambda: self.guest('desktop', 'discover', app_id=target_id),
                                 lambda value: value.get('pid') is not None)
        target['search_name'] = self._actors.get(target_id, {}).get('search_name')
        self._actors[target_id] = target
        return default | {'actor': target, 'attention': demanded,
                          'navigation': self.observe('files-default-open', target)}

    def attention(self, actor, app_name, front):
        """Activate the notification of `actor`'s window refused focus.

        mutter 51 `meta-wayland-activation.c` `maybe_activate`: a token
        failing `token_can_activate` leaves focus where it is (`front`'s
        window) and flags the window (`meta_window_set_demands_attention`);
        gnome-shell's `windowAttentionHandler.js` posts a notification
        titled with the app's name, body `_('“%s” is ready')` with the
        window title, whose activation focuses the window
        (`Main.activateWindow`) and withdraws it. The banner goes four
        seconds after it is shown to an active user unless the pointer is
        on it (messageTray.js `_updateState`; Tuna's notify.rs), so the
        pointer goes onto the banner layer as soon as it maps, as a user
        reaching for it, and the shell's accessible tree is read under it.
        A pointer already there as it drops in does not hold it, so the
        pointer comes from below it.
        """
        window_id = actor['window_id']
        def demanding(state):
            rows = [row for row in state['windows'] if row['id'] == window_id]
            return (len(rows) == 1 and rows[0].get('demands_attention') is True
                    and any(layer['namespace'] == 'tuna-shell-banners' for layer in state['layers']))
        refused = self.await_state('attention-demanded', self.state, demanding)
        if refused['focused'] != front['window_id']:
            raise RuntimeError(app_name + ' took focus from ' + front['search_name']
                               + ', which GNOME 51 refuses it')
        # The banner slides in (messageTray.js ANIMATION_TIME, 200 ms)
        # before it takes the pointer.
        time.sleep(0.5)
        layers = [layer['rect'] for layer in self.state()['layers'] if layer['namespace'] == 'tuna-shell-banners']
        if len(layers) != 1:
            raise RuntimeError('the shell banner left before the pointer reached it')
        x, y, width, height = layers[0]
        self._pointer_to(x + width / 2, y + height + 24)
        time.sleep(0.1)
        held = self._pointer_to(x + width / 2, y + height / 2)
        # The compositor state carries no titles; GTK names the window's
        # accessible frame with its title (gtk_window_set_title).
        frames = [node for node in self.tree(actor)['nodes'] if node['object_path'] == actor.get('a11y_scope')]
        if len(frames) != 1 or not frames[0]['name']:
            raise RuntimeError(app_name + ' window title unavailable from its accessible frame')
        body = '\u201c' + frames[0]['name'] + '\u201d is ready'
        shell = self.shell_actor()
        def banner(tree):
            shown = [node for node in tree['nodes'] if node['showing'] and any(
                row['role'] == 'frame' and row['name'] == 'Notifications' for row in node['ancestors'])]
            return (sum(node['name'] == body and node['role'] == 'label' for node in shown) == 1
                    and any(node['name'] == app_name for node in shown))
        tree = self.await_state('attention-banner', lambda: self.tree(shell), banner)
        frame = self.out / f'{self._sequence + 1:05d}-attention-banner.png'
        self.qmp.frame(str(frame))
        node = next(node for node in tree['nodes'] if node['showing'] and node['name'] == body
                    and node['role'] == 'label' and any(row['name'] == 'Notifications' for row in node['ancestors']))
        click = self._point(shell, tree, node, 0.5, 0.5)
        focused = self.await_state('attention-activated', self.state, lambda state: (
            state['focused'] == window_id and self._window(actor, state).get('demands_attention') is False))
        withdrawn = self.await_state('attention-withdrawn', lambda: self.tree(shell),
                                     lambda tree: not any(node['showing'] and node['name'] == body
                                                          for node in tree['nodes']))
        return {'refused': refused, 'pointer_on_banner': held, 'banner': tree, 'banner_frame': str(frame),
                'body': body, 'app_name': app_name, 'click': click, 'focused': focused,
                'withdrawn': withdrawn}

    @staticmethod
    def _in_viewport(tree, node):
        """Whether `node`'s centre lies inside its nearest scroll pane.

        A list or grid realizes cells past its viewport, and they read as
        showing (run 46210964336: moving-control.webm's cell spanned y
        520-670 under a pane ending at 550; the click at its centre missed
        it and the selection stayed where it was).
        """
        path, bounds = node['path'], node.get('bounds')
        panes = [other for other in tree['nodes'] if other.get('role') == 'scroll pane' and other.get('bounds')
                 and len(other['path']) < len(path) and path[:len(other['path'])] == other['path']]
        if not panes or not bounds:
            return True
        x, y, width, height = max(panes, key=lambda pane: len(pane['path']))['bounds']
        centre_x, centre_y = bounds[0] + bounds[2] / 2, bounds[1] + bounds[3] / 2
        return x <= centre_x < x + width and y <= centre_y < y + height

    def close(self, actor):
        self.select(actor)
        self.keys('alt', 'f4')
        return self.await_state('actual-window-closed', self.state,
                                lambda value: not any(row['id'] == actor['window_id']
                                                      for row in value['windows']))

    def dismiss_transient(self, actor, dismiss):
        """Run `dismiss` on a transient dialog actor; return its parent window's actor.

        start() binds the focused window, and Connections opens over its
        main window a transient welcome dialog, which takes focus. No Thanks
        closed it, its accessible frame departed with it, and every tree
        read scoped to that frame failed (run 45936499585). The same
        process is rebound to the window the dialog was transient for.
        """
        parent = self._window(actor, self.state())['parent_window_id']
        if parent is None:
            raise RuntimeError('original actor window is not a transient dialog')
        dismiss()
        self.await_state('transient-dismissed-' + actor['id'], self.state,
                         lambda value: not any(row['id'] == actor['window_id'] for row in value['windows'])
                         and any(row['id'] == parent for row in value['windows']))
        replacement = self.await_state('native-owner-' + actor['id'],
                                       lambda: self.guest('desktop', 'discover', app_id=actor['id'],
                                                          window_id=parent),
                                       lambda value: value.get('pid') is not None)
        if (replacement['pid'], replacement['start_ticks']) != (actor['pid'], actor['start_ticks']):
            raise RuntimeError('dismissing a transient dialog changed the original app process')
        replacement['search_name'] = actor.get('search_name')
        self._actors[actor['id']] = replacement
        self.select(replacement)
        return replacement

    def transient(self, actor, label):
        """Bind the original app's own window parented to `actor`'s window.

        A GTK 3 modal dialog, such as Connections' authentication window
        (dialogs.vala: set_transient_for the main window), is its own
        toplevel outside the parent's accessibility frame, so reads scoped to
        the parent never see its fields. The compositor's parent link and the
        same app process identify it.
        """
        def children(value):
            return [row for row in value['windows'] if row['parent_window_id'] == actor['window_id']
                    and row['app_id'] == actor['id']]
        state = self.await_state(label, self.state, lambda value: len(children(value)) == 1)
        window = children(state)[0]
        dialog = self.await_state('native-owner-' + label,
                                  lambda: self.guest('desktop', 'discover', app_id=actor['id'],
                                                     window_id=window['id']),
                                  lambda value: value.get('pid') is not None)
        if (dialog['pid'], dialog['start_ticks']) != (actor['pid'], actor['start_ticks']):
            raise RuntimeError('transient dialog is not owned by the original app process')
        dialog['search_name'] = actor.get('search_name')
        return dialog

    def retire_frontends(self):
        """Failure cleanup only; never an operation, close or persistence receipt."""
        return self.guest('desktop', 'retire-frontends', actors=list(self._actors.values()))

    def restart(self, actor, search_name):
        self.select(actor)
        if actor['id'] == 'org.gnome.Console':
            tabs = [node for node in self.tree(actor)['nodes']
                    if node['showing'] and node['role'] == 'page tab']
            if len(tabs) > 1:
                raise RuntimeError('Console restart requires the original sole owned terminal tab')
            self.keys('ctrl', 'shift', 'w')
        elif actor['id'] == 'org.gnome.Connections':
            # A connected display holds keyboard focus, and gtk-vnc's
            # display takes every key for the server before the window's
            # Ctrl+Q handler, which runs after it (window.ui key-press-event
            # after="yes" → window.vala on_key_pressed): in run 46227664534
            # Connections outlived Ctrl+Q by 30 s with its display focused. A
            # user goes back to the collection first (topbar.vala
            # back_button_clicked → show_collection_view).
            if any(node['showing'] and node['name'] == 'Go Back' for node in self.tree(actor)['nodes']):
                self.click(actor, 'Go Back')
                self.await_state('connections-collection-shown', lambda: self.tree(actor),
                                 lambda value: not any(node['showing'] and node['role'] == 'drawing area'
                                                       for node in value['nodes']))
            self.keys('ctrl', 'q')
        elif actor['id'] == 'org.gnome.Yelp':
            # Yelp has no quit accelerator: yelp-application.c binds only
            # win.yelp-window-close to Ctrl+W, and the process exits 5 s
            # (inactivity-timeout) after its last window. In run 51925733203
            # Ctrl+Q did nothing. The installed help: handler had opened a
            # second window, so each one is closed in turn.
            window = actor
            while True:
                self.keys('ctrl', 'w')
                state = self.await_state(
                    'yelp-window-closed', self.state,
                    lambda value: not any(row['id'] == window['window_id'] for row in value['windows']))
                remaining = [row['id'] for row in state['windows'] if row['app_id'] == actor['id']]
                if not remaining:
                    break
                window = self.await_state('native-owner-yelp-window',
                                          lambda: self.guest('desktop', 'discover', app_id=actor['id'],
                                                             window_id=remaining[0]),
                                          lambda value: value.get('pid') is not None)
                if (window['pid'], window['start_ticks']) != (actor['pid'], actor['start_ticks']):
                    raise RuntimeError('another Help window is not owned by the original app process')
                self.select(window)
        else:
            self.keys('ctrl', 'q')
        if actor['id'] in ('org.gnome.Calendar', 'org.gnome.Software'):
            # D-Bus activation runs Calendar and Software as services that
            # outlive Quit: Calendar's stays 3 minutes after Quit destroys
            # its window (gcal-application.c: inactivity timeout
            # 3 * 60 * 1000, gcal_application_quit), and Software's quit
            # action only hides a service's window (gs-application.c
            # quit_activated). Each one's own --quit ends that instance
            # (native.py quit-service).
            label = actor['id'].rsplit('.', 1)[1].lower()
            self.await_state(label + '-window-closed', self.state,
                             lambda value: not any(row['id'] == actor['window_id'] for row in value['windows']))
            self.retain(label + '-service-quit', self.guest('desktop', 'quit-service', actor=actor))
        # A D-Bus-activated GApplication outlives its last window by its
        # inactivity timeout: Nautilus' is 12 s (nautilus-application.c),
        # and run 46102176916 polled it for only 10 s after the unmap.
        self.await_state('actual-frontend-departed',
                         lambda: self.guest('desktop', 'departed', actor=actor),
                         lambda value: value['original_process_departed'], timeout=30)
        replacement = self.start(actor['id'], search_name)
        if (replacement['pid'], replacement['start_ticks']) == (actor['pid'], actor['start_ticks']):
            raise RuntimeError('restart reused original frontend process')
        for key in ('exe', 'exe_sha256', 'package', 'version', 'desktop_sha256'):
            if replacement[key] != actor[key]:
                raise RuntimeError('normal frontend restart changed installed code identity')
        return replacement

    def ime(self, actor, field_name, expected='你好', *, field_path=None):
        if expected != '你好':
            raise ValueError('known genuine libpinyin consumer control required')
        self.select(actor)
        if field_path is None:
            _, field = self._node(actor, field_name)
        else:
            nodes = [node for node in self.tree(actor)['nodes'] if node['path'] == list(field_path)
                     and node['showing'] and node['sensitive']]
            if len(nodes) != 1 or nodes[0]['name'] != field_name:
                raise RuntimeError('original observed IME entry identity changed')
            field = nodes[0]
        original = field['text']
        if original is None or 'password' in field['role'] or not field['editable']:
            raise RuntimeError('real nonpassword editable native IME consumer required')
        engine = self.guest('desktop', 'ime-engine', select=True)
        monitor_started = False
        try:
            # A field that already holds focus is not clicked: after a guest
            # clipboard read (wl-clipboard's focus-taking toplevel), clicking
            # Epiphany's still-focused entry ended its focus (run 44850865831).
            if not field['focused']:
                self.click_path(actor, field['path'])
            # Keys typed before focus lands never reach the engine: no
            # preedit rows, and the engine idles while the await burns the
            # budget (run 41865506509 attempts 1-2). Settle the
            # exact field first; selection and typing follow only then.
            settled = self.await_state('real-ime-field-focused', lambda: self.tree(actor),
                                       lambda value: any(node['path'] == field['path'] and node['focused']
                                                         and node['editable'] for node in value['nodes']))
            self._clear_web_field(actor, settled, field['path'])
            self.keys('ctrl', 'a')
            self.guest('desktop', 'ime-monitor-start', actor=actor)
            monitor_started = True
            self.type_ascii('nihao')
            # Healthy ime-state polls round-trip in ~2s (run 41887740732:
            # six polls over 9s); the default 10s budget starves the sixth
            # poll with a misleading guest-exec TimeoutError instead of an
            # honest readiness expiry. 30s fits ~15 polls.
            composition = self.await_state('real-native-libpinyin-preedit',
                                            lambda: self.guest('desktop', 'ime-state', actor=actor),
                                            lambda value: value['preedit_visible']
                                            and expected in value['candidates'],
                                            timeout=30)
            rendered = self.observe('original-app-visible-preedit', actor)
            current = [node for node in rendered['nodes'] if node['path'] == field['path']
                       and node['focused'] and node['editable']]
            if len(current) != 1:
                raise RuntimeError('original app lost actual IME field focus during composition')
            # A GTK field's accessible text excludes the composition, so
            # equal text means the preedit was committed. A web page holds
            # its composition in the DOM (WebKit's marked text), so the
            # entry must read exactly the preedit: Epiphany's showed 你好
            # while the engine's preedit was still visible (run
            # 45936499585). Preedit delivered as commits would instead have
            # appended each update (n, ni, nih...), and the commit below
            # must still leave exactly the expected text.
            if self._web_document(rendered, current[0]) is None:
                if current[0]['text'] == composition['preedit']:
                    raise RuntimeError('composition was already committed instead of observed as preedit')
            elif current[0]['text'] != composition['preedit']:
                raise RuntimeError('web field does not hold the exact engine composition')
            x, y, width, height = self._field_pixels(actor, rendered, current[0])
            from PIL import Image
            crop = self.out / f'{self._sequence + 1:05d}-original-preedit-field.png'
            with Image.open(rendered['frame_path']) as frame:
                field_crop = frame.crop((x, y, x + width, y + height))
                field_crop.save(crop)
            isolated = _isolate_preedit_ink(field_crop)
            isolated_path = None
            if isolated is not None:
                isolated_path = self.out / f'{self._sequence + 1:05d}-original-preedit-ink.png'
                isolated.save(isolated_path)
            ocr = subprocess.run(['tesseract', str(isolated_path or crop), 'stdout', '-l', 'eng+chi_sim', '--psm', '7'],
                                 text=True, capture_output=True, check=True, timeout=10).stdout
            normalize = lambda value: ''.join(character.casefold() for character in
                unicodedata.normalize('NFKC', value) if character.isalnum())
            if normalize(ocr) != normalize(composition['preedit']):
                raise RuntimeError('original app rendered field did not contain exact actual engine preedit')
            self.keys('spc')
            committed = self.await_state('real-native-libpinyin-commit', lambda: self.tree(actor),
                                         lambda value: any(node['path'] == field['path'] and node['focused']
                                                           and node['text'] == expected
                                                           for node in value['nodes']))
            self.keys('ctrl', 'a')
            self.keys('ctrl', 'c')
            copied = self.clipboard()
            if base64.b64decode(copied['base64']).decode() != expected:
                raise RuntimeError('actual IME consumer clipboard did not equal committed Unicode')
            evidence = {'actor': actor, 'field': field, 'composition': composition,
                        'preedit_frame': rendered, 'preedit_field_frame': str(crop),
                        'preedit_ink_frame': str(isolated_path) if isolated_path is not None else None,
                        'preedit_ocr': ocr,
                        'committed': committed, 'clipboard': copied, 'engine': engine,
                        'actual_input': 'physical-nihao-space', 'portal_only': actor.get('kind') == 'picker'}
            if actor.get('kind') == 'app':
                self._ime[actor['id']] = evidence
            return evidence
        finally:
            if monitor_started:
                self.guest('desktop', 'ime-monitor-stop')
            self.guest('desktop', 'ime-engine', select=False, original=engine['original'])

    def record_ime(self, actor, evidence):
        """Register an app's IME proof gathered by its own domain consumer.

        Image Viewer's only editable field is a popover entry that ime()
        cannot drive (the popover grab hides seat focus from its oracle), so
        _loupe composes through it itself; result() still requires the proof
        to be registered against the exact original app.
        """
        if actor.get('kind') != 'app' or evidence.get('actor') != actor:
            raise RuntimeError('domain IME proof must belong to the exact original app actor')
        committed = evidence.get('committed')
        copied = evidence.get('clipboard')
        if not isinstance(committed, dict) or not isinstance(copied, dict) or not evidence.get('engine'):
            raise RuntimeError('domain IME proof lacks its commit, clipboard or engine evidence')
        self._ime[actor['id']] = evidence

    @staticmethod
    def _binding_identity(value):
        return value | {'resources': [{key: data for key, data in row.items()
                                       if key != 'emitted_key_events'} for row in value['resources']]}

    @classmethod
    def _emission_advanced(cls, before, after):
        if cls._binding_identity(before) != cls._binding_identity(after):
            raise RuntimeError('original live connection/keyboard bindings changed during input')
        pairs = list(zip(before['resources'], after['resources'], strict=True))
        if not pairs or any(new['emitted_key_events'] < old['emitted_key_events'] for old, new in pairs):
            raise RuntimeError('actual keyboard emission counters retired or moved backwards')
        return all(new['emitted_key_events'] > old['emitted_key_events'] for old, new in pairs)

    @staticmethod
    def _editable_buffers(tree):
        """Each editable control's text, keyed by its place, role and name.

        An accessible's object path is no identity across a lock: WebKit
        rebuilt Epiphany's page accessibles under fresh ids while the page,
        its payload entry and the entry's text all stayed (run 46095497198).
        """
        return {f"{'/'.join(map(str, node['path']))} {node['role']} {node['name']}": node['text']
                for node in tree['nodes'] if node['editable'] and node['text'] is not None}

    def crosscut(self, actor, probe, restart_probe=None, ime_field=None, restart=None):
        self.select(actor)
        baseline = probe(actor, 'baseline')
        before = self.observe('crosscut-baseline-' + actor['id'], actor)
        if ime_field is not None and actor['id'] not in self._ime:
            proof = self.ime(actor, ime_field)
            previous = proof['field']['text']
            if not previous.isascii():
                raise RuntimeError('domain must restore its actual non-ASCII IME field through real input')
            self.click_path(actor, proof['field']['path'])
            self.keys('ctrl', 'a')
            if previous:
                self.type_ascii(previous)
            else:
                self.keys('backspace')
        # The 1280x800 QEMU output offers [1.0, 1.25, 4/3, 5/3]
        # (compositor's pinned supported_scales contract); 1.5 is not
        # offered, so the temporary scale is 125 percent.
        scales = self.guest('desktop', 'display-scale', scale=1.25)
        self.scale = scales['scale']
        try:
            scaled = probe(actor, 'scale125')
            scaled_frame = self.observe('crosscut-scale125-' + actor['id'], actor)
        finally:
            restored_scale = self.guest('desktop', 'display-scale', scale=1.0)
            self.scale = restored_scale['scale']
        self.select(actor)
        emission_before = self.guest('desktop', 'app-input', actor=actor, phase='unlocked-focused')
        # Shift, as after unlock below: Tab is typed into a text
        # document (run 46210964336: Text Editor's saved buffer gained a
        # tab, so its after-unlock content no longer matched).
        self.keys('shift')
        positive = self.await_state('actual-original-app-positive-emission',
            lambda: self.guest('desktop', 'app-input', actor=actor, phase='unlocked-focused'),
            lambda value: self._emission_advanced(emission_before, value))
        buffers = self._editable_buffers(self.tree(actor))
        self.keys('meta_l', 'l')
        self.await_state('actual-app-locked', lambda: self.state(unlocked=False),
                         lambda value: value['locked'])
        lock_before = self.guest('desktop', 'app-input', actor=actor, phase='locked')
        if self._binding_identity(positive) != self._binding_identity(lock_before):
            raise RuntimeError('original client/binding changed across actual lock transition')
        self._type_locked_ascii('probe')
        capture = self.lifecycle('capture-input')
        if not (capture['connect_exit'] == 0 and 0 < capture['capture_exit'] < 124
                and 0 < capture['input_exit'] < 124 and not capture['capture_file']):
            raise RuntimeError('reachable ordinary clients did not genuinely deny capture/virtual input under lock')
        # Return alone reveals the prompt (the tour's proven pattern):
        # Escape would cancel an already-up prompt and race the
        # subsequent Return against the cancel teardown, leaving the
        # entry unfocused even though the prompt is displayed.
        self.qmp.keys('ret')
        self.await_state('real-lock-password-field-ready',
                         lambda: self.guest('desktop', 'lock-ui'), lambda value: value['password_field_ready'])
        auth_offset = len(self._auth_records())
        self.qmp.keys('ctrl', 'a')
        self._type_locked_ascii('not-the-fixture-password')
        self.qmp.keys('ret')
        def refusal_state():
            records = self._auth_records()[auth_offset:]
            return {'locked': self.state(unlocked=False)['locked'], 'fresh_auth_records': records,
                    'refused': self._auth_refusal(records)}
        refusal = self.await_state('real-wrong-password-refused', refusal_state,
                                   lambda value: value['locked'] and value['refused'])
        denied_input = self.guest('desktop', 'app-input', actor=actor, phase='locked')
        if denied_input != lock_before:
            raise RuntimeError('ordinary/private/virtual input was emitted to original app while locked')
        self.qmp.keys('ctrl', 'a')
        self._type_locked_ascii('tuna')
        self.qmp.keys('ret')
        self.await_state('real-password-unlocked', lambda: self.state(unlocked=False),
                         lambda value: not value['locked'])
        recovered_input = self.guest('desktop', 'app-input', actor=actor, phase='postunlock')
        if recovered_input != lock_before:
            raise RuntimeError('protected held input leaked to original app during actual unlock')
        self.select(actor)
        after_buffers = self._editable_buffers(self.tree(actor))
        if after_buffers != buffers:
            raise RuntimeError('original editable buffer changed/retired across locked input and unlock')
        # Seat focus is still settling from the unlock teardown here
        # (runs 42168094423/42175619772 saw it on the app one moment
        # and gone the next); the focus-pinned observation below
        # needs it settled, so await it explicitly instead of racing
        # the restore.
        self.await_state('actual-original-app-postunlock-refocused',
                         lambda: self.state(unlocked=False),
                         lambda value: any(row['window_id'] == actor['window_id']
                                           and row['actual_keyboard_focus'] is True
                                           for row in value['native_keyboard_windows']))
        resumed_before = self.guest('desktop', 'app-input', actor=actor, phase='unlocked-focused')
        # A lone modifier proves post-unlock emission without moving
        # focus: Shift emits press/release into the app and changes
        # nothing focus- or buffer-wise (the tour's no-op probe),
        # while Tab would walk out of the window.
        self.keys('shift')
        resumed = self.await_state('actual-original-app-postunlock-fresh-emission',
            lambda: self.guest('desktop', 'app-input', actor=actor, phase='unlocked-focused'),
            lambda value: self._emission_advanced(resumed_before, value))
        recovered = probe(actor, 'after-unlock')
        recovered_frame = self.observe('crosscut-unlocked-' + actor['id'], actor)
        replacement = (restart or self.restart)(actor, actor['search_name'])
        persisted = (restart_probe or probe)(replacement, 'after-restart')
        result = {'baseline': baseline, 'baseline_observation': before,
                  'scale125': scaled, 'scale125_observation': scaled_frame,
                  'display_scale_before_after': [scales, restored_scale],
                  'prelock_server_emission_before': emission_before,
                  'prelock_positive_server_emission': positive,
                  'locked_input_before': lock_before, 'locked_input_after': denied_input,
                  'postunlock_before_fresh_input': recovered_input,
                  'postunlock_fresh_server_emission_before': resumed_before,
                  'postunlock_fresh_server_emission_after': resumed,
                  'unchanged_original_editable_buffers': {'before': buffers, 'after': after_buffers},
                  'capture_virtual_input_denial': capture, 'real_wrong_password_refusal': refusal,
                  'after_unlock': recovered, 'after_unlock_observation': recovered_frame,
                  'restart_actor': replacement, 'after_restart': persisted}
        self._cuts[actor['id']] = result
        return result

    def result(self, actor, operation, evidence, **extras):
        app_id = actor['id']
        if app_id not in self._cuts:
            raise RuntimeError('whole app result lacks actual scale/lock/frontend-restart consumer proof')
        if 'installed_signed_release_qualified' in extras:
            if extras.pop('installed_signed_release_qualified') is not False:
                raise ValueError('DEV app receipt cannot override signed-release qualification')
        protected = {'app', 'actor', 'principal_operation', 'evidence', 'crosscut', 'ime', 'source'}
        if protected & extras.keys():
            raise ValueError('domain evidence cannot replace authoritative app-result fields')
        result = {'app': self.inventory['apps'][app_id], 'actor': actor,
                  'principal_operation': operation, 'evidence': evidence,
                  'crosscut': self._cuts[app_id], 'ime': self._ime.get(app_id),
                  'installed_signed_release_qualified': False, 'source': self.metadata,
                  **extras}
        if result['ime'] is None and not extras.get('ime_applicability'):
            raise RuntimeError('actual IME receipt or precise verified noneditable interface reason required')
        # Observe ordinary surface retirement; do not claim that background
        # application/service processes have exited.
        current = self._actors[app_id]
        for key in ('id', 'exe', 'exe_sha256', 'package', 'version', 'desktop_sha256', 'code_entrypoints'):
            if current[key] != actor[key]:
                raise RuntimeError('final frontend changed its original installed application identity')
        self.close(current)
        result['retired_frontend_actor'] = current
        result['completed_frontend_surface_retired'] = True
        self._results.append(result)
        self.retain('app-result-' + app_id, result)
        self._announce(app_id, 'completed')
        return result

    @staticmethod
    def _unrestored(cleanup_errors):
        """One bounded line naming each fixture operation that failed and why."""
        return 'owned fixture restoration failed: ' + core_apps_legs.one_line('; '.join(
            row['domain'] + ' ' + row['operation'] + ': '
            + (row['failure_type'] + ': ' + core_apps_legs.one_line(row['failure_message'], 200)
               if row['status'] == 'failed' else row['status'])
            for row in cleanup_errors), 500)

    @staticmethod
    def _on_screen(failure):
        """One bounded line of what a failed wait last saw, or '' without a tree.

        Roles and names only, dialogs first: never a node's text, and nothing
        of a password field.
        """
        observation = getattr(failure, 'last_observation', None)
        nodes = observation.get('nodes') if isinstance(observation, dict) else None
        if not isinstance(nodes, list):
            return ''
        named = [node for node in nodes if node.get('showing') and node.get('name')
                 and node.get('role') != 'password text']
        named.sort(key=lambda node: node.get('role') not in ('dialog', 'alert'))
        rows = dict.fromkeys('%s "%s"' % (node.get('role'), node['name']) for node in named)
        return core_apps_legs.one_line('last on screen: ' + ', '.join(rows), 597) if rows else ''

    def _incomplete(self, failure, cleanup_errors):
        """One bounded line for assertions.txt: the cause and how far the leg got."""
        cause = core_apps_legs.one_line(failure, 500)
        if self.assigned is None:
            progress = 'before any application was assigned'
        else:
            completed = {row['app']['app_id'] for row in self._results}
            progress = '%d of %d applications completed' % (
                len(completed & set(self.assigned)), len(self.assigned))
            opened = [app for app in self._actors if app not in completed]
            if opened:
                progress += ', opened but not completed: ' + ', '.join(opened)
        on_screen = self._on_screen(failure)
        return ('actual Core matrix incomplete: ' + type(failure).__name__ + ': ' + cause
                + ' (' + progress + ')'
                + ('; ' + on_screen if on_screen else '')
                + ('; ' + self._unrestored(cleanup_errors) if cleanup_errors else '')
                + '; original failure evidence retained')

    def run(self):
        failure = None
        cleanup_errors = []
        saved_timezone = False
        fixture_attempted = False
        prepared = False
        domains = core_apps_legs.LEGS[self.leg]['domains']
        self._run_began = time.monotonic()
        self._budget_ends = self._run_began + LEG_BUDGET_SECONDS
        self._budget_spent = None
        self._last_step = 'none'
        self._announced = ()
        self._spans = [['setup', self._run_began, {}]]
        try:
            prepared = True
            self.inventory = self.guest('desktop', 'prepare')
            self.fixture = self.inventory['fixture']
            if self.inventory['observer_sha256'] != self._observer_members:
                raise RuntimeError('actual installed Core observers differ from admitted image/source')
            installation = self.inventory['installation']
            if (installation['source_commit'] != self.metadata['commit']
                    or installation['observer_sha256'] != self._observer_members):
                raise RuntimeError('Core image installation receipt differs from admitted source commit/members')
            for role in ('compositor', 'shell'):
                process = self.inventory['identity'][role]
                if self.metadata['member_sha256'].get(process['exe']) != process['exe_sha256']:
                    raise RuntimeError('actual original native ELF differs from admitted package/image')
            installed = self.inventory['installation']['after']
            if any(installed.get(app['package']) != app['version']
                   for app in self.inventory['apps'].values()):
                raise RuntimeError('actual original Core package versions differ from image installation')
            self.retain('immutable-subject', {'source': self.metadata, 'inventory': self.inventory})
            # Every installed application belongs to exactly one leg; this boot
            # owes its own share and the join owes the union.
            self.assigned = core_apps_legs.partition(self.inventory['apps'])[self.leg]
            for name in ('basic', 'data', 'media', 'system'):
                if name in domains:
                    importlib.import_module('core_apps_' + name).run(self)
            if 'web' in domains:
                original = self.guest('autotz', 'save')
                saved_timezone = True
                self.retain('shared-location-original-datetime-settings', original)
                self.guest('autotz', 'configure', master=False, automatic=False)
                fixture_attempted = True
                self.retain('shared-official-geoclue-static-source',
                            self.guest('autotz', 'fixture-prepare'))
                endpoint = self.inventory['content_controls']['web']
                importlib.import_module('core_apps_web').run(
                    self, prepared=endpoint['prepared'], endpoint=endpoint['endpoint'])
                self.timezone = importlib.import_module('core_apps_autotz').run(self, manage_fixture=False)
            if self._budget_spent is not None:
                # A domain that caught the refusal has not qualified anything.
                raise self._budget_spent
            observed = {row['app']['app_id'] for row in self._results}
            if observed != set(self.assigned) or len(self._results) != len(observed):
                raise RuntimeError(
                    'required actual installed Core applications remain unqualified: owed '
                    + ', '.join(self.assigned) + '; completed '
                    + (', '.join(row['app']['app_id'] for row in self._results) or 'none'))
            self._time_profile()
        except Exception as error:
            if self._budget_spent is not None and _caused_by(error, self._budget_spent):
                # Domains reword an expired wait; the spent budget is the cause.
                error = self._budget_spent
            failure = error
            completed = {row['app']['app_id'] for row in self._results}
            self._time_profile()
            self.retain('incomplete-core-apps-matrix', {
                'source': self.metadata, 'leg': self.leg, 'completed_actual_app_results': self._results,
                'not_qualified_apps': sorted(set(self.assigned or ()) - completed),
                'opened_apps': list(self._actors),
                'failure_type': type(error).__name__, 'failure_message': str(error)[:2000],
                'unconfirmed_guest_child': self._uncertain,
                'installed_signed_release_qualified': False})
        finally:
            # Restoration is not bounded by the leg budget.
            self._budget_ends = None

            def cleanup(domain, operation, **arguments):
                if self._uncertain is not None:
                    cleanup_errors.append({'domain': domain, 'operation': operation,
                                           'status': 'not-executed-original-VM-retirement-required'})
                    return
                try:
                    value = self.guest(domain, operation, **arguments)
                    self.retain('cleanup-' + domain + '-' + operation, value)
                    if 'restored' in value and value['restored'] is not True:
                        raise RuntimeError('owned fixture restoration not verified')
                except Exception as error:
                    cleanup_errors.append({'domain': domain, 'operation': operation,
                                           'status': 'failed', 'failure_type': type(error).__name__,
                                           'failure_message': str(error)[:2000]})
            if saved_timezone:
                cleanup('autotz', 'configure', master=False, automatic=False)
            if fixture_attempted:
                cleanup('autotz', 'fixture-restore')
            if saved_timezone:
                cleanup('autotz', 'restore')
            if prepared:
                if failure is not None:
                    cleanup('desktop', 'retire-frontends', actors=list(self._actors.values()))
                cleanup('basic', 'cleanup')
                cleanup('web', 'stop-endpoint')
                cleanup('desktop', 'finish')
            self.retain('core-apps-owned-fixture-retirement', {
                'cleanup_errors': cleanup_errors,
                'original_VM_retirement_required': self._uncertain is not None,
                'installed_signed_release_qualified': False})
        if failure is not None:
            raise RuntimeError(self._incomplete(failure, cleanup_errors)) from failure
        if cleanup_errors:
            raise RuntimeError('actual Core matrix ' + self._unrestored(cleanup_errors))
        result = {'leg': self.leg, 'assigned_apps': self.assigned, 'apps': self._results,
                  'automatic_timezone': self.timezone,
                  'source': self.metadata, 'inventory': self.inventory,
                  'installed_signed_release_qualified': False,
                  'scope': 'actual DEV native operations of one Core leg; not the complete matrix '
                           'and not final signed shipped-image qualification'}
        self.retain('core-apps-component-results', result)
        return result
