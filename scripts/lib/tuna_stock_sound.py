"""Pure readings of one `pw-dump` graph for the stock Sound panel proof."""
import json

DEFAULT_SINK = 'default.audio.sink'
DEFAULT_SOURCE = 'default.audio.source'


def default_node(graph, key):
    """The node name the `default` metadata holds for `key`, or None."""
    for item in graph:
        if (item.get('props') or {}).get('metadata.name') != 'default':
            continue
        for entry in item.get('metadata') or []:
            if entry.get('subject') == 0 and entry.get('key') == key:
                value = entry.get('value')
                if isinstance(value, str):
                    value = json.loads(value)
                return value.get('name') if isinstance(value, dict) else None
    return None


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
    if node is None:
        return None
    for props in (node['info'].get('params') or {}).get('Props') or []:
        if props.get('channelVolumes'):
            return [float(volume) for volume in props['channelVolumes']]
    raise ValueError(f'{name} reports no channel volumes')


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
