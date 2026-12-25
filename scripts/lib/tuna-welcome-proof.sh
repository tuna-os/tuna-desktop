# Sourced by scripts/tuna-gtk-shell-proof.
#
# GNOME's welcome dialog (#1196): gnome-shell js/ui/welcomeDialog.js,
# opened by main.js _handleShowWelcomeScreen at startup when
# org.gnome.shell welcome-dialog-last-shown-version predates 40.beta.
# The dialog only exists at startup, so every case restarts the shell
# under the compositor's supervision, as G-A11Y-MENU-RESTART does.
#
#   G-WELCOME-DIALOG   a fresh session with everything to offer shows
#                      "Welcome to <OS>" with Take Tour, Connect Your
#                      Accounts, Set Up an AI Agent and Skip (#3057), records
#                      the shell's version, holds the keyboard over the
#                      overview a login opens (Take Tour focused), and Escape
#                      is Skip: the overview stays open (#2530)
#   G-WELCOME-ONCE     a recorded version is never shown again; a version
#                      before 40.beta is, and 40.0 is not
#   G-WELCOME-TOUR     Take Tour launches gnome-tour and sets the dialog
#                      aside as an ordinary window (no layer surface), its
#                      other offers still there
#   G-WELCOME-OFFERS   the accounts offer opens Settings > Online Accounts,
#                      whose window a pointer click reaches; the agent offer
#                      runs `agents --setup`; the welcome chooses no agent;
#                      choosing one takes the agent offer off the open
#                      window; Skip closes the dialog
#   G-WELCOME-NO-TOUR  without gnome-tour the dialog still opens, records
#                      the version, and Take Tour starts the Scrolling tour;
#                      the dialog is off screen for the tour and then back
#   G-WELCOME-LATE-AGENT  Agents listed for preinstall but not installed yet
#                      (#3101): no agent offer until it appears, then one in
#                      a window of its own, not made again after Skip or a
#                      restart, and default-agent stays empty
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
# default the accounts one, which the dialog shows both modal and set aside.
welcome_offered() {
    a11y_until "$ARTIFACTS/a11y-welcome-offered.json" \
        "any(.[]; .name == \"${2:-Connect Your Accounts}\" and .showing) == $1" 10
}

# Wait for the offer stub NAME to have been run with exactly ARGS.
welcome_ran() {
    end=$(($(date +%s) + 10))
    until [ "$(cat "$ARTIFACTS/$1-launched" 2>/dev/null)" = "$2" ]; do
        [ "$(date +%s)" -le "$end" ] || return 1
        sleep 0.2
    done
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
    showing "$ARTIFACTS/a11y-welcome-fresh.json" "Start with any of these, or skip them all" ||
        fail G-WELCOME-DIALOG "no description"
    for offer in "Take Tour" "Connect Your Accounts" "Set Up an AI Agent" "Skip"; do
        showing "$ARTIFACTS/a11y-welcome-fresh.json" "$offer" ||
            fail G-WELCOME-DIALOG "no '$offer' button"
    done
    [ "$(welcome_key)" = "'51.0'" ] ||
        fail G-WELCOME-DIALOG "the key is $(welcome_key), not the shell's version '51.0'"
    [ ! -e "$tour_marker" ] || fail G-WELCOME-DIALOG "the tour launched before it was asked for"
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
    pass G-WELCOME-DIALOG "a fresh session shows the welcome dialog with the OS name, the tour, accounts and agent offers and Skip, records version 51.0, focuses Take Tour over the startup overview, and Escape skips it and leaves the overview open"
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
    welcome_restart G-WELCOME-ONCE
    welcome_layer_is true 10 || fail G-WELCOME-ONCE "3.38 predates 40.beta but did not show the dialog"
    [ "$(welcome_key)" = "'51.0'" ] || fail G-WELCOME-ONCE "the key is $(welcome_key) after showing"
    pass G-WELCOME-ONCE "a recorded version stays quiet across restarts; 40.0 is not due and is left alone; 3.38 predates 40.beta, shows it and records 51.0"

    # Take Tour (this dialog is still up from the 3.38 session).
    welcome_dump tour "Take Tour" || fail G-WELCOME-TOUR "could not press Take Tour"
    end=$(($(date +%s) + 10))
    while [ ! -e "$tour_marker" ] && [ "$(date +%s)" -le "$end" ]; do sleep 0.2; done
    [ -e "$tour_marker" ] || fail G-WELCOME-TOUR "gnome-tour was not launched"
    welcome_layer_is false || fail G-WELCOME-TOUR "a layer surface still covers the windows"
    welcome_offered true || fail G-WELCOME-TOUR "the other offers went with the tour"
    pass G-WELCOME-TOUR "Take Tour launches org.gnome.Tour.desktop and leaves the other offers in an ordinary window"

    welcome_dump accounts "Connect Your Accounts" ||
        fail G-WELCOME-OFFERS "could not press Connect Your Accounts"
    welcome_ran gnome-control-center "online-accounts" ||
        fail G-WELCOME-OFFERS "Settings > Online Accounts was not opened"
    settings_window='.windows[] | select(.app_id == "tuna-welcome-settings")'
    cstate "any($settings_window; .rect[2] > 0) and .focused == ([$settings_window | .id][0])" \
        "the Settings window" 20 || fail G-WELCOME-OFFERS "no focused Settings window"
    sleep 1
    settings_xy="$(jq -r "$settings_window | .rect | \"\(.[0] + .[2] / 2 | floor) \(.[1] + .[3] / 2 | floor)\"" "$CSTATE")"
    xdotool mousemove --window "$WID" "${settings_xy% *}" "${settings_xy#* }" click 1
    end=$(($(date +%s) + 10))
    until [ -s "$ARTIFACTS/settings-clicks" ]; do
        [ "$(date +%s)" -le "$end" ] ||
            fail G-WELCOME-OFFERS "a click on the Settings window did not reach it"
        sleep 0.2
    done
    welcome_dump agent "Set Up an AI Agent" || fail G-WELCOME-OFFERS "could not press Set Up an AI Agent"
    welcome_ran flatpak "run org.tunaos.Agents --setup" ||
        fail G-WELCOME-OFFERS "agents --setup was not run"
    [ "$(gsettings get org.tuna.shell default-agent)" = "''" ] ||
        fail G-WELCOME-OFFERS "the welcome chose an agent"
    # As `agents --setup` would: the open window drops the offer.
    welcome_offered true "Set Up an AI Agent" ||
        fail G-WELCOME-OFFERS "the agent offer left before an agent was chosen"
    tuna_gsettings_set org.tuna.shell default-agent "'omp'"
    welcome_offered false "Set Up an AI Agent" ||
        fail G-WELCOME-OFFERS "an agent is chosen and still offered"
    welcome_offered true || fail G-WELCOME-OFFERS "the other offers went with the agent's"
    tuna_gsettings_reset org.tuna.shell default-agent
    welcome_dump skip "Skip" || fail G-WELCOME-OFFERS "could not press Skip"
    welcome_offered false || fail G-WELCOME-OFFERS "Skip did not close the dialog"
    kill "$(cat "$ARTIFACTS/settings-window.pid")" 2>/dev/null || true
    cstate "all(.windows[]; .app_id != \"tuna-welcome-settings\")" "Settings stub closed" ||
        fail G-WELCOME-OFFERS "the Settings stub did not close"
    pass G-WELCOME-OFFERS "after one offer the others stay: Settings opens at online-accounts, its window takes a pointer click, Agents runs with --setup, the welcome leaves default-agent empty, choosing an agent drops its offer, and Skip closes the dialog"

    # No gnome-tour: the Scrolling tour takes its place. Agents is still
    # being preinstalled, for G-WELCOME-LATE-AGENT.
    agents_entry="$ARTIFACTS/tour-share/applications/org.tunaos.Agents.desktop"
    mv "$agents_entry" "$ARTIFACTS/agents.desktop.pending"
    rm -f "$tour_marker" "$ARTIFACTS/tour-share/applications/org.gnome.Tour.desktop"
    tuna_gsettings_reset org.gnome.shell "$WELCOME_KEY"
    welcome_restart G-WELCOME-NO-TOUR
    welcome_layer_is true 10 || fail G-WELCOME-NO-TOUR "no dialog without gnome-tour"
    [ "$(welcome_key)" = "'51.0'" ] ||
        fail G-WELCOME-NO-TOUR "the version was not recorded without gnome-tour: $(welcome_key)"
    welcome_offered false "Set Up an AI Agent" ||
        fail G-WELCOME-LATE-AGENT "an agent is offered before Agents is installed"
    welcome_dump scrolling "Take Tour" || fail G-WELCOME-NO-TOUR "could not press Take Tour"
    cstate '.layers | any(.namespace == "tuna-layout-tour")' "Scrolling tour card" 10 ||
        fail G-WELCOME-NO-TOUR "Take Tour did not start the Scrolling tour"
    [ ! -e "$tour_marker" ] || fail G-WELCOME-NO-TOUR "a removed gnome-tour was launched"
    welcome_offered false || fail G-WELCOME-NO-TOUR "the dialog stayed over the Scrolling tour"
    welcome_dump scrolling-skip "Skip the Scrolling Tour" ||
        fail G-WELCOME-NO-TOUR "could not skip the Scrolling tour"
    welcome_offered true || fail G-WELCOME-NO-TOUR "the other offers did not come back after the tour"
    welcome_dump no-tour-skip "Skip" || fail G-WELCOME-NO-TOUR "could not press Skip"
    welcome_offered false || fail G-WELCOME-NO-TOUR "Skip did not close the dialog"
    pass G-WELCOME-NO-TOUR "without gnome-tour the dialog still opens and records the version, Take Tour starts the Scrolling tour, and the other offers come back after it"

    # Agents arrives after the welcome was skipped.
    [ "$(gsettings get org.tuna.shell agent-offer-pending)" = "true" ] ||
        fail G-WELCOME-LATE-AGENT "the agent offer is not pending"
    mv "$ARTIFACTS/agents.desktop.pending" "$agents_entry"
    welcome_offered true "Set Up an AI Agent" ||
        fail G-WELCOME-LATE-AGENT "no agent offer once Agents was installed"
    welcome_offered false ||
        fail G-WELCOME-LATE-AGENT "the late offer brought back the other offers"
    [ "$(gsettings get org.tuna.shell agent-offer-pending)" = "false" ] ||
        fail G-WELCOME-LATE-AGENT "the offer is still pending once made"
    welcome_dump late-skip "Skip" || fail G-WELCOME-LATE-AGENT "could not press Skip"
    welcome_offered false "Set Up an AI Agent" ||
        fail G-WELCOME-LATE-AGENT "Skip did not close the late offer"
    [ "$(gsettings get org.tuna.shell default-agent)" = "''" ] ||
        fail G-WELCOME-LATE-AGENT "skipping chose an agent"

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

    # Longer than the pending offer's 5 s poll: it is not made again.
    sleep 7
    welcome_offered false "Set Up an AI Agent" ||
        fail G-WELCOME-LATE-AGENT "a restarted shell offered the agent again"
    pass G-WELCOME-LATE-AGENT "with Agents listed for preinstall and absent the welcome offers no agent; installed later it is offered alone in one window, Skip leaves default-agent empty, and a restarted shell does not offer it again"

    grep -q panicked "$LOG" && fail G-NOPANIC "panic in nested log"
    welcome_exits="$(grep -c ShellExited "$LOG" || true)"
    [ "$welcome_exits" = "$WELCOME_RESTARTS" ] ||
        fail G-SHELL-STABLE "the shell exited $welcome_exits time(s); the proof restarted it $WELCOME_RESTARTS"
    pass G-SHELL-STABLE "the shell exited only for the $WELCOME_RESTARTS deliberate restarts"
}
