# Read Aloud

Speech for people who do not run a full screen reader, like macOS Spoken
Content or Narrator's lighter modes. Orca stays the screen reader; Read
Aloud speaks only when asked, and does nothing while Orca runs.

| Chord | Does |
|---|---|
| Super+Alt+V (`org.tuna.shell.keybindings speak-selection`) | Speak the selection; press again to stop |
| Super+Alt+W (`read-window`) | Read the active window's text; press again to stop |

Super+Alt+S stays Orca's. Both chords are in Settings > Keyboard and the
Super+? list; the top-bar accessibility menu has a Read Aloud row (the
`shortcuts-enabled` switch), and overview search finds "Speak Selection",
"Read Aloud" and "Text to Speech".

## Parts

`tuna-read-aloud` (`crates/read-aloud`) is a session service on the bus name
`org.tuna.ReadAloud`, started by D-Bus activation on the first call
(`share/dbus-1/services/org.tuna.ReadAloud.service`). The two shells only send
it commands (`Do(command)`, `Speak(text)`); the same code serves the GTK
shell and Runa. It has no network access
(`share/systemd/user/tuna-read-aloud.service`, `PrivateNetwork=yes`).

- Text: the primary selection, else the selected text of the focused
  accessible (AT-SPI `Text`), else its whole text. Reading a window walks the
  active window's accessibles, bounded at 3000 nodes and 2.5 s, off the main loop.
- Speech: libspiel, loaded at run time, so the service starts without it and
  quits with a message when it is missing. Each sentence is one utterance, so
  skip, pause and the controller work on sentence boundaries.
- Voice: `provider` and `voice` when set, else Piper's `en_US-ljspeech-high`,
  else any Piper voice, else eSpeak NG.
- Controller: a small overlay at the bottom of the screen styled as the OSD, with pause,
  stop, slower, faster and skip sentence buttons, and Escape to stop.
- Orca: no speech while `org.gnome.desktop.a11y.applications
  screen-reader-enabled` is on or a process named `orca` runs.

## Settings: `org.tuna.speech`

The Settings > Accessibility > Speech page of Ohio writes these keys; the
names are stable.

| Key | Type, default | Meaning |
|---|---|---|
| `provider` | s, `''` | Provider to prefer, matched against its bus name (`piper`, `espeak`) |
| `voice` | s, `''` | Spiel voice identifier, for example `en_US-ljspeech-high` |
| `rate` | d 0.5 to 3.0, 1.0 | Speed |
| `pitch` | d 0.5 to 2.0, 1.0 | Pitch |
| `highlight-words` | b, true | Show the sentence being read in the controller (per-word marks need Spiel range events, not wired yet) |
| `shortcuts-enabled` | b, true | The two chords speak |
| `read-notifications` | b, false | Speak each notification as it arrives |
| `read-clipboard` | b, false | Reserved for reading a clipboard history entry; not wired yet |
| `quick-settings-toggle` | b, false | Show the Read Aloud tile in Quick Settings |

## Limits

- Speaking what is under the pointer is not built: the compositor has no
  pointer-position request for clients.
- The primary selection reaches the service only if the compositor lets an
  unfocused client read it; otherwise AT-SPI answers (GTK, Qt, Firefox).
- No Spiel in the build container: the nested proof records utterances
  (`TUNA_READ_ALOUD_RECORD=<file>`) instead of playing them.
