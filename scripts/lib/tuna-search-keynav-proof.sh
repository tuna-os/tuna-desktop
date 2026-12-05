#!/bin/sh
# Sourced by tuna-gtk-shell-proof for its focused --search-keynav-only run
# (#1516). Requires that harness's private bus, GTK shell, search provider
# stub and helpers (pass, fail, cstate, px, $PY, $ROOT, $ARTIFACTS,
# $CSTATE, $WID, $WIDTH, $HEIGHT, $SEARCH_MARKER).
#
# GNOME 51's search keyboard navigation (js/ui/searchController.js
# `_onKeyPress`, js/ui/search.js `SearchResultsView`): while the entry
# holds the keys the first result is the default, styled :selected
# (which St exposes as the accessible SELECTED state); Right at the end
# of the text, Down and Tab move the key focus from the default into
# the results, where the arrows move it on (St's navigate_focus) and
# the focused result is the one highlighted; typing goes back to the
# entry; Enter activates the default, or the focused result; Escape
# clears the search, then closes the overview. Every step is real X11
# input through the nested window.

SK_APPS="alpha bravo charlie"

# Three apps matching "report", and the stub provider's one document,
# so the query fills the app row and one provider section. Written
# before the shell starts.
search_keynav_setup() {
    SK_MARKER="$ARTIFACTS/keynav-launch"
    rm -f "$SK_MARKER"
    mkdir -p "$ARTIFACTS/bin" "$XDG_DATA_HOME/applications"
    cat >"$ARTIFACTS/bin/tuna-keynav-probe" <<EOF
#!/bin/sh
echo "\$1" >>"$SK_MARKER"
EOF
    chmod +x "$ARTIFACTS/bin/tuna-keynav-probe"
    for sk_app in $SK_APPS; do
        printf '[Desktop Entry]\nName=Report Keynav %s\nExec=%s %s\nIcon=applications-system\nType=Application\n' \
            "$sk_app" "$ARTIFACTS/bin/tuna-keynav-probe" "$sk_app" \
            >"$XDG_DATA_HOME/applications/tuna-keynav-$sk_app.desktop"
    done
}

# Dump the shell's accessible tree into $1 once the query's results have
# settled: three app tiles and the provider's document, showing with
# their bounds, the same in two dumps running.
sk_dump() {
    sk_end=$(($(date +%s) + 10))
    sk_last=""
    while :; do
        if "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$1" 20 >/dev/null; then
            sk_now="$(jq -c '[.[] | select(.showing and (.role == "push button" or .role == "button") and (.name | startswith("Report Keynav") or . == "Quarterly Report.odt")) | [.name, .bounds, .focused, .selected]] | select(length == 4)' "$1" 2>/dev/null)" || sk_now=""
            [ -n "$sk_now" ] && [ "$sk_now" = "$sk_last" ] && return 0
            sk_last="$sk_now"
        fi
        [ "$(date +%s)" -lt "$sk_end" ] || return 1
        sleep 0.1
    done
}

# The app tiles' names, left to right.
sk_tiles() {
    jq -r '[.[] | select(.showing and (.role == "push button" or .role == "button") and (.name | startswith("Report Keynav")))] | sort_by(.bounds[0]) | .[].name' "$1"
}

# The one focused node's name (empty for a node without one), or "-"
# when focus is on nothing showing.
sk_focused() {
    jq -r '[.[] | select(.showing and .focused)] | if length == 0 then "-" else .[-1] | "\(.role):\(.name)" end' "$1"
}

# Names of the showing results with the SELECTED state, comma-separated.
sk_selected() {
    jq -r '[.[] | select(.showing and .selected and (.role == "push button" or .role == "button")) | .name] | join(",")' "$1"
}

# Which app tiles are painted highlighted in the screenshot $2 for the
# dump $1: a tile is highlighted when its left padding, halfway down,
# differs from the backdrop before the row (GNOME's .grid-search-result
# is transparent unless :selected, :focus or :hover). The samples sit
# 2px inside the accessible bounds and 20px before the row: GTK's
# accessible extents may sit up to 12px from the painted tile, whose
# 96px icon starts 24px in. Prints the names, comma-separated, and
# records each sample.
sk_highlighted() {
    sk_png="$2"
    sk_ox="$(jq '[.layers[] | select(.namespace == "tuna-shell-overview") | .rect[0]][0]' "$CSTATE")"
    sk_oy="$(jq '[.layers[] | select(.namespace == "tuna-shell-overview") | .rect[1]][0]' "$CSTATE")"
    sk_rows="$(jq -r --argjson ox "$sk_ox" --argjson oy "$sk_oy" '[.[] | select(.showing and (.role == "push button" or .role == "button") and (.name | startswith("Report Keynav")))] | sort_by(.bounds[0]) | .[] | "\(.bounds[0] + $ox) \(.bounds[1] + $oy + .bounds[3] / 2 | floor) \(.name | split(" ") | .[-1])"' "$1")"
    sk_first_x="$(echo "$sk_rows" | head -1 | cut -d' ' -f1)"
    sk_first_y="$(echo "$sk_rows" | head -1 | cut -d' ' -f2)"
    # The row's backdrop, level with the samples.
    read -r sk_bg_r sk_bg_g sk_bg_b <<EOF
$(px "$sk_png" $((sk_first_x - 20)) "$sk_first_y" </dev/null)
EOF
    sk_lit=""
    echo "$sk_rows" | {
        while read -r sk_x sk_y sk_name; do
            # ffmpeg would read the rows' stdin.
            read -r sk_r sk_g sk_b <<EOF
$(px "$sk_png" $((sk_x + 2)) "$sk_y" </dev/null)
EOF
            echo "${sk_png##*/} $sk_name ($((sk_x + 2)),$sk_y) $sk_r $sk_g $sk_b backdrop $sk_bg_r $sk_bg_g $sk_bg_b" >>"$ARTIFACTS/search-keynav-pixels.txt"
            sk_d=$(( (sk_r - sk_bg_r) * (sk_r - sk_bg_r) + (sk_g - sk_bg_g) * (sk_g - sk_bg_g) + (sk_b - sk_bg_b) * (sk_b - sk_bg_b) ))
            [ "$sk_d" -gt 48 ] && sk_lit="${sk_lit:+$sk_lit,}$sk_name"
        done
        echo "$sk_lit"
    }
}

# One step's state: dump $1 settled, screenshot, and the focused node,
# the selected results and the highlighted tiles into SK_FOCUS,
# SK_SELECTED and SK_LIT.
sk_observe() {
    sk_dump "$ARTIFACTS/a11y-keynav-$1.json" || fail G-SEARCH-KEYNAV "results never settled ($1)"
    scrot "$ARTIFACTS/keynav-$1.png" >/dev/null
    SK_FOCUS="$(sk_focused "$ARTIFACTS/a11y-keynav-$1.json")"
    SK_SELECTED="$(sk_selected "$ARTIFACTS/a11y-keynav-$1.json")"
    SK_LIT="$(sk_highlighted "$ARTIFACTS/a11y-keynav-$1.json" "$ARTIFACTS/keynav-$1.png")"
    echo "$1 focus=$SK_FOCUS selected=$SK_SELECTED lit=$SK_LIT" >>"$ARTIFACTS/search-keynav-steps.txt"
}

# The overview open on an empty search, the pointer parked off the
# results.
sk_open() {
    xdotool mousemove --window "$WID" $((WIDTH - 40)) $((HEIGHT - 200))
    xdotool key Super_L
    cstate '.overview_open and .overview_progress == 1' "overview open" 10 ||
        fail G-SEARCH-KEYNAV "overview did not open"
    sleep 1
}

search_keynav_proof() {
    : >"$ARTIFACTS/search-keynav-pixels.txt"
    : >"$ARTIFACTS/search-keynav-steps.txt"
    sk_open
    xdotool type --delay 40 "report"
    cstate '.overview_search' "search view" 10 || fail G-SEARCH-KEYNAV "typing did not start a search"
    sk_observe typed
    sk_order="$(sk_tiles "$ARTIFACTS/a11y-keynav-typed.json" | tr '\n' ',' | sed 's/,$//')"
    sk_first="$(echo "$sk_order" | cut -d, -f1)"
    sk_second="$(echo "$sk_order" | cut -d, -f2)"
    sk_third="$(echo "$sk_order" | cut -d, -f3)"
    [ -n "$sk_third" ] || fail G-SEARCH-KEYNAV "the query listed $sk_order, not three apps"
    # Typing: the entry keeps the keys; the first result alone is selected.
    case "$SK_FOCUS" in
        *"Report Keynav"* | *"Quarterly Report"* | -)
            fail G-SEARCH-KEYNAV "typing left the keys on $SK_FOCUS, not the search entry" ;;
    esac
    sk_entry="$SK_FOCUS"
    [ "$SK_LIT" = "${sk_first##* }" ] ||
        fail G-SEARCH-KEYNAV "typing painted [$SK_LIT] highlighted; want the first result (${sk_first##* }) alone"
    sk_typed_selected="$SK_SELECTED"

    # Right at the end of the text moves from the default to the next tile.
    xdotool key Right
    sk_observe right
    [ "$SK_FOCUS" = "push button:$sk_second" ] || [ "$SK_FOCUS" = "button:$sk_second" ] ||
        fail G-SEARCH-KEYNAV "Right from the entry focused $SK_FOCUS; want $sk_second"
    [ "$SK_LIT" = "${sk_second##* }" ] ||
        fail G-SEARCH-KEYNAV "after Right [$SK_LIT] are highlighted; want $sk_second alone"
    [ -z "$SK_SELECTED" ] ||
        fail G-SEARCH-KEYNAV "after Right the default stayed selected ($SK_SELECTED) beside the focused result"
    xdotool key Right
    sk_observe right2
    [ "${SK_FOCUS#*:}" = "$sk_third" ] || fail G-SEARCH-KEYNAV "Right focused $SK_FOCUS; want $sk_third"
    [ "$SK_LIT" = "${sk_third##* }" ] ||
        fail G-SEARCH-KEYNAV "after a second Right [$SK_LIT] are highlighted; want $sk_third alone"
    # Right past the row's end goes nowhere (St does not wrap arrows).
    xdotool key Right
    sk_observe right3
    [ "${SK_FOCUS#*:}" = "$sk_third" ] || fail G-SEARCH-KEYNAV "Right past the row's end focused $SK_FOCUS"
    xdotool key Left
    sk_observe left
    [ "${SK_FOCUS#*:}" = "$sk_second" ] || fail G-SEARCH-KEYNAV "Left focused $SK_FOCUS; want $sk_second"
    [ "$SK_LIT" = "${sk_second##* }" ] ||
        fail G-SEARCH-KEYNAV "after Left [$SK_LIT] are highlighted; want $sk_second alone"
    # St exposes the default's :selected as the accessible SELECTED state.
    [ "$sk_typed_selected" = "$sk_first" ] ||
        fail G-SEARCH-KEYNAV "typing selected [$sk_typed_selected] for assistive technology; want the first result ($sk_first) alone"
    # Down leaves the app row for the provider's section; Up comes back.
    xdotool key Down
    sk_observe down
    case "$SK_FOCUS" in
        *":Quarterly Report.odt" | *":Tuna Probe") ;;
        *) fail G-SEARCH-KEYNAV "Down from the app row focused $SK_FOCUS; want the provider's section" ;;
    esac
    [ -z "$SK_LIT" ] || fail G-SEARCH-KEYNAV "with the provider's result focused [$SK_LIT] stayed highlighted"
    sk_down="$SK_FOCUS"
    xdotool key Up
    sk_observe up
    case "$SK_FOCUS" in
        *":Report Keynav"*) ;;
        *) fail G-SEARCH-KEYNAV "Up from $sk_down focused $SK_FOCUS; want the app row" ;;
    esac
    [ "$SK_LIT" = "${SK_FOCUS##* }" ] ||
        fail G-SEARCH-KEYNAV "after Up [$SK_LIT] are highlighted; want ${SK_FOCUS##* } alone"

    # Typing goes back to the entry, and the default is selected again.
    xdotool type --delay 40 "x"
    cstate '.overview_search' "search view" 5 || fail G-SEARCH-KEYNAV "typing on a result ended the search"
    xdotool key BackSpace
    sk_observe retyped
    [ "$SK_FOCUS" = "$sk_entry" ] ||
        fail G-SEARCH-KEYNAV "typing on a result left the keys on $SK_FOCUS, not the search entry"
    [ "$SK_SELECTED" = "$sk_first" ] && [ "$SK_LIT" = "${sk_first##* }" ] ||
        fail G-SEARCH-KEYNAV "back in the entry selected [$SK_SELECTED] and highlighted [$SK_LIT]; want $sk_first alone"

    # A hovered tile highlights while the pointer is on it, and leaves
    # no highlight behind when the pointer goes.
    sk_ox="$(jq '[.layers[] | select(.namespace == "tuna-shell-overview") | .rect[0]][0]' "$CSTATE")"
    sk_oy="$(jq '[.layers[] | select(.namespace == "tuna-shell-overview") | .rect[1]][0]' "$CSTATE")"
    sk_hover="$(jq -r --arg n "$sk_third" --argjson ox "$sk_ox" --argjson oy "$sk_oy" '[.[] | select(.showing and .name == $n and (.role == "push button" or .role == "button"))][0].bounds | "\((.[0] + .[2] / 2 + $ox) | floor) \((.[1] + .[3] / 2 + $oy) | floor)"' "$ARTIFACTS/a11y-keynav-retyped.json")"
    read -r sk_hover_x sk_hover_y <<EOF
$sk_hover
EOF
    xdotool mousemove --window "$WID" "$sk_hover_x" "$sk_hover_y"
    sleep 0.5
    sk_observe hover
    [ "$SK_SELECTED" = "$sk_first" ] ||
        fail G-SEARCH-KEYNAV "hovering $sk_third moved the selection to [$SK_SELECTED]"
    xdotool mousemove --window "$WID" $((WIDTH - 40)) $((HEIGHT - 200))
    sleep 0.5
    sk_observe unhover
    [ "$SK_LIT" = "${sk_first##* }" ] ||
        fail G-SEARCH-KEYNAV "after the pointer left $sk_third [$SK_LIT] are highlighted; want $sk_first alone"
    [ "$SK_FOCUS" = "$sk_entry" ] ||
        fail G-SEARCH-KEYNAV "hovering took the keys from the entry to $SK_FOCUS"

    # Enter activates the focused result: Right, Right, Enter launches
    # the third app and closes the overview.
    xdotool key Right Right
    sk_observe enter-target
    [ "${SK_FOCUS#*:}" = "$sk_third" ] || fail G-SEARCH-KEYNAV "Right, Right focused $SK_FOCUS; want $sk_third"
    xdotool key Return
    sk_end=$(($(date +%s) + 10))
    until [ -s "$SK_MARKER" ] || [ "$(date +%s)" -gt "$sk_end" ]; do sleep 0.2; done
    [ "$(cat "$SK_MARKER" 2>/dev/null)" = "${sk_third##* }" ] ||
        fail G-SEARCH-KEYNAV "Enter on $sk_third launched [$(cat "$SK_MARKER" 2>/dev/null)]"
    cstate '(.overview_open | not)' "closed" 10 || fail G-SEARCH-KEYNAV "the overview stayed open after Enter"

    # Escape clears the search and keeps the overview; a second closes it.
    sleep 1
    sk_open
    xdotool type --delay 40 "report"
    cstate '.overview_search' "search view" 10 || fail G-SEARCH-KEYNAV "typing did not start a search"
    sk_dump "$ARTIFACTS/a11y-keynav-escape.json" || fail G-SEARCH-KEYNAV "results never settled (escape)"
    xdotool key Escape
    cstate '.overview_open and (.overview_search | not)' "search cleared" 5 ||
        fail G-SEARCH-KEYNAV "Escape did not clear the search and keep the overview open"
    sleep 0.5
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-keynav-cleared.json" 20 ||
        fail G-SEARCH-KEYNAV "accessibility dump failed"
    if jq -e 'any(.[]; .showing and (.name | startswith("Report Keynav")))' "$ARTIFACTS/a11y-keynav-cleared.json" >/dev/null; then
        fail G-SEARCH-KEYNAV "Escape left the results showing"
    fi
    xdotool key Escape
    cstate '(.overview_open | not)' "closed" 5 || fail G-SEARCH-KEYNAV "a second Escape did not close the overview"
    pass G-SEARCH-KEYNAV "typing keeps the keys in the entry with the first result alone selected (accessible SELECTED) and highlighted; Right, Left, Down and Up move the focus, and the one highlight, through the results; typing returns to the entry; hover leaves no highlight; Enter launches the focused result; Escape clears, then closes"
}
