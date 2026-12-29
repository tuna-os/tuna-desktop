# ADR 0033: Apps' own keys in the Matrix identity binding

- Status: Proposed (security-sensitive; needs the owner's review)
- Date: 2026-12-28
- Owner: services
- Related: [#1547](https://github.com/tuna-os/tuna-desktop/issues/1547),
  [#1548](https://github.com/tuna-os/tuna-desktop/issues/1548),
  [accounts design](../design/accounts-collab-office.md#2-tuna-identityd),
  [ADR 0010](0010-same-uid-trusted-identity.md),
  [ADR 0023](0023-remote-assistance-pairing-handshake.md)

## Context

The binding published as `org.tunaos.p2panda.keys` names one key, the
person's identity key, which only `tuna-identityd` holds. An app that signs
its own p2panda operations has its own key, and peers cannot tell whose it
is. The owner approved: apps keep their private keys, `identityd` adds an
app's public key to the signed binding after the person approves, and no
private key moves.

## Decision

### Wire format

Version 1 plus one field. `keys` and `p2panda_signature` are unchanged.

```json
{"app_keys": [{"app_id": "org.example.Letters", "created": 1733390001,
               "p2panda": "<app's Ed25519 public key, hex>",
               "signature": "<Ed25519 signature, hex>"}],
 "device_id": "TUNAxxxx",
 "keys": [{"created": 1733390000, "p2panda": "<identity key, hex>"}],
 "p2panda_signature": "<hex>",
 "signatures": {"@alice:example.org": {"ed25519:TUNAxxxx": "<base64>"}},
 "user_id": "@alice:example.org"}
```

- `signature` is the app key's signature over the bytes
  `org.tunaos.p2panda.keys.v2.app-key\n<user_id>\n<app_id>`. The user ID
  stops the entry being attached to another person; the app ID stops another
  app presenting it as its own; the prefix stops it being any other message.
- The identity device signs the whole object, as before, so nobody else can
  add, change or drop an entry.
- A reader refuses the whole binding when an entry does not verify, a key
  appears twice (the identity key included), or there are more than 64.
- With no app keys the field is absent, and the binding is a version 1
  binding byte for byte.
- There is no version number: the field is the version.

### Old readers

A version 1 reader keeps unknown fields and checks the device signature over
them. It goes on resolving the identity key and never learns an app key, so
for app keys it fails closed. Putting app keys into `keys` was rejected:
version 1 refuses more than one entry, so one app key would have hidden the
person from every old reader.

### Who may add and remove

- A Flatpak app calls `org.tunaos.portal.Accounts.AddAppKey`. It needs the
  identity grant and a second, per-app `app-key` grant whose dialog says the
  key is published. The app ID comes from the sandbox, not from the app.
- `org.tunaos.Identity1.AddAppKey` admits only the installed portal, the way
  `SignAssistPairing` admits only `tuna-assisted`
  ([ADR 0010](0010-same-uid-trusted-identity.md) says what that does not
  stop).
- One key per app and person, 32 apps at most. Adding again replaces it.
- Adding never turns publishing on; that stays the person's switch. When the
  binding is already published it is rewritten at once, homeserver first.
- The app removes its key with `RemoveAppKey`; the host does with
  `org.tunaos.Identity1.RemoveAppKey`, which also withdraws a stored "yes".
  `SetPublished(false)` removes everything from the profile.

### Resolving

`ResolveUser` returns the identity key first, then app keys. `ResolveKey`
accepts either. `ResolveIdentityKey` accepts only the identity key.
`tuna-assisted` uses it: otherwise any app with a published key could pair
for remote help as the verified person. Verification is unchanged and still
needs the cross-signing chain.

## Limits and open questions

- **One profile field, several machines.** App keys are stored per machine
  (private keys do not move, so each machine's install has its own), and the
  last machine to publish replaces the field, dropping the others' app keys.
  Merging means re-signing entries read from the homeserver, which is safe
  only after checking that a cross-signed device of ours signed them.
- **Rollback.** A homeserver can serve an older, validly signed binding that
  still names a removed key. Version 1 had one unchanging key, so this is
  new. A signed revocation list or a monotonic counter would address it.
- **Revoking the grant** in the permission store stops further additions but
  leaves the key published. A Settings revocation row should call
  `RemoveAppKey`.
- **An uninstalled app's key** stays until removed.
- **Publishing.** The consent does not turn publishing on. Whether it should
  offer to is the owner's call.
- **App ID disclosure.** The published field says which apps a person uses.
- **Which key is whose app.** Peers get keys, not app IDs, over D-Bus.
