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

## The two compositors

With the Blood bar and two terminals open, the Wayland server used 16.9 MB of memory and the
wlroots compositor 17.0 MB. The server does far less: no display, keyboard or GPU.

## Beside the desktop

Release sizes only, from `tuna-desktop_1.0.0.beta.5_amd64.deb`, not a like-for-like comparison:
the Tuna programs do far more than these.

| Blood | Size | Tuna Desktop | Size |
|---|---|---|---|
| Compositor on wlroots | 160 KB | `tuna-compositor` | 39 MB |
| Wayland server, no wlroots | 186 KB | `tuna-compositor` | 39 MB |
| Top bar | 1.5 MB | `runa-tuna` (the whole shell) | 63 MB |
| Settings | 1.3 MB | `tuna-settings` | 48 MB |

The Blood compositors and programs also load system libraries (wlroots, wgpu-native), which these
sizes leave out. Memory and speed against a running Tuna Desktop are not measured yet.
