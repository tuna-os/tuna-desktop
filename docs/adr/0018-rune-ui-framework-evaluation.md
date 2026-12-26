# ADR 0018: Rune does not replace GTK4 and libadwaita in the shell

- Status: Superseded by [ADR 0027](0027-rune-shell.md) for the shell and the
  Rune dependency: the owner decided that the shell moves to Rune (#2569). The
  toolkit-neutral applet contract below still holds
- Date: 2026-12-23
- Owner: project
- Related: [#2353](https://github.com/tuna-os/tuna-desktop/issues/2353),
  [#2569](https://github.com/tuna-os/tuna-desktop/issues/2569) (what happens
  to the Runa branch),
  [#2570](https://github.com/tuna-os/tuna-desktop/issues/2570) (the Runa epic),
  [ADR 0006](0006-gtk4-libadwaita-shell.md) (the current toolkit),
  [ADR 0012](0012-out-of-process-panel-applet-contract.md) (panel applets),
  [extensions](../extensions.md), [protocols](../protocols.md)

[ADR 0029](0029-runa-tuna-proof-of-concept.md) says what happens to Runa, the
shell on Rune in this branch.

## Context

#2353 asks to explore a GUI in "rune 2". No separate product of that name
was found, so this record reads it as
[Rune](https://github.com/anomalyco/rune), Anomaly's Rust UI framework. Rune
has its own GPU renderer, text, layout and animation, and targets macOS,
Windows, Linux, iOS, Android and the web. If another project was meant, this
record does not answer the issue.

[ADR 0006](0006-gtk4-libadwaita-shell.md) rejected Rust-native toolkits
(iced, slint) for two reasons: they do not match libadwaita visually, and
their screen-reader support is younger than GTK's. Rune did not exist then:
its repository was created on 2026-10-22, three weeks after that decision.
This record asks whether Rune changes the answer.

Everything said about Rune below was read at commit
[`080b6271`](https://github.com/anomalyco/rune/tree/080b6271e3f0d3e15b2d7c0a718265217a6a8084)
(2026-12-23). It changes quickly; check again before relying on a detail.

## Comparison

| Concern | GTK4 + libadwaita today | Rune at `080b6271` |
|---|---|---|
| Wayland bars and docks | `gtk4-layer-shell` | Built in: layer choice, exclusive zone, edge spanning, fractional scale |
| Menus from a bar | `xdg_popup` children of the layer surface | `xdg_popup` only from an ordinary window. The binding for a layer surface's `get_popup` exists but nothing calls it. A bar's menu must be drawn inside the bar's surface or be a second layer surface |
| Session lock | `gtk4-session-lock` | Has an `ext-session-lock-v1` client; not evaluated |
| Rendering | Tuna picks the GSK renderer, cairo where OpenGL is software | Vulkan through wgpu on Linux, no OpenGL. Its CPU fallback covers windows; layer surfaces have one on Windows only, so on Linux a bar needs a Vulkan driver |
| Accessibility | AT-SPI from GTK, with Tuna's AT-SPI and Orca proofs | Its own AT-SPI2 bridge, which covers layer surfaces. Not tested here with Orca or Tuna's proofs |
| Input methods | `text-input-v3` through GTK, proven with IBus | `text-input-v3` in windows and layer surfaces. Not tested here with IBus |
| System settings | libadwaita follows them | Exposes colour scheme, accent, contrast, text scale and reduced motion; the view must apply them |
| Look | GNOME 51's visual language, the parity baseline | Its own tokens and `rune-kit` components. No libadwaita theme; Tuna would have to write and maintain one |
| Stability | Stable API, packaged by distributions | "Rune has no releases yet". Apps pin a `dev` git revision; not on crates.io |
| Contributing | Upstream takes patches | "We don't take pull requests"; issues only |
| Licence | LGPL | MIT |

Rune is stronger than the toolkits ADR 0006 rejected. Layer-shell, AT-SPI and
input methods are all implemented. The one missing basic is drawing a bar
without Vulkan, which Tuna needs: it runs on software OpenGL in virtual
machines and in its nested proofs, where the GTK shell draws with cairo.

## Fit with the shell

`crates/shell-gtk` is about 124,000 lines of Rust, tests included. Its gates
find controls by the AT-SPI names and roles GTK publishes, and the parity
ledger's visual evidence compares it with GNOME 51. A move to Rune would redo
the widgets, the libadwaita look and that evidence, and would add no GNOME 51
capability.

Mixing the two inside `tuna-shell-gtk` is not a halfway step. Rune brings its
own event loop and renderer, and its embedding API needs a native window
handle, not a GTK widget. A mixed shell would also carry two text stacks and
two accessibility bridges.

## Fit with the panel applet contract

Applets are the natural place for another toolkit, because
[ADR 0012](0012-out-of-process-panel-applet-contract.md) makes each one a
separate process and its contract is Wayland and a socket, not GTK. Three
things stand in the way today:

1. **Applets cannot draw yet.** The implemented extension API is declarative:
   the extension sends data and the shell draws it. An extension needs no
   toolkit at all, and one that links Rune gains nothing in the bar.
2. **Layer-shell is private to the shell.** The compositor offers
   `zwlr_layer_shell_v1` only to the supervised shell process
   ([protocols](../protocols.md)). ADR 0012's rule that lets a registered
   applet map a surface is not implemented. That would block a GTK applet in
   the same way.
3. **Popups do not match.** ADR 0012 requires an applet's menus to be
   `xdg_popup` children of its layer surface. Rune cannot do that yet, so an
   applet could draw a cell but not open a conforming menu.

Ordinary application windows are not affected. An app written with Rune is
just another Wayland client, and needs no decision here.

## Decision

**Reject Rune for the shell, and add no Rune dependency to this
repository.** GTK4 and libadwaita stay, as ADR 0006 decided.

**Keep the applet contract toolkit-neutral.** When ADR 0012's layer-shell
slots are built, nothing in the socket protocol, the manifest or the
compositor rule may assume GTK. Anyone can then write an applet with Rune
without the project adopting it.

Look at Rune again, as a spike of one panel applet, when all of these hold:

- Rune publishes versioned releases with a stated compatibility policy;
- it can open an `xdg_popup` from a layer surface, and draw a layer surface
  without a Vulkan driver;
- ADR 0012's layer-shell slots are implemented here.

That spike passes only if Orca reads the applet, IBus can compose in it, and
it follows dark style, high contrast, large text and reduced motion, under
the same kinds of gates as the GTK shell. Its memory and start-up time are
measured beside an equivalent GTK applet.

## The Runa Tuna branch

A proof of concept of the shell on Rune was made on the branch
`claude/upbeat-dirac-m6jn8d`. It is on `main` since [ADR 0027](0027-rune-shell.md),
in `runa/`. Its design is in its
[RFC 0001](https://github.com/tuna-os/tuna-desktop/blob/1c6da408e87c48e4f35a6d77baaaa30150d7ce40/docs/rfc/0001-runa-tuna.md)
and its
[own ADR 0023](https://github.com/tuna-os/tuna-desktop/blob/1c6da408e87c48e4f35a6d77baaaa30150d7ce40/docs/adr/0023-runa-tuna-proof-of-concept.md).
That record is not ADR 0023 of this repository, which is about remote
assistance: it is [ADR 0029](0029-runa-tuna-proof-of-concept.md) now.

At the time of this record it was to stay on that branch, as an experiment (#2569). Two issues
come first, because they could rule Rune out:

- [#2562](https://github.com/tuna-os/tuna-desktop/issues/2562): Orca reads open
  menus;
- [#2564](https://github.com/tuna-os/tuna-desktop/issues/2564): real hardware,
  and no Vulkan driver.

The other Runa feature issues wait for them.

The project decides again when all of these hold for Runa:

- it unlocks a session, and its lock screen has passed a security review;
- Orca reads open menus;
- it draws without a Vulkan driver;
- its memory and frame times on real hardware are no worse than the GTK
  shell's.

Meeting this bar does not replace the GTK shell: that needs a new ADR. If
#2562 or #2564 shows a blocker that cannot be fixed, work stops and the branch
is kept for reference.

`runa/` does not move to a repository of its own now. That is asked again only
if the bar is met.

## Alternatives considered

- **Adopt Rune for the shell.** Rejected: a rewrite onto an unreleased API,
  losing the libadwaita look and the existing accessibility evidence.
- **Add a prototype to this repository now**, as an example crate or behind a
  cargo feature. Rejected: even switched off it would put Rune's git
  dependency in `Cargo.lock`, and it could not show an applet, since the
  compositor refuses layer-shell to one. A throwaway probe outside the
  repository answers the feasibility question (see Evidence). This stays
  rejected for `main`; the Runa branch keeps its own lock file.
- **Use Rune only for animated or GPU-heavy surfaces such as the overview.**
  Rejected: it brings the costs of a mixed shell, and no measured GTK limit
  calls for it.

## Consequences

- Nothing changes in the build, the shell or the proofs.
- The project does not get Rune's animation system or its headless rendering
  tools. `scripts/tuna-agent` remains the way to drive the shell headlessly.
- Building ADR 0012's slots gains one review question: does this assume GTK?
- The decision is cheap to reverse, since no code depends on it.

## Evidence

A throwaway probe, not committed: a 32-pixel Rune top bar (top layer,
exclusive zone, one button) built at `080b6271` and run on 2026-12-23 in
`tuna-compositor`'s nested session under Xvfb.

| Run as | Vulkan driver | Result |
|---|---|---|
| The supervised shell (`TUNA_SHELL_BIN`) | none | No bar: "overlay rune-bar can't show: could not create its GPU surface" |
| The supervised shell | Mesa lavapipe (software) | The bar is drawn across the top edge |
| An ordinary client | Mesa lavapipe (software) | Refused layer-shell. Rune fell back to an ordinary window, in the middle of the screen |

The probe checked drawing and placement only. It sent no input, and the
session had no D-Bus, so it says nothing about accessibility or input methods.

Read from Rune's source at `080b6271`:

- release status and pinning: [`README.md`](https://github.com/anomalyco/rune/blob/080b6271e3f0d3e15b2d7c0a718265217a6a8084/README.md), [`CHANGELOG.md`](https://github.com/anomalyco/rune/blob/080b6271e3f0d3e15b2d7c0a718265217a6a8084/CHANGELOG.md); crates.io had no
  `rune-ui` crate on 2026-12-23;
- layer-shell options: [`wayland_layer.rs`](https://github.com/anomalyco/rune/blob/080b6271e3f0d3e15b2d7c0a718265217a6a8084/crates/rune-host/src/overlay/wayland_layer.rs);
- popups: [`controller.rs`](https://github.com/anomalyco/rune/blob/080b6271e3f0d3e15b2d7c0a718265217a6a8084/crates/rune-shell/src/popup/wayland/wire/controller.rs) passes an
  `xdg_surface` parent, and nothing outside the generated bindings calls the
  layer surface's `get_popup`;
- no CPU painter for Linux layer surfaces:
  [`cpu.rs`](https://github.com/anomalyco/rune/blob/080b6271e3f0d3e15b2d7c0a718265217a6a8084/crates/rune-host/src/overlay/cpu.rs),
  `select_overlay_backend`;
- accessibility: [`rune-a11y/src/linux`](https://github.com/anomalyco/rune/tree/080b6271e3f0d3e15b2d7c0a718265217a6a8084/crates/rune-a11y/src/linux/), attached to layer surfaces in
  [`attach.rs`](https://github.com/anomalyco/rune/blob/080b6271e3f0d3e15b2d7c0a718265217a6a8084/crates/rune-host/src/overlay/surface/attach.rs);
- input methods: [`text_input.rs`](https://github.com/anomalyco/rune/blob/080b6271e3f0d3e15b2d7c0a718265217a6a8084/crates/rune-host/src/platform/layer_shell/text_input.rs);
- system settings: [`cx.rs`](https://github.com/anomalyco/rune/blob/080b6271e3f0d3e15b2d7c0a718265217a6a8084/crates/rune-el/src/runtime/cx.rs);
- GPU backends: [`ARCHITECTURE.md`](https://github.com/anomalyco/rune/blob/080b6271e3f0d3e15b2d7c0a718265217a6a8084/ARCHITECTURE.md).

Not tested, and not to be read as facts: Orca and IBus behaviour, right-to-left
layout, performance on a real GPU, and memory compared with GTK.
