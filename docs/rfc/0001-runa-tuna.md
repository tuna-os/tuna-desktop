# RFC 0001: Runa Tuna, the shell on Rune

- Status: Proof of concept built; continues as an experiment on this branch
  ([#2569](https://github.com/tuna-os/tuna-desktop/issues/2569),
  [ADR 0023](../adr/0023-runa-tuna-proof-of-concept.md)); goes to Ohio as an extra, experimental session
- Date: 2026-12-23
- Decision: [ADR 0023](../adr/0023-runa-tuna-proof-of-concept.md)
- Work: epic [#2570](https://github.com/tuna-os/tuna-desktop/issues/2570)
- Specs: [docs/spec/runa](../spec/runa/README.md); code: [`runa/`](../../runa/README.md)

## Summary

Draw Tuna Desktop's shell with [Rune](https://github.com/anomalyco/rune), a Rust UI framework with
its own GPU renderer, in place of GTK 4 and libadwaita. The look of GNOME Shell comes from
[rune-adwaita](https://github.com/hanthor/rune-adwaita). The compositor, its control socket and
the shell's model stay as they are, so either shell can run on the same compositor.

## Why

- **One language and one kind of state.** A view is a function of the session's state. The GTK
  shell creates widgets and then keeps them in step with the state by hand.
- **Views can be tested without a display.** Runa's tests lay out, read and click real views in
  milliseconds, inside `cargo test`.
- **It shows whether rune-adwaita holds up** on something harder than an app's settings window.

[ADR 0018](../adr/0018-rune-ui-framework-evaluation.md) advises against Rune on paper. This RFC
tests that by building it.

## Design

```
 tuna-compositor ── control socket ──► session thread ── Arc<Session> ──► surfaces (Rune)
        ▲                             (GLib main loop)                        │
        └──────────── commands ◄──────────── Cmd ◄────────────────────────────┘
```

Rune owns the main thread. A second thread runs a GLib main loop with everything that isn't
drawing: the socket, GSettings, the notification service and the installed apps. It reuses
`tuna-shell-host` and `tuna-shell-control`, the crates the GTK shell uses. Whenever something
changes it publishes a new immutable `Session`; surfaces draw it and send back `Cmd`s.
[architecture.md](../spec/runa/architecture.md) has the details.

Looks don't live in this repository. If a part of the shell looks wrong, `adw::shell` in
rune-adwaita is changed and this repository pins the new revision.

## How we know it looks right

The GTK shell was brought to GNOME 51's look by measuring: both run through the same states, each
element is cut out of both screenshots, and the share of visibly different pixels is brought down
([gnome-parity.md](../gnome-parity.md)). Runa uses the same method, states and comparison script,
with the GTK shell as the reference. Results are in [parity.md](../spec/runa/parity.md).

## What was found

Works better than ADR 0018 expected:

- **Looks.** Of the 26 elements measured, 18 differ from the GTK shell in under 2.5% of pixels, and
  the worst in 5.7%. What's left is mostly the edges of letters.
- **Menus from the bar.** Rune can't open them, but a patch to it does. It is kept in rune-adwaita.
- **Accessibility tree.** Everything, open menus included, can be found and pressed by role and
  name (`runa/accessible`), and Orca reads it (`runa/speech`).
- **Lock screen.** Rune has a client for it. A crash leaves the session locked (`runa/locks`).
- **On an AMD GPU** (Radeon 8060S, the latest run) it is ready as fast as the GTK shell, 0.86 s, with
  about a fifth less memory: 146 MiB against 187. Its animations run at the display's 60 Hz with 4 to
  7% late frames, against under 1% for GTK. For the overview it uses about half as much CPU time
  again and a little more GPU time ([numbers](../spec/runa/gpu.md)).
- **Vulkan is required.** Rune draws Linux layer surfaces only through wgpu's Vulkan backend, and its
  CPU fallback for them is Windows-only ([ADR 0018](../adr/0018-rune-ui-framework-evaluation.md), at
  the Rune commit it read). Without it a login gets the GTK shell instead (`runa/fallback`). A fix therefore has to come from Rune, not from this repository. The
  pictures compared here were drawn by Mesa's software Vulkan.
- **Rune has no releases and takes no pull requests.** The popup patch has to be carried.
- **The lock screen and the password dialogs were reviewed for security by an agent, in nested and headless sessions.** Real passwords stay out of Rune until the owner lifts that limit (#2642). Ohio offers Runa as an extra session marked experimental, because the owner asked for it.

Not measured: GPUs other than AMD's.

## Alternatives

- **Keep only the GTK shell.** Still what `main` does, and what ADR 0018 decided.
- **Use Rune for some surfaces of the GTK shell.** Two event loops, text stacks and accessibility
  bridges in one process.
- **Draw with Rune's own components.** Less work, but it wouldn't look like GNOME.

## Open questions

1. Is this worth taking past a proof of concept? **Answered by
   [ADR 0023](../adr/0023-runa-tuna-proof-of-concept.md#what-happens-next-2569):** it continues as
   an experiment on this branch, and is decided again when it meets the bar set there.
2. Who carries the popup patch if Rune doesn't take it?
3. If it does go on, does it live here, or in a repository of its own? **Answered by
   [ADR 0023](../adr/0023-runa-tuna-proof-of-concept.md#what-happens-next-2569):** here; a move is
   asked again only if the bar is met.
