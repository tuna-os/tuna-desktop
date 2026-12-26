# P-PN-07

**Behavior:** First login shows the "Welcome to <OS>" dialog (Take Tour, Skip) once, gated by `org.gnome.shell welcome-dialog-last-shown-version` predating `40.beta`; Take Tour launches gnome-tour; without gnome-tour nothing opens but the version is recorded

**Status:** partial

**Owner:** Deliberate (#3057): the dialog also offers Online Accounts and AI agent setup, opens without gnome-tour, and its Take Tour starts Tuna's own hands-on tour (P-WM-27) and never gnome-tour, stays as an ordinary window after an offer is opened (returning after the tour), drops the agent offer once an agent is chosen, and stays off a live medium; an agent offer whose app Flatpak's preinstall has not installed yet is made once when it appears (#3101). The dialog shows the OS logo named by os-release `LOGO` (hidden when the icon theme lacks it) instead of GNOME's `gnome-shell-start.svg` illustration, which Tuna does not bundle; owner: shell. Not shown to root, where GNOME shows a privileged-user notice instead (not implemented).

**Tests:**

- proof:G-WELCOME-DIALOG
- proof:G-WELCOME-ONCE
- proof:G-WELCOME-TOUR
- proof:G-WELCOME-OFFERS
- proof:G-WELCOME-NO-TOUR
- proof:G-WELCOME-LATE-AGENT
- cargo:the_welcome_dialog_holds_the_keyboard_over_the_startup_overview
- cargo:versions_compare_like_gnome_shell
- cargo:dialog_is_due_until_the_shell_has_shown_it
- cargo:welcome_offers_only_what_is_present
- cargo:welcome_offers_an_agent_only_when_none_is_chosen
- cargo:welcome_drops_the_agent_offer_once_one_is_chosen
- cargo:welcome_stays_off_a_live_medium
- cargo:agents_listed_for_preinstall_is_read_as_flatpak_reads_it
- cargo:a_late_agents_install_is_offered_exactly_once
- cargo:a_welcome_dialog_set_aside_is_an_ordinary_window
- cargo:os_name_follows_os_info

**Evidence:**

Implemented in #1196 (`crates/shell-gtk/src/welcome.rs`, `scripts/lib/tuna-welcome-proof.sh`, `--welcome-only`) following gnome-shell 51 `js/ui/welcomeDialog.js:18-69` and `main.js:362,379-385`.
The nested proof restarts the shell under the supervisor for each case against stubs of gnome-tour, Settings, Agents, omp and flatpak.
The fresh session starts in the overview, as a login does: the dialog holds the keyboard over it and Escape is its Skip (#2530).
Runa Tuna makes the same offers from the same rules (`crates/shell-gtk/src/welcome_offers.rs`), checked in a session by `runa/welcome`.
