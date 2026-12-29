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
  `org.tunaos.Identity1.RemoveAppKey`, which removes only the active Matrix
  account's stored entry (preserving other Matrix accounts' entries) and
  withdraws the app's stored `app-key` "yes" once no Matrix account on the
  machine still holds an entry for that app (keeping the grant while another
  account keeps a key so `PermissionStore` reconciliation does not wipe the
  other account's key). For a key stored on the machine the grant is
  withdrawn before the profile is rewritten: a store that fails leaves
  everything as it was, and after a later failure the key stays stored while
  the refresh retries the removal. For a key that is only in the profile the
  grant is withdrawn after the rewrite, so a failed call can be repeated
  (the portal forwards it only while the app has a grant).
  `SetPublished(false)` removes everything from the profile.
- `identityd` subscribes to `org.freedesktop.impl.portal.PermissionStore`
  `Changed` signals for table `"accounts"` (ids `"app-key"` and `"identity"`)
  and reconciles against `PermissionStore` when present on the bus: revoking
  or deleting an app's `app-key` or `identity` grant removes the app's stored
  key for the active account and republishes the binding if published. While
  the account, keyring, permission store or homeserver cannot be read (no
  access token included), the entry is kept and the check is retried every
  minute: dropping it early would let the next publish merge the key back
  from the profile.
- When publishing (`SetPublished(true)`, `AddAppKey`, `RemoveAppKey`, or
  after permission revocation), `identityd` reads the existing
  `org.tunaos.p2panda.keys` profile field on the homeserver. If it parses as
  a valid binding for the active `user_id` with the same identity key and
  creation time and its device signature verifies against either our own
  device or a cross-signed own device, its `app_keys` are merged with this
  machine's local `app_keys` for that user (local entries override by
  `app_id`, and `RemoveAppKey` and revocation exclude removed `app_id`s). If
  the merged total would exceed `MAX_APP_KEYS` (64), publishing fails cleanly
  with an error before writing to the homeserver rather than dropping another
  machine's keys. `WhoAmI` reports `published` as `true` on every machine
  whose own or cross-signed own device signed the published binding for the
  active account and identity key when all of that machine's local
  `app_keys` for that account are present in it.

### Resolving

`ResolveUser` returns the identity key first, then app keys. `ResolveKey`
accepts either. `ResolveIdentityKey` accepts only the identity key.
`tuna-assisted` uses it: otherwise any app with a published key could pair
for remote help as the verified person. Verification is unchanged and still
needs the cross-signing chain.

## Limits and open questions

- **One profile field, several machines.** App keys are stored per machine
  (private keys do not move, so each machine's install has its own). While
  cross-signed own devices merge their `app_keys` when publishing, machines
  without cross-signing cannot merge another device's entries, concurrent
  publishes still race on the single profile field, and the identity record
  does not model separate devices directly (see
  [#3569](https://github.com/tuna-os/tuna-desktop/issues/3569)).
- **The same app on two machines (accepted v2 limit).** Each install has its
  own app key, but the binding holds one entry per `app_id` and local entries
  override. The two machines overwrite each other's key every time they
  publish, only the key published last resolves, and the other machine reads
  `published` as `false` until it publishes again, which in turn does the same
  to the first. Holding both needs per-device entries
  ([#3569](https://github.com/tuna-os/tuna-desktop/issues/3569)).
- **Removal is per machine (accepted v2 limit).** A key removed or revoked on
  one machine returns to the profile the next time another machine that still
  stores it publishes. It has to be removed on each machine that stores it.
- **Rollback (accepted v2 limit).** A homeserver can replay an older,
  validly signed binding that still names a removed key. Version 1 had one
  unchanging key, so this is new. Because `publish` merges `app_keys` from
  any validly signed binding it reads from the homeserver (excluding only the
  app being removed or revoked in that call), a replayed older binding's
  removed key is re-signed into the newly published record and persists
  across subsequent publishes rather than being overwritten. Mitigating
  rollback with a monotonic counter or a signed revocation list (or
  tombstones) is deferred to a future binding revision; multi-device
  modeling is tracked in
  [#3569](https://github.com/tuna-os/tuna-desktop/issues/3569).
- **An uninstalled app's key** stays until removed or until its
  permission-store grant is revoked or deleted.
- **A key that is only in the profile** (`AddAppKey` wrote it and the local
  save then failed) has no entry for a revocation to act on. It stays until
  `RemoveAppKey`.
- **Publishing.** The consent does not turn publishing on. Whether it should
  offer to is the owner's call.
- **App ID disclosure (accepted v2 trade-off).** The published `app_keys`
  field reveals which apps a person uses. In v2 this is accepted because the
  `app-key` consent dialog explicitly discloses that publishing exposes the
  key and that the person uses the app, and publishing remains off by
  default.
- **Which key is whose app.** Peers get keys, not app IDs, over D-Bus.
