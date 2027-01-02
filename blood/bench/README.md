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

## The server, bar and settings

With the bar, the settings app and one terminal open, in memory (size is stripped, built for any x86-64 processor as the scripts do):

| Program | Memory | Size |
|---|---|---|
| Wayland server | 12.5 MB | 365 KB |
| Top bar | 4.0 MB | 539 KB |
| Settings | 7.1 MB | 275 KB |

A clean release build of the server, bar, launcher and settings takes 2.3 s.
They link only the system's libc.

## Beside the desktop

Release sizes only, from `tuna-desktop_1.0.0.beta.5_amd64.deb`, not a like-for-like comparison:
the Tuna programs do far more than these.

| Blood | Size | Tuna Desktop | Size |
|---|---|---|---|
| Wayland server | 365 KB | `tuna-compositor` | 39 MB |
| Top bar and launcher | 829 KB | `runa-tuna` (the whole shell) | 63 MB |
| Settings | 275 KB | `tuna-settings` | 48 MB |

The Tuna programs also load system libraries, which these sizes leave out. Memory and speed
against a running Tuna Desktop are not measured yet.
