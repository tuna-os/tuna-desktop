# Dictation

Dictation types what you say into any text field, through the same IBus
input-method path every other input source uses
([#1915](https://github.com/tuna-os/tuna-desktop/issues/1915), epic
[#1916](https://github.com/tuna-os/tuna-desktop/issues/1916)). It is local
first. Speech is recognised on this computer by a built-in model
([tinyasr](https://github.com/dkaraush/tinyasr)), or by a speech-to-text
server if you run one, and nothing is sent anywhere else unless you turn
that on yourself.

Dictation is off by default. Turn on `org.tuna.dictation enabled` and F9
dictates into any text field, as on a Mac. Without that switch it runs only
while you have added the **Dictation (Tuna)** input source and switched to it.

## Turning it on

Set `enabled` (Settings, or `gsettings set org.tuna.dictation enabled true`)
and press F9 in a text field. The packages install a speech model, so nothing
else is needed for [its languages](#the-built-in-recogniser). The other route,
below, needs no switch.

1. In Settings → Keyboard → Input Sources, choose **Add Input Source…**,
   then **Other** → **Dictation (Tuna)**. From a terminal:

   ```sh
   gsettings set org.gnome.desktop.input-sources sources \
     "$(gsettings get org.gnome.desktop.input-sources sources | sed "s/]$/, ('ibus', 'tuna-dictation')]/")"
   ```

2. Switch to it with Super+Space or the input source indicator in the top
   bar. The indicator shows `dic`.

## Using it

With `enabled` on, Runa takes the **dictate** key
(`org.tuna.shell.keybindings dictate`, F9 and XF86Dictate by default, row
"Dictation" in Settings > Keyboard > Shortcuts) in any text field. It does
nothing without a focused text field. The GTK shell gets no new features
(ADR 0027), so there only the input source route below works. The same
keys work while Dictation
(Tuna) is the current input source, with or without `enabled`:

| Key or menu item | What it does |
|---|---|
| F9 | Start listening. The field shows the preedit "Listening…". |
| F9 again | Stop listening and transcribe ("Transcribing…"). The text is then typed at the cursor. |
| Esc, while listening or transcribing | Cancel. The recording is discarded and nothing is typed. |
| Input source menu → Start dictation | In Runa, start listening once the menu is closed. In the GTK shell the menu stays open, and closing it cancels. |

Every other key, including Ctrl+F9 and other modified F9 presses, goes to
the application as usual. The engine has no keyboard layout of its own: it
types with the first one in your input sources.

Moving focus to another field or window, or switching input source, cancels
dictation, so text is never typed somewhere you did not start it. So does
opening a menu of the top bar, which takes the keyboard from the field: end
what you say with F9. A
recording stops and is transcribed after five minutes. If something goes
wrong (no server, endpoint refused, recorder failed), the reason appears in
the input method's auxiliary text and in the journal.

**How the dictate key reaches the field.** An IBus engine sees keys only
while it is the current input source, so Runa grabs the key and runs
`tuna-dictation-engine --toggle`. If a field has focus, it makes
`tuna-dictation` IBus's global engine, calls `org.tuna.Dictation.Toggle` on
the engine (session bus) with the engine to give back, and the engine does
the rest. When dictation ends (typed, cancelled, focus left or failed) the
engine sets the earlier input source again. Switching source yourself
meanwhile keeps your choice.

**F9 conflicts.** The grab is on only while `enabled` is on, and takes plain
F9 from every application. Of the GNOME apps Ohio ships or preinstalls,
Files and Calendar (sidebar), Disks (drive menu), Image Viewer
(properties), Text Editor (document properties), Papers (sidebar) and File
Roller (sidebar) bind plain F9; Calculator, Characters, Clocks, Contacts,
Logs, Maps, Weather, Camera, Fonts, Disk Usage, Connections, Ptyxis,
Software and Settings do not. Change the key in
Settings > Keyboard > Shortcuts > Dictation (XF86Dictate alone, or another
chord) if you use those. Modified F9 is never taken.

**Feedback.** The shell's OSD shows a microphone and "Listening…" or
"Transcribing…" (`org.gnome.Shell.ShowOSD`), the sound theme plays
`message-new-instant` and `complete` when event sounds are on, and the
privacy indicator shows the microphone while recording.

## Settings

Schema `org.tuna.dictation`
([`share/glib-2.0/schemas/org.tuna.dictation.gschema.xml`](../share/glib-2.0/schemas/org.tuna.dictation.gschema.xml)).
Settings are read each time dictation starts; no restart is needed.

| Key | Default | Meaning |
|---|---|---|
| `enabled` | `false` | The dictate key (F9, XF86Dictate) dictates in any text field. |
| `engine` | `'auto'` | [Which recogniser](#which-recogniser): `auto`, `builtin` or `server`. |
| `endpoint` | `'http://127.0.0.1:8000/v1'` | The server's OpenAI-compatible base URL. Audio is posted to `<endpoint>/audio/transcriptions`. |
| `model` | `'whisper-1'` | The model name sent with each recording, as the server names it. |
| `language` | `''` | ISO-639-1 code (`en`, `de`, …). Empty: a server detects it, and the built-in recogniser takes the session's language. `auto`: the built-in recogniser picks among its model's. |
| `allow-remote` | `false` | **Allow sending audio off this computer.** |

```sh
gsettings set org.tuna.dictation endpoint 'http://127.0.0.1:8000/api/v1'
gsettings set org.tuna.dictation model 'Whisper-Base'
```

### Local only, unless you say otherwise

With `allow-remote` off, the engine refuses any endpoint whose host is not
this computer. That means `localhost`, `*.localhost`, `127.0.0.0/8` and
`::1`. It refuses before anything is recorded. It does not follow
redirects, and it ignores proxy variables for loopback endpoints, so a
local server cannot pass audio elsewhere. Only `http` and `https` are
accepted, and URLs with credentials are refused. `crates/dictation/src/endpoint.rs`
enforces this, and its tests and the proof's G-DICTATION-REMOTE gate check
it.

Turning on `allow-remote` sends recordings of your voice to whatever server
`endpoint` names. Servers that need an API key are not supported yet.

## Which recogniser

With `engine` at `auto`, dictation uses your server if you have set
`endpoint` or `model`, and otherwise the built-in recogniser. Without an
installed model it falls back to the server at the default endpoint.
`builtin` and `server` use that one and nothing else.

## The built-in recogniser

[tinyasr](https://github.com/dkaraush/tinyasr) (the `tinyasr` crate) runs a
small speech model inside `tuna-dictation-engine`. The packages install its
English, Spanish, Italian and Portuguese model (about 37 MB) and Silero VAD
in `/usr/share/tuna-dictation/models`, with their notices
([`scripts/tuna-dictation-model`](../scripts/tuna-dictation-model)). The
model is loaded for each recording, so an idle engine holds none of it.

For another language, put a model from
[tinyasr's `models/`](https://github.com/dkaraush/tinyasr/tree/main/models),
unzipped, in `~/.local/share/tuna-dictation/models`. Keep its name: the
languages in it (`fr-de.tzf`) are how the model is chosen. The packaged
`silero_vad.onnx` serves every model. `language` picks one; empty takes the
session's language, and says so when no installed model has it rather than
typing another language's words.

With `language` set to `auto` the model chooses among its languages, which
takes several times as long.

## Servers

Instead of the built-in recogniser, any server with OpenAI's `POST /v1/audio/transcriptions` (multipart `file`,
`model`, `response_format=json`, answering `{"text": …}`) works:

| Server | Endpoint | Model |
|---|---|---|
| [Lemonade](https://lemonade-server.ai) | `http://127.0.0.1:8000/api/v1` | a Whisper model it serves, e.g. `Whisper-Base` |
| [speaches](https://speaches.ai) | `http://127.0.0.1:8000/v1` | e.g. `Systran/faster-whisper-small` |
| whisper.cpp `whisper-server` | start it with `--inference-path /v1/audio/transcriptions`, then `http://127.0.0.1:8080/v1` | ignored |

## How it works

`tuna-dictation-engine` (`crates/dictation`) is an ordinary IBus engine
process. The component file
[`share/ibus/component/tuna-dictation.xml`](../share/ibus/component/tuna-dictation.xml)
is installed in `/usr/share/ibus/component/`, so ibus-daemon lists the
engine. The daemon starts `/usr/libexec/tuna-dictation-engine --ibus` only
when the input source is selected. The engine owns
`org.freedesktop.IBus.TunaDictation` on IBus's bus and exports
`org.freedesktop.IBus.Factory` and `org.freedesktop.IBus.Engine`, as
libibus engines do. Tuna's IBus bridge and panel need no changes.

- **Recording.** `pw-record --format s16 --rate 16000 --channels 1` writes
  to a private (0600) temporary WAV in `$XDG_RUNTIME_DIR`. Stopping sends it
  SIGINT, so it completes the file. The file is deleted after the request,
  or at once on cancel. Running it as a child keeps PipeWire's libraries
  out of the engine.
- **Recognition.** The built-in recogniser and the upload both run on GIO's
  blocking thread pool, never on the engine's main loop. The upload has a
  120-second timeout.
- **States.** idle → recording → transcribing → commit or error.
  Focus-out, Esc and disable cancel. Each recording is a numbered session,
  and an answer that arrives after a cancel is dropped
  (`crates/dictation/src/state.rs`).
- **Panel.** IBus properties carry the state: `InputMode` (symbol
  `dic`/`●`/`…`) plus the Start/Stop and Cancel items, which the GTK
  shell's IBus menu shows.

## Tests

- `cargo test -p tuna-dictation` covers the endpoint locality guard, the
  choice of recogniser and model, WAV reading, multipart request building, response parsing, the state machine, the key
  mapping and the properties' wire round trip.
- [`scripts/tuna-dictation-proof`](../scripts/tuna-dictation-proof) runs a
  real private ibus-daemon with the built engine, a stub `pw-record` and a
  stub server on 127.0.0.1, and drives a libibus input context. Its gates
  are G-DICTATION-LISTED, -KEYS, -COMMIT, -CANCEL, -REMOTE and -BUILTIN, the
  last with the real model on a recording of synthetic speech.

- [`runa/dictation`](../runa/dictation) does the same in a session of Runa,
  through the keyboard menu, Tuna's IBus bridge and a GTK app, with the same
  two stand-ins.

Neither touches a microphone or a real PipeWire capture. Check those by
hand on a session with a microphone.
