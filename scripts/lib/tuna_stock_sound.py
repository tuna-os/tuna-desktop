"""Pure readings of PipeWire graphs, accessibility records and sound themes
for the stock Sound panel proof."""
import json

DEFAULT_SINK = 'default.audio.sink'
DEFAULT_SOURCE = 'default.audio.source'
# The user's explicit choice, which WirePlumber keeps when a device appears.
CONFIGURED_SINK = 'default.configured.audio.sink'
# Where pipewire-pulse keeps PulseAudio's `sink-input-by-media-role:event`,
# the entry GNOME Settings' System Sounds slider writes.
SYSTEM_SOUNDS = 'restore.stream.Output/Audio.media.role:Notification'


def metadata_value(graph, name, key):
    """The global `key` of the metadata called `name`, decoded, or None."""
    for item in graph:
        if (item.get('props') or {}).get('metadata.name') != name:
            continue
        for entry in item.get('metadata') or []:
            if entry.get('subject') == 0 and entry.get('key') == key:
                value = entry.get('value')
                return json.loads(value) if isinstance(value, str) else value
    return None


def default_node(graph, key):
    """The node name the `default` metadata holds for `key`, or None."""
    value = metadata_value(graph, 'default', key)
    return value.get('name') if isinstance(value, dict) else None


def system_sounds(graph):
    """The stored System Sounds entry, or None before anything set it."""
    return metadata_value(graph, 'route-settings', SYSTEM_SOUNDS)


def named_node(graph, name):
    """The one node called `name`, or None; two are an error."""
    nodes = [item for item in graph
             if item.get('type') == 'PipeWire:Interface:Node'
             and ((item.get('info') or {}).get('props') or {}).get('node.name') == name]
    if len(nodes) > 1:
        raise ValueError(f'{len(nodes)} nodes are named {name}')
    return nodes[0] if nodes else None


def node_state(graph, name):
    """The node's state, such as `running`, or None without the node."""
    node = named_node(graph, name)
    return None if node is None else node['info'].get('state')


def channel_volumes(graph, name):
    """The node's linear per-channel volumes, or None without the node."""
    node = named_node(graph, name)
    return None if node is None else node_volumes(node, name)


def volume_props(node, name):
    for props in (node['info'].get('params') or {}).get('Props') or []:
        if props.get('channelVolumes'):
            return props
    raise ValueError(f'{name} reports no channel volumes')


def node_volumes(node, name):
    return [float(volume) for volume in volume_props(node, name)['channelVolumes']]


def channels(graph, name):
    """The node's linear volume by channel position, such as `LFE`, from its
    own channel map, or None without the node."""
    node = named_node(graph, name)
    if node is None:
        return None
    volumes = node_volumes(node, name)
    positions = volume_props(node, name).get('channelMap') or []
    if len(positions) != len(volumes) or len(set(positions)) != len(positions):
        raise ValueError(f'{name} maps the {len(volumes)} volumes {volumes} to the channels {positions}')
    return dict(zip(positions, volumes))


def level_command(identifier, count, percent):
    """The command that puts all `count` channels of a node at one level.

    `wpctl set-volume` only sets the volumes a node already has, and
    WirePlumber gives a new node without a format two, whatever its channels.
    """
    props = {'channelVolumes': [round((percent / 100) ** 3, 6)] * count}
    return ['pw-cli', 'set-param', str(identifier), 'Props', json.dumps(props)]


def off_level(levels, percent, tolerance):
    """Why a `channels` reading is not at one level, or None when it is."""
    if levels is None:
        return 'the node is gone'
    level = (percent / 100) ** 3
    if all(abs(volume - level) <= tolerance for volume in levels.values()):
        return None
    return f'the channels are at {levels}, not all at {level:.6f}'


def pw_cli_error(status, stderr):
    """What a `pw-cli` command failed with, on one line, or None.

    It exits 0 also when the command fails, and says so in an `Error:` line;
    its other lines are warnings, such as a missing RTKit.
    """
    errors = [line.strip() for line in stderr.splitlines() if line.startswith('Error:')]
    if status == 0 and not errors:
        return None
    return f'exit status {status}: ' + ('; '.join(errors) or ' '.join(stderr.split()) or 'no message')


def changed_channels(before, after, tolerance=1e-4):
    """The positions whose volume differs between two `channels` readings."""
    if before.keys() != after.keys():
        raise ValueError(f'the channels changed: {list(before)} -> {list(after)}')
    return {position for position in before if abs(before[position] - after[position]) > tolerance}


def monitor_updates(text):
    """The complete updates `pw-dump --monitor` wrote: one array after another."""
    decoder, updates, position = json.JSONDecoder(), [], 0
    while (position := text.find('[', position)) >= 0:
        try:
            update, position = decoder.raw_decode(text, position)
        except json.JSONDecodeError:  # still being written
            break
        updates.append(update)
    return updates


def played_alerts(updates, event):
    """The channel volumes of each `event` sound that played and ended.

    libcanberra names the sound in `event.id`, and pipewire-pulse gives its
    `event` role as `Notification`. WirePlumber restores the level just after
    the stream appears, so the last reading is what was heard.
    """
    alive, played = {}, []
    for item in (item for update in updates for item in update):
        if item.get('info') is None:
            last = alive.pop(item['id'], None)
            if last is not None and last['info'].get('state') == 'running':
                played.append(node_volumes(last, event))
            continue
        props = item['info'].get('props') or {}
        if props.get('media.role') == 'Notification' and props.get('event.id') == event:
            alive[item['id']] = item
    return played


def slider_percent(volumes):
    """The slider level GNOME shows: the loudest channel, on the cubic scale."""
    return max(volumes) ** (1 / 3) * 100


def same_balance(left, right, tolerance=.02):
    """Whether two stereo readings have the same left/right ratio, on the
    cubic scale the sliders use; silence has none."""
    if min(len(left), len(right)) != 2 or len(left) != len(right) or min(*left, *right) <= 0:
        return False
    return abs((left[0] / left[1]) ** (1 / 3) - (right[0] / right[1]) ** (1 / 3)) <= tolerance


def same_volumes(left, right, tolerance=1e-4):
    """Whether two readings agree on every channel (or on the absence)."""
    if left is None or right is None:
        return left is right
    return len(left) == len(right) and all(abs(a - b) <= tolerance for a, b in zip(left, right))


def summary(graph, names):
    """Both defaults and every named node's channel volumes."""
    return {'sink': default_node(graph, DEFAULT_SINK),
            'source': default_node(graph, DEFAULT_SOURCE),
            'volumes': {name: channel_volumes(graph, name) for name in names}}


def row_control(records, label, role):
    """The index of the one showing `role` in the list row labelled `label`.

    Every application's slider has the same accessible name, so only its
    row's label tells which stream it belongs to.
    """
    found = set()
    for text in records:
        if not (text['showing'] and text['role'] == 'label' and text['name'] == label):
            continue
        rows = [index for index in text['ancestors'] if records[index]['role'] == 'list item']
        if rows:
            found.update(index for index, record in enumerate(records)
                         if record['showing'] and record['role'] == role and rows[-1] in record['ancestors'])
    if len(found) > 1:
        raise ValueError(f'{len(found)} showing {role} controls are in rows labelled {label}')
    return found.pop() if found else None


def sliders(records):
    """Every slider of an accessible tree, hidden ones too."""
    return [{key: record[key] for key in ('name', 'value', 'showing', 'focused')}
            for record in records if record['role'] == 'slider']


def failure_report(parts):
    """One line per labelled reading, for the log of a journey that failed.

    A reading that fails itself is named in its line: the report must not
    replace the error it explains.
    """
    lines = []
    for label, read in parts.items():
        try:
            value = repr(read())
        except Exception as error:  # whatever is broken is what is reported
            value = f'not readable: {error!r}'
        lines.append(f'at the failure, {label}: {value}')
    return lines


def options(records, names):
    """The showing radio button of each of `names` that has one."""
    found = {}
    for index, record in enumerate(records):
        if record['showing'] and record['role'] == 'radio button' and record['name'] in names:
            if record['name'] in found:
                raise ValueError(f'2 showing options are named {record["name"]}')
            found[record['name']] = index
    return found


def checked_option(records, names):
    """The one checked option, or None."""
    checked = [name for name, index in options(records, names).items() if records[index]['checked']]
    return checked[0] if len(checked) == 1 else None


def focused_option(records, names):
    """The option whose radio button, or the list item holding it, has focus."""
    for name, index in options(records, names).items():
        rows = [row for row in records[index]['ancestors'] if records[row]['role'] == 'list item']
        if any(records[place]['focused'] for place in (index, *rows)):
            return name
    return None


def bell_themes(calls):
    """The sound theme each logged player call for the window system bell asks
    for, oldest first; None for a bell that names no theme. One call is one
    line of tab-separated arguments."""
    prefix, themes = 'canberra.xdg-theme.name=', []
    for line in calls.splitlines():
        arguments = line.split('\t')
        if arguments[:2] == ['--id', 'bell-window-system']:
            named = [argument.removeprefix(prefix) for argument in arguments if argument.startswith(prefix)]
            themes.append(named[0] if len(named) == 1 else None)
    return themes


def sound_files(directory):
    """Every file under a user's sound theme directory, links unfollowed,
    with its modification time: a rewrite with the same content shows too."""
    files = {}
    for path in sorted(directory.rglob('*')):
        if path.is_symlink():
            content = {'link': str(path.readlink())}
        elif path.is_file():
            content = {'text': path.read_text(errors='replace')}
        else:
            continue
        files[str(path.relative_to(directory))] = {**content, 'mtime_ns': path.lstat().st_mtime_ns}
    return files


def alert_target(files, theme):
    """The file both of a theme's bell sounds link to, or None."""
    targets = {files.get(f'{theme}/{name}.ogg', {}).get('link') for name in ('bell-terminal', 'bell-window-system')}
    return targets.pop() if len(targets) == 1 else None
