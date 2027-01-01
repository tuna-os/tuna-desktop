# P-PN-07

**Behavior:** First login shows the "Welcome to <OS>" dialog (Take Tour, Skip) once, gated by `org.gnome.shell welcome-dialog-last-shown-version` predating `40.beta`; Take Tour launches gnome-tour; without gnome-tour nothing opens but the version is recorded

**Status:** partial

**Owner:** Deliberate (#3057): the dialog opens without gnome-tour, and its Take Tour starts Tuna's own hands-on tour (P-WM-27) and never gnome-tour, returns as an ordinary window after the tour, and stays off a live medium. It offers only the tour: online accounts and AI agent setup are GNOME Initial Setup's pages, and the welcome chooses no agent. The dialog shows the OS logo named by os-release `LOGO` (hidden when the icon theme lacks it) instead of GNOME's `gnome-shell-start.svg` illustration, which Tuna does not bundle; owner: shell. Not shown to root, where GNOME shows a privileged-user notice instead (not implemented). Not shown in a session that is not a person's own (GNOME Initial Setup's), and held back, unrecorded, until a first login's Initial Setup has exited, with the startup overview closed once Setup is on screen (#3585). Tuna Setup is held back for and uncovered the same way (#3983). It takes no bus name, so it is on screen when the compositor has a window with its app id `org.tunaos.Setup`. An image that runs it from the first-login unit (`gnome-initial-setup-first-login.service`) is waited for before that window maps.

**Tests:**

- proof:G-WELCOME-DIALOG
- proof:G-WELCOME-ONCE
- proof:G-WELCOME-TOUR
- proof:G-WELCOME-OFFERS
- proof:G-WELCOME-NO-TOUR
- proof:G-WELCOME-SETUP
- proof:G-WELCOME-LARGE-TEXT
- proof:V-WELCOME-DIALOG
- cargo:the_welcome_dialog_holds_the_keyboard_over_the_startup_overview
- cargo:a_window_mapping_over_the_welcome_dialog_leaves_it_the_keyboard
- runa:versions_compare_like_gnome_shell
- runa:dialog_is_due_until_the_shell_has_shown_it
- runa:welcome_offers_only_the_tour
- runa:welcome_stays_off_a_live_medium
- cargo:a_welcome_dialog_set_aside_is_an_ordinary_window
- runa:os_name_follows_os_info
- runa:only_a_users_own_session_is_welcomed
- runa:a_queued_or_running_first_login_setup_is_pending
- runa:systemds_reply_says_whether_setup_is_pending
- runa:only_setup_on_screen_closes_the_overview
- runa:initial_setup_is_on_screen_while_it_owns_its_name
- runa:tuna_setup_is_on_screen_while_it_has_a_window
- runa:only_tuna_setups_window_is_a_setup_window
- proof:S-RUNA-WELCOME

**Evidence:**

Implemented in #1196 (`crates/shell-gtk/src/welcome.rs`, `scripts/lib/tuna-welcome-proof.sh`, `--welcome-only`) following gnome-shell 51 `js/ui/welcomeDialog.js:18-69` and `main.js:362,379-385`.
The nested proof restarts the shell under the supervisor for each case against stubs of gnome-tour, Settings, Agents, omp and flatpak, which must stay unrun.
The fresh session starts in the overview, as a login does: the dialog holds the keyboard over it and Escape is its Skip (#2530).
G-WELCOME-LARGE-TEXT starts the shell at text scale 1.0 and again at 1.25 (Large Text) and compares the accessible heights of the title, description and buttons (#3590).
V-WELCOME-DIALOG repeats the keyboard on the installed image's first login (#3584): Tab, Up and Down, then Return, or Escape on the app-integration boot.
Runa Tuna offers the same from the same rules (`crates/shell-common/src/welcome_offers.rs`), checked in a session by `runa/welcome`, which also holds it back while a stand-in owns GNOME Initial Setup's bus name, or has a window with Tuna Setup's app id, with the overview closed (#3585, #3983).
On an installed Ohio VM, the `Tuna Setup proof` job of [ohio run 53161615860](https://github.com/tuna-os/ohio/actions/runs/53161615860) passed on ohio `testing` at `d342bb160c1274a38560bd229fff9201906731bd` (tuna-os/ohio#679).
The job asserts that Online Accounts and AI Assistant are each offered once and can be skipped.
It asserts that the welcome appears afterwards without account or agent prompts, that Escape closes it, and that it does not return at the next login.
It asserts that `default-agent` is empty and no account was added.
The workflow run failed overall, because of the separate session restore proof in `Plain E2E stable`.
Its `tuna-setup-proof` artifact holds screenshots only and expires on 2027-01-15.
The installed image's digest is not in the artifact; it is only in that job's step summary (`Image:` line).
