# Clipboard feedback and history

Status: **accepted**, 2026-12-09, for
[#1556](https://github.com/tuna-os/tuna-desktop/issues/1556). The
owner's answers to the open questions are recorded in
[Decisions](#decisions). The first slice is
[#1665](https://github.com/tuna-os/tuna-desktop/pull/1665).

Tobias Bernard added a "Clipboard Feedback & History" concept to GNOME's
OS mockups on 2026-12-03
([os-mockups `25e84f26`](https://gitlab.gnome.org/Teams/Design/os-mockups/-/commit/25e84f26733eec217da75565a04a590ea848fdcb),
`clipboard/clipboard-feedback-history.{png,svg}`). This document maps
each element of that mockup to an implementation in Tuna Desktop, and
sets the settings, privacy rules, limits, accessibility and tests.

## Summary

- **Built in, not an extension.** The clipboard history lives in the
  compositor, which already copies every client selection into memory to
  keep it pasteable after the copying app quits (P-SY-11,
  `crates/compositor/src/clipboard_manager.rs`). The GTK shell draws the
  indicator and popover from redacted previews the compositor sends over
  the shell control socket. No client, extension or the shell gets a
  clipboard-reading protocol.
- **Off by default.** GNOME 51 has no clipboard history or clipboard
  indicator (see [Upstream status](#upstream-status)), so the new
  `org.tuna.shell.clipboard` schema defaults `enabled` to `false`, as
  `org.tuna.shell.tray` does. Ohio turns it on with a schema override.
- **Sensitive content follows the mockup.** A selection that offers a
  password-manager hint type is kept masked, with a reveal button. It
  expires after 5 minutes, is dropped when the screen locks, is never
  recorded while locked, and is never exposed to other clients.
- **Memory only.** History never touches disk. Persistence is a later,
  opt-in key, if ever.
- **Shortcut.** The mockup gives none. GNOME 51 binds Super+V to the
  notification list, so Tuna's default is **Super+Shift+V**
  (`toggle-clipboard-history`), grabbed only while the feature is on.
  Ohio binds **Super+V**, and the notification list keeps Super+M.

## What the mockup shows

The mockup (2480x1340 PNG, one desktop frame, one edit sub-view, one
phone frame) has five parts. Its own captions are quoted.

1. **Indicator.** A clipboard icon at the left of the top bar's system
   status area. "The clipboard indicator is only shown when there is
   content in the clipboard." "When copying something new, the clipboard
   indicator briefly lights up with an animation to give an indication
   where the copied content went." The caption carries an open TODO:
   "Should this maybe just be in the system status menu instead?"
2. **History popover**, opened from the indicator, top to bottom:
   - a search entry, "Search clipboard history…";
   - **Current Clipboard**: one row with a type icon, a one-line
     preview ("IBAN: DE34923948000…"), a subtitle "Text · Copied 17:34",
     an edit (pencil) button and a clear button;
   - **History** with a **Clear All** button, then rows with the same
     layout and a copy button each:
     - a password, shown as dots, key icon, "Password · Copied 17:20",
       with a reveal (eye) button;
     - a URL, globe icon, the scheme dimmed ("https://en.wikipedia.org/wiki/G…"),
       "URL · Copied 17:17";
     - a picture with a thumbnail, "Screenshot of Web", "Picture · Copied 17:15";
     - multi-line text showing two lines, "Shopping list: / - 2kg carrots…".
3. **Edit Clipboard sub-view**, inside the popover with a back button:
   a full-height text editor of the current clipboard. "Edits are
   auto-saved, there is no confirm step."
4. **Expiry.** "History items disappear after a few hours. Apps can tag
   content like passwords as particularly sensitive, which is then
   cleared after an even shorter timeout (e.g. 5 min)."
5. **Phone.** The current clipboard is a notification-area card
   ("Clipboard · Copied 17:34", Clear / Edit / History buttons), with the
   full history as a sub-menu.

The mockup shows no keyboard shortcut and no settings.

## Upstream status

Checked 2026-12-09. gitlab.gnome.org refuses scripted API access
(Anubis), so merge request lists were checked through git history and
search, not the GitLab UI.

- **GNOME 50 and 51 have no clipboard history and no clipboard
  indicator.** Neither release's notes mention one
  ([50](https://release.gnome.org/50/), [51](https://release.gnome.org/51/)),
  and no commit in gnome-shell or mutter up to 51.2 adds one or adds
  data-control. Mutter's 2026 clipboard work is for the RemoteDesktop
  and InputCapture D-Bus clipboard only. Mutter keeps the clipboard
  after the copying app quits (`meta-clipboard-manager.c`), which Tuna
  already matches (P-SY-11).
- **The request is old and open:**
  [gnome-shell#4142](https://gitlab.gnome.org/GNOME/gnome-shell/-/issues/4142),
  [gnome-control-center#1827](https://gitlab.gnome.org/GNOME/gnome-control-center/-/issues/1827).
  A [Discourse thread (Aug 2026)](https://discourse.gnome.org/t/how-come-gnome-does-not-have-a-clipboard-manager/37904)
  points at the design work item
  [os-mockups#285](https://gitlab.gnome.org/Teams/Design/os-mockups/-/work_items/285).
  The mockup above is the first design. It is a concept, not an approved
  design, and nothing in GNOME implements it.
- **No portal or protocol for it.** `org.freedesktop.portal.Clipboard`
  works only inside a RemoteDesktop session.
  [`ext-data-control-v1`](https://wayland.app/protocols/ext-data-control-v1)
  (wayland-protocols staging, version 1, from `wlr-data-control`) gives a
  "privileged client" every selection, and leaves deciding who is
  privileged to the compositor. Mutter does not implement it.
- **No standard sensitive hint.** There is no wayland-protocols or
  freedesktop proposal. GTK 4 cannot even offer KDE's hint today:
  `gdk_intern_mime_type` rejects a name without a `/`. A
  `gdk_content_provider_set_sensitive`-style API was
  [suggested on Discourse](https://discourse.gnome.org/t/why-validate-mime-types-when-responding-to-clipboard-requests-on-wayland/35631)
  without an issue or merge request.

How other systems do it:

| System | Default | Size | Shortcut | Persistence | Secrets |
|---|---|---|---|---|---|
| KDE Klipper (Plasma master, `klipper.kcfg`) | on | 20 | Meta+V | **kept across sessions** | `x-kde-passwordManagerHint` = `secret` is never added ([`historymodel.cpp`](https://invent.kde.org/plasma/plasma-workspace/-/blob/master/klipper/historymodel.cpp)); images and the mouse selection off by default |
| Windows ([support](https://support.microsoft.com/en-us/windows/using-the-clipboard-in-windows-c436501e-985d-1c8d-97ea-fe46ddf338c6)) | **off**, Win+V offers "Turn on" | 25, ≤ 4 MB each | Win+V (pastes) | cleared on restart except pinned | `ExcludeClipboardContentFromMonitorProcessing`, `CanIncludeInClipboardHistory` = 0 |
| macOS 26 Spotlight ([help](https://support.apple.com/guide/mac-help/mchl40d5b86b/mac)) | **off** | | in Spotlight | 30 min, 8 h or 7 days (26.1) | `org.nspasteboard.ConcealedType` / `application/x-nspasteboard-concealed-type` |
| COSMIC | none built in; [cosmic-applets#1290](https://github.com/pop-os/cosmic-applets/issues/1290) in design | | | | third-party managers over data-control |

KeePassXC ([`Clipboard.cpp`](https://github.com/keepassxreboot/keepassxc/blob/develop/src/gui/Clipboard.cpp))
offers `x-kde-passwordManagerHint` = `secret` on Linux (X11 and
Wayland), the concealed type on macOS and the three formats above on
Windows. Windows and macOS both ship history **off by default** with a
time limit, which is what the mockup proposes and what Tuna's GNOME 51
default needs anyway.

## Where it lives

### Built in, not a Tuna extension

| Option | Verdict |
|---|---|
| Tuna extension (API v1) | **No.** [Extensions](../extensions.md) get no clipboard capability by design ("No capability reaches input, the clipboard, …"), and their UI is declarative rows: no search entry, text editor, thumbnails or masked rows. Adding a `read-clipboard` capability would make every extension a potential clipboard logger. |
| A client using `ext-data-control-v1` | **No.** Tuna does not expose `ext_data_control` or `zwlr_data_control` (`docs/protocols.md`), and should not start for this: the protocol lets its client read every selection. Smithay ships it (`third-party/smithay/src/wayland/selection/ext_data_control`), but a filter that lets only the shell bind it would still put clipboard bytes into the shell process for every copy. |
| Compositor-owned history, shell draws previews | **Yes.** The compositor already reads the most preferred type of each new client selection (`ClipboardManager::client_selection`, `spawn_copy`). The history keeps that finished copy instead of making a second transfer. The shell is told only what the popover shows. |

The shell is privileged (it holds the control socket), so "the shell
draws it" is not a security boundary by itself. The rule is narrower:
**clipboard bytes reach the shell only for a row the user acts on**
(edit, reveal), never as a stream of everything copied.

### Data flow

```
client copies ──▶ compositor: ClipboardManager reads best type (existing, P-SY-11)
                      │ copy finished, history enabled, not sensitive, not locked
                      ▼
                 ClipboardHistory (memory ring, expiry timers)
                      │ Message::ClipboardHistory { current, items: [preview…] }
                      ▼
                 tuna-shell-gtk: indicator + popover
                      │ Command::ClipboardHistory(Activate | Remove | Clear | ClearCurrent | Reveal | Edit)
                      ▼
                 compositor sets a CompositorSelection::History(id) selection
                 and serves its bytes, as it serves a retained copy today
```

### Compositor (new module `clipboard_history` in `crates/compositor/src/`)

- `ClipboardHistory { items: VecDeque<Entry>, next_id, settings }`;
  `Entry { id, mime_type, data: Arc<[u8]>, kind, copied_at: SystemTime, expires_at: Instant, sensitive }`.
- Fed from `ClipboardManager`: when a copy for generation *g* finishes
  and *g* is still current, the manager hands the `Saved` copy to the
  history. Today `finished()` is polled only when the owner goes away;
  the history needs a "copy finished" notification, so `spawn_copy`
  wakes the loop through a calloop channel instead of only filling the
  slot.
- Recording rules, in order:
  1. history `enabled` is false → nothing;
  2. the selection came from a RemoteDesktop session or is the
     compositor's own (retained or history) selection → nothing;
  3. the lock screen is up → nothing;
  4. the source offers a [sensitive hint](#privacy-rules) → recorded
     as a masked entry that expires after `sensitive-max-age`, and the
     current-clipboard row is masked;
  5. text that is empty or only whitespace → nothing;
  6. data over the per-item limit → nothing (a truncated copy must never
     be pasted back as if it were whole);
  7. the same bytes and type as an existing entry → that entry moves to
     the top with a new time (no duplicates).
- Eviction: over `max-items` or the memory budget, the oldest entries
  go; on expiry, the entry goes. Removed buffers are overwritten before
  they are freed (best effort: the copy may have been swapped).
- Activation: `set_data_device_selection(.., [mime_type], CompositorSelection::History(id))`
  and `send_selection` serves the entry's bytes through the existing
  serve threads (`write_all`, `MAX_WRITES`, `TRANSFER_TIMEOUT`). Because
  smithay does not report compositor-set selections to
  `new_selection`, activating an entry does not record it again; the
  entry moves to the top instead.
- Only the clipboard, never the primary selection (Klipper's "ignore
  selection" default, and mutter retains only the clipboard).
- Turning `enabled` off drops every entry at once.

### Wire protocol (`crates/shell-control-schema`)

Append-only within the current major, as the schema requires.

Slice 1 (wire 0.75) ships the subset it needs:
`SetClipboardHistory { enabled, max_items, max_age_secs }`,
`ClipboardHistory { action: Activate | Remove | Clear | ClearCurrent }`
and `Message::ClipboardHistory { current, items }`, whose `ClipItem` is
`{ id, kind: Text | Image | Sensitive | Other, preview, copied_at }`
(the shell tells a URL from text itself). `ClipItem`'s `Debug` prints
the preview's length, never its text. The rest below arrives with
slices 2 and 3, appended.

```rust
// shell → compositor
CommandKind::SetClipboardHistory(ClipboardHistorySettings {
    enabled: bool, max_items: u16, max_age_secs: u32,
    sensitive_max_age_secs: u32,
})
CommandKind::ClipboardHistory(ClipboardHistoryAction)
enum ClipboardHistoryAction {
    Activate { id: u64 }, Remove { id: u64 }, Clear, ClearCurrent,
    Reveal { id: u64 }, Edit { id: u64, text: String },
}
// compositor → shell
Message::ClipboardHistory { current: Option<ClipItem>, items: Vec<ClipItem> }
Message::ClipboardRevealed { id: u64, text: String }  // answer to Reveal and to opening Edit
struct ClipItem {
    id: u64, kind: ClipKind,          // Text | Url | Image | Sensitive
    preview: String,                   // ≤ 1 KiB of text, "" for Sensitive and Image
    lines: u8,                         // preview line count (two shown)
    copied_at_unix: i64,
    thumbnail: Option<ClipThumbnail>,  // phase 2: ≤ 96x96 RGBA
}
```

`MAX_CLIP_ITEMS = 100`, `MAX_CLIP_PREVIEW = 1024` bytes, enforced on
both ends like the other `MAX_*` bounds. The whole list is resent on
every change; at 100 x 1 KiB it is far below the frame limit.

### Shell (new module `clipboard` in `crates/shell-gtk/src/`)

- A `panel_menu_button` with the `edit-paste-symbolic` icon, first in
  the system indicators box (`main.rs`, `indicators`), visible only when
  `enabled` and the compositor reports a current clipboard.
- A `transient::MenuPopover` holding a `gtk::SearchEntry`, the Current
  Clipboard row, a History header with Clear All, and a `gtk::ListBox`
  of rows, as in the mockup. An `adw::NavigationView`-style slide to the
  Edit sub-view, a `gtk::TextView` that sends `Edit` 500 ms after the
  last keystroke and on leaving the view.
- Kinds: `Url` when the trimmed text is one line and parses as an
  `http`, `https`, `ftp` or `mailto` URL; `Text` otherwise; `Image` for
  an image type; `Sensitive` from the compositor.
- Search filters on the previews the shell has (case-insensitive
  substring, as the app grid's search is, plus the kind's name).
  Sensitive rows never match.

## The store and its client API

Owner direction (2026-12-09): Tuna's shell owns the one clipboard
history store, and other programs use it instead of keeping their own.
The first is [Compass](https://github.com/tuna-os/compass), the owner's
launcher, a general-purpose Vicinae replacement that keeps its own history
and may use Tuna's as an optional backend. Today it keeps a separate history (`compass-clipboard`: an
SQLite store fed by its GNOME helper extension's `ClipboardChanged`
signal, contract `org.tunaos.compass.Shell.Clipboard` v4 in Compass's
`compass-shell` crate).

### GNOME's direction

GNOME has not named a history format or interface. The 2026-12-03 mockup
shows UI only. No gnome-shell or mutter merge request exists, and no
portal or Wayland protocol exists (see [Upstream status](#upstream-status)).
So there is nothing to match yet. The API below is built so that a
GNOME one can be adapted to later:

- it carries what the mockup shows (kind, preview, copy time,
  "sensitive" as a kind, expiry) and nothing GNOME would have to invent;
- it keeps the shape of Compass's existing contract, so on GNOME Compass
  goes on using its helper extension, on Tuna it uses this interface,
  and a GNOME interface becomes one more backend;
- its name is Tuna's (`org.tuna.*`), never `org.gnome.*`, so a future
  GNOME interface cannot clash with it.

If GNOME publishes an interface, Tuna implements it next to this one,
and this one is retired once Compass has moved over.

### Who owns the store

"The shell" here is the compositor process. It already holds every
copied selection in memory (P-SY-11 retention), so it holds the history
and serves the D-Bus interface itself. The GTK shell process (the UI)
gets only previews over the control socket, as described above. The
store stays in memory. Persistence is a later, opt-in `persist` key
backed by an encrypted file in `$XDG_STATE_HOME/tuna/` whose key lives in
the login keyring. Sensitive items are never persisted.

### Interface

Bus name `org.tuna.Shell.ClipboardHistory`, object
`/org/tuna/Shell/ClipboardHistory`, interface
`org.tuna.Shell.ClipboardHistory1`. The `1` is the major version;
additions within version 1 only append.

```xml
<interface name="org.tuna.Shell.ClipboardHistory1">
  <property name="Version" type="u" access="read"/>   <!-- 1 -->
  <property name="Enabled" type="b" access="read"/>   <!-- org.tuna.shell.clipboard enabled -->
  <property name="MaxItems" type="u" access="read"/>
  <property name="MaxAge" type="u" access="read"/>    <!-- seconds, 0 = none -->
  <property name="MaxItemSize" type="u" access="read"/> <!-- 1 MiB -->

  <!-- Newest first. Each item: id, kind ("text" or "url"; "image" is
       reserved: picture entries stay in the shell's history and are
       not listed yet), copy time (Unix seconds), preview (at most 1 KiB
       of text), and a{sv} extras (e.g. "mime-type", "size", later
       "pinned"). -->
  <method name="List">
    <arg type="u" name="offset" direction="in"/>
    <arg type="u" name="limit" direction="in"/>
    <arg type="a(tsxsa{sv})" name="items" direction="out"/>
  </method>

  <!-- One item's bytes in mime_type (one the item offers). -->
  <method name="Get">
    <arg type="t" name="id" direction="in"/>
    <arg type="s" name="mime_type" direction="in"/>
    <arg type="ay" name="content" direction="out"/>
  </method>

  <!-- Make the item the clipboard (the mockup's copy button). -->
  <method name="Select">
    <arg type="t" name="id" direction="in"/>
  </method>

  <!-- Make the item the clipboard, then paste it into the window that
       focus moves to next (Compass's Paste(as) contract): Ctrl+V, or
       Ctrl+Shift+V when that window's app id is in shift_app_ids. The
       compositor sends the keys itself (it owns input), and only to a
       window that took focus within 2 s. -->
  <method name="Paste">
    <arg type="t" name="id" direction="in"/>
    <arg type="as" name="shift_app_ids" direction="in"/>
  </method>

  <method name="Delete">
    <arg type="t" name="id" direction="in"/>
  </method>
  <method name="Clear"/>

  <!-- The history changed. It carries no content: anyone on the bus
       can watch a signal, so clients call List. -->
  <signal name="Changed">
    <arg type="t" name="generation"/>
  </signal>
</interface>
```

Errors: `org.tuna.Shell.ClipboardHistory.Error.NotAllowed` (no grant),
`.Disabled` (the history is off), `.Locked` (the screen is locked),
`.NotFound` (no such id or type) and `.TooBusy` (over the rate limit).

### Access control

The same idea as extension capabilities ([extensions](../extensions.md)):
a named grant, given by the user, revocable, and denied by default.

- **Capability `read-clipboard-history`.** It covers List, Get, Select,
  Paste, Delete and Clear. Reading properties and watching `Changed`
  need no grant, because they reveal no content.
- **Caller identity.** The compositor takes the caller's pid from
  `GetConnectionCredentials` (a pidfd where the bus supports it) and
  works out an app id as xdg-desktop-portal does:
  - a Flatpak sandbox gives its `[Application] name` from
    `/proc/PID/root/.flatpak-info`;
  - a host app gives it from its systemd scope
    (`app-<launcher>-<app id>-<random>.scope`, the XDG systemd
    convention);
  - a caller with no app id is always refused.

  For sandboxed apps this identity is a real boundary. They also need
  `--talk-name=org.tuna.Shell.ClipboardHistory` before they can reach
  the interface at all. For host apps it is not: any process of the
  same user could start itself under another app's scope. That is the
  same limit the portals have for host apps, and the doc says so rather
  than pretending otherwise.
- **Grants.** These are keys in `org.tuna.shell.launcher`, next to the
  `list-windows` grant ([Compass integration](compass-integration.md#windows),
  #1940), and not in `org.tuna.shell.clipboard`. The clipboard
  preferences are ordinary settings that tools such as an agent's
  settings tools may change. The grants are not, so that no such tool
  can grant itself access:

  | Key | Default | Meaning |
  |---|---|---|
  | `clipboard-history-allowed-clients` | `[]` | App ids granted `read-clipboard-history` |
  | `clipboard-history-denied-clients` | `[]` | App ids the user refused. They get `NotAllowed` with no prompt |

  The first call from an app id in neither list fails with `NotAllowed`,
  and the GTK shell asks once: "Allow “Compass” to see and paste your
  clipboard history?" with Deny and Allow. The answer is stored in one
  of the two lists, and the app retries. Escape is Deny. Closing the
  prompt any other way, or locking the screen, stores nothing, and the
  app is asked again on its next call. Revoking means removing the app
  id from `clipboard-history-allowed-clients` with `gsettings`. A
  revoked client gets `NotAllowed` on its next call. Ohio may pre-grant
  Compass (`clipboard-history-allowed-clients=['org.tunaos.compass']`
  under `[org/tuna/shell/launcher]`) in its override, if the owner
  wants Compass to work without a prompt.
- **What a client never gets.**
  - Sensitive items. The store keeps them masked for
    `sensitive-max-age` minutes and drops them on lock, for the shell's
    own popover. Over D-Bus they are never listed, read, selected,
    pasted or deleted, and they never bump `Changed`. Concealed copies
    are never stored.
  - The current clipboard, unless it is a history entry.
  - Anything while the screen is locked or the history is off. While
    locked, a granted app gets `Locked`, and any other app gets
    `NotAllowed` with no prompt.
  - More than `MaxItemSize` bytes per `Get`.
  - More than 20 calls a second per client (`TooBusy`).
- **Tuna extensions.** A Tuna extension manifest may later declare
  `read-clipboard-history`. It is then granted on enable and revocable
  through `revoked-capabilities`, like the other capabilities. Extension
  API v1 does not include it.

### Compass on Tuna

Compass stays a general-purpose Vicinae replacement. It keeps its own
history store (`compass-clipboard`), and that store stays its default on
every desktop. Tuna's interface is an **optional backend** that Compass
may pick on Tuna; Compass never requires it.

- **Picking the backend.** Compass uses the Tuna backend only when all
  three hold:
  - `org.tuna.Shell.ClipboardHistory` has an owner;
  - `Enabled` is true;
  - the grant is given, or the user enables the backend in Compass's
    settings.

  Otherwise Compass uses its own store, fed by its GNOME helper
  extension or another monitor, as today.
- **While on the Tuna backend.** Compass does not ingest copies itself,
  so there is one history and the privacy rules here, sensitive items
  included, apply to it. Its view comes from `List` and `Changed`, its
  paste action calls `Paste(id, shift_app_ids)`, and its search runs over
  the previews or over `Get`.
- **Compass's own features.** Pinning and keywords stay in a small
  Compass-side table keyed by Tuna's item id until Tuna adds them.
  Proposed: `Pin(t, b)` in version 1.1, kept across expiry, and
  persisted only with `persist`.
- **What Tuna does not depend on.** Tuna never relies on Compass. The
  interface is general, and any granted client may use it the same way.

### Switchblade and other clipboard managers

Switchblade (anomalyco/switchblade) keeps its own persistent clipboard
store and takes outside copies through its `clipboard.ingest` control
op. Tuna offers no `ext-data-control` to clients, so on Tuna Switchblade
cannot watch the clipboard while its panel is hidden
(anomalyco/switchblade#2193). The direction is **Tuna to the manager
only**: Tuna stays the capture authority, and nothing is written back
into Tuna's history. Any external manager follows the same rules.

- **The feeder lives outside this repo.** A Switchblade-side D-Bus
  client subscribes to `Changed`, calls `List` and `Get` for new
  entries, and sends each text entry to `clipboard.ingest`. Tuna ships
  no forwarder and adds no content-bearing signal: `Changed` stays
  content-free.
- **Grant.** The manager needs `read-clipboard-history` like any client:
  its app id in `clipboard-history-allowed-clients` (or the one-time
  prompt). Ohio may pre-grant it in its override, as for Compass.
- **Identity.** The app id comes from a Flatpak `[Application] name` or
  a systemd `app-<launcher>-<app id>-<random>.scope`. A plain host
  process with neither is refused with `NotAllowed` and no prompt, so
  Switchblade must run under one of them.
- **Flatpak.** A sandboxed manager also needs
  `--talk-name=org.tuna.Shell.ClipboardHistory`.
- **Feed rules for the client.** These follow from what the API serves:
  - feed only new entries, and drop anything queued on `Locked`,
    `Disabled` or `NotAllowed` rather than delivering it later;
  - sensitive entries are never listed, so they never reach the feed;
  - skip text over the manager's own cap (256 KiB for Switchblade)
    instead of truncating it, and log skips by id only;
  - image entries are not served over D-Bus, so images do not sync;
  - stay under 20 calls a second (`TooBusy`).
- **Asymmetry.** Deleting or clearing in Tuna does not delete the
  manager's copy, and clearing in the manager does not touch Tuna's
  history. Entries also outlive Tuna's `max-age` in the manager.

## Mockup element → implementation

| Mockup element | Implementation | Slice |
|---|---|---|
| Indicator shown only when the clipboard has content | Visible when `enabled` and `Message::ClipboardHistory.current` is `Some`; hidden on the lock screen with the rest of the status area | 1 |
| Indicator "lights up" on a new copy | A 600 ms `clipboard-flash` CSS class (accent background fade), skipped when `org.gnome.desktop.interface enable-animations` is off | 2 |
| TODO: indicator vs system status menu | Indicator, as drawn. A `show-indicator` key can hide it later and leave Super+Shift+V | 1 |
| Search entry | `gtk::SearchEntry`, filters previews, focused when opened by the shortcut | 1 |
| Current Clipboard row | `current` item: type icon, first line, "Kind · Copied HH:MM" (the clock's 12/24 h format) | 1 |
| Current row: edit (pencil) | Edit sub-view, `Reveal` then `Edit` | 2 |
| Current row: clear | `ClearCurrent`: compositor clears the data-device selection (`clear_data_device_selection`) and the retained copy | 1 |
| History header + Clear All | `Clear`; does not touch the current clipboard | 1 |
| Row copy button / activating a row | `Activate`: the entry becomes the clipboard; the popover closes | 1 |
| Password row: dots, key icon, eye | `Sensitive` kind with no preview; the eye (`Show password`) sends `Reveal`, the compositor answers `ClipboardRevealed` once, and the text shows until the popover closes | 1 |
| URL row: globe, dimmed scheme | `Url` kind; scheme in a `dim-label` span | 1 |
| Picture row: thumbnail | `Image` kind, ≤ 96 px thumbnail made in the compositor with pure-Rust decoders (as `tuna-wallpaper` uses; subject to the crate-boundary check), images ≤ 16 MiB | 3 |
| Two-line text preview | Preview limited to two lines and ellipsized | 1 |
| Expiry "after a few hours" | `max-age` default 180 minutes | 1 |
| Sensitive expiry "e.g. 5 min" | `sensitive-max-age` default 5 minutes, never longer than `max-age` | 1 |
| Edit sub-view, auto-save | `gtk::TextView`, debounced `Edit`; the compositor replaces the entry's bytes and, for the current item, re-sets the selection | 2 |
| Phone layout (notification card) | Not now: Tuna has no phone shell. Recorded for when one exists | — |

## Settings

New schema in `share/glib-2.0/schemas/org.tuna.shell.gschema.xml`:

| Key | Type | Default | Range | Meaning |
|---|---|---|---|---|
| `enabled` | `b` | `false` | | Keep a clipboard history and show the indicator. Off: GNOME Shell 51 has neither. Turning it off clears the history at once |
| `max-items` | `u` | `25` | 1–100 | History entries kept (Windows keeps 25) |
| `max-age` | `u` | `180` | 0–1440 | Minutes an entry is kept; 0 keeps it until it is pushed out |
| `sensitive-max-age` | `u` | `5` | 1–60 | Minutes a sensitive entry is kept, masked; never longer than `max-age` |
| `toggle-clipboard-history` | `as` | `['<Super><Shift>v']` | | Open the history popover. Grabbed only while `enabled`. A chord set here wins over the same chord in GNOME's or the window manager's bindings |

Ohio's defaults (a dconf file in the Ohio image, not this repo):

```ini
[org/tuna/shell/clipboard]
enabled=true
toggle-clipboard-history=['<Super>v']

[org/gnome/shell/keybindings]
toggle-message-tray=['<Super>m']
```

The clipboard shortcut takes its chord away from any other binding, so
Super+V works in Ohio even where GNOME's `org.gnome.shell` schema is not
installed. There, Tuna falls back to GNOME 51's built-in
`toggle-message-tray` default of `['<Super>v', '<Super>m']`.

Not proposed now: `persist` (keep history across logins; it would need
an encrypted store unlocked with the keyring, and the mockup's expiry
makes it nearly pointless), `ignored-apps`, image history size.

`docs/settings-map.md` gets a row for each key, and
`gnome-settings-audit.md` records that GNOME 51 has no equivalent.

## Privacy rules

1. **Sensitive hints.** A selection is sensitive when any offered MIME
   type is one of:
   - `x-kde-passwordManagerHint` (KDE's convention, set by KeePassXC and
     KDE apps; Klipper skips the item);
   - `application/x-nspasteboard-concealed-type` and
     `org.nspasteboard.ConcealedType` (the nspasteboard.org convention,
     macOS; cheap to honour for cross-platform apps).

   Klipper also reads the hint's value and skips only `secret`. Tuna
   treats the type being offered as enough: reading the value is a
   second transfer from a password manager, and no known app offers the
   type for content it does not want hidden. GTK 4 apps cannot offer
   these types today (see [Upstream status](#upstream-status)); Ohio
   carries a GDK patch that adds `gdk_content_provider_set_sensitive()`
   and makes a sensitive clipboard offer `x-kde-passwordManagerHint` =
   `secret` on Wayland (see [Decisions](#decisions)). Upstream GTK has
   no such API yet.
   Sensitive content is recorded masked (no preview reaches the shell),
   reaches the shell in clear text only for one `Reveal` (the eye button;
   the shell forgets it when the popover closes), expires after
   `sensitive-max-age`, is never exposed through the D-Bus client API
   (#1651), and when it becomes the clipboard again the compositor's
   selection offers the same hint, so other clipboard managers keep
   treating it as a secret. It is still retained for pasting after the
   app quits exactly as GNOME 51 does (that is P-SY-11, not history).
2. **Lock screen.** Nothing is recorded while the lock screen is up. The
   popover and the shortcut are unavailable (the binding is
   `MODE_NORMAL | MODE_OVERVIEW` only). On lock, sensitive entries are
   dropped; ordinary entries are kept and still expire on time.
3. **Memory only.** No file, dconf key, journal line or crash report
   holds clipboard content. Log lines name ids and sizes, never bytes.
4. **Who sees it.** Only the shell, over the control socket, and only
   previews. Extensions, portals and clients get nothing new.
5. **RemoteDesktop.** A remote session's selection is not recorded, as
   it is not retained today.
6. **Off means gone.** Disabling the feature, Clear All and logging out
   drop every entry.

## Limits

| Limit | Value | Why |
|---|---|---|
| Entries | `max-items`, ≤ 100 | bounded popover and wire size |
| Text entry | ≤ 1 MiB (bigger copies are not recorded) | history must not paste a truncated copy; retention's 4 MiB cap still applies to the live clipboard |
| Image entry (slice 3) | ≤ 16 MiB encoded | thumbnails must stay cheap; retention's 200 MiB cap is for the live clipboard only |
| Total memory | 64 MiB, oldest evicted first | |
| Preview sent to the shell | 1 KiB, two lines shown | |
| Activation serves | the existing `MAX_WRITES` and `TRANSFER_TIMEOUT` | |
| Types recorded | the retention list (`SUPPORTED_MIME_TYPES`): text and images only | rich text, files (`text/uri-list`) and app-private types are not recorded; pasting a history entry pastes plain text |

## Accessibility

- The indicator is a `panel_menu_button` with the accessible label
  "Clipboard", in the Ctrl+Alt+Tab panel focus chain and opened with
  Enter or Down like the other panel menus (`docs/keymap.md`).
- Super+Shift+V opens the popover with focus in the search entry.
  Down moves into the list; Up/Down walk the rows; Enter activates;
  Delete removes the focused row; Escape clears the search, then closes.
- Each row's accessible label is the kind, the time and the preview:
  "Text, copied 17:34, Shopping list: - 2kg carrots". A masked row is
  "Password, copied 17:20, hidden". Buttons have labels ("Copy",
  "Clear clipboard", "Edit", "Show password" as a toggle).
- Activating a row announces "Copied to clipboard" to the screen
  reader (an AT-SPI announcement from the popover before it closes).
- Large text: rows grow; previews ellipsize, never clip. RTL: rows
  mirror. Reduced motion: no indicator flash.

## Test plan

Unit (cargo):

- `clipboard_history`: recording order and dedupe; `max-items` and
  memory eviction; `max-age` and `sensitive-max-age` expiry with an
  injected clock; each sensitive hint type is not recorded and makes
  `current` masked; a sensitive copy is a masked entry; nothing
  while locked; nothing from a RemoteDesktop or compositor selection;
  oversize text not recorded; disabling clears; `Clear` keeps the
  current clipboard; `ClearCurrent` clears it.
- `shell-control-schema`: round trips and bounds for the new messages
  (`MAX_CLIP_ITEMS`, `MAX_CLIP_PREVIEW`), as the existing
  `protocol_schema_tests.rs` does.
- shell: kind detection (URL vs text), preview trimming to two lines,
  search filtering, "Copied HH:MM" in 12 h and 24 h formats.

Socketpair integration (`crates/compositor/tests/data_device.rs`
style, real Wayland clients):

- a client copies three texts; the history has them newest first;
  `Activate` on the oldest makes a second client paste its bytes;
- a client copies with `x-kde-passwordManagerHint` offered; no entry,
  and the shell message masks `current`;
- the copying client quits; activating its entry still pastes.

Nested proof (`scripts/tuna-gtk-shell-proof --clipboard-only`):

- **G-CLIPBOARD-OFF**: with the key at its default, a GTK client copies
  text; no "Clipboard" indicator in the AT-SPI tree and Super+Shift+V
  opens nothing (GNOME 51 parity).
- **G-CLIPBOARD-HISTORY**: with `enabled=true`, a GTK client copies
  "alpha", "beta", "gamma"; the indicator appears; Super+Shift+V opens
  the popover with "gamma" as Current Clipboard and "beta", "alpha" in
  History; typing "alp" leaves one row; Enter on it closes the popover
  and a second GTK client pastes "alpha".
- **G-CLIPBOARD-SENSITIVE**: a client copies a text offering
  `x-kde-passwordManagerHint`; the popover's tree contains no row with
  the secret, and the current row reads "Password … hidden".
- **G-CLIPBOARD-LOCK**: lock with history on; Super+Shift+V does
  nothing on the lock screen; a copy attempted while locked is not
  recorded.
- **G-CLIPBOARD-CLEAR**: Clear All empties History and keeps the
  current clipboard; clearing the current row hides the indicator and a
  paste gets nothing.

The parity ledger gets a Tuna-only row (`deviation`: a feature GNOME 51
lacks, off by default) pointing at these gates.

## Delivery

1. **Slice 1 (this issue's first PR):** compositor history of text,
   wire messages, the settings schema (off by default), the indicator
   and popover with search, Current Clipboard with clear, History with
   Clear All and copy, the shortcut (winning over a conflicting GNOME
   binding), masked sensitive entries with reveal and their 5-minute
   expiry, unit and socketpair tests, G-CLIPBOARD-OFF,
   G-CLIPBOARD-HISTORY and G-CLIPBOARD-SENSITIVE (#1665).
2. **Slice 2:** the Edit sub-view, the indicator flash, the
   remaining gates.
3. **Slice 3:** image entries with thumbnails.
4. **Slice 4 (D-Bus client API):** `org.tuna.Shell.ClipboardHistory1`
   with the grant prompt, `clipboard-history-allowed-clients` and
   `clipboard-history-denied-clients`, and
   compositor-sent `Paste`; then Compass's Tuna backend. Not small: it
   needs caller identification, a consent prompt over the control
   socket, key injection and a D-Bus proof gate: [#1651](https://github.com/tuna-os/tuna-desktop/issues/1651); Compass side [tuna-os/compass#480](https://github.com/tuna-os/compass/issues/480).
5. **Upstream:** if GNOME implements the concept, follow its keys and
   protocol and retire ours (the owner's rule: build it in Tuna first,
   upstream what proved itself).

## Decisions

The owner answered the open questions below on 2026-12-09:

1. **Paste on activate: no.** Enter or a click in the popover only makes
   the item the clipboard, as drawn. Pasting stays with the D-Bus
   `Paste` call clients make (#1651).
2. **Shortcut.** Tuna keeps Super+Shift+V. Ohio binds Super+V to the
   history, and GNOME's notification list keeps Super+M. Both, and
   `enabled=true`, are Ohio dconf defaults. The clipboard shortcut wins
   over a conflicting GNOME binding (see [Settings](#settings)).
3. **Sensitive entries follow the mockup.** They are recorded masked
   with a reveal button and expire after about 5 minutes. They are never
   recorded while locked, are dropped on lock, and are never exposed
   over the D-Bus API. There is no `keep-sensitive` key.
4. **Indicator:** in the top bar, as drawn.
5. **GTK password managers.** Ohio patches GDK. The patch adds
   `GdkContentProvider:sensitive` with
   `gdk_content_provider_set_sensitive()` and
   `gdk_content_provider_get_sensitive()`. A sensitive clipboard on
   Wayland also offers `x-kde-passwordManagerHint` = `secret`, so
   Klipper, KeePassXC's convention and Tuna all agree.
   - The patch only helps apps that use the host GTK and call the new
     API.
   - Flatpak apps use the GNOME runtime's GTK, which needs the same
     change upstream.
   - An upstream GTK proposal is drafted for the owner to file.
6. **Compass is pre-granted in Ohio.** #1651 defines
   `org.tuna.shell.launcher clipboard-history-allowed-clients`, and
   Ohio sets it to Compass's app id
   (`org.tunaos.compass`). Compass still treats Tuna's history as an
   optional backend.

## Open questions for the owner (answered above)

1. **Paste on activate.** The mockup's row action is *copy* (make it the
   clipboard), and slice 1 does that. Compass needs a real paste, so the
   D-Bus `Paste` sends Ctrl+V (Ctrl+Shift+V for listed terminals) from
   the compositor. Should the popover's Enter do the same, as Windows'
   Win+V does? Proposed: yes, behind a `paste-on-select` key, once
   `Paste` exists.
2. **Shortcut.** Super+Shift+V (free in GNOME 51) or take Super+V and
   move the notification list to Super+M only, as Windows does? The
   latter changes a GNOME 51 default, so it could only be an Ohio
   override.
3. **Sensitive entries.** Never record them (proposed default, as
   Klipper and Windows) or follow the mockup and keep them masked for 5
   minutes?
4. **Indicator placement.** The mockup itself asks whether it belongs in
   the system status menu instead. Proposed: indicator, as drawn.
5. **GTK password managers.** GTK 4 cannot offer
   `x-kde-passwordManagerHint`, so GNOME Secrets and other GTK apps are
   not filtered. Should Tuna carry a GDK patch (or push the
   `gdk_content_provider_set_sensitive` idea upstream) before Ohio turns
   history on?
6. **Compass's grant.** Should Ohio pre-grant Compass in
   `allowed-clients`, or should Compass ask the first time like any
   other app? And when the history is off, may Compass offer to turn it
   on (write `enabled`), or only link to the setting?
