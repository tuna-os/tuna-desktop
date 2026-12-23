`authSelection` requests on `gdm-switchable-auth` and the replies their
senders accept, read by `crates/greeter/src/sssd_golden.rs`.

Copied unchanged from
[tuna-os/tuna-auth's fixtures](https://github.com/tuna-os/tuna-auth/tree/e0018d180e0ddc9847976db36c6542e3a4a7e913/crates/tuna-auth-selection/tests/fixtures)
(GPL-3.0):

- `sssd_*.json`, `reply_sssd_*.json`: its `sssd/`, C7 of its
  [SSSD test plan](https://github.com/tuna-os/tuna-auth/blob/e0018d180e0ddc9847976db36c6542e3a4a7e913/docs/test-plan-sssd.md). Its `sssd` workflow compares the smartcard,
  passkey and web login requests with a real SSSD 2.13.2 joined to Samba AD
  and FreeIPA. SSSD sends no JSON yet to a user who has only a password, so
  `sssd_ad_password.json` is written from SSSD's source. No sign-in with a
  passkey reply has been tested there (it needs a real key).
- `tuna_*.json`, `reply_tuna_*.json`: `eidp.json`, `passkey.json`,
  `password.json` and their replies, what tuna-idbroker's side builds and
  parses.

Every PIN, password, code and challenge is made up. When tuna-auth updates a
file, copy it here again.
