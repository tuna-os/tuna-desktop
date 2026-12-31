# P-EX-ACCOUNTS

**Behavior:** Accounts portal (Tuna addition beyond GNOME 51): `org.tunaos.portal.Accounts` gives a Flatpak app the person's identity after consent (`GetIdentity`, `ResolveCollaborators`), opens the app's own OAuth request with the person filled in (`SignIn`), adds an app's own public key to the identity after a second consent (`AddAppKey`, `RemoveAppKey`), and never returns a token or private key

**Status:** partial

**Owner:** Remains: the Settings Apps revocation row, which belongs to tuna-os/ohio, and the upstream proposal to xdg-desktop-portal. The proof with an installed Flatpak, the real consent dialog and a real browser is [#2457](https://github.com/tuna-os/tuna-desktop/issues/2457). Owner: project; the proposal is tracked in [#1549](https://github.com/tuna-os/tuna-desktop/issues/1549)

**Tests:**

- proof:G-ACCOUNTS-CONSENT
- proof:G-ACCOUNTS-DENY
- proof:G-ACCOUNTS-REVOKE
- proof:G-ACCOUNTS-SIGNIN
- proof:G-ACCOUNTS-APP-KEY
- proof:G-ACCOUNTS-NO-TOKEN
- proof:G-ACCOUNTS-SHELL-SPOOF
- proof:G-ACCESS-GTK-ROUTED
- proof:G-ACCESS-GTK-CALLERS
- proof:G-ACCOUNTS-FLATPAK-CONSENT
- proof:G-ACCOUNTS-FLATPAK-DENY
- proof:G-ACCOUNTS-FLATPAK-REVOKE
- proof:G-ACCOUNTS-FLATPAK-SIGNIN
- proof:G-ACCOUNTS-FLATPAK-NO-TOKEN
- cargo:consent_maps_access_dialog_responses_and_sends_request_details
- cargo:no_reply_carries_a_token_or_private_key
- cargo:the_identity_grant_is_no_consent_to_publish_a_key
- proof:S-RUNA-CONSENT
- runa:access::tests::both_portals_may_ask_and_one_that_leaves_ends_its_own_questions_only
- runa:access::tests::an_icon_is_a_themed_name_made_symbolic
- runa:tests::a_portals_question_shows_the_icon_it_names_if_the_theme_has_it

**Evidence:**

`tuna-portal-accounts` (`crates/portal-accounts`) keeps grants in the permission store (table `accounts`, ids `identity` and `app-key`).
`scripts/tuna-accounts-portal-proof` runs the built portal and the real `xdg-permission-store` on a private bus.
Its test app runs under bubblewrap with a `/.flatpak-info`, not as an installed Flatpak.
Stand-ins replace the consent dialog, `org.tunaos.Identity1` and the browser launcher (`OpenURI`), so no real dialog or browser is exercised there.
`scripts/tuna-accounts-flatpak-proof` runs the built portal in a nested session with an installed Flatpak whose only permission is `--talk-name=org.tunaos.portal.Accounts`.
It answers the real xdg-desktop-portal-gtk dialog with the pointer, and Chromium opens the app's authorization request on a sign-in page the proof serves; only `org.tunaos.Identity1` is a stand-in.
Under Runa the question is asked in the shell's own dialog: `org.freedesktop.impl.portal.Access` under `org.freedesktop.impl.portal.desktop.tuna`, the name `tuna-portals.conf` also routes `Access` to (ADR 0034).
Under the GTK shell that name passes the question on to the GTK backend; `G-ACCESS-GTK-*` (`crates/shell-host/tests/access_portal.rs`, in `desktop-proofs`) asks through the real frontend with the shipped routing and a stand-in GTK backend.
`runa/consent` asks the camera and screenshot questions through the real frontend too: Allow, Deny, Escape, the app's Close, the 20 s deadline, a lock, and Dark and light Style. It runs in `runa-gpu.yml`, in the merge queue, not on the pull request.
The portal asks it only when the compositor names that connection as its shell's and both run installed, root-owned programs (`crates/portal-accounts/src/shell.rs`); else the GTK backend is asked, as before.
The shell takes questions only from the owners of `org.tunaos.portal.Accounts` and `org.freedesktop.portal.Desktop` (the portal frontend), never while locked, and Enter denies.
The dialog shows the caller's button labels and choices, and returns the chosen values with Allow and Deny.
It shows the themed icon the caller names, symbolic, and loads no path; `runa/consent` asks with `icon` and `modal` and finds the icon on the card.
Escape, a `Request.Close`, 20 s without an answer and every other ending without a press of Allow or Deny are D-Bus errors, so nothing is remembered.
`runa/consent` runs this in a headless session with stand-ins for the compositor's attestation and `org.tunaos.Identity1` (S-RUNA-CONSENT).
[Design](../design/accounts-collab-office.md#3-the-accounts-portal-as-a-prototype)
