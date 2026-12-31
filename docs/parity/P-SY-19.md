# P-SY-19

**Behavior:** The keyring's system prompter: gnome-keyring and other gcr clients ask for a password, a new password with confirmation or a yes/no, and the shell asks the user in a system-modal dialog over the dimmed screen (`components/keyring.js`, `shell-keyring-prompt.c`, gcr's `gcr-system-prompter.c` and `gcr-secret-exchange.c`)

**Status:** partial

**Owner:** —

**Tests:**

- proof:G-ENTRY-DOTS-KEYRING
- cargo:password_peek_follows_disable_show_password_live
- proof:G-ENTRY-DOTS-POLKIT
- proof:G-ENTRY-DOTS-NETWORK
- proof:G-ENTRY-DOTS-VOLUME
- proof:G-PROMPT-LOCKED
- proof:G-KEYRING-PROMPTER
- proof:G-KEYRING-CAPS-LOCK
- proof:G-KEYRING-ISOLATION
- proof:G-KEYRING-GNOME-KEYRING
- proof:G-KEYRING-SSH-AGENT
- proof:G-KEYRING-PINENTRY
- cargo:the_layout_adds_up_to_gnomes_keyring_dialog
- cargo:the_entries_have_gnomes_colours
- cargo:the_peek_icon_and_button_corners_are_gnomes
- cargo:the_caps_lock_warning_belongs_to_password_prompts
- cargo:the_caps_lock_warning_has_gnomes_style
- cargo:the_caps_lock_warning_eases_from_where_it_is
- proof:KEYRING-DIALOG-ENTRIES
- cargo:replies_put_each_property_in_two_variants_as_gcr_does
- cargo:a_password_prompt_over_the_bus
- cargo:a_confirm_prompt_over_the_bus
- cargo:one_client_cannot_touch_another_clients_prompt
- cargo:a_client_that_leaves_the_bus_ends_its_prompt
- cargo:a_locked_session_cancels_at_once
- cargo:a_name_that_is_taken_is_left_alone
- cargo:a_replacing_prompter_ends_the_clients_prompts
- cargo:an_answer_goes_only_to_the_callback_that_asked
- cargo:cancel_after_the_answer_closes_a_silent_clients_dialog
- cargo:the_derived_key_matches_the_reference
- cargo:sent_exchanges_match_the_reference_byte_for_byte
- cargo:a_string_libgcr_wrote_decrypts
- cargo:aes_128_cbc_matches_nist_sp_800_38a_f_2_1
- cargo:hkdf_sha256_matches_rfc_5869_case_3
- cargo:peers_that_cannot_be_trusted_are_refused
- cargo:damaged_secrets_are_refused
- proof:S-RUNA-PROMPTS

**Evidence:**

`crates/shell-agents/src/keyring_prompter.rs` owns `org.gnome.keyring.SystemPrompter`, serves `org.gnome.keyring.internal.Prompter` and calls each client's `.Callback`.
`crates/shell-gtk/src/keyring_dialog.rs` is the polkit dialog's modal: message, description, password and confirmation entries, Caps Lock warning, warning, choice and the client's button labels.
`crates/shell-agents/src/keyring_exchange.rs` is gcr's `sx-aes-1` secret exchange (RFC 3526 group 5, HKDF-SHA256, AES-128-CBC), with known answers from an independent Python implementation (`scripts/lib/keyring_sx_aes.py`) that its tests also run against libgcr where it is installed.
The entries of the shell's prompts give assistive technology one dot for each character while their text is hidden, whatever GTK's version does (`crates/auth-prompt/src/secret_buffer.rs`; `scripts/tuna-prompt-entries-proof`).
The trust model is in [security-model.md](../security-model.md#keyring-system-prompter-orggnomekeyringsystemprompter).
The nested proof drives a fixture that speaks the protocol (`scripts/lib/tuna-keyring-prompter-probe.py`) through the real dialog, then has a second client try to perform, stop and take over the first's prompt while `dbus-monitor` watches.
It then runs the real clients against the dialog: gnome-keyring-daemon unlocks a locked login keyring for `secret-tool` (after a wrong password) and creates and reopens a new keyring, gcr-ssh-agent unlocks a protected SSH key to sign with, and pinentry-gnome3 returns a passphrase.
Differences from GNOME: the request for the bus name never queues, so an owned name is left alone;
GNOME's `GNOME_KEYRING_PARANOID` test refuses every new password, here only a blank one;
the next waiting client goes ahead when the active one leaves the bus (gcr waits for the next call);
peers' public keys of 1 or p − 1 are refused;
a shared secret's leading zeros are left out, as gnome-keyring's gcr 3 does, while gcr 4.3 and later on libgcrypt pads them.
The dialog is paired with GNOME Shell 51.2 at 1280x800, scale 1, in three states the real gnome-keyring asks for: a locked login keyring, a wrong password's warning and a new keyring's password ([gnome-parity.md](../gnome-parity.md#keyring-dialog-p-sy-19), captured 2026-12-24).
The capture led to a fix of the card's and entries' widths, the gap between the entries, their colours, the placeholders GNOME does not show and the buttons' corners.
`tests/gnome-reference/keyring-prompt-reference.json` keeps GNOME's figures: the cargo tests hold the code to them, G-KEYRING-PROMPTER the running dialog's title, entries and buttons, and KEYRING-DIALOG-ENTRIES the entries' lack of a placeholder and their peek icons, as GTK lays them out.
The Caps Lock warning follows `CapsLockWarning` of 51.2's `shellEntry.js` (text, caption style, 200 ms ease): G-KEYRING-CAPS-LOCK turns the lock on and off on unlock, new-password and confirm prompts, and KEYRING-DIALOG-ENTRIES checks that it takes no room while the lock is off. No GNOME frame with the lock on is paired.
Of the card's pixels 1.0%, 1.5% and 2.4% are still off by more than 24 levels: some text is drawn up to 1 px to the left, the entry's caret is 2 px further left and taller, and the focused entry's ring is slightly darker.
Not done: those last pixel differences, and a pair at another scale or on the installed image.
([#2736](https://github.com/tuna-os/tuna-desktop/issues/2736))
In a headless Runa session: the keyring's prompter gets a password and a new one typed twice from the shell's dialog, and none is in the log or the accessibility tree (S-RUNA-PROMPTS, `runa/prompts`).
