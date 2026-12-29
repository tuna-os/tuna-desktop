# Test strategy compliance report

Source revision: `204adae3167b4bc4c842b350b16317953ee827a7`

Structural inventory of named #[test] functions; counts do not measure line coverage or prove security.

| Crate | Named #[test] functions | Rust files |
|---|---:|---:|
| tuna-agent | 11 | 1 |
| tuna-assist | 58 | 6 |
| tuna-assist-app | 50 | 11 |
| tuna-assisted | 24 | 22 |
| tuna-auth-prompt | 71 | 7 |
| tuna-background | 3 | 1 |
| tuna-backlight | 8 | 1 |
| tuna-clouddrive | 545 | 52 |
| tuna-compositor | 3643 | 309 |
| tuna-crash-agent | 16 | 6 |
| tuna-dictation | 26 | 9 |
| tuna-extension | 206 | 28 |
| tuna-extension-ports | 109 | 27 |
| tuna-gdm | 18 | 2 |
| tuna-greeter | 109 | 25 |
| tuna-ibus | 20 | 3 |
| tuna-identityd | 67 | 14 |
| tuna-ipp | 33 | 1 |
| tuna-magnifier | 15 | 2 |
| tuna-mcp | 18 | 10 |
| tuna-osk | 49 | 12 |
| tuna-output | 2 | 1 |
| tuna-portal-accounts | 46 | 7 |
| tuna-read-aloud | 27 | 13 |
| tuna-shell-agents | 130 | 16 |
| tuna-shell-control | 218 | 28 |
| tuna-shell-gtk | 1511 | 237 |
| tuna-shell-host | 360 | 29 |
| tuna-wallpaper | 34 | 3 |
| tuna-wallpaper-svg | 16 | 7 |
| tuna-x11-frames | 22 | 8 |

CI test inventory supplied: False

## Gate failures

None.

## Remaining coverage and traceability gaps

- Qualified Tuna-<spek>-<requirement>-<case> IDs have not been assigned to legacy tests
- Measured line/region floors and security artifacts run separately in measured-coverage.yml; this structural inventory does not measure them
- Broader protocol/lifecycle boundary registration and spec-qualified IDs remain tracked by #8; current stable-toolchain coverage does not measure branches
