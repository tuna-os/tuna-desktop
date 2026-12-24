# Architecture decision records

Record decisions here using one file per decision, with status, context, decision, alternatives, consequences, and evidence. Do not treat prototype convenience as a production decision.

## Decision register

The register distinguishes decided choices from remaining release gates. Record the decision date, owner, options/evidence, consequences, and dependent speks in an individual ADR. A decision marked “blocking” must be resolved before that dependent work passes its gate.

| Decision | Needed by | Status |
|---|---|---|
| Pinned GNOME release/configuration and reference workload | 000 baseline; 002 parity; 006 release | Decided: GNOME 51 on Marlin ([0007](0007-gnome51-marlin-baseline.md)); evidence bundles record image digests |
| Supported distro, kernel, GPU/driver, output and device matrix | 003 hardware; 006 release | Marlin x86_64 target decided ([0007](0007-gnome51-marlin-baseline.md)); physical hardware matrix remains open |
| Nested backend and pinned Smithay/protocol revisions | 001 implementation | Provisionally decided for nested preview: [0001](0001-nested-backend-smithay-pin.md) (decided; amended 2026-11-13 to keep and extend the vendored Smithay 0.7.0 fork, #1047), [0002](0002-shell-control-ipc-envelope.md) + [0003](0003-nested-supervision-and-recovery.md) (proposed, for plan Phase 0 review) |
| Same-UID threat model and trusted shell/lock/portal identity | 004 security; 005 extensions | Control socket decided ([0005](0005-control-socket-peer-authentication.md)); shell/lock/portal identity Proposed (#1162); owner decision pending ([0010](0010-same-uid-trusted-identity.md)). Production release blocker until decided |
| UI toolkit based on overview/layer-surface/AT-SPI/IME/RTL/resource evidence | 002 implementation | Decided: GTK4 + libadwaita ([0006](0006-gtk4-libadwaita-shell.md)) |
| Rune (Rust GPU-rendered UI framework) for the shell or panel applets | #2353 | Accepted for `main` (#2353, #2569); revisable ([0018](0018-rune-ui-framework-evaluation.md)): keep GTK4 + libadwaita, add no Rune dependency, keep the applet contract toolkit-neutral. The Runa proof of concept continues on its own branch, accessibility and real hardware first (#2569) |
| Production lock/auth and portal/capture grant lifecycle | 004 implementation | Proposed (#1162); owner decision pending ([0011](0011-lock-auth-and-capture-grant-lifecycle.md)). 1.0 release blocker until decided |
| Out-of-process panel applet contract (first slice of spek 005) | 005 extensions | Proposed (#1364); owner decision pending ([0012](0012-out-of-process-panel-applet-contract.md)). Post-1.0 |
| Coding-agent access to desktop settings (skill and allowlisted MCP server) | #1914 | Proposed; owner decision pending ([0013](0013-coding-agent-tools.md)) |
| Extension broker outside the shell, so extensions survive shell restarts | 005 extensions | Accepted for an opt-in prototype (#1902); default unchanged. With `TUNA_EXTENSION_BROKER=1` the compositor supervises `tuna-extension-broker` beside the shell, which reconnects to it over a socket in a private directory; without it the shell runs extensions itself ([0014](0014-extension-broker-process.md)) |
| Workspace arrangement in scroll mode | #1669 | Proposed (#1669); owner decision pending ([0016](0016-scroll-mode-vertical-workspaces.md)): stacked vertically as in niri, in scroll mode only |
| Output model for per-output strips in scroll mode | #1669 slice 5; #2005 | Proposed (#2327); owner decision pending; not implemented ([0019](0019-scroll-mode-output-model.md)): one shared workspace list, with a strip and offset per output and workspace |
| Cloud drives: one user service owns the sync contract, the engine is replaceable | #1977 | Accepted for the contract, mock, record store and new local files slices; mechanism revisable ([0020](0020-cloud-drive-service.md)); library only, no real engine, nothing installed; rclone is the intended first engine |
| Switching what a running screencast shows (niri's dynamic cast target) | #2415 | Declined for now (#2415); may be reopened by a maintainer ([0021](0021-dynamic-screencast-target.md)): a running screencast keeps the source it was granted; not implemented |
| Attended remote help (Quick Assist style) over p2panda | #1825 | Accepted for the invitation slice; mechanism revisable ([0022](0022-attended-remote-assistance.md)): attended only, no default relay, a standalone host app first; library only, no transport, nothing installed; the networked handshake needs its own security review |
| Pairing handshake for attended remote help | #1825 slice 1b | Proposed; needs a security review before any code ([0023](0023-remote-assistance-pairing-handshake.md)): CPace over the code, key confirmation both ways, then a signature from each p2panda identity key; LAN only, iroh without a relay; not implemented |
| polkit, keyring, network password and consent dialogs in Runa | #2568 | Proposed (#2568); owner decision pending ([0024](0024-runa-polkit-keyring-consent.md)): the service parts move to one crate both shells share, Runa refuses at once where it has no dialog, and passwords never enter its `Session`. A first version is on the Runa branch only, without a security review; follow-up issues are not filed yet |
| Lock screen of the Runa proof of concept | #2567 | Accepted for the proof of concept only (#2567); needs a security review before any use on `main` or in a real session ([0025](0025-runa-lock-screen.md)): the supervised Runa shell draws it with Rune's `ext-session-lock-v1` client, the compositor keeps the lock and PAM, and the session stays locked if Rune cannot draw; nothing changes on `main` |
| Google Drive in Files | #1976 | Accepted; revisable until the backend ships ([0017](0017-google-drive-gvfs-backend.md)): a Drive v3 gvfs backend on libsoup 3, enabled together with GOA's `google_files`; not implemented |
| Settings compatibility map and notification/service ownership | 002/004 | Open; blocks truthful integration behavior |
| Tiling requirement for 1.0 | Release scope review | Proposed later; promote only by evidence-backed scope change |
| Package/session upgrade rollback per distro | 006 release | Open; blocks daily-driver release |
| Performance regression thresholds | 006 release; #315 | Decided: GNOME-relative budgets that only ratchet tighter ([0009](0009-performance-regression-budgets.md)) |
| Hardware cursor off the compositor main loop: KMS cursor plane, then an input thread | #1931; #1045 step 1 | Accepted; mechanism revisable ([0015](0015-off-main-loop-hardware-cursor.md)); the plane is behind `TUNA_HW_CURSOR=1`; so is libinput on its own thread; a control gate measures the freeze; moving the plane from the thread and the stall proof are open |
| New shell-control messages without a hand-claimed protocol number | #2662 | Accepted; mechanism revisable ([0026](0026-shell-control-named-features.md)): each new message, command or field is a named feature in its own file, sent only to a peer that lists it; existing minors stay as they are |
| Monorepo vs split-off repos | All | Decided: monorepo, preserve seams ([004](0004-no-split-preserve-seams.md)) |
| v1 beta track, all-TunaOS v1 scope, waived GPU/power comparison, emulated proof for device-only rows | 006 release; v1 definition | Decided ([0008](0008-v1-beta-track-and-release-scope.md)) |
