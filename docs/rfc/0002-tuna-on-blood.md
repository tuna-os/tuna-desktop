# RFC 0002: Tuna on Blood, an experiment

- Status: Proposed, experiment only
- Date: 2026-12-28
- Work: [#3521](https://github.com/tuna-os/tuna-desktop/issues/3521)
- Related: [RFC 0001](0001-runa-tuna.md), [ADR 0029](../adr/0029-runa-tuna-proof-of-concept.md)

## Summary

Build parts of Tuna Desktop in [Blood](https://github.com/anomalyco/blood), a new language from
Anomaly, who also make Rune. Start with one daemon, then one shell surface, and measure both against
the Rust versions. Nothing ships by default, and the Rust stack stays.

## Why

- **Services you can replace in tests.** A Blood function lists the services it uses, such as the
  file system, the clock or tasks. A test swaps them with `provide`, and the compiler resolves the
  calls. Most bugs in the shell's daemons sit between D-Bus, files and timers.
- **Structured concurrency.** Tasks can race, run side by side or have a time limit, and a scope
  waits for all of them. Our daemons do this by hand on GLib main loops.
- **A Wayland UI library.** Blood's `ui` package draws on the GPU and already opens
  `zwlr_layer_shell_v1` surfaces, which is what a bar, a panel and the overview are.
- **Ownership checked at compile time,** with no garbage collector and no lifetime parameters.

As with Runa, the point is to find out by building.

## Blood today

Read on 2026-12-28, at release v0.0.26.

| | |
|---|---|
| Maturity | Pre-alpha, no backward compatibility before 1.0 |
| Safety | The ownership checker has known gaps; crypto and TLS are unaudited |
| Linux x86-64 | glibc 2.27+, Clang 16+, Haswell or Zen or newer (`BLOOD_CPU=generic` for older) |
| C interop | Yes; `pkg/ui` reaches Wayland and AT-SPI through C |
| D-Bus, libinput, DRM, wayland-server | No package; reached through C |
| License | MIT |

## Design

```
 tuna-compositor (Rust) ── control socket ──► Blood shell surface (pkg/ui, layer-shell)
        │
        └── D-Bus ──► Blood daemon ◄── same tests as the Rust daemon
```

- **`blood/`** is its own directory, with `workspace.blood` and a pinned compiler version, like
  `runa/`. Cargo builds are unchanged.
- **Step 1: one daemon.** Port one self-contained service that has a clear D-Bus or file surface and
  no secrets. Run it next to the Rust one and swap with an environment variable.
- **Step 2: one shell surface.** A top bar on the shell-control protocol, compared with the GTK shell
  by the method of [gnome-parity.md](../gnome-parity.md).
- **The compositor stays in Rust.** Blood has nothing like Smithay. Moving it is not part of this
  experiment.

## How we decide

Each step reports, against the Rust version on the same machine (median of N runs):

- binary size, start time, memory, idle wakeups per second;
- the same unit and integration tests passing;
- lines of code, and time to build from clean and after a one-line change;
- for step 2, the pixel difference per element.

Go on to a whole shell only if step 2 matches the GTK shell and is no worse on these numbers. That
needs a new ADR.

## Limits

- No lock screen, password or consent prompts, crypto or network-facing code in Blood, until Blood
  audits those parts.
- Not in Ohio's image or any default session.
- A Blood release can break the code. The pin moves only on purpose.
- Dropping it costs nothing: delete `blood/`.

## Open questions

1. Which daemon goes first? It should be small, have tests already and hold no secrets.
2. How is the Blood compiler packaged for BuildStream, if it ever ships?
3. Does Blood's `ui` reach AT-SPI well enough for Orca in a shell?
