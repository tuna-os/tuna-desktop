# P-EX-TRANSFER

**Behavior:** Move to a new computer with a file (Tuna addition beyond GNOME 51): the old computer saves a list of Flatpak apps and allow-listed settings without passwords, and the new one checks, shows and applies it

**Status:** partial

**Owner:** Deliberate addition; GNOME 51 behavior is unchanged. Owner: services; tracked in [#3569](https://github.com/tuna-os/tuna-desktop/issues/3569)

**Tests:**

- proof:G-TRANSFER-LIST
- proof:G-TRANSFER-APP
- cargo:what_is_written_is_read_back
- cargo:a_file_that_is_no_list_of_this_version_gives_nothing
- cargo:oversized_input_is_refused
- cargo:an_app_id_that_flatpak_would_not_take_as_an_app_is_refused
- cargo:a_remote_that_is_not_a_plain_name_is_refused
- cargo:a_key_outside_the_allow_list_is_refused
- cargo:a_keyboard_layout_must_be_in_the_registry
- cargo:other_settings_take_only_their_type_and_range
- cargo:a_server_is_https_and_only_a_host
- cargo:an_international_host_is_given_in_ascii_too
- cargo:an_address_is_one_address_of_its_provider
- cargo:an_unknown_field_or_a_repeated_item_is_refused
- cargo:one_refused_item_keeps_the_rest_and_is_named_without_its_text
- cargo:a_damaged_list_never_gives_an_unchecked_value
- cargo:the_installed_registry_is_read
- cargo:a_saved_list_is_readable_only_by_its_owner
- cargo:a_link_is_replaced_and_not_written_through
- cargo:only_a_file_is_read_and_no_more_than_a_list_may_have
- cargo:a_list_goes_from_the_old_computer_to_the_new_one

**Evidence:**

`crates/transfer-list` has the format and the checks: a list is hostile input, each value is checked by a constructor that the writer uses too, and a refused item is named by its place and a fixed reason. `crates/transfer-app` is the window.
`G-TRANSFER-APP` drives the window through GTK's own file dialog with stand-ins for `flatpak` and `ibus` and settings in memory, in one process. It shows neither two computers nor a real download.
Partial: no package installs the app; accounts are checked and listed when a list has them, but the old computer does not save them, and sign-in is not prefilled; the round trip between two VMs is not tested; typed-code pairing and moving logins are not part of this.
Rules: [ADR 0036](../adr/0036-new-device-setup-threat-model.md).
