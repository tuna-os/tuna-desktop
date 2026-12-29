# P-EX-IDENTITY

**Behavior:** Identity service (Tuna addition beyond GNOME 51): `org.tunaos.Identity1` binds one p2panda key to the person's Online Accounts Matrix ID, signed by that key and by the Matrix device, carries apps' own public keys added with consent (ADR 0033), and resolves other people's bindings

**Status:** partial

**Owner:** Remains: the exit run on two VMs with two real Online Accounts sign-ins, with SAS done in an ordinary Matrix client ([procedure](../identity-vm-journey.md); no run recorded yet). Owner: services; tracked in [#1547](https://github.com/tuna-os/tuna-desktop/issues/1547)

**Tests:**

- proof:G-IDENTITY-DEVICE-SIGNED
- proof:G-IDENTITY-TAMPER
- proof:G-IDENTITY-ACCOUNT
- proof:G-IDENTITY-APP-KEY
- proof:G-IDENTITY-DEB
- proof:G-IDENTITY-LIVE-VERIFY
- proof:G-IDENTITY-LIVE-RESTORE
- cargo:the_daemon_signs_the_binding_with_the_p2panda_and_device_keys
- cargo:who_am_i_carries_the_matrix_profile_name_and_avatar
- cargo:who_am_i_has_empty_profile_fields_when_the_profile_is_unset
- cargo:a_peers_daemon_refuses_a_binding_tampered_with_on_the_server
- cargo:the_chosen_account_is_bound_and_survives_a_restart
- cargo:identity1_binds_one_key_to_the_goa_matrix_account_and_follows_it
- cargo:a_second_machine_restores_the_backed_up_key_instead_of_making_one
- cargo:two_accounts_publish_and_verify_peer_bindings_across_sas
- cargo:live_two_accounts_verify_across_a_real_homeserver
- cargo:unsigned_binding_is_never_published
- cargo:publishing_for_an_account_is_refused_once_another_is_bound
- cargo:an_apps_key_is_published_resolved_and_removed
- cargo:an_app_key_signed_for_another_person_or_app_is_refused
- cargo:what_a_v1_reader_checks_is_unchanged_by_app_keys

**Evidence:**

`crates/identityd/tests/contract.rs` runs the built `tuna-identityd` on a private bus and calls it over D-Bus.
The same contract tests show `WhoAmI` returning the account's Matrix `displayname` and `avatar_url` as `display-name` and `avatar`, and both empty when the profile is unset.
The app-key test runs the service library in the test process with a policy that admits it as the portal; no run has the installed portal add a key to the installed daemon.
Stand-ins replace Online Accounts, the Secret Service and the homeserver there.
`scripts/tuna-identity-live-proof` runs `crates/identityd/src/live_tests.rs` against a real Synapse on loopback, with two accounts and three machines: a peer's key is unverified, then verified, then gone once the profile field is tampered with, and a second machine restores the key from 4S.
Online Accounts and the Secret Service are still stand-ins in that run, and the user-signing signature a Matrix client makes after SAS is uploaded directly.
`scripts/check-deb-clean-install` installs the `.deb` on a clean Ubuntu 26.04 image without Online Accounts, where the packaged D-Bus activation file starts the daemon and `WhoAmI` answers `NoAccount`.
The 4S backup and the cross-signing chain are also unit-tested against an in-memory homeserver.
[Design](../design/accounts-collab-office.md#2-tuna-identityd)
