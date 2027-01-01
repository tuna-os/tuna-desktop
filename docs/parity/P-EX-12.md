# P-EX-12

**Behavior:** Extension API `decorate-shell` (Tuna extension beyond GNOME 51; Power Status Color tints the power button upstream): an extension adds a tone (accent, warning, error) and a dot or two-digit count badge to the Quick Settings power control, and nothing else

**Status:** partial

**Owner:** Not yet: pixel capture of the accent tone, a safe-mode or lock-screen gate, and a `clock` anchor (needs its own issue and maintainer approval)

**Tests:**

- proof:G-DECORATE-SHELL
- proof:G-EXT-POWER-STATUS
- cargo:the_allowlist_is_one_anchor_and_clock_is_not_on_it
- cargo:tones_are_accent_warning_error_only
- cargo:badges_are_a_dot_or_at_most_two_digits
- cargo:the_description_always_names_the_extension
- cargo:the_most_recently_enabled_extension_owns_the_anchor
- proof:S-RUNA-MARKS

**Evidence:**

Ohio ships Power Status (tuna-os/ohio `extensions/`) and runs its unit tests; the proofs here run it at a pinned commit.
One allowlisted anchor, `quick-settings-power` (`crates/extension/src/decoration.rs`);
the shell renders the tone, badge and accessible description "marked by <extension>" (`crates/shell-gtk/src/extensions/mod.rs`);
the most recently enabled extension owns the anchor;
crash, disable and restart clear it;
Power Status with `power-button` set turns the control yellow for a fresh staged update and red for one 8 days old, checked in pixels.
[docs/extensions.md](../extensions.md#decorating-shell-controls), [security-model.md](../security-model.md#decorating-shell-controls)
In a headless Runa session: an extension marks the power button with its colour and says whose mark it is, and loses the mark when it crashes (S-RUNA-MARKS, `runa/marks`).
