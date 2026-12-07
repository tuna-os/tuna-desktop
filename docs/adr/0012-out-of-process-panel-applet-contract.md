# ADR 0012: Out-of-process panel applet contract

- Status: Proposed (#1364); owner decision pending
- Date: 2026-12-01
- Owner: project (decision pending)
- Dependent speks: 005 (extension broker and public API), first slice
- Related: [extensions](../extensions.md),
  [ADR 0002](0002-shell-control-ipc-envelope.md),
  [ADR 0003](0003-nested-supervision-and-recovery.md),
  [ADR 0005](0005-control-socket-peer-authentication.md),
  [ADR 0010](0010-same-uid-trusted-identity.md),
  [ADR 0006](0006-gtk4-libadwaita-shell.md),
  [security model](../security-model.md)

## Context

Tuna Desktop rejects GNOME Shell extensions and private compositor APIs
([extensions](../extensions.md#why-in-process-extensions-are-out-of-scope-for-public-extensions)).
Extensions are still the main reason power users stay on GNOME, so the
project needs a public answer that cannot bring back in-process
instability. The full broker (spek 005) is post-1.0. This ADR defines
only its first slice: how a panel contribution reaches the top bar.

Today there are two things to build on:

- **StatusNotifierItem.** The shell hosts `org.kde.StatusNotifierWatcher`
  and draws items in the top bar (`crates/shell-host/src/watcher.rs`,
  `crates/shell-gtk/src/tray.rs`). It is at nested-proof parity with the
  AppIndicator extension (ledger row P-TR-01; proofs `G-TRAY`,
  `G-TRAY-AYATANA`, `G-TRAY-X11`, `V-TRAY`).
- **Rhai scripts.** The legacy `tuna-shell-host` runs them in its own
  process and thread. The default GTK shell loads none. They give no
  crash, memory or revocation containment.

The constraints are fixed elsewhere: no native plugin ABI, no extension
call on the compositor's input or frame path, and no extension receives
the privileged Wayland socket, the shell control socket or capture
authority ([extensions](../extensions.md#scope-and-constraints)).

## Decision (proposed)

Two stable applet paths, and nothing else.

### Path 1: StatusNotifierItem (stable today)

StatusNotifierItem / AppIndicator is documented as the stable applet path
for anything that is an icon, a tooltip, a label and a menu. It needs no
new protocol. Its stability promise is the freedesktop and
`com.canonical.dbusmenu` interfaces the watcher already serves; the
project adds nothing to them. Applets that fit it should use it.

### Path 2: panel applets as separate processes

An applet is its own process: a small gtk4-layer-shell client that draws
inside a slot the shell reserves. The slot is the only thing the shell
gives it.

**Slot protocol (`tuna-applet` v1).**

1. *Registration.* The applet connects to a per-user applet socket,
   `$XDG_RUNTIME_DIR/tuna-applet.sock`, created mode 0600 by the shell
   supervisor. Framing, 1 MiB limit and drop-on-malformed follow
   [ADR 0002](0002-shell-control-ipc-envelope.md). Peer identity is read
   with `SO_PEERCRED` and a pidfd, as for the control socket
   ([ADR 0005](0005-control-socket-peer-authentication.md)). This is a
   separate socket from the shell control socket: an applet never reaches
   control authority.
2. *Hello.* The applet sends `{ protocol: 1, id, requested_slot, wanted
   size range }`. `id` is a reverse-DNS name that matches its installed
   manifest (see Permissions). Unknown major versions get a typed error
   and the connection closes.
3. *Slot grant.* The shell answers with `{ slot_id, output, edge, order,
   max_width, height }`. The shell, not the applet, owns ordering and
   bar layout. A slot is a reserved gap in the bar's end-region box.
4. *Surface.* The applet maps a layer-shell surface on the `top` layer
   with namespace `tuna-applet.<id>`, anchored and margined to the granted
   rectangle, with no exclusive zone and no keyboard interactivity unless
   focused through a press. The compositor shows an applet surface only
   when its Wayland client credentials match a live registered applet; any
   other surface in that namespace is refused. The shell updates the
   margin when the bar relayouts.
5. *Popups.* Menus and popovers are `xdg_popup` children of the applet's
   layer surface, so they stay in the applet process and carry no extra
   authority.
6. *Lifecycle.* Either side may close. The shell sends `Reconfigure`
   (new rectangle or output) and `Shutdown`. After a shell restart the
   applet reconnects and gets a fresh grant; the shell resynchronizes by
   full snapshot, as in [ADR 0002](0002-shell-control-ipc-envelope.md).

The slot is the contract. An applet cannot move itself, cover the bar or
overlay other surfaces; a surface outside its granted rectangle is
unmapped by the compositor.

**Declarative applets.** Simple cells (text, icon name, press action)
can skip layer-shell and send plain data over the same socket, with the
shell drawing them. This is the role the Rhai bar cell plays today, with
the same bounded data and a real process boundary.

### Versioning and stability promise

- The wire carries one integer major `protocol`. Within a major the
  schema is append-only; additions need an optional field. A breaking
  change bumps the major.
- The shell supports the current major and the previous one for at
  least two minor Tuna Desktop releases after the bump, and announces
  the removal in the release notes.
- The promise covers the socket protocol, the slot rules above and the
  manifest keys. It does not cover shell internals, CSS class names, the
  bar's widget tree or layout pixels beyond the granted rectangle.
- This is listed in [api-stability](../api-stability.md) once
  implemented. Until then the contract is experimental and the shell
  advertises no stable applet support.

### Permissions and sandbox

- An applet ships a manifest (`id`, `exec`, `protocol`, requested
  capabilities). The user installs it per user; the shell reads the
  manifest, not the applet, to decide what to launch.
- Applets are launched by the supervisor, not by the compositor, in a
  per-applet systemd user scope or a bubblewrap sandbox when available.
  Defaults: no network, read-only system, private `/tmp`, and a Wayland
  socket restricted to the ordinary client socket. The shell control
  socket, the compositor's privileged socket and the capture, remote
  input and screencast portals are never exposed.
- Portal-style access: anything beyond its slot goes through an
  existing portal with that portal's own consent prompt (network,
  location, files, notifications). The applet protocol grants none of
  these.
- Capabilities from spek 005 that apply at this slice are `add-indicator`
  and `read-workspace-summary`. They are revocable. Revoking one
  disconnects the applet within one second and unmaps its slot.
- Same-UID limit: as in [ADR 0010](0010-same-uid-trusted-identity.md),
  the user's other processes can already act as the user. The manifest
  and the socket stop an unregistered process from taking a slot; they do
  not defend against code running as the same user that edits the
  manifest. This is stated, not hidden.

### Crash and restart budget

- The supervisor owns one budget per applet, using the policy of
  [ADR 0003](0003-nested-supervision-and-recovery.md): finite restarts
  with capped backoff. The starting values are 3 restarts per 60 seconds
  with delays of 1, 2 and 4 seconds, matching the order of magnitude of
  the IME restart policy (`crates/compositor/src/ime.rs`). Tuning
  belongs to implementation and is recorded in this ADR.
- A crash, protocol violation, oversized frame, missed heartbeat
  (5 seconds), or a surface outside its rectangle counts as one failure.
- A crash removes only that applet's slot; bar layout closes the gap.
  When the budget is spent the applet is disabled for the session with a
  user-visible diagnostic and a manual Restart action. The shell and the
  compositor are unaffected, and other applets keep running.
- Applet work never runs on the compositor's input or frame path. A slow
  applet is disconnected on a bounded queue, never waited for.

### Accessibility

- The applet's own GTK tree is its AT-SPI tree, exported by the applet
  process. The shell sets `org.a11y.atspi` placement so the applet's
  application root appears under the top bar in screen-reader order by
  slot `order`. The shell does not proxy or rewrite applet accessibles.
- The manifest requires an accessible name and role for the applet root;
  the shell shows that name in the bar's accessible description when the
  applet is absent or disabled, so a screen-reader user hears that a slot
  failed.
- Keyboard: the bar's existing focus ring reaches each slot, and
  Enter or Space sends the applet a press. Exact focus hand-off is an
  open implementation item, proven by an AT-SPI test in the style of
  `V-TRAY`.

### Replacing the Rhai host

- The default GTK shell keeps loading no scripts. Rhai stays only in the
  legacy `tuna-shell-host` and gets no new features.
- A declarative applet reproduces every Rhai capability: `bar_cell`
  maps to the declarative cell, `on_press` to the press action,
  `dock_badge` and `notice` to the corresponding messages. A small
  `rhai-applet` helper process can run an existing `.rhai` file and speak
  the protocol, so a script gains a process boundary without a rewrite.
- When the first slice ships and the helper passes the crash and budget
  tests, `tuna-shell-host` and its Rhai host are deprecated, then removed
  with its extension directory support, following the deprecation policy
  above.

### Out of scope

- In-process code of any kind, native plugin ABIs and monkey-patching.
- Private compositor state. The applet sees only what Wayland and its
  granted messages show.
- Search providers, layout requests and keyboard-shortcut actions. These
  remain in spek 005.
- Compatibility with GNOME Shell extensions.

## Alternatives considered

- **Applet draws into the shell's window (XEmbed-style or
  subsurface embedding).** Rejected: no stable cross-process embedding in
  GTK4 Wayland, and it would tie applet failures to the shell's surface.
- **Declarative-only (no layer-shell).** Safe and simple, but cannot
  express custom drawing. Kept as the simple form of Path 2, not the only
  one.
- **D-Bus session-bus contract instead of a private socket.** Bus names
  are not identity ([extensions](../extensions.md#ipc-options)); the
  broker would need the same peer checks plus bus policy. Possible for
  later providers that already speak D-Bus.
- **Applets as free layer-shell clients with no registration.** Rejected:
  nothing would stop overlap, spoofing or an unbounded number of
  surfaces.

## Consequences

- The default GTK shell gains an applet socket, slot layout and a
  per-applet supervisor. That is real work and is not part of this ADR's
  change.
- The compositor gains one rule: layer surfaces in the `tuna-applet.`
  namespace need a registered peer.
- Open questions the implementation must settle and record here: the
  concrete sandbox mechanism per distro, multi-output slot policy,
  exact heartbeat and restart values, and the focus hand-off.

## Evidence

The declarative half of Path 2 is implemented as Tuna extension API v1
([extensions](../extensions.md#tuna-extensions-api-v1), `crates/extension`,
`crates/shell-gtk/src/extensions/`). It differs from the proposal above
in these ways:

- The connection is a socket pair on the extension's standard input,
  made by the shell when it launches the extension. There is no
  `$XDG_RUNTIME_DIR/tuna-applet.sock` path, so there is no peer to
  authenticate.
- Frames carry JSON rather than postcard, limited to 64 KiB.
- The restart budget is 3 restarts in 60 s, with backoff of 1, 2 and
  4 s. The heartbeat is a ping every 5 s.
- v1 adds Quick Settings toggles, notifications and tray-item
  superseding as capabilities.

Layer-shell applet slots, AT-SPI placement and OS sandboxing are not
implemented. Evidence for v1:

- capability-matrix and adversarial tests (`cargo test -p
  tuna-extension`);
- process-level crash, hang, flood and spoofing tests
  (`crates/extension/tests/process.rs`);
- the nested proof `G-EXTENSIONS`.

Before v1 this section read: none yet; this ADR is a design proposal. Acceptance for the first
implementation: protocol unit tests (framing, versioning, peer
rejection), a fault harness for kill, hang, crash-loop and malformed
frames in the style of ADR 0003's, and a nested proof with an AT-SPI
check of slot placement.
