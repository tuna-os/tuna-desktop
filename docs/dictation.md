# Dictation

Dictation types what you say into any text field. [Hex](https://anoma.ly/hex/)
records and recognises the speech on this computer; Tuna's IBus input method
types it, so it works wherever typing does
([#3757](https://github.com/tuna-os/tuna-desktop/issues/3757),
[#1915](https://github.com/tuna-os/tuna-desktop/issues/1915)).

It is off by default. Turn on `org.tuna.dictation enabled` (Settings, or
`gsettings set org.tuna.dictation enabled true`) and F9 dictates, as on a Mac.
An image can turn it on for everyone with a schema override or dconf default.

## What it needs

Hex: the FlatPark Flatpak `io.github.anomalyco.Hex`, or a `hex` on `PATH`,
which is used first.

```sh
flatpak remote-add --if-not-exists flatpark https://dl.flatpark.org/flatpark.flatpakrepo
flatpak install flatpark io.github.anomalyco.Hex
```

Nothing else needs setting up. When dictation is on, Runa runs
`tuna-dictation-engine --prepare` at the start of the session and when the
setting is turned on: it starts Hex without a window and downloads Hex's
speech model (several hundred MB, once), trying again while the Flatpak is
still being installed or the network is down. A key press before that is done
says what is missing, such as how to get Hex, and records nothing. While Hex
is still enabling, dictation waits for it, and Esc ends that wait without
recording. If listening is turned off in Hex, or it could not start listening
or finds no microphone, dictation says so.

No Hex command is waited on for ever: one that does not answer is killed after
30 seconds, or 120 for the transcript, and dictation reports it.

No permission dialog appears: Tuna never asks Hex to paste, so Hex needs no
RemoteDesktop or global shortcut portal.

## Using it

| Key or menu item | What it does |
|---|---|
| F9 | Start listening. The field shows "Starting…", then "Listening…". Speak then. |
| F9 again | Stop listening. The field shows "Transcribing…", then the text. |
| Esc, while busy | Cancel. Nothing is typed. |
| Input source menu → Start dictation | In Runa, start listening once the menu is closed. |

Runa takes the **dictate** key (`org.tuna.shell.keybindings dictate`, F9 and
XF86Dictate by default; Settings > Keyboard > Shortcuts) only while `enabled`
is on, and does nothing without a focused text field. Every other key,
including a modified F9, goes to the application.

Moving focus, switching input source or opening a top bar menu cancels, so
text is never typed somewhere you did not start it. A recording stops after
five minutes. Errors appear on the shell's OSD, in the input method's
auxiliary text and in the journal.

With event sounds on, the sound theme plays `message-new-instant` as
"Listening…" appears. Hex plays its own sounds as you stop (its
`sound_effects` setting).

**F9 conflicts.** The grab takes plain F9 from every application. Files,
Calendar, Disks, Image Viewer, Text Editor, Papers and File Roller bind it;
change the dictation key if you use those.

## Language and model

They are Hex's: open Hex, or run `flatpak run io.github.anomalyco.Hex model
list`. Hex's own shortcuts, History and settings stay as Hex has them.

## How it works

With `enabled` on, the dictate key runs `tuna-dictation-engine --toggle`. If a
field has focus it makes `tuna-dictation` IBus's global engine and calls
`org.tuna.Dictation.Toggle` on it; the engine gives the earlier input source
back when it is done. You can also add **Dictation (Tuna)** as an input source
and switch to it.

The engine (`crates/dictation`) drives Hex's command line, one command at a
time:

| Step | Command |
|---|---|
| F9 | `hex status --json` until Hex is ready to record, then `hex dictation start` |
| F9 again | `hex dictation stop --print`: answers with the text, pastes nothing |
| Cancel | `hex dictation cancel` |
| Prepare | `hex app --hidden`, `hex model install`, then `hex status --json` until it is ready |

With the Flatpak, `hex` is `flatpak run io.github.anomalyco.Hex`.

## Tests

- `cargo test -p tuna-dictation`: the state machine, the key mapping, the
  properties' wire round trip, and the Hex commands against the stand-in `hex`:
  a first run, a failed download, a Hex still enabling, a cancelled start,
  listening turned off, no microphone and a hung command.
- [`scripts/tuna-dictation-proof`](../scripts/tuna-dictation-proof): a private
  ibus-daemon with the built engine and a stand-in `hex`
  ([`scripts/lib/tuna-dictation-hex`](../scripts/lib/tuna-dictation-hex)).
- [`runa/dictation`](../runa/dictation): the same in a session of Runa.

Neither uses a microphone or a real Hex.

## Known issue: Hex's listener does not start on Ohio

Report for the Hex project (`io.github.anomalyco.Hex`, FlatPark). Not fixed in
Tuna: the call is in Hex, not in `crates/dictation`.

Evidence: tuna-os/ohio run 53294485631, artifact `plain-e2e-dictation-stable`
(`dictation-proof.log` lines 81-84, `hex-status.json`, `journal.log` lines
355, 376 and 384), diagnosis in tuna-os/ohio commit 23002a54. `hex-status.json`
has `listener.running=false` with the portal error
`Could not register app ID: Can't manually register a org.flatpak application.`

The failing call: in anomalyco/hex (default branch `dev`; there is no `main`)
at commit `22b192e6b59465c42bb35f363516351450855cdf`, `src/linux/portal.rs`
(about lines 294-318) always calls
`org.freedesktop.host.portal.Registry.Register` with `APP_ID` `anomaly.hex`
after it opens the portal bus. If the error is anything other than
`org.freedesktop.DBus.Error.Unknown*`, it returns
`Err("the desktop portal could not identify Hex ...")`. Inside the
`io.github.anomalyco.Hex` Flatpak, xdg-desktop-portal refuses that call ("Can't
manually register a flatpak application"), so portal setup fails and the
listener never starts. Tuna only spawns `flatpak run io.github.anomalyco.Hex`
(`hex.rs`) and makes no portal `Registry` call.

Proposed patch for `src/linux/portal.rs`: skip the call when `/.flatpak-info`
exists, because the portal already knows a sandboxed app's ID. Behaviour outside
Flatpak is unchanged. No process spawning, no new dependencies.

```diff
diff --git a/src/linux/portal.rs b/src/linux/portal.rs
index 1494140..709e41e 100644
--- a/src/linux/portal.rs
+++ b/src/linux/portal.rs
@@ -136,6 +136,12 @@ fn triggers(shortcuts: Vec<(String, Results)>) -> HashMap<String, Option<String>
         .collect()
 }
 
+/// Inside Flatpak the portal already knows the app's ID and refuses
+/// `Registry.Register` from sandboxed callers.
+fn sandboxed(flatpak_info: &Path) -> bool {
+    flatpak_info.exists()
+}
+
 /// An unknown method or interface: an older portal without that call.
 fn unknown(error: &zbus::Error) -> bool {
     let name = match error {
@@ -294,7 +300,9 @@ impl PortalBus {
         let written = ensure_desktop_entry()?;
         // Host apps have no sandbox identity; older portals without the
         // registry derive one from the systemd unit instead.
-        if let Err(error) = bus.call::<_, ()>(
+        if sandboxed(Path::new("/.flatpak-info")) {
+            tracing::debug!("sandboxed: the portal already knows the app id");
+        } else if let Err(error) = bus.call::<_, ()>(
             DESKTOP_PATH,
             "org.freedesktop.host.portal.Registry",
             "Register",
@@ -1321,6 +1329,17 @@ pub(crate) fn readable_trigger(description: &str) -> String {
 mod tests {
     use super::*;
 
+    #[test]
+    fn flatpak_info_marks_a_sandbox() {
+        let dir = std::env::temp_dir().join(format!("hex-sandboxed-{}", std::process::id()));
+        std::fs::create_dir_all(&dir).unwrap();
+        let info = dir.join(".flatpak-info");
+        assert!(!sandboxed(&info));
+        std::fs::write(&info, "").unwrap();
+        assert!(sandboxed(&info));
+        std::fs::remove_dir_all(&dir).unwrap();
+    }
+
     /// A session the desktop already ended answers Close with UnknownMethod
     /// or UnknownObject (GNOME 46, #739); Hex counts it as closed.
     #[test]
```

Commands run in a scratch clone of `https://github.com/anomalyco/hex` (branch
`dev`, commit above):

- `rustfmt --check --edition 2024 src/linux/portal.rs`: clean.
- `cargo test --locked --bin hex flatpak_info`: could not finish here. The
  build fails in `alsa-sys` (`Package 'alsa' not found`), and this container
  has no `apt-get` to install `libasound2-dev`. Hex's CI runs
  `cargo clippy --locked --bin hex -- -D warnings`, which needs the same
  libraries.
- Instead, the helper and the test were copied verbatim into a standalone file
  and run with `rustc --edition 2024 --test t.rs && ./t`:
  `test tests::flatpak_info_marks_a_sandbox ... ok`, 1 passed.

Owner step: send this report to the Hex project (anomalyco/hex). tuna-os/ohio#715
then needs its pin bumped once a fix ships.
