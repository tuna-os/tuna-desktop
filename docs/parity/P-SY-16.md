# P-SY-16

**Behavior:** Restart the shell without logging out: Alt+F2 `r` or `restart` (GNOME's internal command, X11-only in GNOME 51)

**Status:** pass (nested)

**Owner:** Deviation from GNOME 51 on Wayland, which refuses `r` ("Restart is not available on Wayland"): Tuna's shell is a separate process, so it can. A compositor change still needs a new session; owner: shell.

**Tests:**

- proof:G-SHELL-RESTART-IN-PLACE
- cargo:a_requested_restart_respawns_at_once_without_spending_the_budget
- cargo:r_and_restart_restart_the_shell_like_gnomes_internal_commands
- proof:S-RUNA-EFFECTS

**Evidence:**

The shell ends with `SHELL_RESTART_EXIT_CODE` (75, `tuna-shell-control`);
the compositor's supervisor (`crates/compositor/src/supervise.rs`) respawns it at once without backoff or crash budget, unless it asks within 10 s of starting (then it counts as a crash).
Windows and clients stay connected;
only the shell's surfaces return.
While parental session limits are on, `r` and `restart` are disabled and run as ordinary command lines ([P-ST-15](P-ST-15.md)).
In a headless Runa session: `r` in Run a Command starts the shell again and leaves the windows alone (S-RUNA-EFFECTS, `runa/effects`).
