open_calendar() { xdotool mousemove --window "$WID" $((WIDTH / 2)) 16 click 1; sleep 2; }
# BoxPointer.close (#501): GTK closes a panel menu logically at once and
# the compositor draws its close from the last frame, sampled here on the
# proof clock: 150 ms ease-out quad, fading while it rises 6px and shrinks
# to 96%. The accessible tree loses the menu while the close stands still.
menu_ghost() {
    printf '(.menu_close.closing | length) == 1 and (.menu_close.closing[0] | %s)' "$1"
}
open_calendar
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-menu-close-open.json" 20 ||
    fail G-TRANSIENT-CLOSE-CLOCK "a11y dump failed"
showing "$ARTIFACTS/a11y-menu-close-open.json" "Previous month" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the date menu did not open"
anim_clock 0
cstate '.animation_clock_manual and (.menu_close.closing | length) == 0' "frozen clock, no close" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the clock did not freeze or a close was already running"
xdotool key Escape
cstate "$(menu_ghost '.elapsed_ms == 0 and .duration_ms == 150 and .frame.alpha == 1 and .frame.dy == 0 and .frame.scale == 1 and .motion and (.fade_only | not)')" "frozen menu close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "Escape did not start a frozen 150 ms BoxPointer close"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-menu-close-frozen.json" 20 ||
    fail G-TRANSIENT-CLOSE-CLOCK "a11y dump failed"
hidden "$ARTIFACTS/a11y-menu-close-frozen.json" "Previous month" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the menu stayed in the accessible tree during its close"
anim_clock 75
# Ease-out quad: three quarters of the way at half time.
cstate "$(menu_ghost '.elapsed_ms == 75 and ((.frame.alpha - 0.25) | fabs) < 1e-9 and ((.frame.dy + 4.5) | fabs) < 1e-9 and ((.frame.scale - 0.97) | fabs) < 1e-9')" "menu close at 75 ms" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the menu was not a quarter opaque, 4.5px up and 97% 75 ms in"
snapshot_state "$CSTATE" "$ARTIFACTS/menu-close-75ms.json"
anim_clock 150
cstate '(.menu_close.closing | length) == 0 and .menu_close.history[-1].outcome == "started"' "menu close at 150 ms" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the menu close had not finished 150 ms in"
# Opening again replaces a close under way (BoxPointer.open). The menu
# opens on the proof clock now (Player runs on anim_clock), so step the
# clock a full MENU_MS past the reopen or the open never leaves t=0 and
# the second Escape finds no close to start.
open_calendar
anim_clock 300
xdotool key Escape
cstate "$(menu_ghost '.elapsed_ms == 0')" "second frozen close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "the second Escape did not start a close"
open_calendar
cstate '(.menu_close.closing | length) == 0' "reopen drops the close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "reopening the menu left its close drawn"
# Same again for the outside click: let the reopened menu finish opening.
anim_clock 450
# An outside click closes on the first click and still animates.
xdotool mousemove --window "$WID" 40 $((HEIGHT - 40)) click 1
cstate "$(menu_ghost '.elapsed_ms == 0 and .motion')" "outside-click close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "an outside click did not close the menu with a BoxPointer close"
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-menu-close-click.json" 20 ||
    fail G-TRANSIENT-CLOSE-CLOCK "a11y dump failed"
hidden "$ARTIFACTS/a11y-menu-close-click.json" "Previous month" ||
    fail G-TRANSIENT-CLOSE-CLOCK "one outside click left the menu open"
# The outside-click close started at 450, so step a full MENU_MS past it.
anim_clock 600
cstate '(.menu_close.closing | length) == 0' "outside-click close done" ||
    fail G-TRANSIENT-CLOSE-CLOCK "the outside-click close never finished"
# PanelMenu.Button.vfunc_hide (panelMenu.js:149-154): a panel button
# hidden under its open menu closes it with animate: false, so the
# compositor draws no BoxPointer close. The Accessibility button shows
# while always-show-universal-access-status is on.
gsettings set org.gnome.desktop.a11y always-show-universal-access-status true
sleep 1
"$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-menu-hide-button.json" 20 ||
    fail G-TRANSIENT-CLOSE-CLOCK "a11y dump failed"
a11y_button="$(jq -er '[.[] | select(.showing and .name == "Accessibility" and ((.bounds[2] // 0) > 0) and ((.bounds[3] // 0) > 0))][0].bounds | "\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)"' "$ARTIFACTS/a11y-menu-hide-button.json")" ||
    fail G-TRANSIENT-CLOSE-CLOCK "always-show-universal-access-status showed no Accessibility button"
# shellcheck disable=SC2086
xdotool mousemove --window "$WID" $a11y_button click 1
# The Accessibility menu opens on the frozen clock too: step a full
# MENU_MS past the click so its open finishes before the retained check.
anim_clock 750
cstate '.menu_close.retained == 1 and (.menu_close.closing | length) == 0' "accessibility menu open" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "the Accessibility menu did not open"
gsettings set org.gnome.desktop.a11y always-show-universal-access-status false
cstate '.menu_close.retained == 0 and (.menu_close.closing | length) == 0 and .menu_close.history[-1].outcome == "unanimated" and (.menu_close.unanimated_pending | not)' "unanimated close" 5 ||
    fail G-TRANSIENT-CLOSE-CLOCK "hiding the Accessibility button under its menu drew BoxPointer's close (GNOME closes it unanimated)"
gsettings reset org.gnome.desktop.a11y always-show-universal-access-status
real_clock
pass G-TRANSIENT-CLOSE-CLOCK "panel menus close logically at once (accessible tree, one outside click) while the compositor draws BoxPointer's 150 ms out-quad fade, 6px rise and 96% shrink, sampled at 0/75/150 ms; reopening replaces the close; a button hidden under its menu closes it unanimated"
