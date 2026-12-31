# Runa Tuna: passwords and permission

How other programs ask the user something: an administrator's password (polkit), the password of a
network, a keyring's password, the password of an encrypted drive or a server, and whether an app may use the location or the shell's shortcuts.

Built, the default by the owner's decision of 2026-12-26 ([ADR 0027](../../adr/0027-rune-shell.md#the-switch)), and reviewed for security by an agent on 2026-12-25
([what it found](../../adr/0025-runa-lock-screen.md#what-the-review-found)). The owner approved
real passwords in real login sessions on 2026-12-29
([sign-off](../../adr/0024-runa-polkit-keyring-consent.md#real-logins-and-credentials-2026-12-29)). The tests still use test credentials only,
in nested and headless sessions and in a virtual
machine that is thrown away afterwards ([#3197](https://github.com/tuna-os/tuna-desktop/issues/3197)).

## Who does what

Runa checks no password and stores none. Its services do the asking, and every one of them is a file
that both shells run, in `crates/shell-agents/src` (the crate `tuna-shell-agents`, [ADR
0024](../../adr/0024-runa-polkit-keyring-consent.md)) or in `crates/shell-gtk/src`. Each shell draws
its own dialog for them, so a fix to a service is made once:

| Service | Asks for | Who checks the answer | Both shells |
|---|---|---|---|
| `crates/shell-agents/src/polkit.rs` | An administrator's right | polkit's helper, with PAM | Yes |
| `crates/shell-agents/src/network_agent.rs`, `network_secrets.rs` | Network passwords | NetworkManager; `secret-tool` stores them | Yes |
| `crates/shell-agents/src/keyring_prompter.rs`, `keyring_exchange.rs` | A keyring's password, a new one, yes or no | The keyring; the answer goes to it encrypted | Yes |
| `mount_rules.rs`, `mount_handler.rs` | The password of an encrypted drive that was plugged in, and what GVfs asks for other programs: passwords, questions, which apps use a volume | GVfs and UDisks, who also store it if the user wants that | Yes |
| `crates/shell-agents/src/location.rs` | The location | The user; the portal's permission store remembers | Yes |
| `crates/shell-agents/src/shortcut_consent.rs` | The shell's shortcuts | The user; the compositor grants | Yes |
| `crates/shell-common/src/share_prompter/service.rs`, `crates/shell-host/src/share_prompt.rs` | Sharing a file of a cloud drive | The user; the cloud drive service shares | Yes |
| `runa/src/access.rs` | An app's access to the Matrix identity | The user; the Accounts portal remembers | Runa only; elsewhere the GTK portal backend asks |

Runa's part:

| Where | What |
|---|---|
| `runa/src/prompts.rs` | The open questions, on the session thread, and the dialogs of polkit, network and keyring behind the services' `Surface`s; takes each answer to the service that asked |
| `runa/src/prompt.rs` | The dialog with fields. What is typed is only here until it is sent |
| `runa/src/mount_operation.rs` | The questions about mounts, in the place of the GTK shell's dialogs |
| `runa/src/secret.rs` | `Typed`, the type of every typed answer, and the field it comes from |
| `runa/src/dialogs.rs` | Permission uses the dialog that logging out uses |
| `runa/src/share_prompt.rs` | The dialog about a share, and which presses confirm it |

While the session is locked, a parent's approval of more screen time shows
[on the lock screen](lock-screen.md#the-time-a-parent-allows), and polkit's other requests wait, by
the GTK shell's rules (`crates/shell-agents/src/polkit_requests.rs`). A request that is open when the session locks starts over
after the unlock, and an approval that is open when it unlocks is cancelled.

A volume of VeraCrypt has GNOME's PIM, "Hidden Volume", "Windows System Volume" and "Uses Keyfiles",
which sends the user to GNOME's Disks. "Remember Password" starts as it was left
(`org.gnome.shell remember-mount-password`), and shows where the asker can save.

## How an answer travels

1. A masked field is Rune's `SecretInput`. Only a field that anybody may read, such as a user name,
   is a `TextEdit`.
2. Submitting moves the text out into a `Typed`, and the masked field is empty. After two different
   new keyring passwords both have to be typed again.
3. The `Typed` moves to the session thread in an `Answer`, over a channel of its own. The commands
   that wait are handled first, so an answer can't overtake them. It carries the question's number,
   and is dropped when that question is over.
4. `Prompts::reply` takes it to the service that asked.

`Typed` is wiped when it goes and prints as redacted, without its length. It can't be cloned,
compared, displayed or serialised; the build fails if somebody adds that. The network agent holds
typed and stored passwords in a `Secret` of its own (`network_secrets.rs`), which keeps the same
rules. `Session` and `Cmd` can be cloned and compared, so neither can hold either of them. What
describes a field to the dialog has no room for a secret: a masked one only says whether an answer
is known already.

These copies remain. Nothing wipes GLib's variants, key files, entries or D-Bus messages:

| Copy | Where |
|---|---|
| Network: the connection NetworkManager sends, the stored passwords in it, and the VPN helper's prompt, as GLib reads them | `network_secrets.rs`, `network_agent.rs` (in `crates/shell-agents/src`) |
| Network: the reply to NetworkManager, as a GLib variant and a D-Bus message. `secret-tool`'s pipes | `reply_settings` in `network_agent.rs`, `tool` in `network_secrets.rs` |
| Network: the text of the GTK shell's own entries | `crates/shell-gtk/src/network_agent.rs` |
| Keyring: the `Secret` that goes to the code that encrypts it | `answer_keyring` in `prompts.rs` |
| polkit: a `Secret` handed to the agent, which writes it to polkit's helper | `reply` in `prompts.rs`, `polkit.rs` |
| Mounts: the `GMountOperation`, whose password GLib keeps until it is gone | `mount_rules.rs` |
| Mounts: the answer to another program, as a GLib variant and a D-Bus message that anybody on the session's bus may watch, as in GNOME | `password_reply` in `mount_handler.rs` |
| Rune's own while it draws a field. It wipes the field's text, but doesn't promise that for text it has shaped while it is revealed | Rune |

## What must hold

| | Checked by |
|---|---|
| 1. An answer reaches only the question it was typed for. Every question has a number of its own | `prompts.rs`'s tests |
| 2. A new question never takes the keys from one that is being answered: the oldest shows first | `prompts.rs`'s tests |
| 3. Nothing typed or stored is in `Session`, `Cmd`, the log or the accessibility tree | `runa/prompts` searches the whole log and the tree after accepted, refused, cancelled and lock-interrupted requests, and while the password is revealed in the polkit, network and keyring dialogs; `tests.rs`; `session.rs`'s tests search all that `Session` and `Cmd` print |
| 4. No question but a parent's approval shows while the session is locked, and that one only once the time is up, when there is no password field whose keys it could take. One that shows already stays until it is answered, should the limit end meanwhile. Answering it unlocks nothing, and what was typed before is gone after | `runa/prompts` and `runa/parent`, also with the idle lock over an open polkit question: the same question is back afterwards, and its field is empty; `tests.rs` for the second |
| 5. A keyring's password can't be read on the bus, nor asked for in another program's name | `runa/prompts`, with the GTK shell's stand-in |
| 6. Permission is never the default: Enter and Escape deny | `runa/prompts` |
| 7. What asks for passwords for other programs, mounts and keyrings, has a bus connection of its own, so that a sandboxed app which may talk to one of the shell's other names can't reach it. Texts and queues have limits | `runa/prompts`; `mount_handler.rs`'s and `polkit_requests.rs`'s tests |
| 8. `disable-show-password` hides the button that shows what is typed, here and on the lock screen | `tests.rs` |

`runa/prompts` types a different random password into each dialog, and the stand-ins confirm what they
received, and that they got no cancelled one. It searches the whole tree, with what a password field
gives as its text (`runa/words`).

`runa/prompts` has stand-ins for polkit, NetworkManager, GeoClue, a program that mounts and a keyring ask, on buses of
their own. `runa/vm/drive` tries the real polkit, with a wrong password, the right one and Escape, and
the real GeoClue with a Flatpak app that asks for the location, on an
[installed system](lock-screen.md#on-an-installed-system). Not tried: the real NetworkManager and
keyring, Orca on these dialogs, VPN plugins, smart cards, and picking a new network with a password
in quick settings.

Still open, in an issue of its own: no pull request runs `cargo test` in `runa/`
([#2566](https://github.com/tuna-os/tuna-desktop/issues/2566)), only the session scripts.

The shell's shortcuts, and so Super+L, do nothing while a question is open. That is the
compositor's rule for windows that take all keys, in both shells.

## Sharing from a cloud drive

[ADR 0020](../../adr/0020-cloud-drive-service.md) says what has to hold for the dialog that confirms
a share, the offer to copy a new public link and the warning. Both shells run the same code for who
may ask, what may be asked, when something shows and for how long. These are Runa's own part:

| | Checked by |
|---|---|
| 1. Only a press on the button confirms: a pointer or a finger that goes down and up on it, or Enter or Space with the focus on it. A repeated key, a press that is taken away and another mouse button don't | `share_prompt.rs`'s tests, `runa/cloud` |
| 2. The press begins after the dialog was on the screen with the keyboard for a second without a break | the same |
| 3. That second begins again when the dialog loses the keyboard, is hidden or moves, or when the monitors change | `share_prompt.rs`'s tests |
| 4. Cancel has the focus, and Enter and Escape cancel | the same, `runa/cloud` |
| 5. The button has a name and no action for assistive technology, so a screen reader reads it and can't press it | the same, `runa/cloud` |
| 6. All names and ids are shown in full, as plain text. What doesn't fit on the smallest monitor is refused, and if a monitor becomes too small later the button does nothing | `share_prompt.rs`'s tests |
| 7. Locking takes it away, and nothing shows while it isn't known whether the session is locked | `runa/cloud`, `service.rs`'s tests |
| 8. An answer counts only for the dialog it was given in | `share_prompt.rs`'s tests |

The GTK shell compares the time of the press with the time the second was over. Rune doesn't tell
when an event happened, only that it came, and that can be late if the drawing thread stood still. So
the button opens later than after a second. It waits another 250 ms, as a tap on a touchpad is only
told of once the finger is up. Then it asks the compositor three times for word that a new frame is
on the screen, each time after the last answer. Events come in order. When the first answer is there,
everything the compositor sent before it has been read; by the second it has been taken from its
queue, and by the third the frame that handles it is done. What was pressed before the button
opened has come by then, and counts as too early until it is let go. If no answer comes, as with a
dark screen, the button stays shut. `share_prompt.rs`'s tests go through the orders in which a thread
can read these queues, and `runa/cloud` stops the shell during the second, clicks, and lets it go on.

`runa/cloud` needs a bus that reports `ProcessFD` for this, so it runs in the job with Orca too.
There is only a stand-in for the service.

## The portals' permission question

Runa serves the standard `org.freedesktop.impl.portal.Access` under the Tuna backend's name,
`org.freedesktop.impl.portal.desktop.tuna`, where `tuna-portals.conf` routes `Access` and where the
Accounts portal asks ([ADR 0034](../../adr/0034-shell-access-backend.md)). So the camera, location,
screenshot, wallpaper and background questions show in the shell, in Dark Style when it is on and on
a light card when it is off. It is the one part of the shell that follows the style: the other
dialogs stay dark.

`runa/src/portal_lockdown.rs` takes the Tuna name, on the connection that the compositor names as the
shell's, and serves `org.freedesktop.impl.portal.Lockdown` there too: the camera, microphone and
sound switches of `org.gnome.desktop.privacy`. Anybody may read them. Only the current owner of
`org.freedesktop.portal.Desktop` may set one: the connection also owns names that sandboxed apps may
talk to, and the bus lets them call every object behind such a name. Any other set, and one that the
settings refuse, is an error. It waits for the name while another has it.

| | Checked by |
|---|---|
| 1. The portal believes only a connection that the genuine compositor names as its shell's and that runs an installed, root-owned shell; else it asks the GTK backend | `G-ACCOUNTS-SHELL-SPOOF`, `runa/consent` |
| 2. Only the owners of `org.freedesktop.portal.Desktop`, the portal frontend, and of `org.tunaos.portal.Accounts` may ask. When one leaves the bus, its questions end and the other's stay | `access.rs`'s tests, `runa/consent` |
| 3. Only a press of Allow (0) or of Deny (1, also Enter) is an answer, which the portal remembers. Every other ending is a D-Bus error, never response 2, so nothing is remembered: Escape, closing, the quiet period, a lock or a lock state not yet known, a full queue, a missing or malformed argument, a text too long to show, a caller that left, and 6 and 7 | `access.rs`'s tests, `runa/consent` |
| 4. Allow and Deny count only after a question has been seen for a second. Every answer is followed by a pause, also for a question that comes later | `access.rs`'s tests, `runa/consent` |
| 5. After Escape an app isn't asked about for 10 s, after three in a row for 10 minutes. One question shows at a time and four at most wait | `access.rs`'s tests, `runa/consent` |
| 6. Each call answers `org.freedesktop.impl.portal.Request.Close` at its handle from the moment it arrives until it ends, for the connection that made it. `Close` takes the question away, shown or waiting, and the next one shows; one sent before the question is asked keeps it from showing | `access.rs`'s tests, `runa/consent` |
| 7. A question ends 20 s after it arrived, the time in the queue included, and the next one shows | `access.rs`'s tests, `runa/consent` |
| 8. The buttons carry the caller's `deny_label` and `grant_label`, without GTK's mnemonic underscores, and else read "Deny Access" and "Grant Access". Deny stays first and the default, and a press answers as before | `access.rs`'s and `prompts.rs`'s tests, `runa/consent` |
| 9. The caller's `choices` show as check boxes and as options to pick one of. They change only once the question has been seen for a second. The values shown or picked come back with Allow and Deny. A default that is none of the options picks the first, and a check box is checked only for `true` | `access.rs`'s and `prompts.rs`'s tests, `runa/consent` |
| 10. A label, choice, `icon` or `modal` of the wrong type, a choice or option id that comes twice, and more or longer text than fits end the call with a D-Bus error, and nothing is cut; so does a label with nothing to see, or with a character that turns the text around: 20 characters for the label of a button or option, 60 for that of a check box or of options, 6 rows of choices (a check box is one, options are one each and one for their label), each taking 80 of the 600 characters of the body | `access.rs`'s tests, `runa/consent` |
| 11. Long button labels stand one under the other, and long labels of check boxes and options, a long app id and a long title wrap inside the card, also within a word. The icon, the title, the text, the app and the choices scroll when they need more room than a title of two lines and the longest text do, or than the screen has, so the buttons stay on screen. Each question starts at its top. A portal's labels are on its question only, not on another dialog that is up beside it | `tests.rs` |

| 12. The `icon` option is a themed icon's name. Its symbolic form shows over the title, tinted as the text is, apart from the app's icon. No option, an empty name, one the theme lacks, a path or an address shows no icon, and nothing is read from a path | `access.rs`'s and `tests.rs`'s tests, `runa/consent` |
| 13. `modal` and `parent_window` change nothing: the dialog is the shell's own, over the windows, and is not made a child of the caller's window. It takes all keys, and the pointer on its monitor; windows on other monitors still take the pointer | `access.rs`'s tests (both values of `modal`); the surface is `dialog` in `surfaces.rs` |

The title, text, labels, choices and icon are the portal's, so another question needs no change here.
The Accounts portal passes "Allow" and "Deny" as its labels and no choices. Under the text is the app's icon, name and id.

A background question that ends without Allow (Deny, Escape, a lock, a full queue or the deadline)
can turn off an app's existing autostart: the frontend does that for every answer but Allow.

## Finishing a Matrix account's set up

`runa/src/matrix_setup.rs` shows when Online Accounts has a Matrix account that
`org.tunaos.Identity1` does not report as cross-signed and backed up: first the recovery key, then
the choice to publish the identity key. `org.tuna.Shell.MatrixSetup1.Open` (the app "Matrix Setup",
`runa/data/org.tunaos.MatrixSetup.desktop`) opens it again. Runa only.

| | Checked by |
|---|---|
| 1. The recovery key goes only to `org.tunaos.Identity1`, over D-Bus, and only when the owner of that name runs the installed, root-owned `tuna-identityd` | `runa/matrix` |
| 2. It is typed into a masked field that is emptied when it is sent, and is in no `Session`, `Cmd`, log, file or accessibility tree | `runa/matrix` |
| 3. Publishing is off until Publish is pressed; Enter and Escape don't publish, and the dialog says that publishing links the identity key and the apps' keys to the Matrix ID, which shows which apps are used | `matrix_setup.rs`'s tests, `runa/matrix` |
| 4. Every step can be skipped, and then it does not come back by itself for that account (`$XDG_STATE_HOME/tuna/runa-matrix-setup`) | `matrix_setup.rs`'s tests |
| 5. A wrong recovery key can be tried again, also when the check was skipped meanwhile. What is being saved can't be refused | `matrix_setup.rs`'s tests, `runa/matrix` |
| 6. A question goes when another account is bound. Publishing names the account it asked about (`SetPublishedFor`), and `tuna-identityd` refuses it once another is bound | `matrix_setup.rs`'s tests, `runa/matrix`, `publishing_for_an_account_is_refused_once_another_is_bound` |
| 7. Every other question and dialog shows before it | `prompts.rs`'s tests |
| 8. An account that isn't verified is never dismissed for good, unless its recovery key is skipped | `matrix_setup.rs`'s tests |

As with other answers, GLib's D-Bus message holds a copy that is not wiped, and a program of the
same user that may watch the bus can read it.

## Input methods

While a password is asked for, in a question here, on the lock screen or in an app's password field,
only the keyboard layouts are left of the input sources, as in GNOME (`Input::set_aside` in
`runa/src/input.rs`): IBus is told to pass keys on, and shows nothing. Afterwards the source from
before is back. `runa/methods` checks it with an input method that composes into every field.

- Without any keyboard layout among the sources it is the US one, where GNOME leaves the input
  method in use
- Runa's own password fields send nothing to IBus: Rune turns text input off in them. From an app's
  field IBus still hears each key and hands it back, as in GNOME. If it doesn't answer when it is
  told to, it keeps the input method it had

## The on-screen keyboard

With its setting on, or on a touch screen, the on-screen keyboard comes together with a question that
has something to type, and goes with it (`Input::follow_question` in `runa/src/input.rs`). As no text
input is on in Runa's password fields, the compositor says nothing of them, and what is typed goes to
the question as key presses. The question is in the middle of what the keyboard leaves of the screen,
and the compositor keeps the keyboard over it. Put away, it comes back with a press on a field.
`runa/prompts` types a password of each kind on it with a finger.

- A character that the layout in use has no key for, such as é with the US one, types nothing here
- The [lock screen](lock-screen.md#what-is-on-it) draws a keyboard of its own, which edits its field,
  or that of a parent's approval over it, and sends nothing anywhere

## Whose password it is

polkit's question shows the picture AccountsService has of the account that is to authenticate, as
GNOME's does, or a symbol without one. That can be another account than the user's, when only an
administrator may do it. The picture is read as any other program's is, off the session's thread
and with limits (`pictures.rs`), and one that comes or changes while the question is up leaves alone
what is typed. `runa/prompts` checks all of that but the limits in a session.

## Not there

- What the portals ask, such as sharing the screen, is not the shell's to draw

## Check release builds

The checks in `runa/prompts` have to run on a release build as well. On 2026-12-24 one granted an app
the location (with accuracy 0) after "Deny": Rust 1.97 to 1.99.1 (LLVM 22 to 23.1.1) loses the
comparison with 0 after `if level == 0 { 0 } else { level.min(max) }`. `clamp_accuracy` in
`crates/shell-agents/src/location.rs` no longer has that shape, and `runa-gpu.yml` runs the checks on
the release build.
