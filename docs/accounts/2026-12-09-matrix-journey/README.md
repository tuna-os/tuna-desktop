# Matrix account in Ohio's Settings: journey through Corral, 2026-12-09

`scripts/tuna-corral-accounts-journey` ([how it works](../../accounts-matrix-journey.md))
ran the accounts phase-1 exit criterion
([#1546](https://github.com/tuna-os/tuna-desktop/issues/1546)) on Ohio's published
`:testing` image, once against Spindle's built-in OAuth provider and once
against Synapse with the Matrix Authentication Service (MAS).

```text
ghcr.io/tuna-os/ohio:testing
  = ghcr.io/tuna-os/ohio@sha256:b6cb376b5cc5ef6552833802efbb3ccc302ec4f1d2d9e9c6aa0dce5edab19c7d
    created 2026-12-09T00:05:29Z, IMAGE_VERSION 20261209 (build-ohio run 48148720021, ohio 517a0ec8e)
```

`bootc status` in the guest reported the same digest (`booted_digest` in both
manifests). The image carries the GNOME Online Accounts patch queue as of
tuna-os/ohio#52, patches `0001` to `0003`. It was built before `0004`
(tuna-os/ohio#89) and `0005` (tuna-os/ohio#93) were added. Settings is GNOME
Settings 51.1, and the browser is the Firefox Flatpak that Ohio preinstalls.

## The VM and the servers

**The VM.** `tuna-q-accounts-1546b` was a KubeVirt guest on node `karnataka`,
built with `corral bootc create --user tuna-test --password-stdin` (fixture
password `tuna`). It had 4 vCPUs, 6 GiB of RAM, a 40 GiB disk and the USB
tablet, and its console was 1280x800 with no GPU. The brief asked for a
local QEMU VM. This host has no `/dev/kvm`, and a stuck `sync()` here (an
`ntfs-3g` mount left over from another session) hung `bootc install
to-disk` at `sfdisk`, so the VM ran on the cluster instead.

**The servers.** All four were throwaway containers on the host's loopback,
with no federation. The guest reached them on its own loopback through
`virtctl ssh -R`:

| Server | Image | Port |
|---|---|---|
| Spindle | `ghcr.io/tuna-os/spindle:v0.1.9` | 18108 |
| Synapse | `ghcr.io/element-hq/synapse:latest` (1.167.0) | 18109 |
| MAS | `ghcr.io/element-hq/matrix-authentication-service:latest` (v1.31.0) | 18180 |
| Postgres for MAS | `postgres:17-alpine` | 55433 |

The test users were `@alice:127.0.0.1:18108` on Spindle, registered through
open loopback registration, and `@bob:127.0.0.1:18109` on MAS, created with
`mas-cli manage register-user`. Their passwords were random and kept in
0600 files.

Spindle (`spindle.toml`):

```toml
[server]
name = "127.0.0.1:18108"
bind = "127.0.0.1:18108"
public_base_url = "http://127.0.0.1:18108"
[storage]
path = "/var/lib/spindle/data"
[federation]
enabled = false
[auth]
builtin_oidc = true
```

Synapse (`homeserver.yaml`, from `generate`, minus secrets) changed:

```yaml
server_name: "127.0.0.1:18109"
listeners:
  - port: 18109
    bind_addresses: ['127.0.0.1']
    type: http
    resources: [{names: [client], compress: false}]
public_baseurl: "http://127.0.0.1:18109/"
enable_registration: false
federation_domain_whitelist: []
matrix_authentication_service:
  enabled: true
  endpoint: "http://127.0.0.1:18180/"
  secret: "<matrix.secret from the MAS config>"
```

MAS (from `mas-cli config generate`, minus secrets) changed:

- `http`: binds `127.0.0.1:18180` and `localhost:18181`, with
  `public_base` and `issuer` set to `http://127.0.0.1:18180/`;
- `database.uri` points at the Postgres above;
- `matrix`: homeserver `127.0.0.1:18109`, endpoint
  `http://127.0.0.1:18109/`;
- `policy.data.client_registration` sets `allow_insecure_uris`,
  `allow_host_mismatch` and `allow_missing_contacts` to `true`. MAS refuses
  `http` client metadata without them.

Nothing else touched a real server or account.

## The runs

Both runs used one script, with screen positions and browser input passed
on the command line:

```sh
J=(scripts/tuna-corral-accounts-journey --vm tuna-q-accounts-1546b --kube-context karnataka-k3s
   --image ghcr.io/tuna-os/ohio@sha256:b6cb376b… --out docs/accounts/2026-12-09-matrix-journey
   --provider-input esc --provider-input sleep:2 --provider-input click:760,662
   --after-browser-input sleep:3 --after-browser-input esc --after-browser-input ctrl+w
   --remove-input click:760,278 --remove-input sleep:2 --remove-input click:640,612
   --remove-input sleep:2 --remove-input click:723,478)
FORM=(--browser-input click:1100,700 --browser-input tab --browser-input 'type:{user}'
      --browser-input tab --browser-input 'type:{password}' --browser-input ret)
"${J[@]}" --label spindle --homeserver http://127.0.0.1:18108 --tunnel-port 18108 \
  --matrix-id http://127.0.0.1:18108 --username alice --password-file <file> "${FORM[@]}"
"${J[@]}" --label synapse-mas --homeserver http://127.0.0.1:18109 --login-api http://127.0.0.1:18180 \
  --tunnel-port 18109 --tunnel-port 18180 --matrix-id http://127.0.0.1:18109 \
  --username bob --password-file <file> "${FORM[@]}" \
  --browser-input sleep:5 --browser-input esc --browser-input click:640,584
```

- **Spindle** ran 14:32 to 14:43 UTC. All 10 steps passed
  (`manifest-spindle.json`).
- **Synapse+MAS** ran 14:43 to 14:52 UTC. Nine steps passed. The token step
  failed on its third check (`manifest-synapse-mas.json`), which is
  [defect 3](#defects-found).

Earlier attempts on the same VM did not reach a result. Cluster API
timeouts made `corral pointer` and `corral screenshot` fail or hang, and a
network outage stopped one run. These attempts accepted Firefox's
first-run terms dialog and left one Spindle sign-in abandoned (the provider
showed "The sign-in page did not return in time", with Try Again). After
them the script retries Corral when the console is not ready, and the
recorded runs start from Settings with no browser open. The Spindle device
`TUNA17F9FA5209D0` in `devices_before` predates the journey: it came from a
host-side goa-daemon test.

| # | Step | Spindle | Synapse+MAS | Review of the frames |
|---|---|---|---|---|
| 01 | preflight | pass | pass | Session left as the last run left it |
| 02 | session | pass | pass | Tuna session, unlocked; `goa-daemon` runs |
| 03 | settings | pass | pass | Online Accounts, Connect an Account. **The Matrix row is the last one, titled "Other" with no icon and no description** ([defects 1 and 2](#defects-found)) |
| 04 | provider | pass | pass | The "Matrix" dialog: "Sign in with your Matrix ID…", the Matrix ID entry, Sign In |
| 05 | sign-in | pass | pass | Firefox on the server's page. Spindle: "Sign in to 127.0.0.1:18108 / GNOME Online Accounts (127.0.0.1:PORT) is asking to sign in as you". MAS: its Sign in page. The browser opened exactly the advertised `authorization_endpoint` |
| 06 | browser | pass | pass | The provider's loopback page: "You are signed in. You can close this window and return to Settings." Before it, the input accepted MAS's consent page. This run has no frame of that page. A manual pass earlier showed "…set up GNOME Online Accounts (tunaos.org) with your 127.0.0.1:18109 account", with Continue. The URL bar shows the one-time code, already redeemed |
| 07 | account | pass | pass | Settings, Your Accounts: "Matrix / @alice:127.0.0.1:18108" (or `@bob…`), with an empty icon space |
| 08 | token | pass | **fail** | Settings unchanged (D-Bus step) |
| 09 | refresh | pass | pass | Settings unchanged (D-Bus step) |
| 10 | remove | pass | pass | Your Accounts is gone; Connect an Account as in 03 |

### What apps saw on D-Bus

| | Spindle | Synapse+MAS |
|---|---|---|
| `Matrix.UserId` | `@alice:127.0.0.1:18108` | `@bob:127.0.0.1:18109` |
| `Matrix.HomeserverUrl` | `http://127.0.0.1:18108` | `http://127.0.0.1:18109` |
| `Matrix.DeviceId` | `TUNA8HM2AMLF2AH4`, in the server's device list | `TUNA5RB2KM75RCH8`, in Synapse's device list |
| `Matrix.AccountManagementUrl` | `http://127.0.0.1:18108/account/` | `http://127.0.0.1:18180/account/` (MAS) |
| Interfaces | Account, Chat, Matrix, OAuth2Based | the same |
| `GetAccessToken` | works for that device (`whoami`), `expires_in` 3494 | works for that device, `expires_in` 300 |
| After the expiry is moved to the past | a new token, same device, the refresh token rotated, the old refresh token refused `invalid_grant`, `EnsureCredentials` ok | the same |
| Removed in Settings | device gone from the server's list; both access tokens get 401 `M_UNKNOWN_TOKEN` | the same (MAS ended the session; Synapse dropped the device) |

The exit criterion holds on both servers. The account added in Settings
shows there, `GetAccessToken` refreshes, and removing the account revokes
the device.

## Defects found

1. **Settings titles the Matrix row "Other".** GNOME Settings 51.1 keeps
   its own titles for the providers it knows
   (`panels/online-accounts/cc-online-account-provider-row.c`). Any other
   provider becomes "Other", with no description. The fix is
   [`gnome-control-center-0001-provider-name.patch`](gnome-control-center-0001-provider-name.patch),
   which falls back to `goa_provider_get_provider_name()`. It applies to
   the 51.1 tarball, and `gcc -fsyntax-only` passes against GTK 4,
   libadwaita and the fork's GOA headers. Ohio would carry it in
   `patches/gnome-control-center/`, next to the queue that tuna-os/ohio#101
   starts for the Color Filters patch (`elements/tuna/gnome-control-center.bst`).
2. **No provider icon.** The provider asked for `goa-account-matrix`, then
   `goa-account`, and no theme has either. That leaves the empty space in
   frames 03, 04 and 07. Fixed in the fork,
   [gnome-online-accounts#2](https://github.com/tuna-os/gnome-online-accounts/pull/2).
3. **Every `GetAccessToken` refreshed against MAS.** The provider refreshed
   any token with five minutes or less left, and MAS issues five-minute
   tokens, so two calls a second apart returned different tokens. Each
   refresh worked, but each one rotated the refresh token. Fixed in the
   same fork PR, which refreshes within a fifth of the token's lifetime.
4. **Ohio's `0005` test never passed.** Its fake homeserver had no main
   loop. Fixed in the same fork PR. The fork PR also folds Ohio's `0004`
   and `0005` into `tuna/3.58`, so the queue can be exported again from one
   place.

A rerun on an Ohio image built with the new patch queue should then pass
all 20 steps, and show a "Matrix" row with an icon in frames 03 and 04.
