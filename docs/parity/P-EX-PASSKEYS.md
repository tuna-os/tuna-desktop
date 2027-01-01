# P-EX-PASSKEYS

**Behavior:** Passkeys in browsers (Tuna addition beyond GNOME 51, opt-in): with credentialsd's add-on, a website's passkey request in Firefox or Zen opens the desktop's prompt for a security key or a phone; without the add-on nothing changes

**Status:** partial

**Owner:** Remains: a run with Firefox, a Flatpak browser, a real security key and a phone, and an outside security review before it is on by default. Owner: shell; tracked in [tuna-auth#7](https://github.com/tuna-os/tuna-auth/issues/7)

**Tests:**

- cargo:a_browsers_request_reaches_credentialsd_and_its_answer_comes_back
- cargo:a_refused_cancelled_or_missing_service_is_an_error_the_page_understands
- cargo:capabilities_promise_phones_but_no_key_on_this_computer
- cargo:the_shipped_files_and_credentialsds_patch_name_this_host
- cargo:a_framed_page_names_its_top_origin
- cargo:only_known_error_names_reach_the_page

**Evidence:**

`crates/passkeys` (`tuna-passkey-host`), `share/passkeys`, `patches/credentialsd`.
[passkeys.md](../passkeys.md)
