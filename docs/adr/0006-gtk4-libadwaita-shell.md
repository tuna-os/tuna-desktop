# ADR 0006: The shell is drawn with GTK4 and libadwaita

- Status: Decided (spike landed as `tuna-shell-gtk`; migration tracked per surface);
  amended 2026-11-20: the `tuna-shell-host` fallback shell is retired
- Date: 2026-10-01
- Owner: project
- Dependent issues: #53 (decision), #54 overview, #55 panel and quick settings,
  #56 notifications and calendar, #71 accessibility smoke

## Context

Roadmap gate 2 asked for a toolkit spike before lock-in. It never happened:
`tuna-shell-host` grew a hand-written shm painter (8.5k lines in `panel.rs`)
with a 37-glyph, 5-pixel bitmap font. It has no text shaping, no theming, and
no AT-SPI tree, so it cannot look like GNOME 51 and a screen reader cannot use
it. The parity baseline (GNOME 51 in `ghcr.io/tuna-os/marlin:gnome`) is drawn
by GNOME Shell's St toolkit in libadwaita's visual language.

## Decision

Draw the shell with GTK4 + libadwaita, as layer-shell surfaces through
`gtk4-layer-shell`. The shell stays one supervised Wayland client talking to
the compositor only over the versioned control socket (ADR 0004 seam 3).

The spike (`crates/shell-gtk`, binary `tuna-shell-gtk`) draws the GNOME 51
top panel: workspace pill (Activities), centered date and time opening the
calendar plus notification list, and system indicators opening the quick
settings grid. `scripts/tuna-gtk-shell-proof` checks it in the nested
session and through the accessibility bus.

## Evidence (spike, 2026-10-01)

- Text renders in the system interface font (Cantarell here; Adwaita Sans on
  Marlin) with libadwaita styling; frames compare closely with the GNOME 51
  baseline bundle (`baseline-gnome51` release).
- Every panel and quick-settings control is exposed over AT-SPI by name
  (`Activities`, `Date and Time`, `System`, `Wired`, `Dark Style`,
  `Do Not Disturb`, `Volume`, `Lock`); the old painter exposes nothing.
- Dark Style and Do Not Disturb write the same GSettings keys GNOME uses.
- Bringing the spike up found four compositor bugs that broke every GTK4 app,
  all fixed with protocol tests: popups ignored (#88), no `wl_pointer.frame`
  (GTK4 dropped every click), scroll never delivered outside strip mode, and a
  top-strip rule that toggled the overview on any panel click.

## Amendment 2026-11-20: no fallback shell

The owner decided on #534 to retire the legacy painter instead of
decomposing it. `tuna-shell-gtk` is the only shell. The `tuna-shell-host`
binary and its hand-written painter (`crates/shell-host/src/panel.rs`) are
removed, and the compositor resolver, packaging and proof lanes stop
offering a fallback. Removal is tracked in #1261 and has these rules:

- The toolkit-free modules of the `tuna-shell-host` crate (control client,
  search, tiles, notifications, model, IBus bridge) stay while
  `tuna-shell-gtk` and `tuna-ibus-bridge` use them; the IBus protocol
  extraction is #751.
- Every gate that runs only against the legacy shell gets an equivalent
  gate on `tuna-shell-gtk` before the painter is deleted.
- Parity-ledger rows that cite legacy-shell evidence are re-pointed at
  `tuna-shell-gtk` evidence in the same change that removes the lane.

Until that removal lands, the "Current installed-session default" note
under Consequences still describes the code.

## Alternatives considered

- **Keep the custom painter, add cosmic-text and an AccessKit bridge.** Rejected:
  rebuilds a toolkit (text, layout, theming, input methods, accessibility)
  to reach what GTK already provides, and still would not use libadwaita's
  look that GNOME 51 users recognize.
- **A Rust-native toolkit (iced, slint).** Rejected for the shell: neither
  matches libadwaita visually, and screen-reader support is younger than
  GTK's AT-SPI backend.

## Consequences

- New build dependency: `gtk4-layer-shell` (packaged on Arch/Marlin; built
  from source on Ubuntu 24.04 CI).
- Historical migration: surfaces moved one at a time while `tuna-shell-host`
  was the default shell: panel and quick settings (#55), calendar and notifications (#56),
  overview with previews and app grid (#54), dock, banners, lock. The
  toolkit-free cores in `tuna-shell-host` (control client, search, tiles,
  notifications center, model) are reused, not rewritten.
- Current installed-session default (verified 2026-10-19): the compositor
  resolver prefers `tuna-shell-gtk`, with `tuna-shell-host` as the compatibility
  fallback. `TUNA_SHELL_BIN=tuna-shell-host` explicitly selects that fallback;
  an explicit `--shell-bin` takes precedence. See
  [runtime selection](../../crates/compositor/src/runtime.rs) and
  [packaging](../../packaging/README.md). The development helper
  `scripts/tuna-nested` explicitly supplies its legacy shell unless given
  `--shell-bin`; that helper override is separate from the installed default.
- The accessibility tree is now testable in CI (#71).
