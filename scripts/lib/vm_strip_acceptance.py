"""Source-owned installed strip observations. No desired-state or PID-join fabrication."""
import json
import socket
import threading
import time

ROLES = ('alpha', 'beta', 'gamma')
EDGE_ROLES = (*ROLES, 'delta')
COLORS = {'alpha': (44, 102, 164), 'beta': (171, 65, 81), 'gamma': (65, 145, 89), 'delta': (147, 96, 179)}


class NotReady(RuntimeError):
    pass


def windows(sample, original, *, edge=False, live_edge=False):
    """Validate original process/boot identity before treating geometry as ready."""
    if type(edge) is not bool or type(live_edge) is not bool or (live_edge and not edge):
        raise RuntimeError('invalid source-owned fixture observation mode')
    roles = EDGE_ROLES if edge else ROLES
    owner, fixture, inventory = sample['owner'], sample['fixture'], sample['inventory']
    mode = 'edge' if edge else 'baseline'
    if owner.get('fixture_mode') != mode or fixture.get('fixture_mode') != mode:
        raise RuntimeError('original fixture mode/argv contract differs')
    if owner != original or fixture['nonce'] != original['nonce']:
        raise RuntimeError('fixture ownership differs from original admission')
    identity = fixture['identity']
    if identity != original['client'] or identity['boot_id'] != original['boot_id']:
        raise RuntimeError('fixture PID/start/executable/boot drift')
    if (fixture.get('backend') != 'wayland' or type(fixture.get('schema')) is not int
            or fixture['schema'] != 1):
        raise RuntimeError('actual Wayland fixture schema missing')
    if (type(fixture.get('sequence')) is not int or fixture['sequence'] <= 0):
        raise RuntimeError('genuine positive fixture sequence missing')
    state = inventory['state']
    if type(state.get('locked')) is not bool or type(state.get('overview_open')) is not bool:
        raise RuntimeError('genuine lock/overview flags missing')
    if state['locked'] or state['overview_open']:
        raise NotReady('window interaction is owned by lock/overview')
    core = original['core']
    processes = inventory['processes']
    for name, expected in core.items():
        matches = [p for p in processes if p['executable'] == name]
        if len(matches) != 1 or any(matches[0].get(k) != expected[k] for k in ('pid', 'uid', 'start_ticks')):
            raise RuntimeError('native compositor/shell process identity drift')
    if set(fixture['windows']) != set(roles):
        raise NotReady('all actual fixture windows not ready')
    result = {}
    for role in roles:
        actual = fixture['windows'][role]
        want = f"org.tuna.VmStrip.n{original['nonce']}.{role}"
        if tuple(actual.get('color', ())) != COLORS[role]:
            raise RuntimeError('fixture color differs from source-owned pattern')
        if actual['app_id'] != want:
            raise RuntimeError('fixture role/app ID differs from nonce admission')
        matches = [w for w in state['windows'] if w['app_id'] == want]
        if len(matches) != 1:
            raise NotReady('missing/ambiguous actual native map')
        window = matches[0]
        rect = window['rect']
        if (type(window['id']) is not int or window['id'] <= 0
                or len(rect) != 4 or any(type(v) is not int for v in rect)
                or rect[2] < 120 or rect[3] < 80):
            raise RuntimeError('invalid actual window identity/geometry')
        if type(actual.get('mapped')) is not bool:
            raise RuntimeError('genuine GTK mapped flag missing')
        for field in ('paint_count', 'width', 'height', 'painted_width', 'painted_height'):
            if type(actual.get(field)) is not int or actual[field] <= 0:
                raise NotReady('genuine positive GTK paint/allocation observations missing')
        if (not actual['mapped']
                or [actual['width'], actual['height']] != rect[2:]
                or [actual['painted_width'], actual['painted_height']] != rect[2:]):
            raise NotReady('actual GTK allocation/paint differs from compositor')
        result[role] = window
    if len({w['id'] for w in result.values()}) != len(roles):
        raise RuntimeError('fixture windows reused the same compositor identity')
    if (state.get('session_mode') not in ('gnome', 'scroll')
            or type(state.get('rendered_frames')) is not int or state['rendered_frames'] <= 0):
        raise NotReady('native render/session observation absent')
    if type(state.get('strip_animating')) is not bool:
        raise RuntimeError('genuine strip animation flag missing')
    if not live_edge and state['strip_animating']:
        raise NotReady('actual strip view or column animation still running')
    return result


def endpoint(sample, original, *, mode, previous=None, edge=False):
    actual = windows(sample, original, edge=edge)
    state = sample['inventory']['state']
    if state['session_mode'] != mode:
        raise NotReady('requested mode has not reached the actual consumer')
    if previous is not None:
        if sample['fixture']['sequence'] < previous['fixture']['sequence']:
            raise RuntimeError('fixture observation sequence regressed')
        old = {role: w['id'] for role, w in windows(previous, original, edge=edge).items()}
        if {role: w['id'] for role, w in actual.items()} != old:
            raise RuntimeError('native windows remapped during interaction')
        if state['rendered_frames'] <= previous['inventory']['state']['rendered_frames']:
            raise NotReady('no newer actual compositor render')
    return actual


def await_stationary_edge(read, original, before, *, deadline, interrupted=None):
    """Observe genuine ongoing demand, then a settled terminal; sends NO input.

    The first sample `interrupted` accepts is returned at once, terminal or
    not: the caller ends the hold rather than wait out the scroll."""
    import math
    initial = windows(before, original, edge=True)
    target = initial['delta']['rect']
    if target[0] < 1280:
        raise RuntimeError('stationary target was already visible before demand')
    def number(value):
        if type(value) not in (int, float) or not math.isfinite(value):
            raise RuntimeError('genuine finite native viewport coordinate missing')
        return value
    start_offset = number(before['inventory']['state']['strip_offset'])
    start_frame = before['inventory']['state']['rendered_frames']
    original_ids = {role: item['id'] for role, item in initial.items()}
    def counters(sample):
        values = []
        for role in EDGE_ROLES:
            for field in ('move_requests', 'resize_requests', 'delivered_buttons', 'key_count'):
                value = sample['fixture']['windows'][role].get(field)
                if type(value) is not int or value < 0:
                    raise RuntimeError('genuine GTK input counter missing')
                values.append(value)
        return tuple(values)
    counters(before)
    initial_moves = before['fixture']['windows']['alpha']['move_requests']
    pointer = frozen_input = None
    previous_offset = start_offset
    previous_sequence = before['fixture']['sequence']
    last_frame = last_live_frame = start_frame
    observed_frames = set()
    advances = 0
    saw_live_advance = False
    terminal_key = None
    stable_terminal = 0
    observations = []
    while time.monotonic() < deadline:
        sample = read(deadline)
        if time.monotonic() >= deadline:
            raise TimeoutError('stationary read exceeded absolute deadline')
        if len(observations) >= 128 or len(json.dumps(sample).encode()) > 65536:
            raise RuntimeError('stationary evidence count/byte bound exceeded')
        observations.append(sample)
        if interrupted is not None and interrupted(sample):
            return sample, observations
        try:
            found = windows(sample, original, edge=True, live_edge=True)
            state = sample['inventory']['state']
            if state['session_mode'] != 'scroll':
                raise RuntimeError('stationary consumer left actual strip mode')
            if {role: item['id'] for role, item in found.items()} != original_ids:
                raise RuntimeError('stationary native windows remapped')
            sequence = sample['fixture']['sequence']
            if sequence < previous_sequence or state['rendered_frames'] < last_frame:
                raise RuntimeError('stationary observation sequence/frame regressed')
            previous_sequence = sequence
            current = counters(sample)
            preview = state['tile_preview'] or {}
            point = state.get('pointer_position')
            if not isinstance(point, list) or len(point) != 2:
                raise RuntimeError('actual native pointer observation missing')
            actual_pointer = tuple(number(value) for value in point)
            if pointer is None:
                if (preview.get('window') != found['alpha']['id'] or not (1270 <= actual_pointer[0] < 1280 and 0 <= actual_pointer[1] < 800)
                        or sample['fixture']['windows']['alpha']['move_requests'] <= initial_moves):
                    raise NotReady('genuine delivered GTK edge gesture not yet admitted')
                pointer, frozen_input = actual_pointer, current
            elif actual_pointer != pointer or current != frozen_input:
                raise RuntimeError('stationary phase received pointer or fixture input changes')
            if preview.get('window') != found['alpha']['id']:
                raise RuntimeError('stationary initiating drag owner disappeared')
            offset = number(state['strip_offset'])
            shown = number(state['strip_view'])
            if offset < previous_offset or abs(shown - offset) > 1e-6:
                raise RuntimeError('stationary direct viewport regressed or retained lag')
            if offset > previous_offset:
                advances += 1
                saw_live_advance |= state['strip_animating']
            previous_offset = offset
            frame = state['rendered_frames']
            if frame > last_frame:
                observed_frames.add(frame)
                last_frame = frame
            if state['strip_animating']:
                last_live_frame = frame
            rect = found['delta']['rect']
            terminal = (not state['strip_animating'] and offset > start_offset + 8
                        and 0 <= rect[0] and rect[0] + rect[2] <= 1280
                        and frame > last_live_frame and advances >= 2 and len(observed_frames) >= 3 and saw_live_advance)
            key = (offset, tuple(rect), tuple(preview.get('rect', ())))
            if terminal and frame in observed_frames:
                stable_terminal = stable_terminal + 1 if key == terminal_key else 1
                terminal_key = key
            else:
                stable_terminal, terminal_key = 0, None
            if time.monotonic() >= deadline:
                raise TimeoutError('stationary validation exceeded absolute deadline')
            if stable_terminal >= 3:
                return sample, observations
        except NotReady:
            stable_terminal, terminal_key = 0, None
        time.sleep(min(.5, max(0, deadline - time.monotonic())))
    raise TimeoutError('actual stationary edge never reached a settled terminal')


def exposed_point(rect, covers, *, inset=12):
    """First actual client point of `rect` outside every later-mapped fixture rect.

    The staggered floating map order is not fixed: a later fixture window can
    cover any corner of Alpha. Only geometry is chosen here; the caller still
    requires the actual compositor to report Alpha focused after the click."""
    x, y, w, h = rect
    def inside(px, py, other):
        ox, oy, ow, oh = other
        return ox <= px < ox + ow and oy <= py < oy + oh
    for py in range(y + h - 1 - inset, y + inset - 1, -4):
        for px in range(x + inset, x + w - inset, 4):
            if 0 <= px < 1280 and 0 <= py < 800 and not any(inside(px, py, other) for other in covers):
                return px, py
    raise RuntimeError('no exposed actual client point for the initial focus click')


def beta_gap(sample, original, *, edge=False):
    """Beta's actual strip column minus Alpha's; 1 means Beta is Alpha's right neighbor.

    Strip columns follow stacking, not map order, so the focus click that
    raises Alpha also makes it the last column. Columns are read from the
    actual laid-out rectangles of Alpha's workspace."""
    found = windows(sample, original, edge=edge)
    workspace = found['alpha'].get('workspace')
    order = [w['id'] for w in sorted(
        (w for w in sample['inventory']['state']['windows'] if w.get('workspace') == workspace),
        key=lambda w: w['rect'][0])]
    return order.index(found['beta']['id']) - order.index(found['alpha']['id'])


def gap_after_move(gap, step):
    """beta_gap after one actual Super+Shift column move of Alpha (step -1 left, +1 right)."""
    if step not in (-1, 1) or gap == 0:
        raise RuntimeError('invalid strip column move')
    after = gap - step
    # Swapping with Beta itself jumps Alpha to Beta's other side.
    return -gap if after == 0 else after


STRIP_GAP = 16
INSERT_HINT = 300
OUTPUT_WIDTH = 1280
OUTPUT_HEIGHT = 800
# How far a drag goes before its window leaves the strip.
LIFT_DISTANCE = 8


def column_stack(found, top, bottom, *, width, full, y):
    """`top` above `bottom` in one strip column `width` wide at `y`, the two
    sharing the column's `full` height evenly (niri's automatic heights)."""
    a, b = found[top]['rect'], found[bottom]['rect']
    return (a[0] == b[0] and a[2] == b[2] == width and a[1] == y
            and b[1] == a[1] + a[3] + STRIP_GAP and a[3] + STRIP_GAP + b[3] == full
            and abs(a[3] - b[3]) <= 1)


def columns_apart(found, left, right, *, width, full, y):
    """`left` and `right` alone in adjacent full-height columns, each `width` wide."""
    a, b = found[left]['rect'], found[right]['rect']
    return (a[1] == b[1] == y and a[3] == b[3] == full and a[2] == b[2] == width
            and b[0] == a[0] + a[2] + STRIP_GAP)


def remaining_columns(sample, found, mover):
    """Actual strip columns of the mover's workspace without the mover.

    Left to right, each column's rectangles top to bottom: what the
    compositor's drop target reads while the mover is lifted."""
    lifted = found[mover]
    columns = {}
    for window in sample['inventory']['state']['windows']:
        if window.get('workspace') != lifted.get('workspace') or window['id'] == lifted['id']:
            continue
        columns.setdefault(window['rect'][0], []).append(window['rect'])
    return [sorted(tiles, key=lambda rect: rect[1]) for _, tiles in sorted(columns.items())]


def drop_slot(sample, found, mover, target):
    """Index of `target`'s column among the mover's remaining columns."""
    starts = [tiles[0][0] for tiles in remaining_columns(sample, found, mover)]
    return starts.index(found[target]['rect'][0])


def strip_insert(columns, x, y, *, gap=STRIP_GAP):
    """niri 26.04 `insert_position`, as the compositor applies it to a strip drop.

    Aiming at the middle of a gap, the nearest column boundary (a column's
    left edge, or the gap past its right edge) names a new column slot,
    unless the pointer is over a column and nearer one of its window
    boundaries, which joins that column: ('column', slot) or
    ('tile', column, index)."""
    x, y = x + gap / 2, y + gap / 2
    nearest = over = None
    for index, tiles in enumerate(columns):
        left = tiles[0][0]
        right = left + tiles[0][2] + gap
        for edge, slot in ((left, index), (right, index + 1)):
            if nearest is None or abs(edge - x) < nearest[0]:
                nearest = (abs(edge - x), slot)
        if left <= x < right:
            over = index
    if nearest is None:
        return ('column', 0)
    if over is not None:
        inside = None
        for index, (_, top, _, height) in enumerate(columns[over]):
            for edge, slot in ((top, index), (top + height + gap, index + 1)):
                if inside is None or abs(edge - y) < inside[0]:
                    inside = (abs(edge - y), slot)
        if inside is not None and nearest[0] > inside[0]:
            return ('tile', over, inside[1])
    return ('column', nearest[1])


def strip_closed_up(sample, columns):
    """Whether `columns` are laid out as if they were the whole strip.

    The first starts at the strip's start, within a pixel of the view's
    rounding, and each next one a gap past the one before it: a lifted window
    has left no slot, not even in front of them."""
    offset = sample['inventory']['state'].get('strip_offset')
    if type(offset) not in (int, float):
        raise RuntimeError('genuine strip view offset missing')
    return (bool(columns) and abs(columns[0][0][0] - (STRIP_GAP - offset)) <= 1
            and all(right[0][0] == left[0][0] + left[0][2] + STRIP_GAP
                    for left, right in zip(columns, columns[1:])))


def lifted_drop_target(sample, found, mover, beside, side, press):
    """Where to carry the lifted `mover` to drop it in the gap `side` ('before'
    or 'after') `beside`'s column: that quarter of the column, at its middle
    height, where the gap and not a window boundary is nearest.

    `sample` is the settled strip the drop goes by, closed up behind the
    mover. A layout that still has the mover's slot is refused."""
    if side not in ('before', 'after'):
        raise RuntimeError('invalid drop side')
    columns = remaining_columns(sample, found, mover)
    if not strip_closed_up(sample, columns):
        raise RuntimeError('actual strip did not close up behind the lifted window')
    slot = drop_slot(sample, found, mover, beside)
    left, top, width, height = columns[slot][0]
    if side == 'after':
        slot += 1
        x = min(OUTPUT_WIDTH - 20, left + 3 * width // 4)
    else:
        x = max(20, left + width // 4)
    y = top + height // 2
    if not (0 <= x < OUTPUT_WIDTH and 0 <= y < OUTPUT_HEIGHT):
        raise RuntimeError('actual drop target is outside the output')
    if (x - press[0]) ** 2 + (y - press[1]) ** 2 < LIFT_DISTANCE ** 2:
        raise RuntimeError('actual drop target is within 8px of the press')
    if strip_insert(columns, x, y) != ('column', slot):
        raise RuntimeError(f'actual drop target is not the gap {side} {beside}')
    return x, y


def second_button_keeps_drag(ready, button, hinted, before, hint_shown):
    """Right-click twice while the left button holds lifted Alpha.

    niri's right click during a move (#1668) toggles whether the drop lands in
    the strip or the floating layer: the first takes the insert hint away, the
    second brings the same hint back. `hinted` is the settled drag before the
    clicks and `before` its windows. Each toggle must leave the drag with its
    initiating button: Alpha keeps the rectangle it was lifted with (a drop
    would move it), the strip stays closed up without it, and its client sees
    no button and starts no other move or resize."""
    fields = ('move_requests', 'resize_requests', 'delivered_buttons')
    counts = hinted['fixture']['windows']['alpha']
    def held(sample, found):
        actual = sample['fixture']['windows']['alpha']
        return (all(actual[field] == counts[field] for field in fields)
                and found['alpha']['rect'] == before['alpha']['rect']
                and strip_closed_up(sample, remaining_columns(sample, found, 'alpha')))
    def click():
        button(True, 'right')
        button(False, 'right')
    click()
    ready('scroll', extra=lambda sample, found: (
        sample['inventory']['state']['tile_preview'] is None and held(sample, found)))
    click()
    return ready('scroll', extra=lambda sample, found: hint_shown(sample, found) and held(sample, found))


def insert_hint_x(columns, slot, *, gap=STRIP_GAP):
    """niri 26.04 `insert_hint_area` for a new column at `slot`: beside the
    first or last column, else over the gap, at least half on the output."""
    if slot == 0:
        x = columns[0][0][0] - gap - INSERT_HINT
    elif slot == len(columns):
        x = columns[-1][0][0] + columns[-1][0][2] + gap
    else:
        x = columns[slot][0][0] - gap // 2 - INSERT_HINT // 2
    return max(-INSERT_HINT // 2, min(x, OUTPUT_WIDTH - INSERT_HINT // 2))


def clear_of_hint(rect, preview):
    """The part of a window beside the insert hint. The translucent 300px hint
    is drawn over the window it ends at, so the window's own color shows only beside it."""
    x, y, w, h = rect
    if not preview:
        return rect
    left, _, width, _ = preview['rect']
    right = left + width
    if right <= x or left >= x + w:
        return rect
    before, after = left - x, x + w - right
    return [x, y, max(before, 0), h] if before >= after else [right, y, after, h]


def colored_frame(image, rect, color):
    """Strict actual viewport pixels; never accept a model rectangle alone."""
    width, height, pixels = image
    if len(pixels) != width * height * 3:
        raise RuntimeError('invalid framebuffer byte count')
    x, y, w, h = rect
    left, right = max(0, x + 12), min(width, x + w - 20)
    top, bottom = max(0, y + 48), min(height, y + h - 20)
    if right - left < 40 or bottom - top < 40:
        raise NotReady('fixture body not visibly large enough to prove pixels')
    for row in range(1, 6):
        for column in range(1, 6):
            px = left + (right - left) * column // 6
            py = top + (bottom - top) * row // 6
            value = pixels[(py * width + px) * 3:(py * width + px) * 3 + 3]
            if any(abs(a - b) > 2 for a, b in zip(value, color)):
                raise NotReady('actual framebuffer differs from owned fixture color')
    return True


class QmpDeadline:
    """One phase's owned absolute I/O watchdog over the actual QMP socket."""
    def __init__(self, qmp, deadline):
        self.qmp, self.deadline = qmp, deadline
        self.original = qmp.cmd
        self.failed = False

    def command(self, command, **arguments):
        if self.failed:
            raise RuntimeError('installed QMP transport previously failed')
        remaining = min(5.0, self.deadline - time.monotonic())
        if remaining <= 0:
            self.failed = True
            raise TimeoutError('installed QMP phase absolute deadline')
        sock = self.qmp.sock
        expired = threading.Event()
        def abort():
            expired.set()
            try:
                sock.shutdown(socket.SHUT_RDWR)
            except OSError:
                pass
        timer = threading.Timer(remaining, abort)
        timer.name = 'installed-strip-qmp-deadline'
        previous = sock.gettimeout()
        sock.settimeout(remaining)
        timer.start()
        began = time.monotonic()
        try:
            value = self.original(command, **arguments)
            if expired.is_set() or time.monotonic() - began >= remaining:
                raise TimeoutError('installed QMP phase absolute deadline')
            return value
        except BaseException as error:
            timed_out = expired.is_set()
            self.failed = True
            abort()
            if timed_out:
                raise TimeoutError('installed QMP phase absolute deadline') from error
            raise
        finally:
            timer.cancel()
            timer.join()
            try:
                sock.settimeout(previous)
            except OSError:
                if not self.failed:
                    self.failed = True
                    raise


def await_endpoint(read, original, predicate, *, deadline, previous=None, evidence=None):
    """Three stable actual samples; invalid identity is terminal, partial readiness retries."""
    last = None
    stable = 0
    observations = []
    if evidence is not None:
        evidence.update(read_attempts=0, observations=[], qualified=False)
    while time.monotonic() < deadline:
        if evidence is not None:
            evidence['read_attempts'] += 1
        sample = read(deadline)
        if len(observations) >= 256 or len(json.dumps(sample).encode()) > 65536:
            raise RuntimeError('installed observation count/byte bound exceeded')
        observations.append(sample)
        entry = {'sample': sample, 'status': 'unvalidated'}
        if evidence is not None:
            evidence['observations'].append(entry)
        if time.monotonic() >= deadline:
            entry['status'] = 'late-read-refused'
            raise TimeoutError('installed strip observation exceeded absolute deadline')
        try:
            found = predicate(sample, original, previous)
            signature = json.dumps(found, sort_keys=True)
        except NotReady as error:
            entry.update(status='not-ready', reason=str(error)[:512])
            stable, last = 0, None
        else:
            stable = stable + 1 if signature == last else 1
            last = signature
            entry.update(status='candidate', stable_samples=stable)
            if stable >= 3:
                if time.monotonic() >= deadline:
                    entry['status'] = 'late-validation-refused'
                    raise TimeoutError('installed strip validation exceeded absolute deadline')
                if evidence is not None:
                    evidence['qualified'] = True
                return sample, observations
        time.sleep(min(.05, max(0, deadline - time.monotonic())))
    raise TimeoutError('installed strip endpoint did not become ready before deadline')


def retain_endpoint_evidence(path, diagnostic, primary=None):
    """A secondary storage failure cannot replace an actual endpoint failure."""
    try:
        path.write_text(json.dumps(diagnostic, indent=2))
    except Exception as error:
        if primary is None:
            raise
        error_type = type(error).__name__
        primary.add_note('endpoint diagnostic persistence failed: ' + error_type)
        return error_type
    return None


def notification_layers(sample):
    """Only the actual panel and notification role; unknown overlays fail closed."""
    ui = sample.get('notification_ui')
    layers = ui.get('layers') if type(ui) is dict else None
    if type(layers) is not list or len(layers) > 32:
        raise RuntimeError('actual bounded notification layer observation missing')
    for layer in layers:
        if type(layer) is not dict or layer.get('namespace') not in ('tuna-panel', 'tuna-shell-banners'):
            raise RuntimeError('refuse notification input across an unknown overlay')
        rect = layer.get('rect')
        if (type(rect) is not list or len(rect) != 4 or any(type(value) is not int for value in rect)
                or min(rect[:2]) < 0 or min(rect[2:]) <= 0
                or rect[0] + rect[2] > 1280 or rect[1] + rect[3] > 800):
            raise RuntimeError('notification layer outside actual viewport')
    banners = [layer for layer in layers if layer['namespace'] == 'tuna-shell-banners']
    if len(banners) > 1 or sum(layer['namespace'] == 'tuna-panel' for layer in layers) > 1:
        raise RuntimeError('ambiguous actual notification layers')
    return layers, banners


def notification_close_control(sample, original, observer_sha256, *, require_focused=False, fixture_control=False, edge=False):
    """Join a concrete Close control to the original shell, not a namespace alone."""
    import re
    windows(sample, original, edge=edge)
    state = sample['inventory']['state']
    if (state.get('tile_preview') is not None or type(state.get('seat_pressed_key_count')) is not int
            or state['seat_pressed_key_count'] != 0):
        raise RuntimeError('refuse notification input during an owned gesture/key hold')
    layers, banners = notification_layers(sample)
    if len(banners) != 1:
        raise RuntimeError('one concrete notification banner is required')
    control = sample['notification_ui'].get('control')
    if type(control) is not dict or control.get('observer_sha256') != observer_sha256:
        raise RuntimeError('notification observer differs from exact executing source')
    shell = original['core']['tuna-shell-gtk']
    principal = {key: shell[key] for key in ('pid', 'uid', 'start_ticks')}
    principal['executable'] = 'tuna-shell-gtk'
    owner = control.get('atspi_owner')
    expected = {'GetNameOwner': owner, 'GetConnectionUnixProcessID': shell['pid'],
                'GetConnectionUnixUser': shell['uid']}
    if (control.get('principal') != principal or type(owner) is not str
            or re.fullmatch(r':\d+\.\d+', owner) is None or len(owner) > 64
            or control.get('credentials_before') != expected or control.get('credentials_after') != expected
            or control.get('observation_only') is not True):
        raise RuntimeError('notification control lacks original shell bus/process ownership')
    banner = control.get('notification_banner')
    x, y, width, height = banners[0]['rect']
    if (type(banner) is not dict or banner.get('frames') != [[0, 0, width, height]]
            or type(banner.get('close_controls')) is not list or len(banner['close_controls']) != 1):
        raise RuntimeError('one actual owned Notifications frame and Close control required')
    if fixture_control and banner.get('control_visible') is not True:
        raise RuntimeError('original controlled notification fixture is not visibly confirmed')
    close = banner['close_controls'][0]
    if type(close) is not dict or type(close.get('focused')) is not bool:
        raise RuntimeError('actual notification Close focus observation missing')
    if require_focused and close['focused'] is not True:
        raise RuntimeError('normal notification activation requires original Close focused')
    rect = close.get('rect')
    if (type(rect) is not list or len(rect) != 4 or any(type(value) is not int for value in rect)
            or min(rect[:2]) < 0 or min(rect[2:]) <= 0
            or rect[0] + rect[2] > width or rect[1] + rect[3] > height):
        raise RuntimeError('notification Close control lies outside its actual banner')
    path = close.get('path')
    if path is not None and (type(path) is not str or len(path) > 255
                             or re.fullmatch(r'/[A-Za-z0-9_]+(/[A-Za-z0-9_]+)*', path) is None):
        raise RuntimeError('notification Close control accessible path is malformed')
    # WINDOW extents establish membership/size, not Wayland screen coordinates:
    # GTK CSS/surface offsets need not appear in AT-SPI extents. Never infer a
    # pointer target from them. Only normal keys reaching this focused Close
    # may activate it.
    for layer in layers:
        if layer is banners[0]:
            continue
        left, top, w, h = layer['rect']
        if left < x + width and x < left + w and top < y + height and y < top + h:
            raise RuntimeError('another actual layer overlaps the notification banner')
    return control


# After Return, a banner layer still there this long is not the closed one
# leaving: the shell takes a closed banner away at once (notify.rs
# sync_banner), and the next queued one drops in within 200 ms.
NOTIFICATION_NEXT_BANNER_S = 0.6


def dismiss_notification_banner(read, observe, send_key, sample, original, observer_sha256, *,
                                deadline, input_idle, evidence, fixture_control=False, edge=False):
    """Normal keyboard Close, only after original focused-control observation.

    Like GNOME's message tray, the shell shows one banner at a time and never
    times out a critical one; closing it drops the next queued banner into
    the same layer (marlin-vm run 44442598008: three critical updater
    failures). A user closes each in turn, and so does this. Each Close
    widget instance, named by its accessible path, receives Return at most
    once: a banner its Close does not remove is never activated again, and
    the unchanged capture deadline decides.
    """
    layers, banners = notification_layers(sample)
    if not banners:
        return sample
    found = windows(sample, original, edge=edge)
    baseline = {key: sample['inventory']['state'][key]
                for key in ('session_mode', 'focused', 'active_workspace')}
    if not input_idle:
        raise RuntimeError('refuse notification input while a fixture button is held')

    def checked(actual, expected_layers=None):
        if time.monotonic() >= deadline:
            raise TimeoutError('notification observation exceeded capture deadline')
        if (windows(actual, original, edge=edge) != found
                or any(actual['inventory']['state'][key] != value for key, value in baseline.items())):
            raise RuntimeError('actual fixture geometry/focus/mode changed across notification input')
        count = actual['inventory']['state'].get('seat_pressed_key_count')
        if type(count) is not int or count < 0:
            raise RuntimeError('actual notification key-release observation missing')
        actual_layers, actual_banners = notification_layers(actual)
        if expected_layers is not None and actual_layers != expected_layers:
            raise RuntimeError('actual notification layers changed before focused activation')
        return actual_layers, actual_banners

    def release_observed():
        while time.monotonic() < deadline:
            actual = read(deadline)
            checked(actual, layers)
            count = actual['inventory']['state'].get('seat_pressed_key_count')
            if count == 0:
                return
            time.sleep(min(.05, max(0, deadline - time.monotonic())))
        raise TimeoutError('notification key release exceeded capture deadline')

    def close_path(control):
        return control['notification_banner']['close_controls'][0].get('path')

    activated = []

    def unactivated(control):
        # An unnamed Close is never told apart from one already activated.
        path = close_path(control)
        return not activated or (path is not None and None not in activated and path not in activated)

    if time.monotonic() >= deadline:
        raise TimeoutError('notification preparation exceeded capture deadline')
    actual = observe(deadline)
    checked(actual, layers)
    control = notification_close_control(actual, original, observer_sha256, fixture_control=fixture_control, edge=edge)
    evidence.update(activation='normal-keyboard-focused-Close', focus_input_sent=False,
                    activated=False, confirmed_absent=False)
    while True:
        send_key('meta_l', 'n')
        evidence['focus_input_sent'] = True
        release_observed()
        send_key('tab')
        release_observed()
        focused = observe(deadline)
        checked(focused, layers)
        evidence['control'] = notification_close_control(
            focused, original, observer_sha256, require_focused=True, fixture_control=fixture_control, edge=edge)
        if close_path(evidence['control']) != close_path(control):
            raise RuntimeError('notification Close control changed before focused activation')
        if time.monotonic() >= deadline:
            raise TimeoutError('notification focus validation exceeded capture deadline')
        send_key('ret')
        evidence['activated'] = True
        activated.append(close_path(control))
        evidence['activations'] = len(activated)
        control = None
        next_check = time.monotonic() + NOTIFICATION_NEXT_BANNER_S
        while control is None:
            if time.monotonic() >= deadline:
                raise TimeoutError('normal notification Close did not remove actual banner')
            after = read(deadline)
            after_layers, remaining = checked(after)
            if not remaining:
                if after_layers != [layer for layer in layers if layer not in banners]:
                    raise RuntimeError('unexpected layer change across notification input')
                if after['inventory']['state'].get('seat_pressed_key_count') == 0:
                    evidence.update(confirmed_absent=True, confirmed_absent_monotonic_ns=time.monotonic_ns())
                    return after
            elif after_layers != layers:
                raise RuntimeError('notification layer changed ambiguously after input')
            elif time.monotonic() >= next_check:
                # The banner layer stayed: the same banner, or the next queued one.
                observed = observe(deadline)
                checked(observed, layers)
                candidate = notification_close_control(observed, original, observer_sha256,
                                                       fixture_control=fixture_control, edge=edge)
                if unactivated(candidate):
                    control = candidate
                    continue
                next_check = time.monotonic() + NOTIFICATION_NEXT_BANNER_S
            time.sleep(min(.05, max(0, deadline - time.monotonic())))


def banner_shown(sample):
    return bool(notification_layers(sample)[1])


def hold_clear_of_banners(before, hold, let_go, dismiss, *, deadline):
    """Run a held-button step until its held state shows no notification banner.

    A critical banner can drop in while the button is down: marlin-vm run
    44656894802 got uupd's start-limit failure banner 7 s into the stationary
    edge hold, and no key may reach the shell while a button is held. So a
    user lets the drag go first: hold(before) presses and performs the step
    from `before`, returning the held sample; let_go(before, held) ends it by
    the step's own cancel and returns the idle sample, the button up;
    dismiss(idle) closes the banners and returns the sample the step starts
    over from. The unchanged deadline bounds every retry.
    """
    while True:
        held = hold(before)
        if not banner_shown(held):
            return held
        idle = let_go(before, held)
        if time.monotonic() >= deadline:
            raise TimeoutError('notification banners interrupted a held step until the absolute deadline')
        before = dismiss(idle)


def prove_installed_strip(qmp, agent, reconnect, out, image, read_ppm, record, *, edge=False):
    """Run actual installed input. CI image admission is separate from signed release admission."""
    import hashlib
    import uuid
    from pathlib import Path
    import re
    if type(edge) is not bool:
        raise RuntimeError('genuine explicit installed edge flag missing')
    required = ('commit', 'image_id', 'base_image', 'package_sha256', 'member_sha256')
    if image.get('schema') != 1 or any(key not in image for key in required):
        raise RuntimeError('actual selected image/package identity receipt missing')
    if not re.fullmatch('[0-9a-f]{40}', image['commit']) or not re.fullmatch('[0-9a-f]{64}', image['package_sha256']):
        raise RuntimeError('invalid exact image source/package identity')
    if not re.fullmatch('(sha256:)?[0-9a-f]{64}', image['image_id']) or '@sha256:' not in image['base_image']:
        raise RuntimeError('immutable image/base identity missing')
    root = Path(__file__).resolve().parents[2]
    for name in ('tuna-vm-input', 'tuna-vm-lifecycle', 'tuna-vm-shell-focus'):
        local = root / 'packaging/marlin/vm-lane' / name
        if image['member_sha256'].get('/usr/libexec/' + name) != hashlib.sha256(local.read_bytes()).hexdigest():
            raise RuntimeError('installed fixture/observer differs from exact executing source')
    notification_observer_sha256 = hashlib.sha256(
        (root / 'packaging/marlin/vm-lane/tuna-vm-shell-focus').read_bytes()).hexdigest()
    destination = Path(out) / 'strip-acceptance'
    destination.mkdir(mode=0o700, exist_ok=False)
    nonce = uuid.uuid4().hex
    deadline = time.monotonic() + 120
    transport = QmpDeadline(qmp, deadline)
    receipt = {'schema': 1, 'nonce': nonce, 'image': image, 'completed': False,
               'cleanup_confirmed': False, 'installed_signed_release_qualified': False,
               'native_window_kernel_pid_join_qualified': False, 'cases': [], 'stationary_edge_requested': edge}
    original = None
    started = False
    primary = None
    endpoint_sequence = 0
    button_down = False
    column_chords = False

    def guest(action, *args, budget=12):
        remaining = min(budget, deadline - time.monotonic())
        if remaining <= 0:
            raise TimeoutError('installed strip phase absolute deadline')
        return agent.run(action, *args, timeout=remaining)

    def read(sample_deadline):
        remaining = min(12, sample_deadline - time.monotonic(), deadline - time.monotonic())
        if remaining <= 0:
            raise TimeoutError('installed sample absolute deadline')
        return agent.run('strip-state', nonce, timeout=remaining)

    def ready(mode, previous=None, extra=lambda _sample, _found: True):
        nonlocal endpoint_sequence
        endpoint_sequence += 1
        diagnostic = {'schema': 1, 'phase': endpoint_sequence, 'requested_mode': mode,
                      'scope': 'actual bounded endpoint observations; no framebuffer or release qualification'}
        endpoint_error = None
        def predicate(sample, owner, old):
            found = endpoint(sample, owner, mode=mode, previous=old, edge=edge)
            if not extra(sample, found):
                raise NotReady('specific actual input endpoint absent')
            return {role: {'id': item['id'], 'rect': item['rect']} for role, item in found.items()}
        try:
            return await_endpoint(read, original, predicate,
                                  deadline=min(deadline, time.monotonic() + 15),
                                  previous=previous, evidence=diagnostic)[0]
        except BaseException as error:
            endpoint_error = error
            diagnostic['error_type'] = type(error).__name__
            raise
        finally:
            persistence_error = retain_endpoint_evidence(
                destination / ('endpoint-%02d.json' % endpoint_sequence), diagnostic, endpoint_error)
            if persistence_error is not None:
                receipt.setdefault('endpoint_persistence_failures', []).append(
                    {'phase': endpoint_sequence, 'error_type': persistence_error})

    def move(x, y):
        if not (0 <= x < 1280 and 0 <= y < 800):
            raise RuntimeError('actual input point is outside the admitted viewport')
        transport.command('input-send-event', events=[
            {'type': 'abs', 'data': {'axis': 'x', 'value': int(x * 32767 / 1280)}},
            {'type': 'abs', 'data': {'axis': 'y', 'value': int(y * 32767 / 800)}}])

    def button(down, name='left'):
        nonlocal button_down
        button_down = down
        transport.command('input-send-event', events=[{'type': 'btn', 'data': {'button': name, 'down': down}}])

    def chord(*keys, input_transport=transport):
        input_transport.command('send-key', keys=[{'type': 'qcode', 'data': key} for key in keys], **{'hold-time': 80})

    def observe_notification(sample_deadline, *, fixture=False):
        remaining = min(12, sample_deadline - time.monotonic(), deadline - time.monotonic())
        if remaining <= 0:
            raise TimeoutError('installed notification observation absolute deadline')
        action = 'strip-notification-fixture' if fixture else 'strip-notification-control'
        return agent.run(action, nonce, timeout=remaining)

    def dismiss_banners(label, sample, local_deadline, key_transport, *, fixture=False):
        """Close the banners as a user does; the dismissal joins the receipt even on failure."""
        dismissal = {}
        try:
            sample = dismiss_notification_banner(
                read, lambda sample_deadline: observe_notification(sample_deadline, fixture=fixture),
                lambda *keys: chord(*keys, input_transport=key_transport),
                sample, original, notification_observer_sha256,
                deadline=local_deadline, input_idle=not button_down, evidence=dismissal,
                fixture_control=fixture, edge=edge)
        finally:
            if dismissal:
                receipt.setdefault('notification_dismissals', []).append({'label': label, **dismissal})
        return sample, dismissal

    def cancel_held_move(held, before):
        """The libseat PauseSession of an actual VT round trip cancels, never
        commits, a held strip move; only then does the button come up."""
        vt = int(held['inventory']['session']['VTNr'])
        away = 2 if vt != 2 else 3
        if guest('vt', away)['active_vt'] != f'tty{away}':
            raise RuntimeError('actual VT did not leave original session')
        if guest('vt', vt)['active_vt'] != f'tty{vt}':
            raise RuntimeError('actual VT did not return to original session')
        returned = ready('scroll', extra=lambda sample, found: sample['inventory']['state']['tile_preview'] is None)
        if {role: item['rect'] for role, item in windows(returned, original, edge=edge).items()} != {role: item['rect'] for role, item in before.items()}:
            raise RuntimeError('VT cancellation committed a column move')
        button(False)
        return returned

    def capture(label, sample, role='alpha', *, notification_control=False):
        found = windows(sample, original, edge=edge)
        png = destination / (label + '.png')
        ppm = destination / (label + '.ppm')
        if png.exists() or ppm.exists():
            raise RuntimeError('refuse reused framebuffer capture path')
        capture_begin = time.monotonic()
        local_deadline = capture_begin + 10.0
        capture_deadline = min(deadline, local_deadline)
        capture_transport = QmpDeadline(qmp, capture_deadline)
        # One fixed-size public failure receipt, not frames, inventory, or
        # exception text. Pixel results describe only the latest attempt;
        # None means that format's check was not reached.
        diagnostic = {
            'label': label, 'role': role, 'attempts': 0,
            'capture_begin_monotonic_ns': time.monotonic_ns(),
            'local_deadline_monotonic_ns': int(local_deadline * 1_000_000_000),
            'capture_deadline_monotonic_ns': int(capture_deadline * 1_000_000_000),
            'total_deadline_monotonic_ns': int(deadline * 1_000_000_000),
            'stage': 'png-acquire', 'last_not_ready_reason': None,
            'ppm_rgb_verified': None, 'png_rgb_verified': None,
        }
        attempts = 0
        last_error = None
        try:
            diagnostic['stage'] = 'post-frame-read'
            if notification_control:
                control = guest('strip-notification-create', nonce,
                                budget=min(4, capture_deadline - time.monotonic()))
                if control.get('owner') != original:
                    raise RuntimeError('notification control differs from original fixture owner')
                receipt['notification_control'] = {'id': control['notification_id'],
                                                   'closed_by_public_button': False}
                while time.monotonic() < capture_deadline:
                    sample = read(capture_deadline)
                    if windows(sample, original, edge=edge) != found:
                        raise RuntimeError('actual fixture changed while awaiting controlled notification')
                    _, banners = notification_layers(sample)
                    if banners:
                        observed = observe_notification(capture_deadline, fixture=True)
                        notification_close_control(observed, original, notification_observer_sha256,
                                                   fixture_control=True, edge=edge)
                        sample = observed
                        break
                    time.sleep(min(.05, max(0, capture_deadline - time.monotonic())))
                else:
                    raise TimeoutError('controlled notification did not become visible within capture deadline')
            sample, dismissal = dismiss_banners(label, sample, capture_deadline, capture_transport,
                                                fixture=notification_control)
            if notification_control:
                if dismissal.get('activated') is not True or dismissal.get('confirmed_absent') is not True:
                    raise RuntimeError('controlled notification did not reach its actual public Close endpoint')
                receipt['notification_control']['closed_by_public_button'] = True
            while time.monotonic() < capture_deadline:
                attempts += 1
                diagnostic.update(attempts=attempts, stage='png-acquire',
                                  ppm_rgb_verified=None, png_rgb_verified=None)
                capture_transport.command('screendump', filename=str(png), format='png')
                diagnostic['stage'] = 'ppm-acquire'
                capture_transport.command('screendump', filename=str(ppm), format='ppm')
                diagnostic['stage'] = 'ppm-pixels'
                actual_image = read_ppm(str(ppm))
                if actual_image[:2] != (1280, 800):
                    raise RuntimeError('actual framebuffer dimensions differ from admitted viewport')
                try:
                    diagnostic['ppm_rgb_verified'] = False
                    body = clear_of_hint(found[role]['rect'], sample['inventory']['state'].get('tile_preview'))
                    colored_frame(actual_image, body, COLORS[role])
                    diagnostic['ppm_rgb_verified'] = True
                    # QMP PNG and PPM are separate acquisitions. Validate both actual
                    # images; an earlier unvalidated PNG is not a qualified walkthrough.
                    diagnostic['stage'] = 'png-pixels'
                    from PIL import Image
                    with Image.open(png) as frame:
                        if frame.format != 'PNG' or frame.size != (1280, 800):
                            raise RuntimeError('actual PNG framebuffer format/dimensions differ')
                        png_image = frame.convert('RGB')
                        diagnostic['png_rgb_verified'] = False
                        colored_frame((png_image.width, png_image.height, png_image.tobytes()),
                                      body, COLORS[role])
                        diagnostic['png_rgb_verified'] = True
                    if time.monotonic() >= capture_deadline:
                        raise TimeoutError('installed framebuffer capture exceeded deadline')
                    break
                except NotReady as error:
                    last_error = error
                    # Only source-owned fixed reasons can enter the public receipt.
                    diagnostic['last_not_ready_reason'] = {
                        'fixture body not visibly large enough to prove pixels': 'fixture-body-not-visible',
                        'actual framebuffer differs from owned fixture color': 'fixture-color-mismatch',
                    }.get(str(error), 'other-not-ready')
                    if attempts == 1:
                        png.replace(destination / (label + '-not-ready.png'))
                        ppm.replace(destination / (label + '-not-ready.ppm'))
                    remaining = capture_deadline - time.monotonic()
                    if remaining <= 0:
                        raise
                    diagnostic['stage'] = 'retry-refresh'
                    time.sleep(min(0.25, remaining))
                    refreshed = read(capture_deadline)
                    if windows(refreshed, original, edge=edge) != found:
                        raise RuntimeError('actual window geometry changed while awaiting framebuffer')
                    sample = refreshed
                    if attempts > 1:
                        png.unlink(missing_ok=True)
                        ppm.unlink(missing_ok=True)
            else:
                if last_error is not None:
                    raise last_error
                raise TimeoutError('installed framebuffer capture exceeded deadline')
            diagnostic['stage'] = 'post-frame-read'
            after = read(capture_deadline)
            if time.monotonic() >= capture_deadline:
                raise TimeoutError('installed framebuffer validation exceeded capture deadline')
            if windows(after, original, edge=edge) != found:
                raise RuntimeError('actual window geometry changed across framebuffer acquisition')
        except BaseException:
            diagnostic['failure_monotonic_ns'] = time.monotonic_ns()
            receipt['capture_failure'] = diagnostic
            raise
        entry = {'label': label, 'sample': sample, 'after': after,
                 'png_sha256': hashlib.sha256(png.read_bytes()).hexdigest(),
                 'ppm_sha256': hashlib.sha256(ppm.read_bytes()).hexdigest(),
                 'capture_completed_monotonic_ns': time.monotonic_ns(),
                 'capture_attempts': attempts,
                 'png_rgb_verified': True, 'ppm_rgb_verified': True,
                 'same_acquisition_qualified': False, 'presented_latency_qualified': False}
        receipt['cases'].append(entry)
        return after

    try:
        # Launch uncertainty exists before QGA send; a lost reply is never
        # represented as an absent fixture or successful cleanup.
        started = True
        admitted = guest('strip-edge-start' if edge else 'strip-start', nonce)
        original = admitted['owner']
        for name, identity in original['core'].items():
            if identity['exe_sha256'] != image['member_sha256'].get('/usr/bin/' + name):
                raise RuntimeError('running native executable differs from selected installed image')
        first = ready('gnome')
        found = windows(first, original, edge=edge)
        alpha = found['alpha']['rect']
        # The actual staggered floating map can cover any part of Alpha with
        # later fixture windows, in a run-dependent order. Click a point no
        # other fixture window covers; the following endpoint still requires
        # the actual Alpha ID to gain focus.
        move(*exposed_point(alpha, [item['rect'] for role, item in found.items() if role != 'alpha']))
        button(True)
        button(False)
        try:
            first = ready('gnome', extra=lambda sample, found: sample['inventory']['state']['focused'] == found['alpha']['id'])
        except BaseException:
            # Diagnostic only: what actually sat under the click when Alpha
            # never gained focus. It cannot qualify anything.
            try:
                transport.command('screendump', filename=str(destination / 'focus-click-miss.png'), format='png')
            except Exception as error:
                receipt['focus_click_miss_screendump_error'] = type(error).__name__
            raise
        initial_ids = {w['id']: w['workspace'] for w in first['inventory']['state']['windows']}
        initial_rects = {w['id']: w['rect'] for w in first['inventory']['state']['windows']}
        capture('01-floating', first)
        chord('meta_l', 'shift', 't')
        strip = ready('scroll', first)
        if {w['id']: w['workspace'] for w in strip['inventory']['state']['windows']} != initial_ids:
            raise RuntimeError('mode toggle changed actual window/workspace identities')
        capture('02-strip-enabled', strip)
        # The steps below need Beta as Alpha's right neighbor, but the focus
        # click raised Alpha to the last column. Carry it with the actual
        # Super+Shift+arrow column move, one observed slot at a time.
        for _ in range(len(strip['inventory']['state']['windows'])):
            gap = beta_gap(strip, original, edge=edge)
            if gap == 1:
                break
            step = -1 if gap < 1 else 1
            chord('meta_l', 'shift', 'left' if step < 0 else 'right')
            want = gap_after_move(gap, step)
            strip = ready('scroll', strip, extra=lambda sample, found, want=want: (
                beta_gap(sample, original, edge=edge) == want
                and sample['inventory']['state']['focused'] == found['alpha']['id']))
        if beta_gap(strip, original, edge=edge) != 1:
            raise RuntimeError('actual column moves did not make Beta the right neighbor of Alpha')
        # Actual preset input must resize this same client's allocated/painted buffer.
        before_width = windows(strip, original, edge=edge)['alpha']['rect'][2]
        chord('meta_l', 'r')
        preset = ready('scroll', strip, extra=lambda sample, found: found['alpha']['rect'][2] != before_width)
        capture('03-preset-width', preset)
        # Navigation must reach another actual native window and come back.
        chord('meta_l', 'right')
        neighbor = ready('scroll', preset, extra=lambda sample, found: sample['inventory']['state']['focused'] == found['beta']['id'])
        capture('04-navigation-beta', neighbor, 'beta')
        chord('meta_l', 'left')
        owner = ready('scroll', neighbor, extra=lambda sample, found: sample['inventory']['state']['focused'] == found['alpha']['id'])
        # Real GTK bottom-right grip requests xdg resize. Keep target within
        # the viewport; choose a shrink if the current preset reaches the edge.
        rect = windows(owner, original, edge=edge)['alpha']['rect']
        x, y = rect[0] + rect[2] - 6, rect[1] + rect[3] - 6
        delta = 53 if x + 53 < 1270 else -53
        move(x, y)
        button(True)
        # The virtual tablet reports position and buttons together, so a move
        # queued right behind the press can carry it to the later point: run
        # 38726161191 pressed at x+12, in the gap past Alpha's edge. GTK's drag
        # begins on the press itself; see it land before moving.
        pressed = ready('scroll', extra=lambda sample, found: sample['fixture']['windows']['alpha']['resize_requests'] > owner['fixture']['windows']['alpha']['resize_requests'])
        move(x + (12 if delta > 0 else -12), y)
        move(x + delta, y)
        resized = ready('scroll', pressed, extra=lambda sample, found: found['alpha']['rect'][2] == rect[2] + delta)
        button(False)
        resized = ready('scroll', extra=lambda sample, found: found['alpha']['rect'][2] == rect[2] + delta)
        capture('05-pointer-width', resized)
        # Alpha leaves the strip once dragged 8px and the other columns close
        # up, possibly under a moved view, so every drop target comes from the
        # settled strip after the first 12px. As with the resize grip above, a
        # motion queued right behind the press can carry the press along, with
        # no travel left to lift Alpha: see the press start the move first.
        def held_alpha(sample, found):
            return (sample['inventory']['state']['tile_preview'] or {}).get('window') == found['alpha']['id']
        def lifted_alpha(sample, found):
            return held_alpha(sample, found) and strip_closed_up(sample, remaining_columns(sample, found, 'alpha'))
        def title_move_since(before):
            return lambda sample, found: (
                sample['fixture']['windows']['alpha']['move_requests']
                > before['fixture']['windows']['alpha']['move_requests'] and held_alpha(sample, found))
        # Reorder via actual custom titlebar Gdk begin_move. The compositor
        # drops at the column boundary nearest the pointer (niri insert
        # position), so carry the press to the middle height of Beta's right
        # quarter: the gap after Beta, not Beta's top edge, is nearest.
        current = windows(resized, original, edge=edge)
        alpha = current['alpha']['rect']
        origin_x, origin_y = alpha[0] + 24, alpha[1] + 20
        move(origin_x, origin_y)
        button(True)
        ready('scroll', extra=title_move_since(resized))
        move(origin_x + 12, origin_y)
        dragging = ready('scroll', extra=lifted_alpha)
        target_x, target_y = lifted_drop_target(
            dragging, windows(dragging, original, edge=edge), 'alpha', 'beta', 'after', (origin_x, origin_y))
        move(target_x, target_y)
        def after_beta(sample, found):
            preview = sample['inventory']['state']['tile_preview'] or {}
            bar = preview.get('rect', [])
            hint = insert_hint_x(remaining_columns(sample, found, 'alpha'),
                                 drop_slot(sample, found, 'alpha', 'beta') + 1)
            return (preview.get('window') == found['alpha']['id'] and len(bar) == 4
                    and bar[2] == INSERT_HINT and bar[0] == hint)
        hinted = ready('scroll', extra=after_beta)
        # A real second button must not replace the initiating owner.
        still_owned = second_button_keeps_drag(ready, button, hinted, windows(hinted, original, edge=edge), after_beta)
        button(False)
        reordered = ready('scroll', still_owned, extra=lambda sample, found: (sample['inventory']['state']['tile_preview'] is None and found['alpha']['rect'][0] > found['beta']['rect'][0]))
        capture('06-pointer-reorder', reordered)
        # The actual libseat PauseSession callback must cancel, not commit,
        # a held titlebar move when switching VT and returning.
        before_cancel = windows(reordered, original, edge=edge)
        rect = before_cancel['alpha']['rect']
        # Grab near the visible right side of the title; then carry the
        # pointer to the middle height of Beta's left quarter, where the gap
        # before Beta is the nearest boundary.
        grab_x = min(1250, rect[0] + rect[2] - 24)
        if not rect[0] < grab_x < rect[0] + rect[2]:
            raise RuntimeError('actual cancellation title target is not visible')
        move(grab_x, rect[1] + 20)
        button(True)
        ready('scroll', extra=title_move_since(reordered))
        move(grab_x - 12, rect[1] + 20)
        lifted = ready('scroll', extra=lifted_alpha)
        target_x, target_y = lifted_drop_target(
            lifted, windows(lifted, original, edge=edge), 'alpha', 'beta', 'before', (grab_x, rect[1] + 20))
        move(target_x, target_y)
        def before_beta(sample, found):
            preview = sample['inventory']['state']['tile_preview'] or {}
            bar = preview.get('rect', [])
            hint = insert_hint_x(remaining_columns(sample, found, 'alpha'),
                                 drop_slot(sample, found, 'alpha', 'beta'))
            return (preview.get('window') == found['alpha']['id'] and len(bar) == 4
                    and bar[2] == INSERT_HINT and bar[0] == hint)
        held = ready('scroll', extra=before_beta)
        # This observed insertion would change [Beta, A, ...] on release.
        # Cancellation must instead preserve every original canonical rectangle.
        if before_cancel['alpha']['rect'][0] <= before_cancel['beta']['rect'][0]:
            raise RuntimeError('cancel control did not start after Beta')
        returned = cancel_held_move(held, before_cancel)
        capture('07-vt-cancel', returned)
        # Compositor-owned Super+drag (GNOME's and niri's modifier move): the
        # press lands in Alpha's body, where the client starts no move, so
        # only the compositor can carry Alpha back before Beta; the client
        # sees neither the press nor its release.
        current = windows(returned, original, edge=edge)
        rect, beta_rect = current['alpha']['rect'], current['beta']['rect']
        if rect[0] <= beta_rect[0]:
            raise RuntimeError('Super drag control did not start after Beta')
        grab_x = min(1250, rect[0] + rect[2] - 24)
        grab_y = rect[1] + rect[3] // 2
        if not (max(rect[0], 0) < grab_x < rect[0] + rect[2] - 16 and rect[1] + 40 < grab_y):
            raise RuntimeError('actual Super drag body target is not visible')
        move(grab_x, grab_y)
        button(True)
        button(False)
        clicked = ready('scroll', extra=lambda sample, found: (
            sample['inventory']['state']['focused'] == found['alpha']['id']
            and sample['fixture']['windows']['alpha']['delivered_buttons'] > returned['fixture']['windows']['alpha']['delivered_buttons']))
        current = windows(clicked, original, edge=edge)
        rect = current['alpha']['rect']
        grab_x = min(1250, rect[0] + rect[2] - 24)
        if not max(rect[0], 0) < grab_x < rect[0] + rect[2] - 16:
            raise RuntimeError('actual Super drag body target left the viewport')
        move(grab_x, grab_y)
        clicked_counts = clicked['fixture']['windows']['alpha']
        def unclaimed(sample):
            counts = sample['fixture']['windows']['alpha']
            return all(counts[field] == clicked_counts[field] for field in ('move_requests', 'resize_requests', 'delivered_buttons'))
        def held_keys(sample):
            count = sample['inventory']['state'].get('seat_pressed_key_count')
            if type(count) is not int or count < 0:
                raise RuntimeError('genuine compositor held-key count missing')
            return count
        if held_keys(clicked) != 0:
            raise RuntimeError('a key was already held before the Super drag')
        def super_key(down):
            transport.command('input-send-event', events=[
                {'type': 'key', 'data': {'down': down, 'key': {'type': 'qcode', 'data': 'meta_l'}}}])
        super_key(True)
        super_released = False
        try:
            # Keyboard and tablet are separate guest devices: see the
            # compositor seat hold Super before the tablet press, or the
            # press could land as a plain client click.
            ready('scroll', extra=lambda sample, found: held_keys(sample) == 1 and unclaimed(sample))
            button(True)
            ready('scroll', extra=lambda sample, found: held_alpha(sample, found) and unclaimed(sample))
            move(grab_x - 12, grab_y)
            lifted = ready('scroll', extra=lambda sample, found: lifted_alpha(sample, found) and unclaimed(sample))
            target_x, target_y = lifted_drop_target(
                lifted, windows(lifted, original, edge=edge), 'alpha', 'beta', 'before', (grab_x, grab_y))
            move(target_x, target_y)
            ready('scroll', extra=lambda sample, found: before_beta(sample, found) and unclaimed(sample))
            button(False)
            ready('scroll', extra=lambda sample, found: (
                sample['inventory']['state']['tile_preview'] is None and unclaimed(sample)
                and found['alpha']['rect'][0] < found['beta']['rect'][0]))
            super_key(False)
            super_released = True
            # The press disarmed the Super tap, so its release opens no
            # overview (windows() rejects one). The release need not repaint
            # anything: wait on the seat, not on a newer frame.
            returned = ready('scroll', extra=lambda sample, found: (
                held_keys(sample) == 0 and unclaimed(sample)
                and found['alpha']['rect'][0] < found['beta']['rect'][0]))
        finally:
            if not super_released:
                super_key(False)
        if {role: item['rect'][2:] for role, item in windows(returned, original, edge=edge).items()} != {role: item['rect'][2:] for role, item in current.items()}:
            raise RuntimeError('Super drag reorder changed actual column sizes')
        capture('08-super-drag-reorder', returned)
        # niri's column chords on actual keys. Super+Shift+] puts the lone, focused
        # Alpha at the bottom of Beta's column (Beta's width), the two
        # sharing its height evenly.
        lone = windows(returned, original, edge=edge)
        full = lone['alpha']['rect'][3]
        if (lone['alpha']['rect'][0] >= lone['beta']['rect'][0]
                or returned['inventory']['state']['focused'] != lone['alpha']['id']):
            raise RuntimeError('consume control is not a focused Alpha left of Beta')
        chord('meta_l', 'shift', 'bracket_right')
        column = {'width': lone['beta']['rect'][2], 'full': full, 'y': lone['beta']['rect'][1]}
        def focused(sample, found, role):
            return sample['inventory']['state']['focused'] == found[role]['id']
        def shared(sample, found):
            return column_stack(found, 'beta', 'alpha', **column) and focused(sample, found, 'alpha')
        consumed = ready('scroll', returned, extra=shared)
        capture('09-column-consume', consumed)
        # The rest of niri's column chords (P-WM-07). Super+Up/Down walk
        # focus inside the shared column and move nothing; a focus change
        # need not repaint, so no newer render is required.
        chord('meta_l', 'up')
        ready('scroll', extra=lambda sample, found: (
            column_stack(found, 'beta', 'alpha', **column) and focused(sample, found, 'beta')))
        chord('meta_l', 'down')
        walked = ready('scroll', extra=shared)
        # Super+Shift+[ expels the shared, focused Alpha into a new column on the
        # left with the column's width; both are full height again.
        chord('meta_l', 'shift', 'bracket_left')
        def alpha_left(sample, found):
            return columns_apart(found, 'alpha', 'beta', **column) and focused(sample, found, 'alpha')
        expelled = ready('scroll', walked, extra=alpha_left)
        # Super+I takes the next column's top window, Beta, to the bottom of
        # the focused column.
        chord('meta_l', 'i')
        taken = ready('scroll', expelled, extra=lambda sample, found: (
            column_stack(found, 'alpha', 'beta', **column) and focused(sample, found, 'alpha')))
        # Super+O sends the focused column's bottom window, Beta, out to a new
        # column on the right; focus stays on Alpha.
        chord('meta_l', 'o')
        sent = ready('scroll', taken, extra=alpha_left)
        # Super+Shift+] again: the lone Alpha joins Beta's column, as above.
        chord('meta_l', 'shift', 'bracket_right')
        consumed = ready('scroll', sent, extra=shared)
        column_chords = True
        # Real GTK bottom-right grip of the top window (Beta): its bottom
        # edge is the boundary inside the column, so dragging it up gives
        # Beta a fixed height and Alpha the rest (niri set-window-height).
        stacked = windows(consumed, original, edge=edge)
        top, below = stacked['beta']['rect'], stacked['alpha']['rect']
        x, y = top[0] + top[2] - 6, top[1] + top[3] - 6
        move(x, y)
        button(True)
        grip = ready('scroll', extra=lambda sample, found: sample['fixture']['windows']['beta']['resize_requests'] > consumed['fixture']['windows']['beta']['resize_requests'])
        move(x, y - 12)
        move(x, y - 60)
        def heights_moved(sample, found):
            alpha, beta = found['alpha']['rect'], found['beta']['rect']
            return (beta[3] == top[3] - 60 and beta[1] == top[1] and beta[2] == top[2]
                    and alpha[1] == below[1] - 60 and alpha[3] == below[3] + 60
                    and alpha[0] == beta[0] and alpha[2] == beta[2])
        ready('scroll', grip, extra=heights_moved)
        button(False)
        heights = ready('scroll', extra=heights_moved)
        capture('10-column-height', heights, 'beta', notification_control=True)
        # Super+Shift+] on the shared, focused Beta expels it into a new column on
        # the right with the column's width; both are full height again.
        if heights['inventory']['state']['focused'] != stacked['beta']['id']:
            raise RuntimeError('expel control is not the focused Beta')
        chord('meta_l', 'shift', 'bracket_right')
        def apart(sample, found):
            alpha, beta = found['alpha']['rect'], found['beta']['rect']
            return (alpha[1] == beta[1] == top[1] and alpha[3] == beta[3] == full
                    and beta[0] == alpha[0] + alpha[2] + STRIP_GAP and alpha[2] == beta[2] == top[2]
                    and sample['inventory']['state']['focused'] == found['beta']['id'])
        returned = ready('scroll', heights, extra=apart)
        capture('11-column-expel', returned, 'beta')
        if edge:
            before_edge = returned
            label = '12-stationary-delta-revealed'

            def edge_hold(before):
                rect = windows(before, original, edge=True)['alpha']['rect']
                move(rect[0] + 24, rect[1] + 20)
                button(True)
                move(rect[0] + 36, rect[1] + 20)
                # The virtual tablet reports position and buttons together: a
                # motion queued behind a press the guest has not read yet carries
                # the press along. Run 40891830621 pressed at x=1278.9, past every
                # window, so no drag began. See Alpha's titlebar drag own the
                # pointer before the edge motion.
                ready('scroll', extra=lambda sample, found: (
                    sample['fixture']['windows']['alpha']['move_requests']
                    > before['fixture']['windows']['alpha']['move_requests']
                    and (sample['inventory']['state']['tile_preview'] or {}).get('window') == found['alpha']['id']))
                # ONE movement into the band; the following observer has no input
                # capability and cannot repeatedly drive the viewport itself.
                move(1279, rect[1] + 20)
                held, observations = await_stationary_edge(
                    read, original, before, deadline=min(deadline, time.monotonic() + 60),
                    interrupted=banner_shown)
                if banner_shown(held):
                    receipt.setdefault('held_step_interruptions', []).append(
                        {'label': label, 'observations': len(observations)})
                else:
                    receipt['stationary_edge'] = {'observations': observations,
                        'stationary_input_verified': True, 'sampled_not_every_frame': True,
                        'presented_latency_qualified': False}
                return held

            def edge_let_go(before, held):
                return cancel_held_move(held, windows(before, original, edge=True))

            def edge_dismiss(idle):
                local_deadline = min(deadline, time.monotonic() + 10.0)
                return dismiss_banners('released-' + label, idle, local_deadline,
                                       QmpDeadline(qmp, local_deadline))[0]

            terminal = hold_clear_of_banners(before_edge, edge_hold, edge_let_go, edge_dismiss, deadline=deadline)
            capture(label, terminal, 'delta')
            final = windows(terminal, original, edge=True)
            bar = terminal['inventory']['state']['tile_preview']['rect']
            columns = remaining_columns(terminal, final, 'alpha')
            after = drop_slot(terminal, final, 'alpha', 'delta') + 1
            if after != len(columns) or bar[0] != insert_hint_x(columns, after):
                raise RuntimeError('actual stationary insertion is not after Delta')
            button(False)
            returned = ready('scroll', terminal, extra=lambda sample, found:
                sample['inventory']['state']['tile_preview'] is None and
                found['alpha']['rect'][0] > found['delta']['rect'][0])
            capture('13-stationary-matching-release', returned)
        chord('meta_l', 'shift', 't')
        restored = ready('gnome', returned)
        if {w['id']: w['workspace'] for w in restored['inventory']['state']['windows']} != initial_ids:
            raise RuntimeError('mode restore changed actual native identities')
        if {w['id']: w['rect'] for w in restored['inventory']['state']['windows']} != initial_rects:
            raise RuntimeError('mode restore lost independent floating rectangles')
        capture('14-floating-restored' if edge else '12-floating-restored', restored)
        if time.monotonic() >= deadline:
            raise TimeoutError('installed strip completion exceeded absolute deadline')
        receipt['completed'] = True
    except BaseException as error:
        primary = error
        receipt['error_type'] = type(error).__name__
    finally:
        if started:
            cleanup_agent = None
            try:
                # Never reuse a failed stream's buffered replies: every
                # transport failure poisons (closes) it, so clean up on an
                # independently synchronized stream then. A healthy primary
                # has no stale replies, and it must be used: QEMU's guest
                # agent socket serves one client at a time, so a second
                # stream beside it never synchronizes (marlin-vm
                # 38757056152 timed out cleaning up a fully passing run).
                primary_healthy = getattr(agent, 'poisoned', True) is False
                cleanup_agent = agent if primary_healthy else reconnect()
                cleanup = cleanup_agent.run('strip-stop', nonce, timeout=10)
                receipt['cleanup'] = cleanup
                receipt['cleanup_confirmed'] = cleanup.get('cleanup_confirmed') is True
                if not receipt['cleanup_confirmed']:
                    raise RuntimeError('owned fixture cleanup unconfirmed')
            except BaseException as error:
                receipt['completed'] = False
                receipt['cleanup_error_type'] = type(error).__name__
                # The guest agent's error carries strip-stop's own bounded
                # failure record (exception, message, stage); keep it here.
                receipt['cleanup_error'] = str(error)[:2048]
                if primary is None:
                    primary = error
            finally:
                if cleanup_agent is not None and cleanup_agent is not agent:
                    cleanup_agent.close()
        (destination / 'receipt.json').write_text(json.dumps(receipt, indent=2) + '\n')
    # Proven by its own endpoints even when a later strip step fails.
    record('V-STRIP-COLUMN-CHORDS', column_chords,
           'Super+Up/Down walk focus inside a shared column; Super+Shift+[ expels left, Super+I takes the next '
           "column's top window, Super+O sends the bottom one right, Super+Shift+] consumes back; widths and "
           'heights per niri' if column_chords else 'installed strip failed before the column chords completed')
    if primary is not None:
        record('V-STRIP-INSTALLED', False, 'actual installed strip input/identity/pixels/cleanup failed; receipt retained')
        raise primary
    record('V-STRIP-INSTALLED', True, f"{len(receipt['cases'])} actual installed strip frames, same native identities, mode restore and exact owned fixture cleanup")
    if edge:
        record('V-STRIP-EDGE-STATIONARY', True, 'one real edge motion, unchanged actual pointer/counters, live viewport/new frames, terminal Delta PNG/PPM and matching release')
    return receipt
