# Blood beside Rust

Measured on 2027-01-02 on one 4-core x86-64 machine (Ubuntu 24.04), Blood 0.0.28 and rustc 1.101.
Each round-trip figure is the median of 5 runs of 20,000 calls. The Rust programs use Tuna
Desktop's release settings (fat LTO, one codegen unit). Rerun with `bench/dbus.sh` and
`bench/varlink.sh`.

## D-Bus: `dbus/` against `zbus` 6.12

| | Blood | Rust |
|---|---|---|
| Clean release build | 1.7 s | 61 s |
| Rebuild after a one-line edit | 0.9 s | 26 s |
| Binary, stripped | 424 KB | 1.7 MB |
| Service memory | 2.1 MB | 3.5 MB |
| Call to the bus daemon | 99 us | 91 us |
| Call to a service through the bus | 178 us | 177 us |

## Varlink: `varlink/` against the `varlink` crate 14

| | Blood | Rust |
|---|---|---|
| Clean release build | 1.7 s | 46 s |
| Rebuild after a one-line edit | 1.2 s | 7.6 s |
| Binary, stripped | 469 KB | 668 KB |
| Service memory | 2.2 MB | 2.5 MB |
| Call | 60 us | 54 us |

## What these don't show

Both Rust libraries do much more than the Blood code: `zbus` runs calls concurrently, passes
descriptors, generates typed proxies and handles signals and abstract sockets. The Blood services
answer one call at a time. The D-Bus time is mostly the bus daemon's. Fat LTO is a large part of
Rust's build times.

## Beside a running Tuna Desktop

Both built in release from this tree on one 4-core Ubuntu 24.04 machine. Tuna is
`tuna-compositor`, Runa and Tuna Settings, run by `scripts/tuna-agent` (nested in Xvfb, drawing
with Mesa in software). Blood is its server (drawing to memory), bar and notification daemon, and
its settings app. Memory is PSS, with one `foot` terminal open.

| | Tuna Desktop | Blood |
|---|---|---|
| Compositor | 136 MB | 8.6 MB |
| Shell (Runa; bar and notifications) | 164 MB | 4.5 MB |
| Together | 301 MB | 13 MB |
| With each one's settings app open | 357 MB | 21 MB |
| Program files, stripped: compositor | 38.6 MB | 427 KB |
| Program files, stripped: shell | 63.3 MB | 1.1 MB |
| Program files, stripped: settings | 48.0 MB | 275 KB |
| Clean release build | 17 min | 4 s |

**This is not like for like.** Runa does far more ([PARITY.md](../PARITY.md)), and drawing with
OpenGL and Vulkan in software costs memory it would not on a graphics card. The Blood shell here is
the bar, launcher and notification daemon; the launcher was closed. Tuna's build uses fat LTO.

Idle CPU is not compared: the nested test session keeps `tuna-compositor` waking (about 8% of one
core, some of it the test tool's own snapshot thread), while Runa itself was quiet. The Blood
programs used almost none. A comparison on real hardware has not been made.
