# Sourced by scripts/tuna-gtk-shell-proof.
#
# GNOME's welcome dialog (#1196): gnome-shell js/ui/welcomeDialog.js,
# opened by main.js _handleShowWelcomeScreen at startup when
# org.gnome.shell welcome-dialog-last-shown-version predates 40.beta.
# The dialog only exists at startup, so every case restarts the shell
# under the compositor's supervision, as G-A11Y-MENU-RESTART does.
#
#   G-WELCOME-DIALOG   a fresh session shows "Welcome to <OS>" with Take Tour
#                      and Skip, records the shell's version, holds the keyboard over the
#                      overview a login opens (Take Tour focused; Tab, Up and
#                      Down move between it and Skip), and Escape is Skip: the
#                      overview stays open (#2530)
#   G-WELCOME-ONCE     a recorded version is never shown again; a version
#                      before 40.beta is, and 40.0 is not
#   G-WELCOME-SETUP    while Tuna Setup has a window (#3983), or GNOME Initial
#                      Setup owns its bus name (#3585), the welcome waits,
#                      unrecorded, with the startup overview closed; it opens
#                      once the window or the name is gone
#   G-WELCOME-TOUR     Return on Take Tour starts the Tuna Tour, not an installed
#                      gnome-tour, and the dialog leaves the screen for it
#   G-TUNA-TOUR        the Tuna Tour goes on by keyboard through the desktop
#                      part, then offers Scrolling and Mosaic one at a time;
#                      each starts only when taken, and End Tour goes back to
#                      the layout, closes the practice windows and brings the
#                      dialog back as an ordinary window
#   G-WELCOME-OFFERS   the welcome offers only the tour, even with Settings,
#                      Agents, omp and flatpak installed and no agent chosen:
#                      accounts and AI setup are GNOME Initial Setup's (#3057);
#                      Skip closes it, runs nothing and leaves default-agent
#                      empty
#   G-WELCOME-NO-TOUR  without gnome-tour the dialog still opens, records
#                      the version, and Take Tour starts the Tuna Tour; the
#                      dialog is back after it
#   G-WELCOME-LARGE-TEXT
#                      a shell started with Large Text on (text scaling 1.25)
#                      draws the title, the description and both buttons
#                      taller than one started at 1.0 (#3590)
#   G-SHELL-RESTART-IN-PLACE  Alt+F2 `r` (GNOME's internal restart, which
#                      GNOME on Wayland refuses) restarts the shell under the
#                      same compositor at once, without spending the crash
#                      budget, and its panel comes back

WELCOME_KEY="welcome-dialog-last-shown-version"
WELCOME_RESTARTS=0

welcome_key() {
    gsettings get org.gnome.shell "$WELCOME_KEY"
}

# Restart the shell and wait until the new one has mapped its panel.
welcome_restart() {
    old_shell="$(a11y_shell_pid)" || fail "$1" "expected exactly one owned shell"
    kill -TERM "$old_shell"
    end=$(($(date +%s) + 20))
    while :; do
        new_shell="$(a11y_shell_pid || true)"
        [ -n "$new_shell" ] && [ "$new_shell" != "$old_shell" ] && break
        [ "$(date +%s)" -le "$end" ] || fail "$1" "the supervisor did not restart the shell"
        sleep 0.2
    done
    WELCOME_RESTARTS=$((WELCOME_RESTARTS + 1))
    cstate '.layers | any(.namespace == "tuna-panel")' "restarted panel" 20 ||
        fail "$1" "the restarted shell never mapped its panel"
    # The dialog opens from an idle callback right after the panel.
    sleep 3
}

welcome_layer_is() {
    cstate ".layers | any(.namespace == \"tuna-welcome\") == $1" "welcome dialog $1" "${2:-10}"
}

welcome_dump() {
    "$PY" "$ROOT/scripts/lib/tuna-a11y-dump.py" tuna-shell-gtk "$ARTIFACTS/a11y-welcome-$1.json" 20 ${2:+--press "$2"}
}

# Wait until the accessibility tree has (true) or lacks (false) an offer: by
# default the tour, which the dialog shows both modal and set aside.
welcome_offered() {
    a11y_until "$ARTIFACTS/a11y-welcome-offered.json" \
        "any(.[]; .name == \"${2:-Take Tour}\" and .showing) == $1" 10
}

# Press KEY on the real keyboard: BUTTON alone of the two then has the focus.
welcome_key_focuses() {
    xdotool key "$1"
    a11y_until "$ARTIFACTS/a11y-welcome-key.json" \
        "[.[] | select(.showing and .focused and (.name == \"Take Tour\" or .name == \"Skip\")) | .name] == [\"$2\"]" 10 ||
        fail G-WELCOME-DIALOG "$1 did not move the focus to $2"
}

# Wait for the offer stub NAME to have been run with exactly ARGS.
welcome_ran() {
    end=$(($(date +%s) + 10))
    until [ "$(cat "$ARTIFACTS/$1-launched" 2>/dev/null)" = "$2" ]; do
        [ "$(date +%s)" -le "$end" ] || return 1
        sleep 0.2
    done
}

# The dialog of the shell just started at text scale $1: its tree and
# screenshot.
welcome_at_scale() {
    [ "$(gsettings get org.gnome.desktop.interface text-scaling-factor)" = "$1" ] ||
        fail G-WELCOME-LARGE-TEXT "the text scale is not $1"
    welcome_dump "scale-$1" || fail G-WELCOME-LARGE-TEXT "accessibility dump failed at text scale $1"
    scrot -o "$ARTIFACTS/welcome-scale-$1.png" >/dev/null
}

# TITLE, the description and the buttons as [{name, normal, large}] heights.
# A button and its label share a name: the taller of the two counts.
welcome_heights() {
    jq -cn --arg title "$1" --slurpfile normal "$2" --slurpfile large "$3" \
        'def height($n): [.[] | select(.showing and .name == $n and .bounds != null) | .bounds[3]] | max;
         [$title, "Start with the tour, or skip it", "Take Tour", "Skip"] |
         map(. as $n | {name: $n, normal: ($normal[0] | height($n)), large: ($large[0] | height($n))})'
}

welcome_all_taller() {
    printf '%s\n' "$1" |
        jq -e 'length == 4 and all(.[]; .normal != null and .normal > 0 and .large != null and .large > .normal)' >/dev/null
}

# Restart the shell with the overview open over the setup assistant NAME, as
# at a first login with the key at 3.38: the overview closes and the welcome
# waits, unrecorded.
welcome_restart_to_setup() {
    xdotool key Super_L
    cstate '.overview_open' "overview before the restart" 10 ||
        fail G-WELCOME-SETUP "Super did not open the overview"
    welcome_restart G-WELCOME-SETUP
    welcome_layer_is false 5 || fail G-WELCOME-SETUP "the welcome opened over $1"
    cstate '.overview_open | not' "overview closed for $1" 10 ||
        fail G-WELCOME-SETUP "$1 was left behind the overview"
    [ "$(welcome_key)" = "'3.38'" ] || fail G-WELCOME-SETUP "a waiting welcome recorded $(welcome_key)"
}

# G-WELCOME-NO-TOUR's restart gave the dialog at 1.0: this one is the
# fifth and last the supervisor's crash budget allows (RestartPolicy).
welcome_large_text_gate() {
    welcome_shown="$(welcome_key)"
    tuna_gsettings_set org.gnome.desktop.interface text-scaling-factor 1.25
    # The same restart is G-WELCOME-SETUP's for GNOME Initial Setup: a
    # stand-in owns its bus name.
    tuna_gsettings_set org.gnome.shell "$WELCOME_KEY" "'3.38'"
    "$PY" -c 'from gi.repository import Gio, GLib
Gio.bus_own_name(Gio.BusType.SESSION, "org.gnome.InitialSetup", 0, None,
                 lambda *_: print("owned", flush=True), None)
GLib.MainLoop().run()' >"$ARTIFACTS/initial-setup-stub" &
    setup_stub=$!
    end=$(($(date +%s) + 10))
    until grep -q owned "$ARTIFACTS/initial-setup-stub"; do
        [ "$(date +%s)" -le "$end" ] || fail G-WELCOME-SETUP "the stand-in never owned the name"
        sleep 0.2
    done
    welcome_restart_to_setup "GNOME Initial Setup"
    kill "$setup_stub"
    wait "$setup_stub" 2>/dev/null || true
    pass G-WELCOME-SETUP "the welcome waits for Tuna Setup's window and for GNOME Initial Setup's name to go, unrecorded and with the overview closed"
    welcome_layer_is true 10 || fail G-WELCOME-LARGE-TEXT "no dialog at text scale 1.25"
    welcome_at_scale 1.25
    heights="$(welcome_heights "$1" "$ARTIFACTS/a11y-welcome-scale-1.0.json" "$ARTIFACTS/a11y-welcome-scale-1.25.json")" ||
        fail G-WELCOME-LARGE-TEXT "could not read the heights"
    welcome_all_taller "$heights" ||
        fail G-WELCOME-LARGE-TEXT "not all taller at text scale 1.25: $heights"
    welcome_dump scale-skip "Skip" || fail G-WELCOME-LARGE-TEXT "could not press Skip"
    welcome_offered false || fail G-WELCOME-LARGE-TEXT "Skip did not close the dialog"
    tuna_gsettings_set org.gnome.desktop.interface text-scaling-factor 1.0
    tuna_gsettings_set org.gnome.shell "$WELCOME_KEY" "$welcome_shown"
    pass G-WELCOME-LARGE-TEXT "a shell started at text scale 1.25 draws the welcome's title, description and buttons taller than at 1.0: $heights"
}

# The tour's card, on GATE's behalf, says PROGRESS and asks for ASK.
tuna_tour_at() {
    a11y_until "$ARTIFACTS/a11y-tuna-tour.json" \
        "any(.[]; .showing and .name == \"Tuna Tour\") and any(.[]; .showing and .name == \"$2\") and
            any(.[]; .showing and (.name | startswith(\"$3\")))" 15 ||
        fail "$1" "the card does not say '$2' and ask to '$3'"
    cstate '([.layers[] | select(.namespace == "tuna-layout-tour")] | length) == 1' "one tour card" ||
        fail "$1" "there is not one tour card at '$2'"
}

# The whole tour's next layout, offered after the part before it. NAME is
# the layout's tour title, BUTTON the accessible name that takes it.
tuna_tour_offer() {
    a11y_until "$ARTIFACTS/a11y-tuna-tour-offer.json" \
        "any(.[]; .showing and .name == \"$2\") and any(.[]; .showing and .name == \"$3\")" 15 ||
        fail "$1" "the card does not offer '$2' with '$3'"
    cstate '([.layers[] | select(.namespace == "tuna-layout-tour")] | length) == 1' "one tour card" ||
        fail "$1" "there is not one tour card offering '$2'"
}
tuna_tour_scrolling() {
    cstate '.session_mode == "scroll" and (.windows | length) >= 2' "Scrolling part" && return 0
    tour_saw="layout-mode $(gsettings get org.tuna.shell.wm layout-mode)"
    tour_saw="$tour_saw, $(jq -r '"session_mode \(.session_mode), active workspace \(.active_workspace)"' "$CSTATE")"
    tour_saw="$tour_saw, windows $(jq -c '[.windows[] | {id, app_id, workspace}]' "$CSTATE")"
    tour_saw="$tour_saw, card: $(jq -r '[.[] | select(.showing) | .name | select(test("practice windows|open windows"))] | join(" ")' "$ARTIFACTS/a11y-tuna-tour.json")"
    notify_fail G-TUNA-TOUR "the Scrolling part did not turn Scrolling on and open its practice windows: $tour_saw"
}

# The tour Take Tour just started, at its first step.
tuna_tour_proof() {
    tour_layout="$(gsettings get org.tuna.shell.wm layout-mode)"
    tour_places="$(jq -c '[.windows[] | {id, workspace}] | sort_by(.id)' "$CSTATE")"
    scrot -o "$ARTIFACTS/tuna-tour-desktop.png" >/dev/null
    xdotool key Super_L
    tuna_tour_at G-TUNA-TOUR "Part 1 of 3: Desktop, step 2 of 4" "Show all your apps: Super+A"
    xdotool key super+a
    tuna_tour_at G-TUNA-TOUR "Part 1 of 3: Desktop, step 3 of 4" "Look at your notifications and calendar, then close them: Super+V"
    scrot -o "$ARTIFACTS/tuna-tour-apps.png" >/dev/null
    xdotool key super+a
    cstate '.overview_open | not' "overview closed for the tour" ||
        fail G-TUNA-TOUR "Super+A did not close the overview"
    xdotool key super+v
    # Open, it is still the step's.
    a11y_until "$ARTIFACTS/a11y-tuna-tour-calendar.json" 'any(.[]; .showing and .name == "No Notifications")' ||
        fail G-TUNA-TOUR "Super+V did not open the notification list"
    tuna_tour_at G-TUNA-TOUR "Part 1 of 3: Desktop, step 3 of 4" "Look at your notifications"
    xdotool key super+v
    tuna_tour_at G-TUNA-TOUR "Part 1 of 3: Desktop, step 4 of 4" "Look at Quick Settings, where Window Layout is, then close it: Super+S"
    xdotool key super+s
    a11y_until "$ARTIFACTS/a11y-tuna-tour-qs.json" 'any(.[]; .showing and .name == "Window Layout")' ||
        fail G-TUNA-TOUR "Super+S did not open Quick Settings"
    xdotool key super+s
    tuna_tour_offer G-TUNA-TOUR "Scrolling Tour" "Start the Scrolling Tour"
    scrot -o "$ARTIFACTS/tuna-tour-scrolling-offer.png" >/dev/null
    welcome_dump tour-scrolling-offer "Start the Scrolling Tour" ||
        fail G-TUNA-TOUR "could not take the Scrolling part"
    tuna_tour_at G-TUNA-TOUR "Part 2 of 3: Scrolling, step 1 of 12" "Open a window: Super+Enter"
    tuna_tour_scrolling
    tuna_tour_windows="$(jq '.windows | length' "$CSTATE")"
    xdotool key super+Return
    tuna_tour_at G-TUNA-TOUR "Part 2 of 3: Scrolling, step 2 of 12" "Focus the column"
    cstate "(.windows | length) == $((tuna_tour_windows + 1))" "third practice window in the tour" ||
        fail G-TUNA-TOUR "Super+Return did not open a practice window"
    scrot -o "$ARTIFACTS/tuna-tour-scrolling.png" >/dev/null
    welcome_dump tour-part "Skip This Part" || fail G-TUNA-TOUR "could not press Skip This Part"
    tuna_tour_offer G-TUNA-TOUR "Mosaic Tour" "Start the Mosaic Tour"
    scrot -o "$ARTIFACTS/tuna-tour-mosaic-offer.png" >/dev/null
    welcome_dump tour-mosaic-offer "Start the Mosaic Tour" ||
        fail G-TUNA-TOUR "could not take the Mosaic part"
    tuna_tour_at G-TUNA-TOUR "Part 3 of 3: Mosaic, step 1 of 5" "Open a window and watch the windows arrange"
    cstate '.mosaic.active' "Mosaic part" || fail G-TUNA-TOUR "the Mosaic part did not turn Mosaic on"
    a11y_until "$ARTIFACTS/a11y-tuna-tour-last.json" 'all(.[]; .showing and .name == "Skip This Part" | not)' ||
        fail G-TUNA-TOUR "the last part has a part to skip to"
    scrot -o "$ARTIFACTS/tuna-tour-mosaic.png" >/dev/null
    welcome_dump tour-end "End Tour" || fail G-TUNA-TOUR "could not press End Tour"
    # The practice windows go, and the welcome dialog is the one more window.
    cstate "all(.layers[]; .namespace != \"tuna-layout-tour\") and
        ([.windows[] | {id, workspace}] | ($tour_places - .) == [] and length == ($tour_places | length) + 1)" "tour over" ||
        fail G-TUNA-TOUR "End Tour did not close the card and the practice windows"
    welcome_offered true || fail G-TUNA-TOUR "the welcome did not come back after the tour"
    [ "$(gsettings get org.tuna.shell.wm layout-mode)" = "$tour_layout" ] ||
        fail G-TUNA-TOUR "the layout is not back at $tour_layout"
    pass G-TUNA-TOUR "one card goes on by keyboard through the desktop part; Scrolling and Mosaic start only when their offers are taken, and End Tour closes the practice windows, goes back to $tour_layout and brings the welcome dialog back"
}

welcome_proof() {
    cstate '.active_workspace != null and .locked == false' "welcome desktop ready" ||
        fail G-WELCOME-DIALOG "desktop never became ready"
    tour_marker="$ARTIFACTS/tour-launched"
    # The fresh session: the key's default is the oldest version, gnome-tour
    # is installed (tour-share), and the dialog is already up.
    welcome_layer_is true 20 || fail G-WELCOME-DIALOG "a fresh session did not open the welcome dialog"
    cstate '.overview_open' "startup overview" || fail G-WELCOME-DIALOG "the session did not start in the overview"
    a11y_until "$ARTIFACTS/a11y-welcome-fresh.json" \
        'any(.[]; .name == "Take Tour" and .showing and .focused)' 20 ||
        fail G-WELCOME-DIALOG "Take Tour does not have the focus at session startup"
    os_title="Welcome to $(sed -n 's/^PRETTY_NAME=//p' /etc/os-release | head -1 | tr -d "\"'")"
    showing "$ARTIFACTS/a11y-welcome-fresh.json" "$os_title" ||
        fail G-WELCOME-DIALOG "no '$os_title' title"
    showing "$ARTIFACTS/a11y-welcome-fresh.json" "Start with the tour, or skip it" ||
        fail G-WELCOME-DIALOG "no description"
    for offer in "Take Tour" "Skip"; do
        showing "$ARTIFACTS/a11y-welcome-fresh.json" "$offer" ||
            fail G-WELCOME-DIALOG "no '$offer' button"
    done
    for offer in "Connect Your Accounts" "Set Up an AI Agent"; do
        showing "$ARTIFACTS/a11y-welcome-fresh.json" "$offer" &&
            fail G-WELCOME-OFFERS "the welcome offers '$offer', which Initial Setup does"
    done
    [ "$(welcome_key)" = "'51.0'" ] ||
        fail G-WELCOME-DIALOG "the key is $(welcome_key), not the shell's version '51.0'"
    [ ! -e "$tour_marker" ] || fail G-WELCOME-DIALOG "the tour launched before it was asked for"
    # Tab, Up and Down move the focus between the two buttons (#3584): the
    # dialog has the keyboard, not a window that mapped after it.
    welcome_key_focuses Tab Skip
    welcome_key_focuses Up "Take Tour"
    welcome_key_focuses Down Skip
    # Escape is the Skip button (addButton key: Clutter.KEY_Escape).
    xdotool key Escape
    welcome_layer_is false || fail G-WELCOME-DIALOG "Escape did not close the dialog"
    cstate '.overview_open' "overview after the dialog" 2 ||
        fail G-WELCOME-DIALOG "Escape closed the overview under the dialog"
    [ ! -e "$tour_marker" ] || fail G-WELCOME-DIALOG "Escape launched the tour"
    [ "$(gsettings get org.tuna.shell default-agent)" = "''" ] ||
        fail G-WELCOME-DIALOG "skipping chose an agent"
    for stub in gnome-control-center flatpak omp; do
        [ ! -e "$ARTIFACTS/$stub-launched" ] || fail G-WELCOME-DIALOG "$stub ran without being asked"
    done
    pass G-WELCOME-DIALOG "a fresh session shows the welcome dialog with the OS name, the tour and Skip, records version 51.0, focuses Take Tour over the startup overview, and Escape skips it and leaves the overview open"
    # The keyboard is the overview's again; the other cases use the desktop.
    xdotool key Escape
    cstate '.overview_open | not' "desktop after the overview" 10 ||
        fail G-WELCOME-DIALOG "Escape did not close the overview once the dialog was gone"

    # The recorded version keeps it away across a restart.
    welcome_restart G-WELCOME-ONCE
    welcome_layer_is false 5 || fail G-WELCOME-ONCE "the dialog came back for a recorded version"
    # 40.0 is after 40.beta: not due. Anything before it is.
    tuna_gsettings_set org.gnome.shell "$WELCOME_KEY" "'40.0'"
    welcome_restart G-WELCOME-ONCE
    welcome_layer_is false 5 || fail G-WELCOME-ONCE "40.0 showed the dialog"
    [ "$(welcome_key)" = "'40.0'" ] || fail G-WELCOME-ONCE "a not-due session rewrote the key to $(welcome_key)"
    tuna_gsettings_set org.gnome.shell "$WELCOME_KEY" "'3.38'"

    # A setup assistant goes first: Tuna Setup (#3983) here, GNOME Initial
    # Setup in welcome_large_text_gate, as each needs a restart with the
    # overview open and the crash budget has none to spare. Tuna Setup takes no
    # bus name: its stand-in is only a window with its app id.
    TUNA_TEST_APP_ID=org.tunaos.Setup WAYLAND_DISPLAY="$SOCKET_NAME" \
        "$PY" "$ROOT/scripts/lib/tuna-test-window.py" "Tuna Setup" >"$ARTIFACTS/setup-stub-tuna.log" 2>&1 &
    setup_stub=$!
    cstate '.windows | any(.app_id == "org.tunaos.Setup")' "Tuna Setup's stand-in" 10 ||
        fail G-WELCOME-SETUP "the stand-in never opened its window"
    welcome_restart_to_setup "Tuna Setup"
    kill "$setup_stub"
    wait "$setup_stub" 2>/dev/null || true
    welcome_layer_is true 10 || fail G-WELCOME-ONCE "3.38 predates 40.beta but did not show the dialog"
    [ "$(welcome_key)" = "'51.0'" ] || fail G-WELCOME-ONCE "the key is $(welcome_key) after showing"
    pass G-WELCOME-ONCE "a recorded version stays quiet across restarts; 40.0 is not due and is left alone; 3.38 predates 40.beta, shows it and records 51.0"

    # Take Tour (this dialog is still up from the 3.38 session).
    # By Return on the focused button, as a keyboard user does (#3584).
    a11y_until "$ARTIFACTS/a11y-welcome-return.json" \
        'any(.[]; .name == "Take Tour" and .showing and .focused)' 10 ||
        fail G-WELCOME-TOUR "Take Tour does not have the focus"
    xdotool key Return
    tuna_tour_at G-WELCOME-TOUR "Part 1 of 3: Desktop, step 1 of 4" "Open the overview, where you see your windows and search: Super;"
    [ ! -e "$tour_marker" ] || fail G-WELCOME-TOUR "gnome-tour was launched"
    welcome_layer_is false || fail G-WELCOME-TOUR "a layer surface still covers the windows"
    welcome_offered false || fail G-WELCOME-TOUR "the dialog stayed over the tour"
    pass G-WELCOME-TOUR "Take Tour starts the Tuna Tour, not gnome-tour, and the dialog leaves the screen for it"
    tuna_tour_proof

    welcome_offered true || fail G-WELCOME-OFFERS "the tour is not offered once it ended"
    welcome_offered false "Connect Your Accounts" ||
        fail G-WELCOME-OFFERS "the welcome offers online accounts"
    welcome_offered false "Set Up an AI Agent" ||
        fail G-WELCOME-OFFERS "the welcome offers an AI agent with Agents, omp and flatpak present"
    welcome_dump skip "Skip" || fail G-WELCOME-OFFERS "could not press Skip"
    welcome_offered false || fail G-WELCOME-OFFERS "Skip did not close the dialog"
    for stub in gnome-control-center flatpak omp; do
        [ ! -e "$ARTIFACTS/$stub-launched" ] || fail G-WELCOME-OFFERS "$stub ran without being asked"
    done
    [ "$(gsettings get org.tuna.shell default-agent)" = "''" ] ||
        fail G-WELCOME-OFFERS "the welcome chose an agent"
    pass G-WELCOME-OFFERS "with Settings, Agents, omp and flatpak present the welcome offers only the tour, Skip closes it, nothing else runs and default-agent stays empty"

    # GNOME's dialog needs gnome-tour; Tuna's does not.
    rm -f "$tour_marker" "$ARTIFACTS/tour-share/applications/org.gnome.Tour.desktop"
    tuna_gsettings_reset org.gnome.shell "$WELCOME_KEY"
    welcome_restart G-WELCOME-NO-TOUR
    welcome_layer_is true 10 || fail G-WELCOME-NO-TOUR "no dialog without gnome-tour"
    [ "$(welcome_key)" = "'51.0'" ] ||
        fail G-WELCOME-NO-TOUR "the version was not recorded without gnome-tour: $(welcome_key)"
    welcome_at_scale 1.0
    welcome_dump no-tour "Take Tour" || fail G-WELCOME-NO-TOUR "could not press Take Tour"
    tuna_tour_at G-WELCOME-NO-TOUR "Part 1 of 3: Desktop, step 1 of 4" "Open the overview"
    welcome_dump no-tour-end "End Tour" || fail G-WELCOME-NO-TOUR "could not end the tour"
    welcome_offered true || fail G-WELCOME-NO-TOUR "the dialog did not come back after the tour"
    welcome_dump no-tour-skip "Skip" || fail G-WELCOME-NO-TOUR "could not press Skip"
    welcome_offered false || fail G-WELCOME-NO-TOUR "Skip did not close the dialog"
    pass G-WELCOME-NO-TOUR "without gnome-tour the dialog still opens and records the version, Take Tour starts the Tuna Tour, and the dialog comes back after it"

    welcome_large_text_gate "$os_title"

    # Restart in place: past the supervisor's 10 s uptime guard, Alt+F2 r.
    sleep 11
    old_shell="$(a11y_shell_pid)" || fail G-SHELL-RESTART-IN-PLACE "expected exactly one owned shell"
    budget_used="$(jq '.shell.restarts_used' "$CSTATE")"
    xdotool key alt+F2
    sleep 1.5
    xdotool type --delay 30 r
    xdotool key Return
    end=$(($(date +%s) + 10))
    while :; do
        new_shell="$(a11y_shell_pid || true)"
        [ -n "$new_shell" ] && [ "$new_shell" != "$old_shell" ] && break
        [ "$(date +%s)" -le "$end" ] ||
            fail G-SHELL-RESTART-IN-PLACE "Alt+F2 r did not restart the shell within 10 s"
        sleep 0.2
    done
    WELCOME_RESTARTS=$((WELCOME_RESTARTS + 1))
    kill -0 "$COMPOSITOR_PID" 2>/dev/null ||
        fail G-SHELL-RESTART-IN-PLACE "the compositor did not survive the shell's restart"
    grep -q "restarting in place (Alt+F2 r)" "$LOG" ||
        fail G-SHELL-RESTART-IN-PLACE "the shell did not log a requested restart"
    cstate '.layers | any(.namespace == "tuna-panel")' "panel after the restart in place" 20 ||
        fail G-SHELL-RESTART-IN-PLACE "the restarted shell never mapped its panel"
    cstate ".shell.restarts_used == $budget_used" "crash budget untouched" 5 ||
        fail G-SHELL-RESTART-IN-PLACE "the requested restart spent the crash budget ($budget_used before)"
    pass G-SHELL-RESTART-IN-PLACE "Alt+F2 r restarted the shell ($old_shell -> $new_shell) under the same compositor, with its panel back and the crash budget still at $budget_used"

    grep -q panicked "$LOG" && fail G-NOPANIC "panic in nested log"
    welcome_exits="$(grep -c ShellExited "$LOG" || true)"
    [ "$welcome_exits" = "$WELCOME_RESTARTS" ] ||
        fail G-SHELL-STABLE "the shell exited $welcome_exits time(s); the proof restarted it $WELCOME_RESTARTS"
    pass G-SHELL-STABLE "the shell exited only for the $WELCOME_RESTARTS deliberate restarts"
}
