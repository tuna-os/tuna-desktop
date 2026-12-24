# P-ST-11

**Behavior:** Legacy and app-owned GNOME settings are classified without false parity claims

**Status:** partial

**Owner:** Remaining: V-ACCENT-COLOR (the marlin-vm leg, installed-image pixels) is written but not yet confirmed green in CI, so it is not cited ([#365](https://github.com/tuna-os/tuna-desktop/issues/365)).

**Tests:**

- cargo:lock_power_actions_hidden_unless_key_on_and_allowed
- cargo:lock_power_rows_follow_restart_enabled_and_policy
- cargo:an_open_card_keeps_every_key_from_the_prompt
- cargo:actual_gtk_power_card_is_modal_and_follows_the_lock
- proof:LOCK-POWER-CARD
- proof:G-LOCK-POWER-MENU
- proof:G-LOCK-POWER-UNLOCK
- proof:G-WALLPAPER-COLORS
- proof:G-WALLPAPER-COLORS-RESTART
- proof:V-BACKGROUND-COLORS
- proof:G-LOCK-BACKGROUND-COLORS
- proof:G-LOCK-BACKGROUND-COLORS-RESTART
- proof:G-ACCENT-COLOR
- proof:G-ACCENT-COLOR-RESTART
- proof:G-ICON-THEME
- proof:G-ICON-THEME-RESTART
- proof:G-SEARCH-PROVIDER-SETTINGS

**Evidence:**

Every one of the 428 desktop keys names its GNOME 51 enforcing owner in the [inventory](../settings-desktop-inventory.md): 316 implemented (each citing a gate or cargo test that exists), 25 toolkit, 37 app-owned, 48 deprecated, 2 unimplemented (each linking an issue: `remember-app-usage` #356, `focus-new-windows` #347);
`scripts/tuna-settings-inventory-check` and `scripts/lib/settings-inventory-check-tests.py` enforce categories, citations, id existence and that keys gnome-control-center 51.0 writes carry an observable gate or an open issue.
Stale `Ignored` and `observable proof pending` rows corrected (locate-pointer, switch-panels, bells, per-app notifications, tablets, background gradients, document/monospace/font-rendering, WM keybindings, `user-switch-enabled`, unlock-dialog `disable-user-switching`, `screen-reader-enabled`, pointer `natural-scroll`/`disable-while-typing`/`left-handed`, `search-providers disabled`, `visual-bell`/`visual-bell-type`).
The lock-screen power rows that follow `restart-enabled` have nested gates (`proof:G-LOCK-POWER-MENU`, `proof:G-LOCK-POWER-UNLOCK`);
matched-image capture is still pending.
The desktop background's `primary-color`, `secondary-color` and `color-shading-type` have nested gates too (`proof:G-WALLPAPER-COLORS`, `proof:G-WALLPAPER-COLORS-RESTART`);
and V-BACKGROUND-COLORS (`scripts/lib/vm_desktop_gates.py`) passed in CI run 51467868304 on the framebuffer of the Marlin test image built from source `b63c0b1cf01b95dc6f4eeb0b89cbd00570587386`, on one output at scale 1; their paired GNOME 51 capture is unmeasured.
So do `accent-color`, on the compositor's tile preview (`proof:G-ACCENT-COLOR`; `proof:G-ACCENT-COLOR-RESTART` proves republication only), and `icon-theme`, on an overview search result (`proof:G-ICON-THEME`, `proof:G-ICON-THEME-RESTART`);
matched-image capture for both is unmeasured: V-ACCENT-COLOR (`scripts/lib/vm_shell_gates.py`) is written to check `accent-color` on the installed image's tile preview only, and `icon-theme` has no installed-image gate.
Neither V-BACKGROUND-COLORS nor V-ACCENT-COLOR restarts the shell or compares with a paired GNOME 51 capture.
The lock screen's own `picture-options`, `primary-color`, `secondary-color` and `color-shading-type` are shown on dimmed lock-screen pixels, apart from the desktop's colours (`proof:G-LOCK-BACKGROUND-COLORS`; of the placements only `none` and `zoom`), and `proof:G-LOCK-BACKGROUND-COLORS-RESTART` proves that a restarted shell publishes them again, not new lock pixels;
their matched-image capture is unmeasured, and no installed-image gate is written.
The search-provider keys `disable-external`, `enabled` and `sort-order` change the running overview's results live (`proof:G-SEARCH-PROVIDER-SETTINGS`, nested only, with two fixture providers);
their matched-image capture is unmeasured.
Key-count coverage is not behaviour coverage: 11 GNOME-Settings-exposed implemented keys still have only consumer tests (listed as `observable proof pending`), and 2 keys are unimplemented ([#365](https://github.com/tuna-os/tuna-desktop/issues/365))
