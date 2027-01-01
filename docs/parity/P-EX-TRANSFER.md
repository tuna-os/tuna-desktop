# P-EX-TRANSFER

**Behavior:** Move to a new computer with a file (Tuna addition beyond GNOME 51): the old computer saves a list of Flatpak apps, extensions and allow-listed settings without passwords, and the new one checks, shows and applies it

**Status:** partial

**Owner:** Deliberate addition; GNOME 51 behavior is unchanged. Owner: services; tracked in [#3569](https://github.com/tuna-os/tuna-desktop/issues/3569)

**Tests:**

- proof:G-TRANSFER-LIST
- proof:G-TRANSFER-APP
- cargo:what_is_written_is_read_back
- cargo:an_extension_name_is_only_a_name
- cargo:extensions_are_read_back_and_matched_from_our_own_table
- cargo:ohios_extensions_are_in_the_table
- cargo:a_pinned_app_is_a_launcher_name_and_never_a_path
- cargo:no_setting_carries_a_command
- cargo:apps_are_read_from_an_installation
- cargo:engines_are_read_from_ibus_components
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
The round trip was also done by hand on 2026-12-30 between two QEMU virtual machines (Ubuntu 24.04, own machine IDs, disks and homes) with a FAT USB stick, the release build and real Flatpak, dconf and polkit: three settings, one system app and one per-user app arrived from signed repositories on the host, what was left out stayed out, an app from a source the new machine lacked was listed only, and the list was deleted from the stick. For a user who is not an administrator, with no polkit agent running, the system app was refused with its reason and the rest was applied. No CI lane repeats this.
The Arch package, the `.deb` and the RPM install the app and its launcher.
A list can be saved on any GNOME computer with the Flatpak in `packaging/flatpak`. On 2026-12-30 it was built and run by hand on Ubuntu 24.04 with Ubuntu Dock, AppIndicator and GSConnect installed (no GNOME Shell running): it read the extensions and changed settings from the sandbox and saved through the file portal. It is not published, and no CI lane builds it.
Partial: accounts are checked and listed when a list has them, but the old computer does not save them, and sign-in is not prefilled; typed-code pairing and moving logins are not part of this.
Rules: [ADR 0036](../adr/0036-new-device-setup-threat-model.md).
