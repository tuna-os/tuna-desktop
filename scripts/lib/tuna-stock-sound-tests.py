#!/usr/bin/env python3
"""The stock Sound panel proof reads PipeWire graphs correctly."""
import copy
import json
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


def alert(identifier, event, volumes=None, state='suspended', role='Notification'):
    return {'id': identifier, 'type': 'PipeWire:Interface:Node',
            'info': {'state': state, 'props': {'node.name': 'player', 'media.role': role, 'event.id': event},
                     'params': {'Props': [{'channelVolumes': volumes}] if volumes else []}}}


def monitored(*updates):
    return '\n'.join(json.dumps(update, indent=2) for update in updates)


class AlertTests(unittest.TestCase):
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


if __name__ == '__main__':
    unittest.main()
