#!/usr/bin/env python3
"""The stock Sound panel proof reads PipeWire graphs correctly."""
import copy
import json
from pathlib import Path
import tempfile
import unittest

import tuna_stock_sound as sound


def node(name, volumes, identifier=40):
    return {'id': identifier, 'type': 'PipeWire:Interface:Node',
            'info': {'props': {'node.name': name},
                     'params': {'Props': [{'volume': 1.0, 'mute': False, 'channelVolumes': volumes},
                                          {'params': []}]}}}


def metadata(name, entries):
    return {'id': 30, 'type': 'PipeWire:Interface:Metadata', 'props': {'metadata.name': name},
            'metadata': entries}


def entry(key, value, subject=0):
    return {'subject': subject, 'key': key, 'type': 'Spa:String:JSON', 'value': value}


GRAPH = [
    {'id': 0, 'type': 'PipeWire:Interface:Core', 'info': {'props': {}}},
    metadata('settings', [entry('default.audio.sink', {'name': 'wrong'})]),
    metadata('default', [entry('default.configured.audio.sink', {'name': 'configured'}),
                         entry('default.audio.sink', {'name': 'other-subject'}, subject=7),
                         entry('default.audio.sink', {'name': 'second'}),
                         entry('default.audio.source', json.dumps({'name': 'mic'}))]),
    node('first', [.027, .027]), node('second', [.1, .343], 41), node('mic', [1.0, 1.0], 42)]


class GraphTests(unittest.TestCase):
    def test_default_is_the_effective_one_as_an_object_or_text(self):
        self.assertEqual(sound.default_node(GRAPH, sound.DEFAULT_SINK), 'second')
        self.assertEqual(sound.default_node(GRAPH, sound.DEFAULT_SOURCE), 'mic')

    def test_missing_default_is_none(self):
        self.assertIsNone(sound.default_node([], sound.DEFAULT_SINK))
        self.assertIsNone(sound.default_node([metadata('default', [entry('default.audio.sink', None)])],
                                             sound.DEFAULT_SINK))

    def test_channel_volumes(self):
        self.assertEqual(sound.channel_volumes(GRAPH, 'second'), [.1, .343])
        self.assertIsNone(sound.channel_volumes(GRAPH, 'vanished'))
        with self.assertRaisesRegex(ValueError, 'no channel volumes'):
            sound.channel_volumes([node('silent', [])], 'silent')

    def test_duplicate_names_are_refused(self):
        with self.assertRaisesRegex(ValueError, '2 nodes'):
            sound.named_node(GRAPH + [node('first', [1.0], 50)], 'first')

    def test_slider_shows_the_loudest_channel(self):
        self.assertAlmostEqual(sound.slider_percent([.027, .343]), 70)
        self.assertAlmostEqual(sound.slider_percent([.343, .027]), 70)

    def test_same_balance_refuses_one_level_on_every_channel(self):
        before = [.117649, .343]
        self.assertTrue(sound.same_balance(before, [volume * .6 for volume in before]))
        self.assertFalse(sound.same_balance(before, [.216, .216]))
        self.assertFalse(sound.same_balance(before, before[::-1]))
        self.assertFalse(sound.same_balance(before, [0, 0]))
        self.assertFalse(sound.same_balance(before, [.216]))

    def test_same_volumes(self):
        self.assertTrue(sound.same_volumes([.1, .2], [.10001, .2]))
        self.assertFalse(sound.same_volumes([.1, .2], [.1, .21]))
        self.assertFalse(sound.same_volumes([.1], [.1, .1]))
        self.assertFalse(sound.same_volumes(None, [.1]))
        self.assertTrue(sound.same_volumes(None, None))

    def test_summary(self):
        self.assertEqual(sound.summary(copy.deepcopy(GRAPH), ('first', 'gone')),
                         {'sink': 'second', 'source': 'mic',
                          'volumes': {'first': [.027, .027], 'gone': None}})

    def test_node_state(self):
        playing = node('music', [1.0])
        playing['info']['state'] = 'running'
        self.assertEqual(sound.node_state([playing], 'music'), 'running')
        self.assertIsNone(sound.node_state([playing], 'radio'))


SURROUND = ('FL', 'FR', 'FC', 'LFE', 'RL', 'RR')


def surround(volumes, positions=SURROUND):
    """A graph whose one sink has these channels."""
    sink = node('surround', volumes)
    if positions is not None:
        sink['info']['params']['Props'][0]['channelMap'] = list(positions)
    return [sink]


class ChannelTests(unittest.TestCase):
    LEVEL = dict.fromkeys(SURROUND, .216)

    def test_volumes_are_paired_with_the_nodes_own_map(self):
        volumes = [.1, .2, .3, .4, .5, .6]
        self.assertEqual(sound.channels(surround(volumes), 'surround'), dict(zip(SURROUND, volumes)))
        self.assertEqual(sound.channels(surround(volumes, SURROUND[::-1]), 'surround')['LFE'], .3)
        self.assertIsNone(sound.channels(surround(volumes), 'vanished'))

    def test_a_missing_or_mismatched_map_is_refused(self):
        for positions in (None, (), SURROUND[:2], (*SURROUND[:5], 'FL')):
            with self.subTest(positions), self.assertRaisesRegex(ValueError, 'surround maps'):
                sound.channels(surround([.216] * 6, positions), 'surround')
        with self.assertRaisesRegex(ValueError, 'no channel volumes'):
            sound.channels(surround([]), 'surround')

    def test_only_the_channels_that_moved_are_changed(self):
        self.assertEqual(sound.changed_channels(self.LEVEL, {**self.LEVEL, 'LFE': .2161}, 1e-3), set())
        self.assertEqual(sound.changed_channels(self.LEVEL, {**self.LEVEL, 'LFE': .064}, 1e-3), {'LFE'})
        front = dict.fromkeys(('FL', 'FR', 'FC'), .074)
        self.assertEqual(sound.changed_channels(self.LEVEL, {**self.LEVEL, **front}, 1e-3), {'FL', 'FR', 'FC'})

    def test_a_wrong_channel_that_moved_shows(self):
        moved = {**self.LEVEL, 'LFE': .064, 'RL': .3}
        self.assertEqual(sound.changed_channels(self.LEVEL, moved, 1e-3), {'LFE', 'RL'})

    def test_another_channel_layout_is_refused(self):
        with self.assertRaisesRegex(ValueError, 'channels changed'):
            sound.changed_channels(self.LEVEL, {'FL': .216, 'FR': .216}, 1e-3)


def written(graph, command):
    """The graph after a volume write, as PipeWire 1.6.12 and WirePlumber
    0.5.19 apply it: `wpctl` sets as many volumes as the node has, and
    `pw-cli` replaces them with those it is given."""
    after = copy.deepcopy(graph)
    props = after[0]['info']['params']['Props'][0]
    if command[:2] == ['wpctl', 'set-volume']:
        props['channelVolumes'] = [float(command[3]) ** 3] * len(props['channelVolumes'])
    elif command[:2] == ['pw-cli', 'set-param'] and command[3] == 'Props':
        props.update(json.loads(command[4]))
    else:
        raise AssertionError(f'not a volume write: {command}')
    return after


class SurroundBaselineTests(unittest.TestCase):
    # A new six-channel node without a format yet: WirePlumber's default for
    # it is two volumes, beside a map of six channels.
    NEW = surround([1.0, 1.0])

    def test_the_write_reaches_all_six_channels_of_a_new_node(self):
        command = sound.level_command(40, 6, 60)
        self.assertEqual(command[2], '40')
        levels = sound.channels(written(self.NEW, command), 'surround')
        self.assertEqual(list(levels), list(SURROUND))
        self.assertIsNone(sound.off_level(levels, 60, 1e-3))

    def test_two_volumes_for_six_channels_are_refused_and_shown(self):
        with self.assertRaisesRegex(ValueError, r"2 volumes \[0\.216, 0\.216\] to the channels \['FL', .*'RR'\]"):
            sound.channels(surround([.216, .216]), 'surround')

    def test_a_channel_off_the_level_is_shown(self):
        levels = dict.fromkeys(SURROUND, .216)
        self.assertIsNone(sound.off_level(levels, 60, 1e-3))
        self.assertRegex(sound.off_level({**levels, 'LFE': 1.0}, 60, 1e-3), "'LFE': 1.0.*not all at 0.216000")
        self.assertEqual(sound.off_level(None, 60, 1e-3), 'the node is gone')

    def test_a_failed_pw_cli_is_noticed_although_it_exits_0(self):
        warning = 'W 07:56:30.559524  mod.rt rtkit_get_bus: Realtime scheduling disabled\n'
        self.assertIsNone(sound.pw_cli_error(0, ''))
        self.assertIsNone(sound.pw_cli_error(0, warning))
        self.assertEqual(sound.pw_cli_error(0, warning + 'Error: "set-param: unknown global \'9\'"\n'),
                         'exit status 0: Error: "set-param: unknown global \'9\'"')
        self.assertEqual(sound.pw_cli_error(255, "Can't connect\n"), "exit status 255: Can't connect")
        self.assertEqual(sound.pw_cli_error(1, ''), 'exit status 1: no message')


def alert(identifier, event, volumes=None, state='suspended', role='Notification'):
    return {'id': identifier, 'type': 'PipeWire:Interface:Node',
            'info': {'state': state, 'props': {'node.name': 'player', 'media.role': role, 'event.id': event},
                     'params': {'Props': [{'channelVolumes': volumes}] if volumes else []}}}


def monitored(*updates):
    return '\n'.join(json.dumps(update, indent=2) for update in updates)


class PlayedAlertTests(unittest.TestCase):
    def test_updates_are_consecutive_arrays_without_a_partial_last_one(self):
        text = monitored(GRAPH, [alert(50, 'bell')])
        self.assertEqual(sound.monitor_updates(text), [GRAPH, [alert(50, 'bell')]])
        self.assertEqual(sound.monitor_updates(text[:-4]), [GRAPH])
        self.assertEqual(sound.monitor_updates(''), [])

    def test_an_alert_is_its_last_level_once_it_has_played_and_gone(self):
        gone = {'id': 50, 'info': None}
        updates = [GRAPH, [alert(50, 'bell')], [alert(50, 'bell', [1.0])], [alert(50, 'bell', [.064])],
                   [alert(50, 'bell', [.064], 'running')]]
        self.assertEqual(sound.played_alerts(updates, 'bell'), [])
        self.assertEqual(sound.played_alerts(updates + [[gone]], 'bell'), [[.064]])
        self.assertEqual(sound.played_alerts(updates + [[gone]], 'message'), [])
        # The identifier is free again: a later stream is another alert.
        again = [[alert(50, 'bell', [.5], 'running')], [gone]]
        self.assertEqual(sound.played_alerts(updates + [[gone]] + again, 'bell'), [[.064], [.5]])

    def test_an_alert_that_never_ran_or_has_another_role_does_not_count(self):
        gone = {'id': 50, 'info': None}
        self.assertEqual(sound.played_alerts([[alert(50, 'bell', [1.0])], [gone]], 'bell'), [])
        self.assertEqual(sound.played_alerts([[alert(50, 'bell', [1.0], 'running', 'Music')], [gone]], 'bell'), [])
        with self.assertRaisesRegex(ValueError, 'no channel volumes'):
            sound.played_alerts([[alert(50, 'bell', None, 'running')], [gone]], 'bell')

    def test_the_stored_level_is_the_system_sounds_entry(self):
        stored = {'mute': False, 'volumes': [.421875], 'channels': ['MONO']}
        for value in (stored, json.dumps(stored)):
            graph = [metadata('default', [entry(sound.SYSTEM_SOUNDS, {'volumes': [1.0]})]),
                     metadata('route-settings', [entry(sound.SYSTEM_SOUNDS, value)])]
            self.assertEqual(sound.system_sounds(graph), stored)
        self.assertIsNone(sound.system_sounds(GRAPH))


def record(role, name, ancestors, showing=True):
    return {'role': role, 'name': name, 'ancestors': ancestors, 'showing': showing}


ROWS = [
    record('list', '', []),
    record('list item', '', [0]),
    record('label', 'Music', [0, 1]), record('slider', 'Output Volume', [0, 1]),
    record('list item', '', [0]),
    record('label', 'Radio', [0, 4]), record('slider', 'Output Volume', [0, 4])]


class RowTests(unittest.TestCase):
    def test_the_slider_is_the_one_in_the_named_row(self):
        self.assertEqual(sound.row_control(ROWS, 'Music', 'slider'), 3)
        self.assertEqual(sound.row_control(ROWS, 'Radio', 'slider'), 6)

    def test_a_missing_row_or_control_is_none(self):
        self.assertIsNone(sound.row_control(ROWS, 'Video', 'slider'))
        self.assertIsNone(sound.row_control(ROWS, 'Music', 'button'))

    def test_hidden_rows_do_not_count(self):
        hidden = [{**item, 'showing': index not in (2, 3)} for index, item in enumerate(ROWS)]
        self.assertIsNone(sound.row_control(hidden, 'Music', 'slider'))

    def test_an_ambiguous_row_is_refused(self):
        twice = ROWS + [record('list item', '', [0]), record('label', 'Music', [0, 7]),
                        record('slider', 'Output Volume', [0, 7])]
        with self.assertRaisesRegex(ValueError, '2 showing slider controls'):
            sound.row_control(twice, 'Music', 'slider')


class FailureReportTests(unittest.TestCase):
    def test_every_slider_is_listed_hidden_ones_too(self):
        fade = {**record('slider', 'Fade', [0], showing=False), 'focused': False, 'value': 0.0}
        lfe = {**record('slider', 'Subwoofer', [0]), 'focused': True, 'value': 39322.0}
        self.assertEqual(sound.sliders([record('label', 'Fade', [0]), fade, lfe]), [
            {'name': 'Fade', 'value': 0.0, 'showing': False, 'focused': False},
            {'name': 'Subwoofer', 'value': 39322.0, 'showing': True, 'focused': True}])

    def test_each_reading_is_one_line(self):
        report = sound.failure_report({'Output Device': lambda: ['Tuna\nSpeakers'], 'sliders': lambda: []})
        self.assertEqual(report, ["at the failure, Output Device: ['Tuna\\nSpeakers']",
                                  'at the failure, sliders: []'])

    def test_an_unreadable_part_is_named_and_hides_neither_the_rest_nor_the_error(self):
        def gone():
            raise ValueError('the application\nno longer exists')
        with self.assertRaisesRegex(RuntimeError, '^the original error$'):
            try:
                raise RuntimeError('the original error')
            except RuntimeError:
                report = sound.failure_report({'sliders': gone, 'PipeWire': lambda: {'sink': 'first'}})
                raise
        self.assertEqual(report, [
            "at the failure, sliders: not readable: ValueError('the application\\nno longer exists')",
            "at the failure, PipeWire: {'sink': 'first'}"])


def option(name, row, focused=False, checked=False, showing=True):
    return {**record('radio button', name, [0, row], showing), 'focused': focused, 'checked': checked}


def chooser(focused=None, checked='Click'):
    """An alert chooser page: each list item holds a radio button."""
    records = [{**record('list', '', []), 'focused': False, 'checked': False}]
    for name in ('None', 'Click', 'Hum'):
        row = len(records)
        records += [{**record('list item', name, [0]), 'focused': focused == row, 'checked': False},
                    option(name, row, focused == row + 1, checked == name),
                    {**record('label', name, [0, row]), 'focused': False, 'checked': False}]
    return records


class AlertTests(unittest.TestCase):
    NAMES = ('None', 'Click', 'Hum')

    def test_options_are_the_showing_radio_buttons(self):
        records = chooser()
        self.assertEqual(sound.options(records, self.NAMES), {'None': 2, 'Click': 5, 'Hum': 8})
        records[8]['showing'] = False
        self.assertEqual(sound.options(records, self.NAMES), {'None': 2, 'Click': 5})
        with self.assertRaisesRegex(ValueError, '2 showing options are named Hum'):
            sound.options(records + [option('Hum', 7), option('Hum', 7)], self.NAMES)

    def test_checked_option(self):
        self.assertEqual(sound.checked_option(chooser(), self.NAMES), 'Click')
        self.assertIsNone(sound.checked_option(chooser(checked=None), self.NAMES))

    def test_focus_is_on_the_option_or_its_row(self):
        self.assertEqual(sound.focused_option(chooser(focused=7), self.NAMES), 'Hum')
        self.assertEqual(sound.focused_option(chooser(focused=8), self.NAMES), 'Hum')
        self.assertIsNone(sound.focused_option(chooser(), self.NAMES))
        whole_list = chooser()
        whole_list[0]['focused'] = True
        self.assertIsNone(sound.focused_option(whole_list, self.NAMES))

    def test_bell_themes_reads_only_bells(self):
        bell = ('--id', 'bell-window-system', '--description', 'Bell event',
                '--property', 'canberra.xdg-theme.name=')
        calls = ['\t'.join(bell) + 'freedesktop',
                 '--id\taudio-volume-change\t--property\tcanberra.xdg-theme.name=__custom',
                 '\t'.join(bell) + '__custom', '\t'.join(bell[:4])]
        self.assertEqual(sound.bell_themes('\n'.join(calls) + '\n'), ['freedesktop', '__custom', None])
        self.assertEqual(sound.bell_themes(''), [])

    def test_sound_files_and_the_alert_they_name(self):
        with tempfile.TemporaryDirectory() as directory:
            root = Path(directory) / 'sounds'
            self.assertEqual(sound.sound_files(root), {})
            theme = root / '__custom'
            theme.mkdir(parents=True)
            (theme / 'index.theme').write_text('[Sound Theme]\n')
            for name in ('bell-terminal', 'bell-window-system'):
                (theme / f'{name}.ogg').symlink_to('/nowhere/hum.ogg')
            files = sound.sound_files(root)
            self.assertEqual(sorted(files), ['__custom/bell-terminal.ogg', '__custom/bell-window-system.ogg',
                                             '__custom/index.theme'])
            self.assertEqual(files['__custom/index.theme']['text'], '[Sound Theme]\n')
            self.assertEqual(sound.alert_target(files, '__custom'), '/nowhere/hum.ogg')
            self.assertIsNone(sound.alert_target(files, 'freedesktop'))
            # One link left behind is not a chosen alert.
            (theme / 'bell-terminal.ogg').unlink()
            (theme / 'bell-terminal.ogg').symlink_to('/nowhere/click.ogg')
            self.assertIsNone(sound.alert_target(sound.sound_files(root), '__custom'))


if __name__ == '__main__':
    unittest.main()
