# P-ST-11

**Behavior:** Legacy and app-owned GNOME settings are classified without false parity claims

**Status:** partial

**Owner:** —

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
- proof:G-ACCENT-COLOR
- proof:G-ACCENT-COLOR-RESTART
- proof:V-BACKGROUND-COLORS
- proof:V-ACCENT-COLOR
- proof:G-ICON-THEME
- proof:G-ICON-THEME-RESTART

**Evidence:**

Every one of the 428 desktop keys names its GNOME 51 enforcing owner in the [inventory](../settings-desktop-inventory.md): 316 implemented (each citing a gate or cargo test that exists), 25 toolkit, 37 app-owned, 48 deprecated, 2 unimplemented (each linking an issue: `remember-app-usage` #356, `focus-new-windows` #347);
`scripts/tuna-settings-inventory-check` and `scripts/lib/settings-inventory-check-tests.py` enforce categories, citations, id existence and that keys gnome-control-center 51.0 writes carry an observable gate or an open issue.
Stale `Ignored` and `observable proof pending` rows corrected (locate-pointer, switch-panels, bells, per-app notifications, tablets, background gradients, document/monospace/font-rendering, WM keybindings, `user-switch-enabled`, unlock-dialog `disable-user-switching`, `screen-reader-enabled`, pointer `natural-scroll`/`disable-while-typing`/`left-handed`, `search-providers disabled`, `visual-bell`/`visual-bell-type`).
The lock-screen power rows that follow `restart-enabled` have nested gates (`proof:G-LOCK-POWER-MENU`, `proof:G-LOCK-POWER-UNLOCK`);
matched-image capture is still pending.
The desktop background's `primary-color`, `secondary-color` and `color-shading-type` have nested gates too (`proof:G-WALLPAPER-COLORS`, `proof:G-WALLPAPER-COLORS-RESTART`), and an installed Marlin image gate on framebuffer pixels (`proof:V-BACKGROUND-COLORS`, marlin-vm lifecycle).
So does `accent-color`, on the compositor's tile preview only (`proof:G-ACCENT-COLOR`; `proof:G-ACCENT-COLOR-RESTART` proves republication only; `proof:V-ACCENT-COLOR` on the installed image).
For both, the shell restart is proved nested only and there is no paired GNOME 51 capture.
`icon-theme` has nested gates, on an overview search result (`proof:G-ICON-THEME`, `proof:G-ICON-THEME-RESTART`);
its matched-image capture is unmeasured.
Key-count coverage is not behaviour coverage: 18 GNOME-Settings-exposed implemented keys still have only consumer tests (listed as `observable proof pending`), and 2 keys are unimplemented ([#365](https://github.com/tuna-os/tuna-desktop/issues/365))
