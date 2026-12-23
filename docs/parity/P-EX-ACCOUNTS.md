# P-EX-ACCOUNTS

**Behavior:** Accounts portal (Tuna addition beyond GNOME 51): `org.tunaos.portal.Accounts` gives a Flatpak app the person's identity after consent (`GetIdentity`, `ResolveCollaborators`), opens the app's own OAuth request with the person filled in (`SignIn`), and never returns a token or private key

**Status:** partial

**Owner:** Remains: the Settings Apps revocation row (tuna-os/ohio), an installed Flatpak and a real browser in a proof, and the upstream proposal to xdg-desktop-portal. Owner: project; tracked in [#1548](https://github.com/tuna-os/tuna-desktop/issues/1548)

**Tests:**

- proof:G-ACCOUNTS-CONSENT
- proof:G-ACCOUNTS-DENY
- proof:G-ACCOUNTS-REVOKE
- proof:G-ACCOUNTS-SIGNIN
- proof:G-ACCOUNTS-NO-TOKEN
- cargo:no_reply_carries_a_token_or_private_key

**Evidence:**

`tuna-portal-accounts` (`crates/portal-accounts`) keeps grants in the permission store (table `accounts`, id `identity`).
`scripts/tuna-accounts-portal-proof` runs the built portal and the real `xdg-permission-store` on a private bus.
Its test app runs under bubblewrap with a `/.flatpak-info`, not as an installed Flatpak.
Stand-ins replace the consent dialog, `org.tunaos.Identity1` and the browser launcher (`OpenURI`), so no real dialog or browser is exercised.
[Design](../design/accounts-collab-office.md#3-the-accounts-portal-as-a-prototype)
