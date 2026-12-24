# P-EX-IDENTITY

**Behavior:** Identity service (Tuna addition beyond GNOME 51): `org.tunaos.Identity1` binds one p2panda key to the person's Online Accounts Matrix ID, signed by that key and by the Matrix device, and resolves other people's bindings

**Status:** partial

**Owner:** Remains: interactive SAS verification and the exit test with two VMs and two accounts. Owner: services; tracked in [#1547](https://github.com/tuna-os/tuna-desktop/issues/1547)

**Tests:**

- proof:G-IDENTITY-DEVICE-SIGNED
- proof:G-IDENTITY-TAMPER
- proof:G-IDENTITY-ACCOUNT
- proof:G-IDENTITY-DEB
- cargo:the_daemon_signs_the_binding_with_the_p2panda_and_device_keys
- cargo:a_peers_daemon_refuses_a_binding_tampered_with_on_the_server
- cargo:the_chosen_account_is_bound_and_survives_a_restart
- cargo:identity1_binds_one_key_to_the_goa_matrix_account_and_follows_it
- cargo:a_second_machine_restores_the_backed_up_key_instead_of_making_one
- cargo:two_accounts_publish_and_verify_peer_bindings_across_sas
- cargo:unsigned_binding_is_never_published

**Evidence:**

`crates/identityd/tests/contract.rs` runs the built `tuna-identityd` on a private bus and calls it over D-Bus.
Stand-ins replace Online Accounts, the Secret Service and the homeserver, so no real keyring or Matrix server is exercised there.
`scripts/check-deb-clean-install` installs the `.deb` on a clean Ubuntu 26.04 image without Online Accounts, where the packaged D-Bus activation file starts the daemon and `WhoAmI` answers `NoAccount`.
The 4S backup and the cross-signing chain are unit-tested against an in-memory homeserver; `crates/identityd/src/live_tests.rs` runs by hand against a real one.
[Design](../design/accounts-collab-office.md#2-tuna-identityd)
