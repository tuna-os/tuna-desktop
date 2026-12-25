# Extensions marketplace

Status: **proposed**, 2026-12-22, for
[#1574](https://github.com/tuna-os/tuna-desktop/issues/1574). Design only:
nothing here is built. Where a choice is open, this document lists the
options and recommends one; the maintainer decides
([Open decisions](#open-decisions)).

The marketplace lets a person find a Tuna extension, see what it may do,
install it from a signed catalogue, and keep it updated. It builds on the
extension API v1 in [extensions](../extensions.md) and on
[spek 005](../../.spektacular/specs/20260927170321-a01f0015-extension-broker-and-api.md),
whose acceptance criterion A6 asks for documented and tested install,
update, disable, remove and permission-review flows.

## Summary

- **Our own catalogue, never extensions.gnome.org.** Its extensions are
  JavaScript for GNOME Shell's process and cannot run on Tuna.
- **Recommended source:** a reviewed git repository that publishes a static,
  signed index and packages built from source.
- **Every byte is verified before use.** Signed metadata names each
  package's hash and size, and protects against rollback and stale
  mirrors.
- **Per-user install, no root,** in a store separate from hand-installed
  extensions.
- **Nothing is granted by default or by an update.** The person approves
  each capability, with the tray icons it may hide, and each sandbox
  exception. New ones need a new approval.
- **The sandbox is mandatory for marketplace extensions.** Today it is
  opt-in and leaves D-Bus, non-TCP traffic, signals and more unfiltered, so
  [several gaps](#containment-gaps-to-close-first) block the first release.

## Prerequisites

No marketplace code starts until both have landed. One has:

1. **The extension broker, spek 005: outstanding.** API v1 is its first
   slice. Moving the broker out of the shell
   ([ADR 0014](../adr/0014-extension-broker-process.md)) and the applet
   contract ([ADR 0012](../adr/0012-out-of-process-panel-applet-contract.md))
   still await an owner decision. Roadmap
   [decision gate 6](../roadmap.md#global-decision-gates) must also pass.
2. **The Extensions & Tweaks panel,
   [#1573](https://github.com/tuna-os/tuna-desktop/issues/1573): met.** It
   was completed on 2026-12-20. `tuna-extensions`
   (`crates/shell-gtk/src/extensions_app.rs`) lists, configures and enables
   extensions and revokes their capabilities. The marketplace is a page of
   that window, not a second app, and shares its list of capabilities,
   faults and logs.

Once spek 005 has landed too, implementation stays `tier/later`.

### Containment gaps to close first

API v1 was designed for extensions the image ships or the user installs by
hand. These facts about the current code are acceptable there and not for
code offered to everyone. The rows marked † were confirmed on 2026-12-22 by
running a probe under the current rules with an empty `[sandbox]` table
(Landlock ABI 11):

| Today | Why it blocks | Needed |
|---|---|---|
| A manifest without `[sandbox]` runs unconfined | It has the user's files and network | Marketplace extensions are always confined; a missing table means the default deny |
| On a kernel without full Landlock support the extension still runs | The prompt would promise limits that are not enforced | Refuse to launch when any containment listed in this table cannot be applied, not only the rules the code has today |
| Only TCP is filtered. UDP †, which carries DNS and QUIC, is not, and neither is any other socket type | An extension with no network approval can still send data out | A private network namespace, with a mediated path that opens only approved ports, and a seccomp allow-list of socket families and types. Landlock's own UDP rules (ABI 10) cover UDP alone |
| Unix-socket connects, the session bus and abstract sockets † included, are filtered only for an extension that declares the optional `dbus-talk` key, and sockets with a path only on Landlock ABI 9 or later | An extension could ask the user's systemd to start an unconfined process, which escapes the sandbox, or reach the keyring and other apps | A filtering bus proxy with an allowlist of names, and no other socket reachable, by path or abstract name |
| Signals, priorities and resource limits of the user's other processes are not protected † | An extension can kill, slow or starve the shell, the compositor or any app | A private PID namespace, so other processes cannot be named. Landlock's signal scope (ABI 6) covers signals alone |
| File metadata is not protected: `chmod`, timestamps and extended attributes can be changed on files the extension cannot open † | It can expose private files to other accounts, or break them | A private mount namespace that holds only the permitted paths, with read-only ones mounted read-only. Landlock has no rule for this |
| All of `/dev` and `/proc` is readable: terminals in `/dev/pts`, other apps' files in `/dev/shm`, and the command lines of other processes † | It can read what is typed in a terminal, and secrets in shared memory or arguments | A minimal private `/dev`, a `/proc` that shows only its own processes, and a private IPC namespace |
| No system-call filter | Kernel keyrings, nested user namespaces and rarely used kernel interfaces stay reachable | A seccomp filter that denies them |
| Settings are reachable through dconf | An extension could enable itself or change its own grants in `org.tuna.shell.extensions` | Private per-extension settings storage; no access to the shared database |
| `revoked-capabilities` is a deny-list: whatever the manifest declares and the user has not revoked is granted | An update that adds a capability would get it silently | An allow-list of approved grants for marketplace extensions |
| The resource scope is skipped, with a log line, when the user manager is unavailable | Memory, task and CPU limits would be missing | Refuse to launch without the scope |
| The extension is moved into its scope after it has started | A child it forks first stays outside the limits, and outside what a revocation stops | Create the scope first and start the extension inside it |
| `[settings]` may name any schema, the system's included | The Extensions window could offer a system setting under a misleading title | The schema must come from the package, with an id that starts with the extension's id |

The table lists what is known today and is not a proof of completeness.
The namespaces recommended above deny whole classes of access, so prefer
them to adding one rule per finding. The independent review before release
starts from this table and looks for what it misses.

Closing the gaps belongs to spek 005 follow-ups, each with its own issue and
security review.

## Goals and non-goals

Goals: discovery, signed install, understandable permissions, safe updates,
fast revocation, and full use offline once installed.

Non-goals:

- GNOME Shell extensions, or any in-process code.
- Themes, apps (Flatpak covers them) and system-wide installs. An image
  keeps shipping its own extensions in `/usr/share`.
- Payments, ratings, comments and accounts.
- New extension capabilities. The marketplace distributes what the API
  allows and adds nothing to it.

## Catalogue source

extensions.gnome.org is excluded as a source, a mirror and a search
backend. The `gnome-uuid` manifest key may still tell a person which GNOME
extension an entry replaces, but it must not enable a marketplace
extension by itself.

| Option | For | Against |
|---|---|---|
| **A. Reviewed git repository, static signed index over HTTPS** (recommended) | Public review history; no server to run or breach; any static host or mirror works | Review is maintainer work; publishing is not instant |
| B. A Flatpak remote | Mature signing, updates and sandbox | Extensions are launched by the broker on an inherited socket, not as apps; two permission models to reconcile |
| C. An OCI registry with signed artifacts | TunaOS already publishes and verifies images this way | No listing or search, so an index is needed anyway; a registry client on the desktop |
| D. A dynamic web service | Instant publishing, server-side search | An always-on, attackable service that sees what each person searches for |

With option A:

- **Submission.** A publisher opens a pull request with a source
  repository, a pinned commit, a build recipe and the manifest. Reviewers
  check the source, the need for each capability, tray rule and sandbox
  exception, the licence, and the name and icon for impersonation. They
  refuse a tray rule that matches more than the app it replaces, such as
  one that names only a shared runtime like `python3` or `electron`.
- **Build.** The catalogue's CI builds the package from the pinned commit.
  Publishers do not upload binaries, so the reviewed source is what ships.
  Builds run without signing keys and with network limited to pinned
  dependencies.
- **Identity.** An id is a reverse-DNS name whose domain or forge account
  the publisher proves control of. `org.tuna.*` is reserved. An id is
  never reassigned, even after its extension is removed. A change of
  publisher is shown to users as a permission change is.
- **Index.** One file with, per extension: id, name, summary, publisher,
  source URL, licence, declared capabilities, `[[supersedes-tray-item]]`
  rules and sandbox exceptions, API version, architectures, release number, package hash and size, and
  status ([revocation](#revocation)). The version belongs here, not in the
  manifest, whose parser rejects unknown keys on older shells.
- **Privacy.** The client downloads the whole index and searches locally.
  It sends no identifier, search term or list of installed extensions.
  Pictures are fetched only when a page is opened. The host still sees the
  client's address and which packages it downloads.
- **Rendering.** Catalogue text is plain text under the rules API v1
  applies to extension text: bounded, no markup, no control or bidi
  characters. Pictures are untrusted input, size-limited and decoded
  outside the shell.

An image may point at another catalogue, or turn the marketplace off, with
a dconf default or lock. The app offers no "add source" button in the
first version.

## Package signing and verification

### Signing scheme

| Option | For | Against |
|---|---|---|
| **A. TUF metadata with Ed25519 keys** (recommended) | Designed for this: covers rollback, freeze and mix-and-match attacks, key rotation, and an offline root | More metadata to operate |
| B. One detached signature per package | Smallest to build | No protection against old or withheld versions; one lost key ends trust in everything |
| C. Sigstore keyless signatures | No long-lived key; public transparency log; TunaOS already uses cosign | Proves who built a package, not that it is current; still needs a signed, expiring index |

Option A can add option C later as build provenance that the catalogue's
CI checks before it signs.

With option A, roles are separated so that one stolen key is not enough:

| Role | Signs | Key |
|---|---|---|
| Root | The other roles' keys | Offline, several holders, a threshold of them needed |
| Targets | The index: package hashes, sizes and status | Offline or hardware-backed, used by a person after review |
| Snapshot | Which index version is current | Online, in the publishing job |
| Timestamp | Freshness, with a short expiry | Online, in the publishing job |

The first root metadata ships in the Tuna Desktop package, so trust starts
from the already verified operating system image. Pull-request jobs never
see a key.

### What the client verifies

In this order, stopping at the first failure and changing nothing:

1. The metadata chain from the shipped root: signatures, thresholds,
   expiry, and version numbers no lower than those last seen.
2. The entry: allowed status, supported API version and architecture, and
   a release number no lower than the installed one.
3. The download: capped at the signed size while streaming, then its
   SHA-256 hash. Nothing is unpacked before this passes.
4. The archive: regular files and directories only. Links, device nodes,
   absolute paths, `..`, duplicate names, set-id bits, and file counts or
   unpacked sizes over the limit are refused.
5. The manifest: it parses with the shell's own parser, and its id, name,
   API version, capabilities, `[[supersedes-tray-item]]` rules and sandbox
   exceptions equal the signed entry's. The prompt therefore shows what
   will be enforced.
6. The files the manifest names: `exec` is a relative path, without `..`,
   to an executable regular file inside the package. Today's parser accepts
   any absolute path, even in a user manifest, so this is a new rule for
   the *marketplace* origin. Without it a package could launch, and be
   granted, a program that the hash check does not cover. The settings
   schema and pictures must be inside the package too.

Before each launch the shell or broker checks every installed file, `exec`
included, against hashes recorded from the verified package, and repeats
checks 5 and 6. That detects corruption and partial writes. It
does not stop another process of the same user
([threat model](#untrusted-code-threat-model)).

The client is an unprivileged process separate from the shell. Neither the
shell nor the compositor parses downloads or waits on the network. There
is no "install anyway" for a failed check.

### Package contents

A compressed tar archive with the manifest, the executable, icons,
pictures, a settings schema and the licence text. It has no install
scripts or hooks. Icon names must start with the extension's id, so one
package cannot supply another's icon. The settings schema's id must start
with the extension's id for the same reason.

## Install location

| Option | For | Against |
|---|---|---|
| **A. Per-user store, `$XDG_DATA_HOME/tuna/marketplace/<id>/<release>/`** (recommended) | No root; works on image-based systems; separate from hand-installed files | The user's other processes can modify it |
| B. `$XDG_DATA_HOME/tuna/extensions/`, as for manual installs | Works with today's discovery | Loses the origin, so the shell cannot know to require the sandbox and the approved grants |
| C. A root-owned store behind a privileged service | Same-user processes cannot modify it | A root service handling untrusted downloads; one user's choice affects others |

With option A:

- Today's discovery reads only `tuna/extensions/`, so an older shell
  ignores the store instead of running its contents unconfined.
- Discovery gains a third origin, *marketplace*, beside *system* and
  *user*. The origin decides the mandatory sandbox and the allow-list.
- An id the system already supplies cannot be installed. If a hand-installed
  copy has the same id, installation stops and says so. Grants belong to
  an origin and an id together, so no copy inherits another's.
- A release directory is written under a temporary name, synced, made
  read-only and renamed into place. An install record then names the
  active release. An interrupted install leaves the previous one active.
- Install records and approved grants live in
  `$XDG_STATE_HOME/tuna/marketplace/`. No extension can write there or to
  the store: a sandbox exception that covers either, directly or through a
  parent directory, is refused.
- Removing an extension stops it, then deletes its releases, grants,
  settings, cache and runtime directory. Files it wrote elsewhere under an
  approved exception stay, and the dialog says so.
- `disable-user-extensions` also stops marketplace extensions.

## Capability grant prompt

Installing does not run anything. Before the first launch the Extensions
window shows one prompt for that extension:

> **Turn On "Example Backup"?**
> By Example Publisher (example.org) · reviewed · source code
>
> **It will be able to**
> - Add a toggle to Quick Settings
> - Send notifications
> - Hide the tray icons it replaces: any icon from the program
>   `example-backup`
>
> **It also asks for access to**
> - Read files in `~/Documents/Backups`
> - Connect to network port 8384 on any computer
>
> Cancel · Turn On

Rules:

- **One line per item,** in the words of `Capability::describe`
  (`crates/extension/src/capability.rs`), never the publisher's. A
  publisher's reason may appear below, marked as theirs.
- **Tray icons are named.** The `supersede-tray-items` line lists every
  `[[supersedes-tray-item]]` rule: the program, item id or title it
  matches, and the names of the icons it would hide now. The rules are
  part of the grant, not a detail of it. The fixed text alone, "Hide the
  tray icons it replaces", does not tell a person that a VPN or security
  tool's icon is among them.
- **Each line has its own switch.** An extension already keeps running when
  a declared capability is refused. Turning off a sandbox exception may
  break it; the prompt says so.
- **Sandbox exceptions are separate from capabilities and stated as they
  are enforced.** Landlock filters TCP by port, not by host, so the prompt
  must not claim "only this computer" unless a stricter mechanism enforces
  it.
- **Some exceptions are never offered.** What can be asked for is an
  [allow-list](#what-an-exception-may-cover), checked by the client, the
  catalogue and the broker.
- **Cancel is the default,** and closing the window is Cancel. The prompt
  belongs to the Extensions window and opens only from a person's action,
  so an extension cannot raise it.
- **Portals stay separate.** Capture, remote input, files chosen by the
  user and similar access keep their own consent (spek 005, R7). A
  marketplace grant never replaces it.
- **Grants are visible and reversible.** The extension's row lists every
  grant with a switch. Turning one off restarts the extension without it at
  once, as `revoked-capabilities` does today.
- **Accessible.** Every line and switch is keyboard-reachable, named, and
  read in order by a screen reader.

The approval is stored as an exact list with the release it was given for:
capabilities, each tray rule with all its fields, and sandbox exceptions.
The broker launches with the intersection of that list and the manifest,
minus anything revoked. A tray rule counts only when it equals an approved
one, because dropping a field makes a rule match more. With no valid record
the broker launches nothing.

If a shell update makes an existing capability allow more, such as a new
`decorate-shell` anchor, approvals given before it do not cover the
addition.

### What an exception may cover

A list of forbidden places is easy to leave incomplete, so the
recommendation is an allow-list. Everything outside it is refused.

| Access | May be requested |
|---|---|
| Write | A named folder inside Documents, Downloads, Music, Pictures or Videos. The extension's private directories need no request |
| Read | The same, and a named file or folder elsewhere that reviewers have agreed holds no credentials |
| Network | Named TCP ports |
| D-Bus | Named services that cannot start programs, change permissions or return secrets |

Paths are resolved again at each launch. A symbolic link inside the home
directory, a parent of an allowed place, or a content folder that is
configured to be the home directory itself is refused.

These examples show what the allow-list must keep out. They are **not
exhaustive**, and are test cases, not the rule:

- **Writes that lead to unconfined code:**
  - `$XDG_DATA_HOME/tuna/extensions/`: a manifest there without `[sandbox]`
    runs unconfined, and replacing a running extension's executable
    restarts it.
  - `$XDG_RUNTIME_DIR/tuna-extension-dev/`, where `tuna-extensions dev`
    registers programs. A bare executable is launched with no sandbox.
  - The marketplace store and its records.
  - `$XDG_DATA_HOME/dbus-1/services/`, `$XDG_DATA_HOME/applications/`, and
    autostart entries and systemd units under `$XDG_CONFIG_HOME` and
    `$XDG_DATA_HOME`.
  - `~/.config/environment.d/`, shell startup files, `~/.local/bin`, and
    the configuration of editors and other programs that can run commands.
- **Reads of credentials:** keyrings, SSH and GPG keys, browser profiles,
  and application settings that hold tokens.
- **D-Bus names that escape the sandbox:** the systemd user manager, the
  Flatpak session helper, the secret service, and Tuna's own control
  interfaces.

The allow-list covers writes to files a person may later run or open, such
as a script in Documents. The prompt says that the extension can change
the files in that folder.

## Updates and revocation

### Updates

- The client fetches the metadata about once a day at a random offset, and
  when the marketplace page is opened. It honours metered connections and
  power saver.
- **Recommended default:** install an update automatically when it asks for
  nothing new. The alternatives are to ask for every update, or to only
  notify. A setting offers manual updates in any case.
- **An update that adds or widens a capability or sandbox exception, adds
  or changes a tray rule, or changes publisher waits.** An update that
  keeps `supersede-tray-items` but hides one more icon is asking for
  something new. The installed release keeps running and the
  row shows "Update needs approval" with only the differences.
- An update passes every check above, is unpacked beside the old release,
  and becomes active when the install record changes. Only that extension
  restarts, without charging its crash budget.
- The previous release is kept. If the new one spends its restart budget,
  the notice offers to go back, unless the older release was revoked.
  That is the only permitted downgrade.
- A release for an unsupported API version is not offered. After a shell
  update that drops an API version, the row explains why the extension is
  off.

### Revocation

"Revocation" means three things, each handled separately:

| What | Who | Effect |
|---|---|---|
| A grant | The user | The extension restarts without it at once |
| A release or extension | The catalogue, through a status in the signed index | See below |
| A signing key | The root key holders | New root metadata replaces it; clients re-verify the index and drop entries only the old key signed |

| Status | New installs | Installed copies |
|---|---|---|
| `delisted` (unmaintained, withdrawn) | No | Keep running; the row says so |
| `vulnerable` | Only the fixed release | Update offered prominently; keeps running until updated |
| `revoked` (malicious or compromised) | No | Stopped, turned off, its files kept but never launched, and a notification names it and the reason |

- A client acts on `revoked` within one minute of verifying the new index.
  It stops the extension's whole process scope, including children.
- There is no one-click override. A developer can still run a local build
  with `tuna-extensions dev`.
- **Limit:** a computer that is offline, or whose network blocks the
  catalogue, learns nothing. When metadata expires, installs and updates
  stop, installed extensions keep running, and after 30 days the page says
  that safety information is out of date. Stopping everything instead would
  let anyone who can block the network turn extensions off.
- A revocation carries an advisory: affected releases, what the extension
  could reach, and what a user should do. Stopping an extension does not
  undo what it already did.

## Untrusted-code threat model

This extends the threat model in
[extensions](../extensions.md#threat-model) and the
[security model](../security-model.md). Marketplace code is untrusted even
after review: review lowers the chance of malice, and containment limits
the damage.

**Protected:** the user's files, credentials and input; what is on screen;
the session's stability; the trust that a prompt means what it says.

**Trusted:** the operating system image and the root metadata in it, the
kernel, the compositor, shell and broker, and a threshold of root key
holders. **Not trusted:** publishers, packages, catalogue text and
pictures, mirrors and the network.

| Threat | Defence | What remains |
|---|---|---|
| A malicious extension reads files, terminals or shared memory, or sends data out | Mandatory sandbox with no home access and no socket of any type by default, private `/dev` and `/proc`, D-Bus allowlist, per-item consent. Today's sandbox does not provide all of this ([gaps](#containment-gaps-to-close-first)) | It can misuse what the user approved. File access plus network access means the data can leave; the prompt warns about that pair |
| Sandbox escape through a service on the session bus | Bus proxy; no other reachable sockets; no write access to places that lead to running code | Bugs in allowed services and in the kernel |
| A good extension turns bad (sold, or its publisher is compromised) | Every release is reviewed and built from source; new permissions and publisher changes need approval; revocation | Harm within existing grants until it is noticed |
| Malicious dependency or build | Pinned dependencies, builds without keys, provenance | Malice in reviewed source that reviewers miss |
| Tampered download, mirror or network | Signed hashes and sizes | None beyond denial of service |
| Old, vulnerable release replayed, or updates withheld | Version checks, short timestamp expiry | Withholding goes unnoticed until the expiry |
| Online key stolen | Snapshot and timestamp keys cannot add or change a package | Withheld updates until rotation |
| Targets key stolen, or a dishonest reviewer | Hardware-backed key, two-person review, public history, root rotation | Malicious packages can be signed until the key is revoked; the sandbox still applies |
| Impersonation by name, icon or notification | Proven id, review, publisher in the prompt, shell-owned prompt text, contributions named after their extension | Look-alikes that pass review |
| Malicious archive or picture | Verified before unpacking, strict archive rules, parsing outside the shell without privileges | Parser bugs, inside an unprivileged process |
| Crash, hang, flood or resource use | The broker's limits, restart budget, quarantine and safe mode; the resource scope | Brief load up to the limits |
| It kills or starves other processes, or changes permissions on files it cannot open | Private PID and mount namespaces | Kernel bugs; damage inside folders approved for writing |
| It hides another app's tray icon, such as a VPN or security tool's | Tray rules are reviewed, signed, named in the prompt and part of the approval | A program can give its icon a misleading id or title, so a rule may hide more than its author meant |
| Consent fatigue | No prompt for what is always denied; updates show only differences; reviewers reject unneeded requests | People may still approve too much |
| The extension widens its own rights | It cannot write the store, records, settings or manifest | Kernel or broker bugs |

**Out of scope:** another unconfined process of the same user. It can edit
the store, the grants or the login environment, and could as easily start
its own programs
([ADR 0010](../adr/0010-same-uid-trusted-identity.md)). Root, the kernel
and firmware are out of scope too. Signatures and hash checks do not
defend against either, and the interface must not suggest they do.

Marketplace extensions never run in the greeter and draw nothing on the
lock screen.

## Acceptance criteria for a later implementation

Each needs unit tests and an integration gate, as
[CONTRIBUTING](../../CONTRIBUTING.md#every-feature-ships-with-tests)
requires:

1. A local test catalogue drives discover, install, approve, run, update,
   roll back, revoke and remove in a nested session.
2. Bad signature, too few signatures, expired metadata, lower version,
   wrong hash, oversized download and hostile archives are each refused and
   leave the installed state unchanged.
3. An interruption at every step of an install or update leaves a working
   old or new release.
4. A probe extension with no approved exceptions, and any child it starts,
   cannot:
   - read the home directory, a terminal in `/dev/pts`, another app's file
     in `/dev/shm`, or another process's command line;
   - send or receive over TCP, UDP (DNS and QUIC included), raw or any
     other non-TCP socket, or connect to a Unix socket that was not
     granted, abstract ones included;
   - signal another process, or change its priority or limits;
   - change the mode, timestamps or extended attributes of a file outside
     its private directories;
   - start an unconfined process over D-Bus, write its own grants, or leave
     its resource scope;
   - launch where any required containment is missing.

   Each denial is paired with a control run outside the sandbox that
   succeeds, so a broken probe cannot pass.
5. No capability, tray rule or exception is in effect without a matching
   approval, including after an update that adds one or that changes only a
   tray rule.
6. A `revoked` status stops a running extension and its children within the
   bound, and it stays off after a new login.
7. The prompt passes keyboard and screen-reader checks.
8. A package is refused when its `exec` is absolute, contains `..`, or is
   not an executable regular file inside it; when its tray rules differ
   from the signed entry; or when its settings schema is not its own.
9. Every example in
   [what an exception may cover](#what-an-exception-may-cover), each parent
   of one, and a symbolic link to one, is refused.
10. The metadata, archive and index parsers have fuzz targets.

Before a public release, an independent security review covers the client,
the sandbox and the key ceremony.

## Delivery order

Each step is its own issue, filed after the outstanding
[prerequisite](#prerequisites), spek 005, lands:

1. Close the containment gaps and add the *marketplace* origin and grant
   allow-list.
2. The verifying client as a library and command-line tool, against a local
   test catalogue.
3. The marketplace page and the grant prompt.
4. The catalogue repository, its review policy, build jobs and keys.
5. Updates and revocation; then the security review and a first public
   catalogue.

Step 5 comes before anything is offered to the public: installing without
a way to revoke is not a supported state.

## Open decisions

| Decision | Recommendation |
|---|---|
| Catalogue form | A reviewed git repository with a static index (A) |
| Host and domain of the catalogue | Static hosting under a domain the project controls, so the host can change |
| Signing scheme | TUF with Ed25519 (A), provenance later |
| Root key holders and threshold | At least three holders, two needed. The project must have the people before launch |
| Who reviews, and how fast a revocation is handled | Two reviewers per release; a published contact and response target |
| Install location | A per-user store (A) |
| Update default | Automatic when nothing new is requested |
| Process containment | Private mount, PID, IPC and network namespaces plus seccomp, with Landlock kept as a second layer. Whether to use `bwrap`, as Flatpak does, or our own launcher is open |
| How approved ports work from a private network namespace | A small proxy that opens only approved ports; it could also enforce the host, which Landlock cannot |
| Which places an exception may cover | The allow-list above, not a list of forbidden places |
| D-Bus filter | `xdg-dbus-proxy`, as Flatpak uses, before writing our own |
| Settings storage for confined extensions | A private keyfile per extension; how the Extensions window edits it is open |
