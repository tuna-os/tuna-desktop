# P-AN-09

**Behavior:** Menus, quick-settings submenus, OSD, notification banners and list, Alt+Tab, modal dialogs and lightbox

**Status:** pass (nested)

**Owner:** A banner sliding out stays at opacity 0 where GNOME 51's 8-bit opacity wraps round to 234 and 240 of 255 while the banner is hidden behind the top bar, deliberately not copied, owner: shell; installed-image evidence ([#1072](https://github.com/tuna-os/tuna-desktop/issues/1072)) and physical GPU/DRM hardware ([#1049](https://github.com/tuna-os/tuna-desktop/issues/1049)) remain missing, so the row is nested only

**Tests:**

- proof:G-SWITCHER-FADE
- proof:G-TRANSIENT-SETTLE
- proof:G-TRANSIENT-OFF
- proof:G-TRANSIENT-MODAL-CLOCK
- proof:G-TRANSIENT-MESSAGE-CLOCK
- proof:G-OSK-POPUP-MOTION
- proof:G-OSK-POPUP-CLOSE
- proof:G-GREETER-MENU-MOTION
- proof:G-GREETER-MENU-CLOSE
- proof:G-GREETER-OSK-POPUP-CLOSE
- proof:G-GREETER-TOOLTIP-CLOSE
- cargo:boxpointer::tests::login_menus_follow_gnome_51_boxpointer_open
- cargo:boxpointer::tests::reduced_motion_keeps_only_the_login_menus_fade
- cargo:login_screen_menus_open_as_boxpointers
- cargo:transient::tests::gnome_51_durations
- cargo:transient::tests::banners_drop_in_scaled_and_slide_back_up
- cargo:transient::tests::list_items_zoom_in_and_out
- cargo:transient::tests::submenus_grow_then_fade_and_fade_then_shrink
- cargo:transient::tests::fades_ease_out_quad_from_where_they_stand
- cargo:transient::tests::easing_curves_match_clutter
- cargo:transient::tests::progress_is_linear_and_instant_when_animations_are_off
- cargo:transient::tests::panel_menus_fade_rise_and_grow_open
- cargo:transient::tests::a_menu_taking_over_from_another_opens_fade_only
- cargo:transient::tests::boxpointer_transform_orients_rise_and_pivot_by_arrow_side
- cargo:transient::tests::modal_and_lightbox_fade_over_100_ms_and_respect_motion_policy
- cargo:transient::tests::a_panel_menu_opens_as_in_the_gnome_51_capture
- cargo:transient::tests::message_list_items_zoom_as_in_the_gnome_51_capture
- cargo:transient::tests::the_extended_key_popup_opens_as_in_the_gnome_51_capture
- cargo:card_expand::tests::a_card_expands_and_collapses_as_in_the_gnome_51_capture
- cargo:menu_close::tests::an_extended_key_popup_closes_as_in_the_gnome_51_capture
- cargo:menu_close::tests::only_the_extended_key_popup_rises_ten_pixels
- cargo:transient::tests::the_osd_fades_as_in_the_gnome_51_capture
- cargo:transient::tests::the_osd_level_moves_as_in_the_gnome_51_capture
- cargo:transient::tests::a_banner_drops_in_as_in_the_gnome_51_capture
- cargo:transient::tests::a_modal_dialog_fades_as_in_the_gnome_51_capture
- cargo:transient::tests::the_modal_shade_follows_the_gnome_51_vignette
- cargo:transient::tests::a_quick_settings_submenu_moves_as_in_the_gnome_51_capture
- cargo:transient::tests::the_quick_settings_menu_dims_as_in_the_gnome_51_capture
- cargo:switcher::tests::switcher_thumbnails_fade_in_as_in_the_gnome_51_capture
- cargo:switcher::tests::the_switcher_popup_fades_out_as_in_the_gnome_51_capture
- cargo:qs_grid_tests::actual_gtk_every_grid_toggle_dims_under_any_open_menu
- cargo:motion::tests::css_transitions_follow_the_slow_down_factor
- cargo:menu_close::tests::closes_with_gnome_51_boxpointer_curve
- cargo:menu_close::tests::a_panel_menu_closes_as_in_the_gnome_51_capture
- cargo:menu_close::tests::fade_only_and_reduced_motion_drop_the_rise
- cargo:menu_close::tests::shrinks_about_the_top_centre_and_rises
- cargo:menu_close::tests::a_menu_above_its_button_drops_and_shrinks_about_its_bottom_centre
- cargo:the_shells_bar_keyboard_and_the_login_screen_have_boxpointer_menus
- cargo:a_grabbed_popup_is_a_menu_and_the_bars_others_are_tooltips
- cargo:the_login_keyboards_popups_are_menus_and_its_tooltips_are_not
- cargo:menu_close::tests::only_a_panel_menu_answers_an_unanimated_request
- cargo:menu_close::tests::a_keyboard_popup_opened_again_on_its_key_replaces_the_close
- cargo:a_menu_flipped_above_its_button_stands_above_it
- proof:G-TRANSIENT-CLOSE-CLOCK
- proof:G-TRANSIENT-OPEN-CLOCK
- proof:G-TRANSIENT-OSD-CLOCK
- proof:G-TRANSIENT-OSD-LEVEL-CLOCK
- proof:G-NM-WIRED
- proof:G-TRANSIENT-POPUP-SUBMENU-CLOCK
- proof:G-IME-PROPERTIES
- cargo:transient::tests::ease_out_expo_matches_clutter
- cargo:transient::tests::popup_submenus_grow_and_turn_their_arrow_over_250_ms_out_expo
- cargo:transient::tests::a_reversed_popup_submenu_starts_from_its_drawn_frame
- cargo:transient::tests::popup_submenus_skip_the_animation_when_the_menu_scrolls
- cargo:transient::tests::popup_submenus_keep_their_motion_under_reduced_motion
- cargo:transient::tests::menus_close_as_boxpointer_from_where_they_stand
- cargo:transient::tests::a_hidden_buttons_menu_closes_unanimated
- cargo:transient::gtk_menu_tests::actual_gtk_popup_submenus_ease_open_and_closed
- cargo:transient::tests::a_reopened_submenu_grows_from_where_it_stands_then_fades_in
- cargo:transient::tests::a_submenu_closes_from_where_it_stands
- cargo:transient::gtk_menu_tests::actual_gtk_quick_submenus_reopen_from_where_they_stand
- cargo:card_expand::tests::a_card_expands_and_collapses_over_200_ms
- cargo:card_expand::tests::a_reversed_card_starts_from_its_drawn_frame
- cargo:card_expand::tests::a_card_lands_at_once_with_animations_off
- cargo:notify::gtk_action_lifecycle_tests::actual_gtk_cards_expand_and_collapse_with_motion
- cargo:transient::gtk_menu_tests::actual_gtk_menus_close_at_once_and_switch_fade_only
- cargo:menu_close::tests::a_hidden_buttons_close_pairs_whichever_arrives_first
- cargo:menu_close::tests::an_unanimated_request_waits_for_its_popup_and_is_recorded
- cargo:runtime::tests::switcher_thumbnails_draw_their_window_at_the_frames_opacity
- cargo:switcher::tests::window_images_take_their_frames_opacity_as_clutter_does
- cargo:switcher_fade_and_menu_close_wire_tests::switcher_thumbnail_opacity_rides_last_and_round_trips
- cargo:switcher_fade_and_menu_close_wire_tests::close_menu_unanimated_follows_pad_osd_closed
- cargo:control::switcher_thumbnail_tests::a_departed_shell_takes_its_switcher_thumbnails_with_it
- proof:S-RUNA-MOTION

**Evidence:**

Notification groups animate expansion over 200 ms ease-out-quad (`crates/shell-gtk/src/group_animation.rs`);
the Alt+Tab popup fades out, thumbnails fade in/out, and the focused thumbnail strip scrolls over 100 ms ease-out-quad (`crates/shell-gtk/src/switcher.rs`, G-SWITCHER-FADE), and the compositor draws the thumbnails' window images at their frame's opacity (wire `SwitcherThumbnail.opacity`), so they fade in with the strip and out with the popup instead of popping (G-SWITCHER-FADE samples the published alphas at 0/50/100 ms in and 50 ms out on the proof clock);
a shell that disconnects, crashes or is replaced while they are drawn takes them with it, and none draw under the lock.
Both `transient::Player` and `group_animation::Group` read `crate::anim_clock::now()`.
The OSD and its level fade over 100 ms, and a show during its fade-out lets the fade-out finish and hide it as `osdWindow.js` does (actual-GTK X11 test in CI), banners drop in and slide out over 200 ms, list items (single cards, collapsed groups and expanded-group cards; `notify.rs` maps the list before zooming the first item in) zoom over 100 ms (`G-TRANSIENT-MESSAGE-CLOCK` samples item add/close at 0/50/100 ms and group expand/collapse at 0/100/200 ms on the proof clock, Reduced Motion dropping the item zoom and snapping group height, animations off instant), polkit, end-session, network-secret, mount, run, audio-selection, shortcut-consent, display-change, keyboard-a11y and location modals fade with their lightbox over 100 ms (`ModalFade`; `G-TRANSIENT-MODAL-CLOCK` samples 0/50/100 ms in and out on the proof clock plus rendered corner lightbox pixels, Reduced Motion keeping the fade and animations off instant), panel menus (date, quick settings, accessibility, tray, input method, dwell) open as GNOME's BoxPointer (fade in, rise 6px and grow from 96% about the top centre over 150 ms ease-out quad; fade-only when taking over from another menu) and close as `BoxPointer.close` drawn by the compositor from the menu's last frame (fade out, rise 6px, shrink to 96%; fade-only on a takeover) while GTK closes them logically, for the accessible tree and input, at once (`crates/compositor/src/menu_close.rs`, G-TRANSIENT-CLOSE-CLOCK samples 0/75/150 ms on the proof clock);
a panel button hidden under its open menu closes it unanimated as `PanelMenu.Button.vfunc_hide` does (`panelMenu.js:149-154`; `CloseMenuUnanimated`, G-TRANSIENT-CLOSE-CLOCK hides the Accessibility button) and the menu stays closed when the button returns.
The window menu opens with BoxPointer's fade alone and closes with its full close over 150 ms (`windowMenu.js:239`, `crates/shell-gtk/src/window_menu.rs`, G-TRANSIENT-SETTLE).
Popup submenus (wired adapters' `NMSectionItem`, IBus property menus) open and close as `PopupSubMenu` (`popupMenu.js:1265-1342`): height and arrow (0→90°, −90° right to left) ease out expo over 250 ms from where they stand, no animation when the menu must scroll, Left closes back to the item, the item carries the expanded state and a labelled group holds item and rows;
GNOME animates the height under Reduced Motion too, so only animations off lands it (`crates/shell-gtk/src/transient.rs` `PopupSubmenu`, actual-GTK X11 test in CI; G-NM-WIRED opens a second adapter's submenu and G-TRANSIENT-SETTLE checks `popup-submenu:250`, `message:100` and `message-group:200`).
G-TRANSIENT-POPUP-SUBMENU-CLOCK samples the wired adapter's submenu in the running shell under the Tuna compositor: it expands and collapses it on the proof clock and requires traced extent 0, 0.75 and 1 with the arrow at 0, 67.5 and 90° at 0, 50 and 250 ms, the reverse on close, and no settle before 250 ms. It reads the values the shell traces for each frame, not rendered pixels. IBus property submenus use the same widget, but their frames are not sampled.
G-IME-PROPERTIES opens an IBus property submenu and checks from the shell's trace that its open settles over 250 ms (X11 GTK, timing only, no frames or pixels).
Quick-settings submenus grow then fade over 400 ms, each 200 ms step ease-out cubic (closing: fade, then shrink), their height rounded up to whole pixels; the menu dims to 60% over 400 ms ease-out quad and starts to undim as the submenu starts to close; every menu in the panel dims it (the toggles', power, sound output and input, brightness), and closing one leaves it dimmed under another that is open (actual-GTK `QS-DIM` test);
Reduced Motion keeps only the fades and animations off lands them at once (`crates/shell-gtk/src/transient.rs`, G-TRANSIENT-SETTLE, G-TRANSIENT-OFF).
The menu's dim, a CSS transition, takes 400 ms times the slow-down factor (`crates/shell-gtk/src/motion.rs`; the actual-GTK `QS-DIM` test samples a dimming toggle's pixels at factor 4).
A quick-settings submenu reopened while closing goes on as `QuickToggleMenu.open` does: its content goes clear, its height eases out cubic from where it stands over 200 ms times the share still to grow, then the content fades in over 200 ms, and the menu dims again (actual-GTK `SUBMENU-REOPEN` test).
Closing, as `QuickToggleMenu.close` does, goes on from the drawn frame, also mid-open or mid-reopen: the content fades from its opacity over 200 ms times that opacity, then the height shrinks over 200 ms.
A notification card, banner or date-menu, expands and collapses as `Message.expand`/`unexpand` (`messageList.js`): over 200 ms the body's height and the action area's vertical scale (with its share of the layout, as `ScaleLayout`) ease out quad and the expand button turns 180° ease-out cubic, Clutter's default;
a shrinking body keeps its expanded lines until it ends, a reversal starts from the drawn height and angle, and Reduced Motion and animations off land it at once (`crates/shell-gtk/src/card_expand.rs`, actual-GTK `CARD-EXPAND` test, G-TRANSIENT-SETTLE).
The on-screen keyboard's extended-key and language popups (`keyboard.js:289,1462`, FULL BoxPointer above the key via `boxpointer_transform`) open as bottom-arrow BoxPointers in the shell (`tuna_osk::view::set_popover_factory`, `MenuPopover`, `G-OSK-POPUP-MOTION` samples 0/75/150 ms on the proof clock with +10→0 px rise (6 px for the language popup) and 96%→100% scale, and checks the language popup opens with BoxPointer motion).
The shell keyboard's popups close with the full `BoxPointer.close` (`keyboard.js:80-125,293`), drawn by the compositor as the panel menus are: they take no grab (`NoGrabPopup`), so every popup directly on the keyboard's layer counts as a menu (`BoxPointerLayer::Keyboard`), and they drop toward the key about their bottom centre, the extended-key popup 10px (the keyboard marks its positioner with a 1px offset, `SUBKEYS_OFFSET`, which is how the compositor tells it from the language popup, 6px); G-OSK-POPUP-CLOSE samples the extended-key popup at 0/75/150 ms on the proof clock after the accessible tree has lost it and its key is typed, checks the language popup starts the same close, and covers the fade alone under Reduced Motion and no close with animations off.
The login screen's menus (accessibility, keyboard, quick settings, Login Options) and its on-screen keyboard's popups open with the same curve and drawing (`tuna_osk::boxpointer`), turned to the side of the button GTK put the menu on, and follow `enable-animations` and `reduced-motion` live: G-GREETER-MENU-MOTION reads the running greeter's frames for a menu above and one below its button, and an actual-GTK X11 test in CI covers both sides and all three motion levels.
The login screen's menus close with `BoxPointer.close` too, drawn by the compositor in greeter mode as the shell's panel menus are, a menu above its button dropping 6px about its bottom centre: G-GREETER-MENU-CLOSE samples the Accessibility (above) and System (below) menus at 0/75/150 ms on the proof clock, the fade alone under Reduced Motion and no close with animations off.
The login screen keyboard's extended-key popups (its prompt keyboard has no language menu) close with the full `BoxPointer.close` too: they take no grab and share the greeter's layer with tooltips, so the compositor tells them by their positioner, which GTK sends above the key for these popovers and below for every tooltip (`BoxPointerLayer::menu_kind`). G-GREETER-OSK-POPUP-CLOSE samples e's popup at 0/75/150 ms on the proof clock and reopens it mid-close, and G-GREETER-TOOLTIP-CLOSE checks that the Accessibility button's tooltip, below it, is retained as no menu and leaves no close. GTK's own ungrabbed popovers above a text entry (the touch selection bubble and magnifier) are positioned the same way and so also close with this motion, which no proof covers.
The panel menu's open and close, the OSD's fades and level, the banner dropping in and the modal dialog's fades are paired with a GNOME Shell 51.2 capture (`tests/gnome-reference/transient-motion-reference.json`, five times per transition, recorded by `.github/workflows/gnome-motion-reference.yml` run 51555991016 in image `13a32a18b239`, `gnome-shell-51.2-1.fc45` and `mutter-51.2-1.fc45`).
Unit tests compare the durations, easing modes and every sampled opacity, scale, offset, menu pivot and level value of the functions Tuna draws with, and G-TRANSIENT-CLOSE-CLOCK compares the running compositor's menu close with it at 75 ms; this pairs values and timing, not Tuna's pixels.
G-TRANSIENT-CLOSE-CLOCK also checks the date menu's close in rendered pixels: it screenshots 0, 75 and 150 ms on the frozen clock, and `scripts/lib/tuna-menu-close-pixels.py` fails unless the 75 ms frame is the menu's difference from the 150 ms background at a quarter opacity, 4.5 px higher and 97% about its top centre (nearer that than full or half opacity, no menu, no rise or no scale), and the 150 ms frame shows the region as it was before the menu opened. That predicted frame moves the background with the menu, so the gate covers the windows earlier gates left open with a plain maximized one, and the helper rejects a background that is not flat.
This compares Tuna's frames with each other against GNOME's curve values, not with GNOME's pixels.
G-TRANSIENT-OPEN-CLOCK checks the date menu's open the same way: it screenshots the closed menu, then 75 and 150 ms on the frozen clock, and `tuna-menu-close-pixels.py check-open` fails unless the 75 ms frame is the 150 ms menu's difference from the closed screen at 0.75 opacity, 1.5 px higher and 99% about its top centre (nearer that than full or half opacity, no menu, no rise or no scale).
It too compares Tuna's frames with each other against GNOME's curve values, not with GNOME's pixels.
G-TRANSIENT-OSD-CLOCK checks the OSD's fade-out in rendered pixels over the same flat window: the volume key shows the OSD, the clock freezes once it has faded in, the 1.5 s timer starts the fade-out on the frozen clock, and `tuna-menu-close-pixels.py check-osd` fails unless the 50 ms frame is the full OSD's difference from the 100 ms background at 0.25 opacity (nearer that than full or half opacity or no OSD), and the 100 ms frame shows the region as it was before the OSD.
It too compares Tuna's frames with each other against GNOME's curve values, not with GNOME's pixels.
G-TRANSIENT-OSD-LEVEL-CLOCK checks the OSD's level ease in rendered pixels over that window: a visible OSD showing 10% gets a volume key that raises it to 90% on the frozen clock, and `tuna-menu-close-pixels.py check-level` fails unless the bar's filled edge at 50 ms is within 5 px of 75% of the way from its 0 ms to its 100 ms place (GNOME's ease-out quad; neither end nor a linear 50%) and nothing else on screen changed.
It too compares Tuna's frames with each other against GNOME's curve value, not with GNOME's pixels.
The quick-settings submenu with the menu's dim and Alt+Tab's thumbnail fade-in and popup fade-out are paired with a second GNOME Shell 51.2 capture (`tests/gnome-reference/popup-motion-reference.json`, `.github/workflows/gnome-motion-reference.yml` run 51628801683, image `526d2a699eb5`, `gnome-shell-51.2-1.fc45`, `mutter-51.2-1.fc45` and `gtk4-4.24.2-2.fc45`): unit tests compare durations, step order, easing modes, the submenu's height in pixels, its content opacity, the dim of GNOME's brightness effect against style.css's curve and 60% filter, and both Alt+Tab opacities to within the one level of 255 by which GNOME cuts short what Tuna's wire rounds.
GNOME puts the moving banner on whole pixels, rounded down, so its offset is compared after the same rounding: Tuna's curve, unrounded, stands at 8.95 and 6.54 px where GNOME drew 8 and 6 px (100 and 150 ms).
The modal dialogs' shade is compared with GNOME 51.0 `js/ui/lightbox.js` in source, not pixels: a unit test holds style.css's gradient to the vignette's alpha (brightness 0.5, sharpness 0.7; 0.5 at the centre, 0.85 at the corners) within half a level of 255 at five radii, leaving out the shader's dither noise.
The banner sliding out is not paired, as its opacity deliberately differs from the capture: while GNOME's ease-out-back curve overshoots, its 8-bit opacity wraps round below zero to 234 and 240 of 255 at 100 and 150 ms where Tuna's `banner_leave` stays at 0 (the banner is hidden behind the top bar by then: GNOME's frames at 100, 150 and 200 ms are identical).
App (xdg) popovers are not a gap, as GNOME 51 applies no transition to them (Mutter types every `xdg_popup` `META_WINDOW_DROPDOWN_MENU`, `src/wayland/meta-wayland-xdg-shell.c`, and gnome-shell animates the mapping and destroying of normal, dialog and modal-dialog windows only, `js/ui/windowManager.js` `_mapWindow` and `_destroyWindow`).
The message list's item add and remove, the notification card's expand and collapse and the keyboard's extended-key popup open and close are paired with a third GNOME Shell 51.2 capture (`tests/gnome-reference/message-motion-reference.json`, `.github/workflows/gnome-motion-reference.yml` run 51721747047, image `0b8d9a0bebf1`, `gnome-shell-51.2-1.fc45`, `mutter-51.2-1.fc45` and `gtk4-4.24.2-2.fc45`): unit tests compare durations, delays, easing modes and every sampled opacity, scale, rotation, translation and height.
The capture ran with full motion only, so it says nothing of Reduced Motion on these surfaces.
The capture changed two things in Tuna: list items now zoom at full opacity, and the extended-key popup rises and drops 10 px where Tuna used a panel menu's 6.
Removing a group's only card eases the item around the group and the item around the card, so it is drawn at the product of the two scales while the layout follows the outer one, as Tuna now does; closing a whole collapsed group was not captured and keeps one zoom.
GNOME rounds item and action-area heights down to whole pixels and Tuna's `layout_share` up, so those are compared within 1 px.
GNOME's action area also keeps 8 px of padding at scale 0, so the card grows by it as soon as the area shows; that static geometry is not copied, and the rest of the area's height is compared.
Transient surfaces within this row's behavior that are not paired with a capture need none further, including those below that differ from GNOME and stay unfixed; each is scoped out of capture as follows (the workspace switcher popup belongs to [P-AN-05](P-AN-05.md) and the app folder dialog to [P-AN-08](P-AN-08.md)):

| Surface | Why no capture | Backing test or GNOME source |
| --- | --- | --- |
| Other panel menus and shell popovers built as `MenuPopover` (accessibility, tray, input method, dwell and the rest) | Shares the paired panel-menu curve | `transient::tests::panel_menus_fade_rise_and_grow_open`; G-TRANSIENT-CLOSE-CLOCK (Accessibility menu's unanimated close) |
| Login screen menus and its keyboard's popups | Shares the paired curve (`tuna_osk::boxpointer`) | `boxpointer::tests::login_menus_follow_gnome_51_boxpointer_open`; G-GREETER-MENU-MOTION, G-GREETER-MENU-CLOSE, G-GREETER-OSK-POPUP-CLOSE |
| Shell keyboard's language popup | Shares the curve of the paired extended-key popup | G-OSK-POPUP-MOTION, G-OSK-POPUP-CLOSE; no comparison of its own with GNOME |
| Window menu | Shares the paired curve (`transient::menu_open` and `menu_close`) | `windowMenu.js:239`; G-TRANSIENT-SETTLE |
| Other modal dialogs that use `ModalFade`, outside the lock screen | Shares the end-session dialog's paired fade | `transient::tests::modal_and_lightbox_fade_over_100_ms_and_respect_motion_policy`; G-TRANSIENT-MODAL-CLOCK |
| Notification group expand and collapse | Scoped out by decision: Tuna's own 200 ms ease-out quad height, checked against neither GNOME source nor a capture | `group_animation::tests::notification_groups_expand_and_collapse_with_200_ms_ease_out_quad`, G-TRANSIENT-MESSAGE-CLOCK (Tuna's own curve); no comparison with GNOME |
| Updated banner shown again | Own motion, from GNOME source | `_updateShowingNotification`; `transient::tests::an_updated_banner_pops_again_from_where_it_stands` |
| Alt+Tab thumbnail strip scroll | Own motion, from GNOME source | `altTab.js` `POPUP_SCROLL_TIME`; `switcher::tests::fades_follow_the_motion_policy` (duration and motion policy) |
| Popup submenus built as `PopupSubmenu` (wired adapters, IBus properties) | Own motion, from GNOME source | `popupMenu.js:1265-1342`; `transient::tests::popup_submenus_grow_and_turn_their_arrow_over_250_ms_out_expo`; G-TRANSIENT-POPUP-SUBMENU-CLOCK (wired adapter only, traced values) |
| Login screen's and initial setup's quick settings' Power Off submenu | Differs, not fixed: `GtkRevealer`'s default slide (`crates/greeter/src/power.rs`), not the quick-settings submenu's grow then fade, and no menu dim | no comparison |
| Tray menus' submenus | Differs, not fixed: `GtkRevealer` slide down (`crates/shell-gtk/src/tray.rs`), not `PopupSubmenu`'s height and arrow motion | no comparison |
| Clipboard indicator menu's page switch | Tuna extension's own `GtkStack` slide, crossfade under Reduced Motion (`crates/shell-gtk/src/clipboard.rs`) | no comparison |
| Welcome dialog | Differs, not fixed: appears and goes at once, without the `ModalFade` GNOME's `ModalDialog` has (`crates/shell-gtk/src/welcome.rs`) | no comparison |
| Login screen's and initial setup's Power Off confirmation, and the login screen's session-conflict dialog | Differ, not fixed: appear and go at once, without `ModalDialog`'s fade (`crates/greeter/src/power.rs`, `crates/greeter/src/conflict.rs`) | no comparison |
| Lock screen's power menu (inline rows) | Differs, not fixed: opens and closes at once, without the `BoxPointer` motion of GNOME's system menu (`power_rows` in `crates/shell-gtk/src/lock.rs`) | no comparison |
| Lock screen's Login Options list | Differs, not fixed: opens and closes at once, without the motion of GNOME's `PopupMenu` (`authMenuButton.js`; `AuthMenu` in `crates/shell-gtk/src/lock.rs`) | no comparison |
| Lock screen's Restart and Power Off confirmation card | Differs, not fixed: appears and goes with its shade at once, without `ModalDialog`'s fade (`Screen::show_card` in `crates/shell-gtk/src/lock.rs`) | no comparison |
| Parent-approval (polkit) dialog on the lock screen | Differs, not fixed: appears and goes with its shade at once, as `crates/shell-gtk/src/polkit.rs` skips `ModalFade` behind the lock (`place_dialog` in `crates/shell-gtk/src/lock.rs`) | no comparison |
| Lock screen's notification list | Differs, not fixed: a new source appears at once, without GNOME's 250 ms ease-out quad height (`unlockDialog.js` `_sourceAdded`; `crates/shell-gtk/src/lock_notifications.rs`) | no comparison |
| Login and lock screens' web login dialog | Differs, not fixed: appears at once, without the fade-in of `authPrompt.js` `_openWebLoginDialog` (`crates/auth-prompt/src/web_login.rs`) | no comparison |
| Clipboard history consent prompt | Tuna's own dialog, appears and goes at once (`crates/shell-gtk/src/clipboard_consent.rs`) | no comparison |
| Ctrl+Alt+Tab, input source switcher and monitor switch popups | Differ, not fixed: go at once, without `SwitcherPopup`'s 100 ms fade-out (`switcherPopup.js` `fadeAndDestroy`; `close` in `crates/shell-gtk/src/ctrl_alt_tab.rs` and `monitor_switch.rs`, `popup_close` in `input_sources.rs`) | no comparison |
| Login and unlock prompts' Caps Lock warning | Differs, not fixed: shows and hides at once, without the motion of `CapsLockWarning._sync` (`crates/greeter/src/main.rs`, `crates/shell-gtk/src/lock.rs`) | no comparison |
| Pad OSD with its editor's plain `GtkPopover` lists, and monitor number labels | Appear and go with no transition of Tuna's own on the OSD or labels; the lists keep GTK's default (`crates/shell-gtk/src/pad_osd.rs`, `monitor_labels.rs`) | no comparison |
| Modal lightbox vignette | Compared with GNOME source | `lightbox.js`; `transient::tests::the_modal_shade_follows_the_gnome_51_vignette` |
| Close dialog of an unresponsive window | Own motion, from GNOME source | `closeDialog.js`; `close_dialog::tests::the_scale_in_is_clutters_ease_out_back`, `close_dialog::tests::the_dialog_leaves_as_gnomes_does` |
| Keyring prompt's Caps Lock warning | Own motion, from GNOME source | `CapsLockWarning._sync`; `keyring_dialog::tests::the_caps_lock_warning_eases_from_where_it_is` (reversal only, no comparison of values) |
| App (xdg) popovers | GNOME applies no transition | `meta-wayland-xdg-shell.c`, `windowManager.js` (above) |
| Banner sliding out | Deliberate difference (captured, not paired) | above |

`tuna-menu-close-pixels.py check-gnome` holds GNOME 51's own date-menu frames to the same open and close checks, with the same tolerances, over a solid wallpaper that `tests/gnome-reference/run.sh` sets for `--transient-motion`; `gnome-motion-reference.yml` runs it and prints the errors. Measured on real GNOME frames, both pass: the `gnome-reference-transient-motion` artifact of run 51814563962 (GNOME Shell `gnome-shell-51.2-1.fc45`, mutter `mutter-51.2-1.fc45`, 1280x800, image id `6d8ff020c77396c5ae1e9c26a7988f85913c9d80c15314547d36d659ec7c8c48`). That run as a whole concluded failure because its workspace-switch step could not download Fedora updates-testing metadata, which is separate from these frames. `check-gnome` on that artifact printed:

```text
GNOME menu open: pass: menu (259, 36, 1021, 541); 75 ms mean error 1.021 (max 3.0); error ratios (max 0.75): full opacity 0.055 (372132 px, mean error 1.13 vs 20.44), half opacity 0.054 (372132 px, mean error 1.13 vs 20.90), not drawn 0.019 (376135 px, mean error 1.13 vs 60.42), no rise 0.268 (23137 px, mean error 8.02 vs 29.97), no scale 0.147 (39463 px, mean error 5.09 vs 34.64)
GNOME menu close: pass: menu (259, 36, 1021, 541); 150 ms against before it opened: mean error 0.000 (max 1.0), 0.00% of pixels changed (max 1%); 75 ms mean error 0.525 (max 2.0); error ratios (max 0.5): full opacity 0.010 (361041 px, mean error 0.60 vs 60.37), half opacity 0.030 (356919 px, mean error 0.61 vs 20.40), not drawn 0.030 (356919 px, mean error 0.61 vs 20.26), no rise 0.148 (25572 px, mean error 2.37 vs 15.99), no scale 0.079 (49540 px, mean error 1.33 vs 16.84)
```

GNOME 51's frames from `gnome-motion-reference.yml` run 51817522380 on `main`, which succeeded, pass both too: `check-gnome` on that run's artifact printed the same two lines.

The date menu's open and close are thus compared with GNOME's in pixels indirectly: both shells' frames are held to the same predicted-curve checks, and no Tuna frame is diffed directly against a GNOME frame.
A direct diff, and checks on GNOME's frames for other surfaces, are scoped out because themes, fonts and contents differ; those surfaces keep the value, timing and Tuna-pixel checks they have.
Separate pixel proof of the rise of panel menus other than the date menu is scoped out too: they share its code path (`MenuPopover::play_open` in `crates/shell-gtk/src/transient.rs`), and trace timings and unit frames prove it.

Not compared, or different:
the card's reversal mid-way, the drawn position of a zooming message and the keyboard's language popup (its values come from the 51.0 source and are tested) have no GNOME comparison, and the other surfaces not named as paired above are scoped out of GNOME capture, as the table above lists;
the menu dim is a CSS filter on the toggles with the panel's colours changed beside it, where GNOME's effect darkens the whole menu but the submenu, and only its amount and curve are compared with the capture;
by `style.css`, Tuna filters what carries `.qs-dimmable` (the toggles, the system button row, the volume, microphone and brightness rows and the toggle editor) and swaps the menu's background and border colours, and does not dim the rest GNOME does, such as the menu's shadow and the scrollbar of a panel tall enough to scroll: this area difference is recorded, not fixed;
GTK snaps that CSS transition under Reduced Motion: a known difference, not fixed.

Runa Tuna opens the parts of quick settings on the same curve, turned round where they are, expands the messages of the list and moves the keyboard's popups (`runa/motion`). It uncovers what a message expands to by its height, where GNOME also scales it.
