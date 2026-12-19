#!/bin/sh
# Sourced by tuna-gtk-shell-proof for its focused --shortcuts-overlay-only
# run: Tuna's Super+? keyboard shortcuts overlay. Requires that harness's
# private bus, GTK shell, AT-SPI and assertion helpers (pass, fail,
# showing, hidden, cstate, $PY, $ROOT, $ARTIFACTS).
#
# Every step sends real X11 keys through the nested window (xdotool types
# Super+Shift+/ for super+question) and reads the overlay back from the
# shell's AT-SPI tree; nothing presses through AT-SPI.

so_dump() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-shortcuts-$1.json" 20
}

# A showing row named $2 in dump $1 whose spoken chord contains $3.
so_row() {
    jq -e --arg n "$2" --arg d "$3" \
        'any(.[]; .name == $n and .showing and (.description | contains($d)))' \
        "$ARTIFACTS/a11y-shortcuts-$1.json" >/dev/null
}

# Dump as $1 until the jq filter $2 holds (at most $3 tries, 0.5 s apart).
so_until() {
    so_i=0
    while :; do
        so_dump "$1" || return 1
        jq -e "$2" "$ARTIFACTS/a11y-shortcuts-$1.json" >/dev/null && return 0
        [ "$so_i" -lt "${3:-12}" ] || return 1
        sleep 0.5
        so_i=$((so_i + 1))
    done
}

so_open='any(.[]; .name == "Keyboard Shortcuts" and .showing)'
so_closed='any(.[]; .name == "Keyboard Shortcuts" and .showing) | not'

shortcuts_overlay_proof() {
    custom=/org/gnome/settings-daemon/plugins/media-keys/custom-keybindings/custom0/
    custom_schema=org.gnome.settings-daemon.plugins.media-keys.custom-keybinding
    tuna_gsettings_set org.gnome.settings-daemon.plugins.media-keys custom-keybindings "['$custom']" ||
        fail G-SHORTCUTS-OVERLAY "could not list a custom shortcut"
    tuna_gsettings_set "$custom_schema:$custom" name 'Proof Terminal'
    tuna_gsettings_set "$custom_schema:$custom" command 'true'
    tuna_gsettings_set "$custom_schema:$custom" binding '<Control><Alt>t'
    # A binding rebound before the overlay opens shows its new chord.
    tuna_gsettings_set org.gnome.desktop.wm.keybindings maximize "['<Super>F9']"
    sleep 1

    xdotool key super+question
    so_until open "$so_open" ||
        fail G-SHORTCUTS-OVERLAY "Super+? (Super+Shift+/) did not open the keyboard shortcuts overlay"
    cstate '.layers | any(.namespace == "tuna-shortcuts")' "shortcuts overlay layer" ||
        fail G-SHORTCUTS-OVERLAY "the overlay mapped no tuna-shortcuts layer surface"
    scrot "$ARTIFACTS/shortcuts-overlay-popular.png" >/dev/null
    so_row open "Maximize window" "Super+F9" ||
        fail G-SHORTCUTS-OVERLAY "Popular does not list maximize on its rebound Super+F9"
    so_row open "Maximize window" "Super+↑" &&
        fail G-SHORTCUTS-OVERLAY "the overlay still lists maximize on Super+Up after the rebind"
    so_row open "Show keyboard shortcuts" "Super+?" ||
        fail G-SHORTCUTS-OVERLAY "the overlay does not list its own Super+? key"
    so_row open "Show the overview" "gesture: Three-finger swipe up" ||
        fail G-SHORTCUTS-OVERLAY "the overview row lacks its three-finger gesture"

    # Typing searches the action descriptions across every category.
    xdotool type --delay 60 "terminal"
    so_until search 'any(.[]; .name == "Proof Terminal" and .showing)' ||
        fail G-SHORTCUTS-OVERLAY "searching 'terminal' did not find the custom shortcut"
    so_row search "Proof Terminal" "Ctrl+Alt+T" ||
        fail G-SHORTCUTS-OVERLAY "the custom shortcut row does not speak Ctrl+Alt+T"
    jq -e 'any(.[]; .name == "Lock screen" and .showing) | not' \
        "$ARTIFACTS/a11y-shortcuts-search.json" >/dev/null ||
        fail G-SHORTCUTS-OVERLAY "the search kept rows it does not match"
    scrot "$ARTIFACTS/shortcuts-overlay-search.png" >/dev/null

    # Rebinding while it is open updates the open overlay.
    xdotool key ctrl+a BackSpace
    xdotool type --delay 60 "maximize"
    so_until search-max 'any(.[]; .name == "Maximize window" and .showing)' ||
        fail G-SHORTCUTS-OVERLAY "searching 'maximize' did not find maximize"
    tuna_gsettings_set org.gnome.desktop.wm.keybindings maximize "['<Super><Alt>m']"
    so_until live 'any(.[]; .name == "Maximize window" and .showing and (.description | contains("Super+Alt+M")))' ||
        fail G-SHORTCUTS-OVERLAY "the open overlay did not follow maximize's rebind to Super+Alt+M"

    # Super+? closes it again; Escape closes a reopened one.
    xdotool key super+question
    so_until closed-key "$so_closed" ||
        fail G-SHORTCUTS-OVERLAY "Super+? did not close the open overlay"
    xdotool key super+question
    so_until reopen "$so_open" || fail G-SHORTCUTS-OVERLAY "Super+? did not reopen the overlay"
    xdotool key Escape
    so_until closed-escape "$so_closed" || fail G-SHORTCUTS-OVERLAY "Escape did not close the overlay"

    # The key itself rebinds live through org.tuna.shell.keybindings.
    tuna_gsettings_set org.tuna.shell.keybindings show-keyboard-shortcuts "['<Super>k']"
    tuna_gsettings_reset org.gnome.desktop.wm.keybindings maximize
    sleep 1.5
    xdotool key super+question
    sleep 1.5
    so_dump rebound-old || fail G-SHORTCUTS-OVERLAY "accessibility dump failed"
    hidden "$ARTIFACTS/a11y-shortcuts-rebound-old.json" "Keyboard Shortcuts" ||
        fail G-SHORTCUTS-OVERLAY "Super+? still opened the overlay after its key moved to Super+K"
    xdotool key super+k
    so_until rebound "$so_open" || fail G-SHORTCUTS-OVERLAY "the rebound Super+K did not open the overlay"
    xdotool key Escape
    so_until rebound-closed "$so_closed" || fail G-SHORTCUTS-OVERLAY "Escape did not close the overlay"
    tuna_gsettings_reset org.tuna.shell.keybindings show-keyboard-shortcuts
    tuna_gsettings_reset org.gnome.settings-daemon.plugins.media-keys custom-keybindings
    pass G-SHORTCUTS-OVERLAY "Super+? (real Super+Shift+/) opens the shortcuts overlay on a tuna-shortcuts layer listing a rebound maximize, its own key, the overview gesture and a custom shortcut; typing searches; a rebind while open updates it; Super+? and Escape close it; its key rebinds live"
}
