# P-EX-05

**Behavior:** Tailscale QS (`tailscale-gnome-qs@tailscale-qs.github.io`, Dakota's Tailscale extension, as Ohio's `tailscale-setup.patch` changes it): its `TailscaleIndicator` among the system indicators, the Tailscale logo while Tailscale runs and `network-vpn-symbolic` after it while an exit node is in use, neither otherwise

**Status:** partial

**Owner:** Not measured: no paired pixel capture against GNOME with the extension. Tuna's own system indicators are in a different order from GNOME's: network sits before location. Owner: extension ports

**Tests:**

- proof:G-TAILSCALE-INDICATOR
- proof:G-TAILSCALE-FILES
- cargo:indicator_area_defaults_to_the_panel
- cargo:pings_do_not_postpone_the_timeout
- proof:G-TAILSCALE-DROP
- proof:S-RUNA-EXTENSIONS

**Evidence:**

Ohio ships Tailscale (tuna-os/ohio `extensions/`) and runs its unit tests; the proofs here run it at a pinned commit.
`tuna-ext-tailscale` (tuna-os/ohio `extensions/src/tailscale.rs`) sends `set-indicator` with `area` `quick-settings`;
the shell draws it in the System button's indicators after the privacy indicators, where GNOME's `addExternalIndicator` inserts it (before brightness).
`running` is `WantRunning` and `BackendState` `Running`, and an unreachable daemon counts as not running, as in Ohio's patch.
The logo is upstream's SVG, found in the extensions' hicolor tree (tuna-os/ohio `extensions/share/tuna/extensions/icons`).
In the nested proof, against a stand-in LocalAPI, the logo shows while connected, the exit-node icon follows it while one is in use, and both go when Tailscale is off or the extension is disabled.
The Quick Settings toggle and menu are unit-tested only.
Beyond upstream, the extension brings tailnet files to the desktop (tuna-os/ohio `extensions/README.md`, "Tailnet files"): in the nested proof (G-TAILSCALE-FILES) a `dav://100.100.100.100:8080/<tailnet>/ Tailnet` bookmark sits beside the user's own in Nautilus's bookmarks while connected and leaves once Tailscale is off and once the extension is disabled.
It also saves Taildrop files waiting in tailscaled's inbox to Downloads (`taildrop.rs`: free name, no overwrite, `.part` then link then inbox `DELETE`, one notification per batch with a Show in Files button), proved against the stand-in by G-TAILSCALE-DROP;
GNOME's extension has no equivalent
In a headless Runa session: Tailscale is among the system indicators with an icon for an exit node, and a choice in its menu reaches the stand-in (S-RUNA-EXTENSIONS, `runa/extensions`).
