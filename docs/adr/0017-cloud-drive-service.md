# ADR 0017: One cloud drive service, with a replaceable engine

- Status: Accepted for the contract and mock slice, as directed on
  [#1977](https://github.com/tuna-os/tuna-desktop/issues/1977). The mechanism
  is revisable, and the D-Bus contract is unstable until a real engine ships.
- Date: 2026-12-23
- Owner: project
- Related: [#1977](https://github.com/tuna-os/tuna-desktop/issues/1977),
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
| `GetState` | `s → s` | `online-only`, `syncing`, `synced` or `error` |
| `Pin` | `s → ()` | Sync the file now and keep it on this device |
| `FreeUpSpace` | `s → ()` | Drop the pin and the local content |
| `ItemStateChanged` (signal) | `ss` | Path, new state |
| `ConflictCreated` (signal) | `ss` | Path of the file, path of the conflict copy |

Errors are `org.tuna.CloudDrive.Error.` followed by `InvalidPath`, `NotFound`,
`UnsyncedChanges`, `Offline` or `Failed`. `Pin` and `FreeUpSpace` take files,
not folders. A file changed on one side and waiting for a sync is `syncing`.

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

**This slice.** `crates/clouddrive` is a library with the contract, the
`Engine` trait and the sync core, tested against an in-memory remote. Nothing
is installed or started. A placeholder is a record in memory and an explicit
open call, not a file on disk.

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
- How do short-lived GOA tokens reach rclone without being written to disk?
- Do bisync and the VFS mount give per-file placeholders and pinning, or must
  the core keep them and use rclone only for transfers?
- How does the document portal see a FUSE mount, so that Flatpak apps can open
  and save these files?

For the service itself:

- Records and pins are only in memory. Without them, a file that differs from
  the remote after a restart becomes a conflict copy: safe, but noisy. They
  must be stored before a real engine ships.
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
  conflicts, races, hostile names and symlinks.
- `crates/clouddrive/tests/contract.rs`: the interface on a private bus.
  CI records it as `G-CLOUDDRIVE-PLACEHOLDER`, `G-CLOUDDRIVE-PIN` and
  `G-CLOUDDRIVE-CONFLICT` for the `P-EX-CLOUDDRIVE` row of the
  [parity ledger](../parity-ledger.md).
- Open: a real engine, accounts, Files integration, notifications and the
  Flatpak portal journey.
