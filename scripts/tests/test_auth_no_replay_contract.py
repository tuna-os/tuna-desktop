#!/usr/bin/env python3
"""Source routing checks only; Rust sockets/GTK callback execution belongs to CI."""
from pathlib import Path
import unittest
ROOT=Path(__file__).resolve().parents[2]
class Contract(unittest.TestCase):
 def test_current_unlock_uses_dedicated_encoder_and_never_reconnects_or_replays(self):
  text=(ROOT/'crates/shell-host/src/control.rs').read_text()
  body=text.split('pub fn unlock(',1)[1].split('\n    ///',1)[0]
  self.assertIn('encode_unlock_frame',body);self.assertIn('write_auth_frame',body)
  self.assertNotIn('write_message',body);self.assertNotIn('reconnect()',body)
  self.assertIn('auth_needs_snapshot',body)
  # The uncertain-write shutdown moved with the write into write_auth_frame,
  # the one auth-write path unlock and the other auth sends share: an
  # uncertain auth write still shuts the stream down, requires a fresh
  # snapshot and clears the read buffer, so nothing is ever resent.
  writer=text.split('fn write_auth_frame(',1)[1].split('\n    ///',1)[0]
  self.assertIn('Shutdown::Both',writer)
  self.assertIn('auth_needs_snapshot = true',writer)
  self.assertIn('read_buf.clear()',writer)
 def test_proof_imports_load_before_any_ci_or_gui_execution(self):
  path=ROOT/'scripts/tuna-auth-no-replay-gtk-proof'
  prefix=path.read_text().split('root=Path.cwd().resolve()',1)[0]
  namespace={'__file__':str(path)}
  exec(compile(prefix,str(path),'exec'),namespace)
  self.assertTrue(callable(namespace['identity'].current_identity))
  self.assertTrue(callable(namespace['lifetime'].bounded_command))
 def test_initial_snapshot_and_proof_admission(self):
  text=(ROOT/'crates/shell-host/src/control.rs').read_text()
  self.assertIn('auth_needs_snapshot: true',text)
  proof=(ROOT/'scripts/tuna-auth-no-replay-gtk-proof').read_text()
  self.assertNotIn('GITHUB_SHA',proof)
  self.assertIn('identity.current_identity(root)',proof)
  self.assertIn('owned_cleanup',proof)
  self.assertIn('lifetime.bounded_command',proof)
 def test_generic_writer_refuses_credentials_before_generic_encoder(self):
  text=(ROOT/'crates/shell-host/src/control.rs').read_text().split('fn write_message(',1)[1]
  self.assertLess(text.index('CommandKind::Unlock'),text.index('encode_frame'))
 def test_actual_consumer_clears_fields_and_waits_for_authoritative_lock(self):
  lock=(ROOT/'crates/shell-gtk/src/lock.rs').read_text()
  self.assertIn('use tuna_auth_prompt::entry::PromptEntry;',lock)
  self.assertIn('self.entry.clear();',lock)
  entry=(ROOT/'crates/auth-prompt/src/entry.rs').read_text()
  clear=entry.split('pub fn clear(&self) {',1)[1].split('\n    }',1)[0]
  self.assertIn('self.password.set_text("")',clear)
  self.assertIn('self.text.set_text("")',clear)
  main=(ROOT/'crates/shell-gtk/src/main.rs').read_text()
  self.assertIn('sync_connection_generation(auth_generation)',main)
  self.assertIn('filter(|c| !c.needs_snapshot())',main)
  self.assertIn('if let Some(locked) = authoritative_lock',main)
if __name__=='__main__':unittest.main()
