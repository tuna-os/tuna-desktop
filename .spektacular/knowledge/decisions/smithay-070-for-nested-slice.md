---
tags: [smithay, compositor]
---

# Use Smithay 0.7.0 for the 001 nested slice

Chosen 2026-09-27 over staying on the older 0.5.x line: 0.7.0 is the
latest unyanked release, carries `XdgActivationState::create_external_token`
(compositor-minted activation tokens for the control API),
`send_frames_surface_tree`, and a calloop-native `WinitEventLoop`
(`EventSource` + manual `dispatch_new_events`). wayland-protocols
0.32.13 vendors the XML we build against (xdg-shell v7, ext-session-lock
v1, drm-syncobj v1), so protocol facts come from the crate source, not
search snippets.

Amended 2026-11-13 (tuna-desktop#1047, see ADR 0001): keep the vendored
0.7.0 fork in `third-party/smithay` and keep extending it. Do not track
Smithay git master. Build new work such as colour management and HDR
(#341) as isolated patches, one `*-PATCH.diff` per feature, described in
`ROOST-PATCH.md`. Re-check trigger: re-evaluate when Smithay publishes a
release newer than 0.7.0 on crates.io, or when upstream merges colour
management. Then rebase onto the release and drop the patches it absorbs.
This replaces the earlier "revisit only if 0.7.x is yanked" condition.
