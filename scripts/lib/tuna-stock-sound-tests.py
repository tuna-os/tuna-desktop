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


if __name__ == '__main__':
    unittest.main()
