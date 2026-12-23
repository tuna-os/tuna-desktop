# ADR 0020: One cloud drive service, with a replaceable engine

- Status: Accepted for the contract, mock and record store slices, as directed
  on [#1977](https://github.com/tuna-os/tuna-desktop/issues/1977). The mechanism
  is revisable, and the D-Bus contract is unstable until a real engine ships.
- Date: 2026-12-23. First numbered 0017, which the Google Drive ADR keeps.
- Owner: project
- Related: [#1977](https://github.com/tuna-os/tuna-desktop/issues/1977),
  [#1979](https://github.com/tuna-os/tuna-desktop/issues/1979) (file actions),
  [#1980](https://github.com/tuna-os/tuna-desktop/issues/1980),
  [accounts design](../design/accounts-collab-office.md)

## Context

GNOME reaches cloud storage through GVFS. Its locations work only while
online, every read goes to the network, and apps that need a local path
cannot open the files. People coming from other desktops expect a local
folder with files on demand, offline files, a status on each file and
conflict copies.

## Decision

A user service, `tuna-clouddrive`, owns the sync contract. The engine that
talks to a storage service sits behind a Rust trait and can be replaced.

**Rules.**

- The shell and apps see only D-Bus, never the engine.
- Credentials come from GNOME Online Accounts (GOA). They are never returned
  over D-Bus and never logged. An engine's own error text may contain request
  details, so it does not leave the process either.
- A conflict always keeps both versions. The remote version has the original
  name, the local one `name (conflicted copy).ext`, with a number if that name
  is taken. If a file is saved twice while its local content is being dropped,
  the later save has the original name and the earlier one is the copy. Every
  conflict copy is signalled and uploaded by the next sync.
- Disabling an account must never discard unsynced local changes without
  asking. The slice that adds accounts must implement this.
- Remote names are untrusted. Absolute paths, `..`, empty components and NUL
  are rejected, and no symlink below the root is followed.

**Contract.** Bus name `org.tuna.CloudDrive`, object `/org/tuna/CloudDrive`,
interface `org.tuna.CloudDrive1`. Paths are absolute local paths in UTF-8.

| Member | Signature | Meaning |
| --- | --- | --- |
| `ListFolders` | `() → a(ss)` | Each drive's name and local root |
| `GetState` | `s → s` | `online-only`, `syncing`, `synced`, `web-only` or `error` |
| `Pin` | `s → ()` | Sync the file now and keep it on this device |
| `FreeUpSpace` | `s → ()` | Drop the pin and the local content |
| `GetWebUrl` | `s → s` | The `https` address of the file's page on the service |
| `ItemStateChanged` (signal) | `ss` | Path, new state |
| `ConflictCreated` (signal) | `ss` | Path of the file, path of the conflict copy |

Errors are `org.tuna.CloudDrive.Error.` followed by `InvalidPath`, `NotFound`,
`UnsyncedChanges`, `NoWebUrl`, `WebOnly`, `Offline` or `Failed`. `Pin`, `FreeUpSpace` and
`GetWebUrl` take files, not folders. A file changed on one side and waiting for a sync is `syncing`.

**Data safety in the sync core.**

- A download goes to a temporary file and is exchanged with the local file in
  one rename. The core then checks the file that came out: anything that is
  not the last synced content becomes a conflict copy, even if it was saved
  during the download.
- A download takes over the permission bits (read, write, execute) of the file
  it replaces, and is no more readable than that file while it is written. A
  new file or folder gets the usual permissions under the umask. Other
  metadata, such as extended attributes and ACLs, is not carried over, and
  `FreeUpSpace` forgets the permissions with the content.
- An upload names the revision it replaces, and the engine refuses it if the
  remote has another.
- `FreeUpSpace` needs the local content to equal the last synced content and
  the remote to confirm that revision, so it does not work offline.
- A missing local file becomes a placeholder. It does not delete the remote
  file.
- If the remote file is deleted, an unchanged local copy goes too; a changed
  one is uploaded again.
- A temporary file left by a crash is never deleted automatically, because it
  may hold the user's content.

**Stored records.** `Drive::with_store` keeps what must survive a restart in
one JSON file. The caller chooses the file, and an identity for the account
and remote that is not a secret.

- The file holds a format version, the identity, the drive's root and, for
  each path, the pin and the base: the revision and SHA-256 digest both sides
  last agreed on. A conflict copy not uploaded yet is listed without a base.
  Credentials and error texts are never stored.
- The file must be outside the drive, with symlinks in its folder resolved.
  It has mode 0600 and is replaced in one rename, with the file and its folder
  synced to disk.
- A base from another account could make the core delete local files as
  remotely deleted. So a file that is malformed, of an unknown version or for
  another identity or root supplies nothing, and one invalid path or digest
  rejects all of it. The drive starts without records, the file is kept beside
  its old place with `.rejected-1` (or the next free number) added to its
  name, and `Drive::rejected_store` tells the caller. If it cannot be read or
  moved, the drive does not open.
- A stored record without a local file is a placeholder, downloaded again if
  it is pinned. It never deletes the remote file.
- `Pin`, `FreeUpSpace`, open and sync save once before they return, also when
  they fail part way, and only if a stored value changed. A failed save is a
  local error, leaves no new pin, and is retried by the next operation.
- After a crash between a transfer and the save, the old base still describes
  an old revision, so the next sync changes nothing or keeps a conflict copy.
  Content is synced to disk before its base is recorded: otherwise a power
  failure could bring back old content that looks like a local edit.
- Limit: with an out-of-date store, a local file set back to exactly the
  content of the old base counts as unchanged.

**File actions (#1979).** `GetWebUrl` is the base for Open in browser and Copy
link.

- It returns the address of the page the file already has, for a person signed
  in to the service. Asking never creates a sharing link or changes
  permissions, so Copy link never widens access.
- It downloads nothing, changes no state and does not wait for a transfer. A
  file without a page is `NoWebUrl`.
- The engine's answer is untrusted. Only an absolute `https` address with a
  host, no user name or password, and no whitespace or control characters is
  returned. Anything else is `Failed`, and the address is not in the error or
  logged.
- GVFS locations are not covered yet: the method takes local paths below a
  cloud folder.

**Web-only items (#1979).** Native Google Docs, Sheets and Slides have no bytes.
The engine says which items are like that; the core knows no provider's types.

- Such an item is `web-only`. It is never downloaded, so there is never an empty
  or partial file for it. `Pin` and open fail with `WebOnly`, set no pin and
  leave the state as it is. A sync skips it without a failure, and `GetWebUrl`
  works.
- The engine also refuses to give a revision or content, or to take an upload,
  so an item that changes kind after the listing is just as safe.
- A local file already at that path is never overwritten, deleted, renamed or
  uploaded. Its state is `error`, each sync reports it, and `FreeUpSpace` is
  refused.
- If the item becomes an ordinary file, it syncs again by the usual rules, with
  the pin it had before. `FreeUpSpace` drops such an old pin.
- The store does not hold the kind: the next listing tells it again.

Later slices:

1. Files menu entries for Open in browser and Copy link, only on cloud items.
2. Opening a web-only item in the browser by default. This also needs the Files
   integration: so far the core only refuses to download it.
3. Version history: list revisions, then restore one.
4. Share: people, link scope, and view or edit access. This changes who can
   see a file, so it needs its own design and security review.
5. Send to a cloud folder from the share portal.

**So far.** `crates/clouddrive` is a library with the contract, the `Engine`
trait, the sync core and its store, tested against an in-memory remote.
Nothing is installed or started. A placeholder is a record and an explicit
open call, not a file on disk.

**Next slices**, in order:

1. An rclone engine behind the `Engine` trait, tested against a local remote
   served by rclone. First answer how it gives revisions and refuses stale
   uploads.
2. Noticing local changes and new files.
3. GOA accounts, and what happens to unsynced changes when one is disabled.
4. Placeholders on disk, and the document portal.
5. The Files menu, emblems and conflict notifications.

## Alternatives

| | GVFS as it is | rclone | Native engine |
| --- | --- | --- | --- |
| Services | Those GVFS has a backend for; its Google backend is deprecated | OneDrive, Google Drive and WebDAV (Nextcloud) | Each one written here |
| Offline files | No | bisync keeps full copies; a VFS mount caches what was read | Whatever we build |
| Files on demand | Reads go to the network each time | VFS mount, through FUSE | Whatever we build |
| Cost | None | A runtime dependency to package and supervise | The largest by far |

- **GVFS as it is.** Rejected: it does not meet the need.
- **rclone.** The intended first real engine, in a later pull request. The
  table gives its general shape; the open questions below decide whether and
  how it fits the trait.
- **A native engine.** Still possible behind the same trait. Not first: three
  service APIs before anyone can use one.
- **Choosing the engine before the contract.** Rejected: its model would leak
  into the interface the shell and apps depend on.

## Open questions

None of these has been verified. For the rclone slice:

- GOA 3.58 switched off its Google Files feature
  ([accounts design](../design/accounts-collab-office.md)). Does a GOA Google
  token still have Drive scope?
- How does rclone give each file a revision, and refuse a stale upload?
- How do short-lived GOA tokens reach rclone without being written to disk?
- Do bisync and the VFS mount give per-file placeholders and pinning, or must
  the core keep them and use rclone only for transfers?
- How does the document portal see a FUSE mount, so that Flatpak apps can open
  and save these files?

For the service itself:

- How are local changes and new files noticed (a watch, a scan, or FUSE)?
  Today the core looks at the files it knows when it is asked to sync.
- Should deleting a local file delete the remote one, and how is that told
  apart from a lost or unmounted folder?

## Consequences

- The shell, Files and apps can be built against `org.tuna.CloudDrive1` while
  the engine is still open.
- An engine must provide a revision for each file and refuse a stale upload.
  A service without conditional uploads needs a check in its engine, and has a
  race that the engine must document.
- `GetState` reads and hashes a downloaded file. Emblems for large folders
  will need a cheaper check first.
- The exchange rename needs `RENAME_EXCHANGE` from the file system. Without
  it a download over an existing file fails and changes nothing.

## Evidence

- `crates/clouddrive/tests/sync.rs`: states, pinning, free up space,
  conflicts, races, hostile names, symlinks, web addresses and web-only items.
- `crates/clouddrive/tests/store.rs`: restarts, rejected and out-of-date
  stores, and failed saves.
- `crates/clouddrive/tests/contract.rs`: the interface on a private bus.
  CI records it as `G-CLOUDDRIVE-PLACEHOLDER`, `G-CLOUDDRIVE-PIN`,
  `G-CLOUDDRIVE-CONFLICT`, `G-CLOUDDRIVE-RESTART`, `G-CLOUDDRIVE-WEB-URL` and
  `G-CLOUDDRIVE-WEB-ONLY` for ledger row
  [P-EX-CLOUDDRIVE](../parity/P-EX-CLOUDDRIVE.md).
- Open: a real engine, accounts, Files integration, notifications and the
  Flatpak portal journey.
