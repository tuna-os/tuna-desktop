# P-EX-05

**Behavior:** Tailscale QS (`tailscale-gnome-qs@tailscale-qs.github.io`, Dakota's Tailscale extension, as Ohio's `tailscale-setup.patch` changes it): its `TailscaleIndicator` among the system indicators, the Tailscale logo while Tailscale runs and `network-vpn-symbolic` after it while an exit node is in use, neither otherwise

**Status:** partial

**Owner:** Not measured: no paired pixel capture against GNOME with the extension. Tuna's own system indicators are in a different order from GNOME's: network sits before location. Owner: extension ports

**Tests:**

- proof:G-TAILSCALE-INDICATOR
- proof:G-TAILSCALE-FILES
- cargo:files_rows_show_only_while_connected_with_the_capabilities
- cargo:bookmark_is_added_and_removed_leaving_other_lines_alone
- cargo:loop_keeps_the_bookmark_shares_public_and_cleans_up
- cargo:top_bar_icons_follow_upstreams_indicator
- cargo:top_bar_icons_are_quick_settings_indicators
- cargo:logo_ships_in_the_extensions_icon_theme
- cargo:loop_publishes_patches_and_republishes
- cargo:indicator_area_defaults_to_the_panel
- cargo:pings_do_not_postpone_the_timeout
- proof:G-TAILSCALE-DROP
- cargo:only_single_plain_components_are_names
- cargo:place_picks_a_free_name_and_never_overwrites
- cargo:a_failed_stream_leaves_no_file
- cargo:receives_length_and_chunked_files_and_empties_the_inbox
- cargo:a_short_read_leaves_no_file_and_keeps_the_inbox_copy
- cargo:streams_length_and_chunked_bodies_and_flags_short_ones
- cargo:taildrop_notice_offers_show_in_files
- proof:S-RUNA-EXTENSIONS

**Evidence:**

`tuna-ext-tailscale` (`crates/extension-ports/src/tailscale.rs`, docs/extension-ports.md "Tailscale") sends `set-indicator` with `area` `quick-settings`;
the shell draws it in the System button's indicators after the privacy indicators, where GNOME's `addExternalIndicator` inserts it (before brightness).
`running` is `WantRunning` and `BackendState` `Running`, and an unreachable daemon counts as not running, as in Ohio's patch.
The logo is upstream's SVG, found in the extensions' hicolor tree (`share/tuna/extensions/icons`).
In the nested proof, against a stand-in LocalAPI, the logo shows while connected, the exit-node icon follows it while one is in use, and both go when Tailscale is off or the extension is disabled.
The Quick Settings toggle and menu are unit-tested only.
Beyond upstream, the extension brings tailnet files to the desktop (docs/extension-ports.md, "Tailnet files"): in the nested proof (G-TAILSCALE-FILES) a `dav://100.100.100.100:8080/<tailnet>/ Tailnet` bookmark sits beside the user's own in Nautilus's bookmarks while connected and leaves once Tailscale is off and once the extension is disabled.
It also saves Taildrop files waiting in tailscaled's inbox to Downloads (`taildrop.rs`: free name, no overwrite, `.part` then link then inbox `DELETE`, one notification per batch with a Show in Files button), proved against the stand-in by G-TAILSCALE-DROP;
GNOME's extension has no equivalent
In a headless Runa session: Tailscale is among the system indicators with an icon for an exit node, and a choice in its menu reaches the stand-in (S-RUNA-EXTENSIONS, `runa/extensions`).
