# Device management (MDM): a future design

Status: **research**, 2026-12-10 (claims verified 2026-12-13). Design only. Nothing here is approved
for implementation, and nothing is built. Tracking: #1752. The owner asked for it as a
future direction:

> Tuna-desktop should support open standards and protocols for SSO and
> ideally freeipa and sssd (AD) too along with MDM future

Companions: [auth-primitives.md](auth-primitives.md) (our login stack and
its coexistence with SSSD), and
[accounts-cloud-login.md](accounts-cloud-login.md).

## What "MDM" would mean here

Three separate jobs, which existing tools split differently:

1. **Policy.** Settings an administrator sets and a user cannot change.
2. **Enrolment.** Binding a machine to an organisation, and to a user
   identity, so that policy and reporting reach the right machine.
3. **Compliance and inventory.** Reporting what a machine is: its image
   and version, its disk encryption, its apps, and whether policy holds.

On an image-based system the image already fixes most of what a
traditional MDM enforces, so a Tuna MDM is smaller than a Windows or macOS
one: what is left is configuration in `/etc`, the update policy, and the
app policy.

## Policy surfaces

| Surface | Mechanism | Where it lives on Ohio | Notes |
|---|---|---|---|
| Desktop settings | dconf system databases and **locks**: `/etc/dconf/profile/user` (`user-db:user`, `system-db:local`), keyfiles in `/etc/dconf/db/local.d/`, locks in `/etc/dconf/db/local.d/locks/`, then `dconf update` | `/etc` (writable, merged on update) | Ohio layers Dakota's defaults through its own dconf databases already; a policy database sits above them |
| Shell extensions | `org.tuna.shell.extensions` keys `enabled-extensions`, `disable-user-extensions`, `revoked-capabilities`, plus built-in feature schemas (`org.tuna.shell.dock`, `org.tuna.shell.blur`, `org.tuna.shell.tray`) in `share/glib-2.0/schemas/org.tuna.shell.gschema.xml` | dconf | Tuna does not run GNOME Shell extensions or implement `org.gnome.shell`'s `allow-extension-installation`; `org.gnome.shell` `enabled-extensions` is only imported on first start (`gnome-migrated`) or matched for built-in ports. Locking `org.tuna.shell.extensions` (`enabled-extensions`, `disable-user-extensions=true`, `revoked-capabilities`) enforces an extension allowlist and capability bounds |
| Privileged actions | polkit rules in `/etc/polkit-1/rules.d/` (JavaScript, duktape since polkit 126) | `/etc` | Admin is `wheel` membership; IdP groups map to it through our userdb provider or SSSD |
| Apps | Flatpak remote filters (`flatpak remote-modify --filter`, allow and deny patterns, stored in `xa.filter`); malcontent's per-user app filter | `/etc/flatpak`, `/var/lib/flatpak` | TunaOS images use `flatpark` as their only remote; a filter narrows it further. `flatpak remote-modify --filter` writes a fallback copy at `/var/lib/flatpak/repo/<remote>.filter`, whereas `remotes.d` drop-ins require an explicit copy (`flatpark-filter-copy.service` in `projectbluefin/common`) for sandboxed stores to read |
| App store | Bazaar (`io.github.kolunmi.Bazaar`) is built with `hardcoded_main_config_path=/run/host/etc/bazaar/bazaar.yaml`, `hardcoded_blocklist_path=/run/host/etc/bazaar/blocklist.txt` and `hardcoded_content_config_path=/run/host/etc/bazaar/config.yaml` (`kolunmi/bazaar`); Ohio mounts `filesystems=host-etc` via `/var/lib/flatpak/overrides/io.github.kolunmi.Bazaar`. `/etc/bazaar/bazaar.yaml` configures `yaml-blocklist-paths` (on Ohio: `/run/host/etc/bazaar/blocklist.yaml`), `txt-blocklist-paths` and `curated-config-paths` (`/run/host/etc/bazaar/tuna-curated.yaml`, `/run/host/etc/bazaar/curated.yaml`) | `/etc/bazaar/` | **Honours system blocklists** listed in `bazaar.yaml` or at `/etc/bazaar/blocklist.txt` (hides apps from search and browse only; already-installed apps still receive updates and CLI `flatpak` is unaffected; no `.d/` drop-in scan). **Reads Flatpak remote filters** via `libflatpak` (`flatpak_installation_list_remote_refs_sync`), provided the filter is visible inside Bazaar's sandbox (`/var/lib/flatpak/repo/<remote>.filter` or `/run/host/etc/...`) |
| OS image and updates | bootc: the image reference and digest (`bootc switch IMAGE@sha256:…`), signature policy (`/etc/containers/policy.json`, sigstore), the update timer and its window | `/etc`, systemd timers | Pinning a digest stops updates; an MDM sets a channel and a window instead, and reports the booted digest |
| Browsers | Firefox `policies.json`; Chromium/Chrome managed policies (`/etc/chromium/policies/managed/`, `/etc/opt/chrome/policies/managed/`) | `/etc`, and Flatpak-specific paths per browser | Needed for Kerberos SPNEGO allowlists and for extension and download policy. Flatpak Firefox (`org.mozilla.firefox`): `org.mozilla.firefox.systemconfig` extension at `/var/lib/flatpak/extension/org.mozilla.firefox.systemconfig/<arch>/stable/policies/policies.json`. Flatpak Chromium (`org.chromium.Chromium`): `org.chromium.Chromium.Extension` at `/var/lib/flatpak/extension/org.chromium.Chromium.Extension.<id>/<arch>/1/policies/managed/*.json`. Flatpak Chrome (`com.google.Chrome`): mounts `--filesystem=host-etc` and symlinks `/run/host/etc/opt/chrome/policies/{managed,recommended,enrollment}` at launch |
| Network | NetworkManager connection profiles (Wi-Fi 802.1X, VPN) in `/etc/NetworkManager/system-connections/` | `/etc` | Certificates from the enrolment CA |
| Login | our broker's `/etc/tuna/auth.d/*.toml` (providers, allowlist, admins); `sssd.conf` for directories | `/etc` | Already part of the login design |
| Disk | LUKS with TPM2 (`systemd-cryptenroll`); recovery-key escrow | — | Escrow to the MDM server is a compliance feature, and a sensitive one |

## Enrolment

- **With SSSD (FreeIPA, AD).** Joining the realm (`realm join`, or
  Settings → Users → Enterprise Login) already gives the machine an
  identity: a host principal and keytab. FreeIPA also delivers host-based
  access control, sudo rules and SELinux user maps through SSSD. AD's
  Group Policy reaches Linux only as SSSD's GPO-based access control
  (`ad_gpo_access_control`); there is no GPO-to-dconf bridge in SSSD.
  *Fleet Commander* (GNOME/Fedora) once delivered dconf, GOA and
  NetworkManager profiles through FreeIPA and SSSD; it is dormant
  (`fleet-commander/fc-admin` last pushed 2022-05-06, `fc-client`
  2021-06-21).
- **With our broker.** The broker already registers one OAuth client per
  machine ("Tuna login on <hostname>", RFC 7591), so the IdP knows the
  machine. Enrolment would add a machine key generated in the TPM and a
  certificate from the organisation's CA, used to authenticate the MDM
  agent (mutual TLS). The enrolling person's identity is the one that
  signed in at Initial Setup.
- **Unenrolment** removes the policy databases and the machine
  certificate, and revokes the broker's client.

## Compliance and inventory

- **osquery** (Apache-2.0 / GPL-2.0) exposes the machine as SQL tables and
  is the de facto open agent. **Fleet** (`fleetdm/fleet`, MIT core with
  proprietary `ee/`) manages osquery fleets: MIT core gives inventory,
  live queries, scheduled compliance policies (including osquery
  `disk_encryption` and `mounts` tables) and Linux scripts; Fleet
  Premium (`ee/`) adds Linux LUKS disk-encryption enforcement and
  recovery-key escrow (prompting desktop users via `fleetd`/Orbit and
  `zenity`).
- **Wazuh** (GPL-2.0): security monitoring and configuration assessment on
  an osquery-like agent of its own.
- GNOME itself has no compliance reporting daemon; on Fedora,
  **OpenSCAP** (`oscap`) with **ComplianceAsCode** (`scap-security-guide`,
  which includes `dconf_ini_file` checks for GNOME settings and locks)
  and **complyctl** (`complyctl-openscap-plugin`, OSCAL/ARF reports)
  provide point-in-time baseline scans rather than continuous fleet
  telemetry. Our own facts worth reporting: the booted image digest and
  its signature status (`bootc status --json`), pending updates, LUKS
  and TPM state, Secure Boot, the Flatpak list, and whether the policy
  databases match.

## Open protocols

There is no open, widely adopted MDM protocol for Linux desktops. The
protocols that exist are tied to a platform: Apple's MDM protocol, and
Microsoft's MS-MDM, which builds on OMA-DM (an open standard from the Open
Mobile Alliance, also used on phones). Linux tools use their own agent
APIs (osquery's TLS API with Fleet; Landscape's client; Salt and Ansible
for configuration). So the likely shape is: an osquery agent for
reporting, plus a small Tuna agent that applies a signed policy bundle
(dconf keyfiles and locks, polkit rules, Flatpak filters, browser
policies, update window) to `/etc`. The bundle format would be ours, but
made of the formats above, which are all open and documented.

## Candidate open-source servers

| Server | Licence | Fits | Gaps |
|---|---|---|---|
| Fleet | MIT (core); proprietary `ee/` | osquery inventory and queries; scripts; Linux support (LUKS escrow in `ee/`) | policy is scripts, not declarative desktop settings |
| FreeIPA | GPL-3.0 | identity, host enrolment, HBAC, sudo; already in the SSSD path | no desktop settings since Fleet Commander went dormant |
| Wazuh | GPL-2.0 | compliance checks, security events | heavy; not a settings manager |
| Salt or Ansible (AWX) | Apache-2.0 / GPL-3.0 | declarative configuration of `/etc` | not an MDM: no enrolment, no user-facing state |
| Canonical Landscape | Client `GPL-2.0`, UI `AGPL-3.0`, server commercial (Ubuntu Pro / `license.txt`) | Ubuntu fleet management | Ubuntu/Debian-centred (`apt`/`dpkg`); no official Fedora or bootc support |

## What a first experiment would be (not approved)

1. A policy bundle applied by a systemd service from a signed file in
   `/etc/tuna/policy.d/`: dconf locks, a Flatpak filter, the bootc update
   window.
2. osquery in the image, off by default, enabled by enrolment.
3. A Fleet server in a throwaway container, and an Ohio VM reporting to it.

## Open questions

1. Is the policy bundle a Tuna format at all, or do we ship only the
   pieces (dconf, polkit, filters) and let Salt or Ansible place them?
2. Which identity enrols a machine: the person, the organisation's IdP,
   or a FreeIPA host principal when there is one?
3. Recovery-key escrow: where, and who may read it?
4. **Answered (2026-12-13):** Does Bazaar honour a system blocklist, and
   does it read Flatpak's remote filters? **Yes to both, with caveats**
   (see the Apps and App store rows above): Bazaar honours blocklists
   listed in `/etc/bazaar/bazaar.yaml` and `/etc/bazaar/blocklist.txt`
   when `filesystems=host-etc` is set (UI search/browse hiding only, not
   installed-app updates or CLI `flatpak`), and `libflatpak` enforces
   remote filters in Bazaar as long as the `.filter` file is placed
   inside `/var/lib/flatpak/repo/<remote>.filter` or `/run/host/etc/...`.
