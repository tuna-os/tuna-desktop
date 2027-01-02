# ADR 0020: One cloud drive service, with a replaceable engine

- Status: Accepted for the contract, mock, record store, new local files,
  WebDAV engine, schedule, Nextcloud account, account change and service process
  slices, and for the OneDrive and Google Drive engine choice, as directed on
  [#1977](https://github.com/tuna-os/tuna-desktop/issues/1977). The mechanism is
  revisable, and the D-Bus contract is unstable until a service ships.
- Date: 2026-12-23. First numbered 0017, which the Google Drive ADR keeps.
- Owner: project
- Related: [#1977](https://github.com/tuna-os/tuna-desktop/issues/1977),
  [#1978](https://github.com/tuna-os/tuna-desktop/issues/1978) (shell),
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
  conflict copy is signalled and uploaded by the next sync, unless it is held
  (below).
- Disabling an account must never discard unsynced local changes without
  asking. Nothing is discarded by itself: the files stay where they are, and
  the folder goes to the Trash only on request, with unsynced files only if
  the caller lists them (Accounts, below).
- Remote names are untrusted. Absolute paths, `..`, empty components and NUL
  are rejected, and no symlink below the root is followed.

**Contract.** Bus name `org.tuna.CloudDrive`, object `/org/tuna/CloudDrive`,
interface `org.tuna.CloudDrive1`. Paths are absolute local paths in UTF-8.

| Member | Signature | Meaning |
| --- | --- | --- |
| `ListFolders` | `() → a(ss)` | Each drive's name and local root |
| `ListLocations` | `() → as` | The GVfs URI of each drive's account, ending in `/` (GVFS locations, below) |
| `GetLocationWebUrl` | `s → s` | `GetWebUrl` of the file at a GVfs URI below one of them |
| `GetState` | `s → s` | `online-only`, `syncing`, `synced`, `web-only` or `error` of a file; `folder` for a folder of the last listing that is not on disk |
| `Pin` | `s → ()` | Sync the file or folder now and keep it on this device (Pinned folders, below) |
| `FreeUpSpace` | `s → ()` | Drop the pin and the local content, of a file or of each file below a folder |
| `ListPinned` | `() → as` | The pinned files and folders of the open drives, sorted. Reads only the records, so it answers during a transfer |
| `GetWebUrl` | `s → s` | The `https` address of the file's page on the service |
| `ListVersions` | `s → a(sxt)` | The file's earlier versions, newest first: opaque id, modified in Unix seconds, size in bytes |
| `RestoreVersion` | `ss → ()` | Make the earlier version with this id the file's content |
| `ListShares` | `s → a(sss)` | The file's shares (Share, below): kind (`person`, `group`, `public-link` or `other`), access (`view` or `edit`), recipient's name or empty |
| `ListShareIds` | `s → a(ssssssx)` | `ListShares` with what tells the shares apart: id, kind, access, recipient's name, then the label, the creator's display name and the creation time in Unix seconds. An id is not a link token (Share, below) |
| `FindRecipients` | `ss → a(sss)` | People and groups of the server that the file's drive is on which match the second argument (at least 2 characters, Share, below): kind (`person` or `group`), id, display name; at most 20, exact matches first (Share, below) |
| `RequestShare` | `ssss → ()` | Ask for a new share: path, kind, recipient id, access. Always refused so far |
| `RequestShareChange` | `sss → ()` | Ask to change a share's access: path, share id, access. Always refused so far |
| `RequestShareRemoval` | `ss → ()` | Ask to remove a share: path, share id. Always refused so far |
| `ListRecent` | `() → a(sx)` | The files modified last on the open drives (Recent, below): path, modified in Unix seconds |
| `GetStatus` | `() → su` | The state over all drives, and how many files are syncing or waiting for a sync |
| `SetPaused` | `b → ()` | Pause or resume syncing on all drives |
| `ListHeld` | `s → as` | The held files (Held local files, below) of the folder with this root, sorted, as its last completed sync found them; empty before one |
| `AcceptLocalFiles` | `sas → ()` | Lift the hold of the folder with this root, if the paths are exactly what `ListHeld` returns now, in any order |
| `ListUnsynced` | `s → as` | The files not known to be on the server, sorted, of the folder with this root, closed for a removed or switched-off account (Accounts, below) |
| `RemoveFolder` | `sas → ()` | Move that folder to the Trash, if the paths are exactly what `ListUnsynced` returns now, in any order |
| `HeldFilesChanged` (signal) | `s` | `ListHeld` of the folder with this root would now return something else than before |
| `UnsyncedCounted` (signal) | `sx` | The folder with this root was closed because its account was removed or has Files switched off; how many of its files are not known to be on the server, or -1 if that cannot be told (Accounts, below) |
| `GetPauseReason` | `() → s` | `user`, `metered` or `power-saver`, or empty if not paused |
| `ItemStateChanged` (signal) | `ss` | Path, new state |
| `PinnedChanged` (signal) | `sb` | A file or folder was pinned or unpinned: path, whether it is pinned now. Sent when the operation that changed it ends, or the next call on the drive if the mount did; `false` for the pinned files and folders of a drive that closes |
| `ConflictCreated` (signal) | `ss` | Path of the file, path of the conflict copy |
| `StatusChanged` (signal) | `su` | What `GetStatus` now returns |
| `PauseReasonChanged` (signal) | `s` | What `GetPauseReason` now returns |

Errors are `org.tuna.CloudDrive.Error.` followed by `InvalidPath`, `NotFound`,
`UnsyncedChanges`, `NoWebUrl`, `NoVersions`, `NoSharing`, `WebOnly`, `Offline`,
`HeldChanged`, `UnsyncedChanged`, `Declined`, `Busy`, `NoConfirmation`,
`Changed`, `UnsupportedShare`, `CheckShare` or `Failed`. Of the last six before
`Failed`, only `CheckShare` is not returned yet. `ListHeld` and `AcceptLocalFiles` take a root that `ListFolders`
returns; any other, such as that of a closed drive, is `InvalidPath`.
`HeldChanged` is for `AcceptLocalFiles` alone: no sync has completed yet, or the
paths are not the held files. `ListUnsynced` and `RemoveFolder` take only the
root of a folder that can be removed; any other is `InvalidPath`.
`UnsyncedChanged` is for `RemoveFolder` alone: the paths are not the unsynced
files, and nothing was moved. `GetWebUrl`, `ListVersions`, `RestoreVersion`, `ListShareIds`,
`FindRecipients`, the three `Request…` members and `ListShares`
take files, not folders (`ListShares` has one exception, under Share). `Pin`
and `FreeUpSpace` take both. A file changed on one side and waiting for a sync
is `syncing`.

**Pinned folders.**

- `Pin` takes a folder strictly below a drive's root that is on disk or in the
  last listing; the root is `InvalidPath`. It lists the remote first. If that
  fails, or the folder is then neither on the server nor on disk, nothing
  changes.
- It saves a folder pin, then pins and downloads every file below, also those
  with a record that is not pinned. Held and web-only files are left out, and
  nothing of theirs is uploaded or replaced. If a download fails, the folder
  pin and the files' flags stay, so a later sync retries, and the call returns
  the first error. If none failed but a held file was left out, it returns the
  error that `Pin` of a held file gives.
- A file that first gets a record below a pinned folder, new on the server or
  a new local file that is not held, is pinned. A file freed on its own stays
  freed, also when it is opened later, until it or its folder is pinned again.
  One that was left out as web-only or held is pinned once it is a normal file
  that is not held.
- `FreeUpSpace` of a folder removes the folder pins on it, below it and above
  it, so that nothing is downloaded again unasked. It then frees each file
  below with the checks of a single file. Unsynced, changed and open files are
  kept, the rest are still freed, and the call returns the first refusal,
  also that of a local file that became web-only on the server. Files
  elsewhere below a former parent pin keep their own flags. A path with a
  folder pin on or below it is freed as a folder whatever is there now, so the
  pin also goes if a file took the folder's place.
- A drive that closes, because its account was removed or has Files switched
  off, ends a running `Pin` or `FreeUpSpace` of a folder after its current
  file. It fails, as does one that starts later. What was pinned stays so.
- A folder pin is dropped only after a sync that completed, was not paused and
  had a whole listing found the folder neither on the server nor on disk. So a
  renamed folder loses its pin. Files removed on the server leave their local
  folders behind, and the pin stays as long as those do.

**Data safety in the sync core.**

- A download goes to a temporary file and is exchanged with the local file in
  one rename. The core then checks the file that came out: anything that is
  not the last synced content becomes a conflict copy, even if it was saved
  during the download.
- A file that is open through a mount is not replaced or removed, and nothing
  is downloaded for it. A later sync does it, after the file is closed.
- A download takes over the permission bits (read, write, execute) of the file
  it replaces, and is no more readable than that file while it is written. A
  new file or folder gets the usual permissions under the umask. Other
  metadata, such as extended attributes and ACLs, is not carried over, and
  `FreeUpSpace` forgets the permissions with the content.
- An upload names the revision it replaces, and the engine refuses it if the
  remote has another.
- `FreeUpSpace` needs the local content to equal the last synced content and
  the remote to confirm that revision, so it does not work offline. It is
  refused for a file that is open through a mount.
- A missing local file becomes a placeholder. It does not delete the remote
  file. A renamed file is therefore a new file, and a placeholder at the old
  name; a pinned one is downloaded there again.
- If the remote file is deleted, an unchanged local copy goes too; a changed
  one is uploaded again.
- A temporary file left by a crash is never deleted automatically, because it
  may hold the user's content.

**New local files.** Each `Drive::sync` lists the remote and then scans the
drive's folder. A file without a record is uploaded as one that must not exist
on the remote yet, so a file created there meanwhile is a conflict and both are
kept. Offline, nothing is scanned, and the next sync does it. No other
operation scans.

- The scan follows no symlink and opens only folders. It does not enter another
  mounted file system, and follows folders as deep as the remote listing does
  (128 levels).
- It leaves out, without a report: symlinks, devices, pipes and sockets; the
  core's own temporary files (`.tuna-clouddrive-*.tmp`); names starting
  with `.goutputstream-`, GLib's temporary files; and regular files named
  `.xdp-*`, the document portal's temporary files. Other hidden files are
  ordinary files.
- It reports in `SyncReport::skipped`, and goes on after: a name that is not
  UTF-8, a folder that cannot be read, is too deep or is on another file
  system. What vanishes during the scan is not reported.
- Empty folders are not synced.
- A new or changed file is not uploaded where the remote has a folder, or below
  a path where the remote has a file. It is reported as failed, and both sides
  stay as they are.

**Held local files.** Without a trusted store the core cannot tell whose files
are in the folder. They may be another account's, and a scan would upload all of
them to this one. So a drive opened over a folder that is not empty, with no
store or a rejected one, holds new local files.

- A local file is of known origin once it was synced with this remote, or if it
  is a conflict copy of such a file. Those sync as usual, and so do
  placeholders.
- Any other local file is held. If the remote has the same content at its path,
  it is recorded as synced. Otherwise nothing is uploaded, replaced or renamed,
  and `SyncReport::held` lists it. This includes a file the remote has with
  other content: a conflict copy of it would be uploaded by the next sync.
- `Pin` of a held file fails with `Failed` and uploads nothing, so the hold
  cannot be passed one file at a time over D-Bus.
- A file saved at a placeholder's path during its download becomes a conflict
  copy, which is held too.
- To compare a held file, a sync downloads the remote one without storing it. If
  they differ, it remembers the local digest and the remote revision, in memory
  only, and downloads the file again only after one of them has changed.
- `Drive::accept_local_files` lifts the hold, once that is saved. The user must
  be asked first: `ListHeld` gives the files to show, and `AcceptLocalFiles`
  takes that same list back, so nobody accepts a list they were not shown.
  - `HeldFilesChanged` tells of a new list, after a sync, an accept, or the
    removal of a folder that held files. `StatusChanged` is not enough: a first
    sync that only holds files the remote does not have changes no status.
  - The held files are those the last completed sync reported as held, and
    those it could not compare. A sync that a pause cut short, or whose listing
    failed, leaves the list as it was. The list is in memory only, so after a
    restart it is empty until a sync completes.
  - A refused call changes and uploads nothing. If the lifted hold cannot be
    saved, the call is `Failed` and the files stay held.
  - After an accept the drive syncs as soon as the schedule allows, and not
    while paused. A held file that differs from the remote one becomes a
    conflict, and the next sync uploads the copy.
  - `AcceptLocalFiles` waits for a running sync, then compares.
  - Limit: the hold covers the whole drive, so a file saved after the last sync
    is accepted too, although it was not listed.
  - *The shell asks* (`crates/shell-gtk/src/cloud_drives.rs`). It reads
    `ListHeld` of each listed drive when the service appears, when the tile's
    menu opens, on `StatusChanged` and on `HeldFilesChanged`. A drive with held
    files gets a menu item, "Review 3 Held Files in …", and one notification
    with Review for each new list. Both open a dialog that names the drive, says
    what uploading does (the files go to this account, a differing one is kept
    in both versions, files saved since the last sync are released too) and
    lists every path relative to the root. Not Now has the focus and is what
    Escape does. Only Upload sends `AcceptLocalFiles`, with exactly the listed
    paths. After an error nothing is retried: the list is read again and a
    notification says that it changed or could not be accepted.
  - A drive with a listed path that is not below its root is not offered at all.
    Control characters and those that reorder text show as `�`.
  - Proved only against a stand-in service (`G-CLOUD-DRIVES-HELD`, the
    `cloud_drives_*` tests), and users see nothing until something starts the
    service.
- A drive that starts with an empty folder, or one with only stand-ins of
  web-only items (below), holds nothing. If the core cannot
  tell whether the folder is empty, the drive does not open.

**Stored records.** `Drive::with_store` keeps what must survive a restart in
one JSON file. The caller chooses the file, and an identity for the account
and remote that is not a secret.

- The file holds a format version (now 2), the identity, the drive's root,
  whether local files are held and, for each path, the pin and the base: the
  revision and SHA-256 digest both sides last agreed on. A conflict copy not uploaded
  yet is listed without a base. Credentials and error texts are never stored.
- Folder pins are in the optional field `folder_pins`, left out when empty, so
  the format version stays 2 and older stores load unchanged. It also lists
  the files below a pinned folder that were freed, which would otherwise be
  pinned again after a restart, and the pinned conflict copies not uploaded
  yet. Its paths are checked like those of the items. An older build does not
  know the field: it sets such a store aside, and so holds local files.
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
- Without a trusted store, opening the drive writes a new one, so that a restart
  neither loses the hold nor adds one to a drive that started empty. Version 1
  was never deployed and is rejected like any unknown version.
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

**WebDAV engine.** The first real engine is WebDAV, for Nextcloud
(`WebDav` in `crates/clouddrive/src/webdav.rs`). It came first because WebDAV
itself has what the sync core needs: an ETag names each version, and
`If-Match` and `If-None-Match` make the server refuse a stale upload. It needs no
external program. It has been run against a real Nextcloud only for share
changes ([measured](#measured-with-the-service)), not for syncing or its other
features, which are tested against the small server in
`crates/clouddrive/tests/support/webdav.rs`.

- *Account.* It takes the address of a collection, a user name and an app
  password, sent with Basic authentication. The address must be `https`, without
  a user name, query or fragment; `http` is only for a loopback IP address. A
  redirect is an error and is never followed, so the credential goes to no other
  address. The engine logs nothing, and its `Debug` output names no account. The
  `ureq` library can log server names, and paths at the trace level, so a program
  that installs a logger must leave it out.
- *Revisions.* A revision is a strong ETag, kept as it is. A file with a weak,
  empty or missing one is an error.
- *Listings.* `PROPFIND` with depth 1. An answer that is malformed or over
  64 MiB, lacks the folder itself, or has an item from anywhere else, a name that
  is not UTF-8 or a file without a revision fails as a whole. A name is decoded
  after the path is split, so an encoded slash stays in it and the core rejects
  the name. The scheme and port of an address in a listing are ignored, because
  they are often wrong behind a reverse proxy; no request is sent to one.
- *Downloads.* Nothing is written before an answer with a strong ETag. One that
  ends early is an error, and so is one that announces no length and is not
  chunked, since a lost connection would look like its end.
- *Uploads.* `PUT` with the exact size and always a condition. A file that grows
  meanwhile is sent as it was and stays unsynced; one that shrinks fails. The
  folders of a new file are looked up and created first, as its content can be
  read only once. If the answer has no strong ETag, the upload counts as failed.
  The engine does not ask for the ETag afterwards: it could be another writer's
  version, which a later upload would replace. The next sync finds the same
  content on both sides and records it.
- *Errors.* Only a 404 for the item means that it does not exist, as the core
  then removes an unchanged local copy. Connection, name lookup and timeout
  failures and 502, 503 and 504 are offline. TLS failures and all other statuses
  are errors.
- *Web address.* On Nextcloud, `<server>/index.php/f/<id>` with the file's
  `fileid`. Other WebDAV servers have none.
- *Versions.* Only on Nextcloud: see "Version history" below.
- *Limits.* A name lookup and a connection may each take 30 seconds. A silent
  server is given up after 5 minutes, which includes its work after an upload, and
  a transfer after 6 hours. Until then the drive's other operations wait. A file
  that needs longer cannot be synced: there are no chunked or resumed uploads. A
  server that ignores the conditional headers is not safe, and the engine cannot
  tell. An empty folder made for an upload that then fails stays.

**Accounts.** `accounts::follow` gives a running service a drive for each
Nextcloud account in GOA and follows their changes. `accounts::open` reads them
once, with the same checks; only the tests call it. They come before a
file watch, which only shortens a delay: without accounts the service has no drive
at all.

- *Which accounts.* Those of the provider type `owncloud` with the Files
  interface and `FilesDisabled` false. Others are not drives and are not
  reported. Without GOA there are no drives, which is not an error.
- *Skipped accounts.* These are returned with GOA's object path and a fixed
  reason, and do not stop the others: an ID that is not 1 to 128 ASCII letters,
  digits, `_` or `-`, or that an earlier account has; `AttentionNeeded`;
  `AcceptSslErrors`, as certificate checks are never turned off; an address or
  user name that cannot be used; a missing folder; no password; and a local
  failure. If GOA does not say whether one of the two switches is on, it counts
  as on.
- *Address.* `davs` becomes `https` and `dav` becomes `http`, and the user is
  taken out. Any other scheme and an address with a password are refused. The
  engine's own rule still holds: `http` only for a loopback IP address.
- *Password.* Asked for last, only when all other checks of the account have
  passed, and before a folder is made. Never stored or logged. The password, the
  address, the user name and GOA's error texts are in no error, reason or debug
  output.
- *Folder.* A new account gets a new folder in the home folder: `Nextcloud`, or
  `Nextcloud 2` and so on if that name is taken. An existing folder is never
  adopted, not even an empty one: `~/Nextcloud` is often the folder of the
  official client, and two sync programs must not share it. The folder's name is
  also the drive's name.
- *State.* `folders.json` in the state folder says which folder is whose, by
  account ID. It has a format version (now 1), mode 0600 and is replaced in one
  rename. If it is damaged or of an unknown version, no drive is opened and the
  file is left as it is. Each account has a store of its own there,
  `drive-<id>.json`, whose identity is the account ID, the address and the user
  name.
- *Missing folder.* If a remembered folder is gone, or is not a real folder, the
  account is skipped and the folder is not made again: it may be on a disk that is
  not mounted. No other account gets its name.
- *Disabled or removed.* The account is not opened. Its folder, store and
  remembered name stay, so no local change is lost, and it goes on where it was
  when it is enabled again.
- *Left unsynced.* When a running service closes a drive because its account is
  gone from GOA's list or has Files switched off, `UnsyncedCounted` gives the
  folder's root and a number, with no file names or account details. It deletes,
  moves and uploads nothing.
  - Counted are the files whose content differs from the last content both
    sides agreed on, or that never had one: new and changed files, conflict
    copies and held files. A change made only on the server does not count,
    and neither does a stand-in for a web-only item.
  - The count uses the folder and the drive's records, not the engine. It waits
    for the drive's running operation and delays no other drive. The account's
    next drive is opened only after the signal.
  - It is -1, never 0, if the folder is no longer in its place, the folder or a
    file in it cannot be read (also a name that is not UTF-8), or the drive's
    store was rejected when it was opened.
  - A drive closed for another reason (the account needs attention or accepts
    any certificate, its address or user name changed) signals nothing, and
    neither does a restart of GOA or the end of the service.
- *Removing the folder.* A folder that was closed as under *Left unsynced* can
  be moved to the Trash with `RemoveFolder`. Nothing does so on its own.
  - Only those folders can: not one of an open drive, not one closed for another
    reason, and no other path. The list of them is in memory, so a restart of
    the service forgets it. So does the end of following.
  - The unsynced files are those that `UnsyncedCounted` counts. `ListUnsynced`
    gives them, and `RemoveFolder` takes that list back and compares it with a
    new one, after the drive's running operation. A difference is
    `UnsyncedChanged`. If they cannot be told (the cases of -1), both calls are
    `Failed`.
  - The folder is moved by `gio trash`, which renames or fails. There is no
    permanent delete and no copy. If it fails, the call is `Failed`, and the
    folder, store and remembered name stay. So does a damaged `folders.json`.
  - After the move the drive's store is deleted and the name forgotten, so the
    account gets a new, empty drive when it is enabled again, and nothing is
    deleted on the server. The removal does not call the engine. If forgetting
    fails, the call is `Failed` although the folder is in the Trash, and the
    account is skipped as its folder is missing, or gets a new one.
  - As soon as a listing has the account with Files on, its folder cannot be
    removed any more. Its new drive waits for a removal that is under way.
- *Changes.* `follow` subscribes to GOA's signals, then lists the accounts. A signal
  that an object, a property or the owner of GOA's name changed only leads to a new
  listing, half a second later for all signals up to then. What it says about an
  account is not used, and signals from any other sender are ignored.
  - An account with the same ID, address and user name keeps its drive, and its
    password is not asked for again.
  - An account that is gone, switched off, needs attention or accepts any
    certificate is closed. Its folder is no longer listed or counted in the overall
    status, calls about its paths give `InvalidPath`, and no signal about its files
    follows. A sync that is running ends after its current file. Nothing on disk
    is deleted or moved.
  - An account that can be used again gets its old folder and store. If the
    address or user name changed, the drive is closed and opened again, and the
    store is rejected as above, so the local files are held.
  - Two drives never share a folder or store. If the old one is still finishing a
    file or a call, the new one waits until it is gone. This and a password that is
    slow to come delay no other account.
  - If a listing fails or GOA leaves the bus, all drives stay as they are, and the
    accounts are listed again when GOA is back. After the first listing the service
    does not start GOA itself.
  - A damaged `folders.json` opens nothing new, and closes nothing that GOA still
    lists as usable.
  - A folder added while the service is paused starts paused. The pause is kept
    without any folder too.
- Limits:
  - When an account is disabled or removed, the unsynced changes stay on disk.
    Only the shell asks what to do with the folder (Shell integration, below), and
    only if it was running when the service signalled.
  - The list to remove a folder with does not show what the scan leaves out
    (symlinks, special and temporary files) or empty folders, which go to the
    Trash with it. So does a file saved between the comparison and the move.
    All of it can be restored from the Trash, until that is emptied.
  - A folder that can be removed keeps its drive, and so the app password, in
    memory until it is removed, the account is back or the service ends.
  - Nothing is signalled for an account that changed while the service was not
    running, or whose drive was already closed, for example because it needed
    attention, when it was removed. The signal is sent once and not kept.
  - The number does not say that the folder can be deleted: what the scan leaves
    out (symlinks, special and temporary files) and empty folders are not in it.
  - No signal tells that the folders changed. `StatusChanged` comes only if the
    overall status is another one then.
  - An account that could not be opened, for example without a password, is tried
    again only at the next change in GOA, not on a timer. So is a failed listing.
  - An account that is added again gets a new ID from GOA, and so a new folder.
  - If the address or user name of an account changes, its store no longer counts
    as its own, and its local files are held. The shell asks about them (above).
  - GOA may wait for the user to unlock the keyring. With `open` the other accounts
    wait with it. The caller must set a method timeout on the connection.
  - Tested only against a stand-in for GOA and the WebDAV test server, **not
    against a real GOA or a real Nextcloud**.

**The service process.** `tuna-clouddrive` (`crates/clouddrive/src/main.rs`) runs
all of this for one person on the session bus. Its user unit is
`share/systemd/user/tuna-clouddrive.service`.

- *Nothing starts it.* The packages ship the binary and the unit, but the unit
  has no `[Install]` section and there is no D-Bus activation file, so nothing
  enables or starts it. Someone who wants to try it runs
  `systemctl --user start tuna-clouddrive.service`.
- *Folders.* The drives are in `$HOME`, which must be an absolute path. The state
  folder is `tuna-clouddrive` in `$XDG_STATE_HOME`, or in `~/.local/state` if that is
  not an absolute path. It and its missing parents are made with mode 0700. The
  service does not start if the state folder is a symlink, is not a folder or
  belongs to another user, and it takes away the permissions that others have.
- *Order.* First the bus name, without any folder. It is neither taken from another
  process nor given up to one, so a second process fails before it reads an account
  or makes a folder, and two never share a drive. Then the state folder, the
  automatic pause, the timer and the accounts.
- *Failures.* Without a system bus there are only no automatic pauses. Any other
  failure at the start ends the process with an error.
- *Output.* Only fixed texts on stderr, without a path, an account, an address or
  the text of an error. No logger is installed.
- *Password.* A call to GOA may take 5 minutes, so that the user can unlock the
  keyring. The unit allows no core dump, as the process has app passwords in memory.
- *End.* The process ends successfully when the session bus goes away, or on
  `SIGTERM`, and unmounts its folders first (3e-2a). Both can stop a transfer part way, which the sync core
  survives like a crash: it may leave a `.tuna-clouddrive-*.tmp` file in the drive,
  which is not deleted automatically.
- Tested as a child process on a private bus with the stand-in for GOA and the
  WebDAV test server. It has **not been run against a real GOA, a real Nextcloud or a
  real systemd user session**.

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
- The method takes local paths below a cloud folder. A GVFS location has
  `GetLocationWebUrl` instead.

**GVFS locations (#3089).** A location is mapped only if the service knows the
drive of the same account and the same item. The service maps it at the time of
the call, against the drives open then, so a caller keeps no mapping that an
account change could turn to another account.

| GVFS location | Mapped |
| --- | --- |
| Nextcloud: `davs://` below the address of an account in GOA with its user (`dav://` for a loopback address) | Yes: the path below the address is the path in the account's drive |
| The same files at another address, such as `remote.php/dav/files/<user id>` when GOA gives `remote.php/webdav` | No: it would need the user id, and the address is not the account's own |
| A mount without a user in the URI, or with another user, server, port or scheme | No: it may be another account |
| Nextcloud accounts without a drive: Files switched off, needing attention, accepting any certificate or otherwise skipped | No |
| Other WebDAV servers, public link mounts | No: there is no account for them |
| `google-drive://`, `onedrive://` | No: there is no engine for the provider |
| `smb://`, `sftp://`, `ftp://` and all other schemes | No: there is no engine or account |

- The URI's path is decoded one part at a time. A part that is empty, `.`, `..`,
  holds an encoded slash or is not UTF-8 is refused, as are a query, a
  fragment, a password, a backslash and whitespace. A refused or unmapped URI
  is `InvalidPath`, and is not in the error or logged.
- `ListLocations` tells the server's address and the user name to any program
  that may call the service. GOA already tells them to such a program.
- Only the address of the file's page is offered. Nothing creates, changes or
  removes a share.
- The Files plugin offers Open in Browser and Copy Link, and nothing else, for
  a selection of one file (not a folder) with a `dav` or `davs` URI below a
  location of `ListLocations`. That check only decides whether the items show;
  the service decides the mapping.
- Limits: the locations are read once each time the service appears. Tested
  only against the mock remote and the stand-in for GOA, **not against a real
  GVfs mount or inside a running Nautilus**.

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
  refused. This is so for a held file too.
- As with any remote file, nothing is uploaded below its path.
- If the item becomes an ordinary file, it syncs again by the usual rules, with
  the pin it had before. `FreeUpSpace` drops such an old pin.
- The store does not hold the kind: the next listing tells it again.

*Stand-ins.* So that Files has something to open, a listing puts a small file
beside each web-only item, at `<name>.tuna-web`. The item's own path stays as
above.

- It holds one fixed line, with no address, account or token. It is written to a
  temporary file and renamed into place without replacing anything, so no
  symlink is followed. None is made if anything local has the name, the remote
  has a file or folder of it, or the name would be too long.
- A file with that suffix that holds exactly that line is a stand-in: it is never
  uploaded or made into a conflict copy, and it is not on the remote, so neither
  Recent nor search lists it. With any other content it is an ordinary file.
  So is a file of the remote that itself holds the line, once it is synced.
- It is removed only while it still holds the line, after a complete listing in
  which its item is gone or no longer web-only, or the remote has the stand-in's
  name. A listing that fails, or that a folder vanished from, removes none.
- `GetState` of a stand-in is `web-only` and `GetWebUrl` gives the item's
  address, so Open in Browser and Copy Link work on it. `Pin` and `FreeUpSpace`
  fail with `WebOnly`.
- A folder that holds only stand-ins, and folders of them, counts as empty, so it
  does not make a drive without a store hold local files.
- So that a folder made for a stand-in does not block a later file of its name, a
  complete listing removes empty folders: those a removed stand-in leaves where
  the remote has no folder any more, and any where the remote has a file. Only a
  folder with nothing but empty folders in it is removed, whoever made it.

*Opening by default.* `share/mime/packages/org.tuna.CloudDrive.xml` names
`*.tuna-web` as `application/x-tuna-web-item`, and the hidden entry
`org.tuna.CloudDrive.Open.desktop` handles it with `tuna-clouddrive open %f`.
That asks the running service for `GetWebUrl`, without starting one, and gives
the `https` address to `gio open` as one argument, without a shell. On failure it
exits non-zero and shows one notification with a fixed text, without the path,
the address or the error. The .deb, Arch and Fedora packages install both files.

- Limits: the only real engine (WebDAV) reports no web-only items yet, so no
  stand-in appears for a real account. This has **not been tried in a running
  Nautilus**. Version History and Sharing on a stand-in find no file. A folder
  made for a stand-in can stay, empty, if the stand-in was removed while the
  remote still had the folder: a drive that lost its store then holds local
  files. A copy of a stand-in under
  another name in the drive is removed by the next complete listing.

**Files menu (#1979).** `share/nautilus-python/extensions/tuna-clouddrive.py`, a
nautilus-python plugin, adds Open in Browser, Copy Link, Version History and
Sharing to Files, and Send to Cloud Drive for local files. The first two use
`GetWebUrl`, so neither creates a sharing link.

- The first four show for exactly one local file strictly below a root from `ListFolders`,
  compared by whole path components. Several items, a folder, an address that
  is not `file:` and a path that is not UTF-8 have none.
- Building the menu makes no call, as it would hold up Files. The plugin watches
  the bus name, asks for the folders when it appears and forgets them when it
  vanishes. It never starts the service. `GetState` is not used here, because it
  hashes the file.
- A click asks for the address without blocking, for at most 30 seconds. Only an
  `https` address is used. Open in Browser gives it to the default handler, and
  Copy Link puts it on the clipboard as text.
- Version History calls `ListVersions` without blocking and shows a small GTK 4
  dialog: the versions in the order returned, each with its local date and time,
  its size and a Restore button, or a note that there are none. Restore asks
  first, with Cancel as the default, and only then calls `RestoreVersion`, with
  no timeout, as it may download the file. The Restore buttons are disabled
  meanwhile. The outcome is told in the dialog, or in a notification if it has
  been closed. As a restore can fail after the server has done it, the texts for
  such failures do not say that nothing was restored.
- Sharing calls `ListShares` without blocking, for at most 30 seconds, and shows
  a small GTK 4 dialog that changes nothing: it has only a Close button, and
  Escape closes it. Each row gives the kind (person, group, anyone with the
  link, or other), the access (view or edit) and, below, the recipient's name if
  there is one, as plain text. The dialog always says that only shares of the
  file itself are listed, so others may still have access, for example through a
  shared folder; an empty list is worded as none found, never as private or not
  shared. A failure is one notification with a fixed text for `NoSharing`,
  `NotFound`, `Offline` or anything else. `ListShares` has no `WebOnly`: it works
  for a web-only item. Names are never logged.
- A failure of the first two, or to list or show the versions, is one
  notification with a fixed text, chosen by the name of the D-Bus error. An address, a version id and the error's own text are never shown
  or logged.
- Send to Cloud Drive shows when every selected item is a local regular file, not
  a symlink, outside all roots, and there is a root. Building the menu takes one
  `lstat` for each such file, as Nautilus does not tell an extension what is a
  symlink. With several drives, the item has one child for each. It opens a GTK 4
  folder chooser at the drive's root. A folder that, with symlinks resolved, is
  not a root or below one is refused.
- The files are copied in a thread. Each is written to a new `.goutputstream-*`
  file in the folder, which the drive's scan leaves out, and then hard-linked to
  its name, which never replaces a file; the temporary name is removed, also
  after a failure. A name is taken if there is a local entry of any kind, or if
  `GetState` knows a file or folder there, as what is only online has no local
  entry. If `GetState` fails otherwise, the file is not copied. What a drive
  never uploads is not copied either and counts as failed: a stand-in, and a
  `.goutputstream-*`, `.xdp-*` or `.tuna-clouddrive-*.tmp` file. Sources are
  only read.
  Nothing is shared.
- Limit: `GetState` knows what is only online from the listings since the service
  started. Before the first successful one, as when offline or paused since the
  start, such a name passes for free. A file copied over an online-only file is
  then kept as a conflict copy, and one in the place of an online-only folder
  fails each sync until it is moved. Nothing is lost, but the person was not told
  that the name was taken.
- One notification counts the files copied, those whose name is taken and those
  that failed, and says that the copied ones upload at a later sync unless the
  drive is holding local files: a drive that does uploads new files only after
  `AcceptLocalFiles`, and the plugin does not ask whether it does. No file
  name or path is in it or in the log.
- The .deb, Arch and Fedora packages install the plugin, in
  `/usr/share/nautilus-python/extensions/`; nautilus-python stays optional.
  Nothing starts the service yet, so the items appear only while someone runs
  it.
- Limits: a placeholder is not a file on disk, so until placeholders are on disk, Files
  can offer the items only for files with local content. On GVFS locations
  there are only Open in Browser and Copy Link (above). The roots have symlinks
  resolved, so a folder opened through one, such as `/home` where it links to
  `/var/home`, gets no items. The folders are read
  when the service appears and again at each `StatusChanged`. The dialog does not list the versions
  again after a restore. No dialog is tied to the Files window. Send to Cloud
  Drive needs a file system with hard links, cannot send folders, and the chooser
  shows only folders that are on disk. The plugin, its dialogs and the chooser
  have not been tested inside a running Nautilus.

**Keep offline and free up space in Files.** The same menu has Always Keep on
This Device and Free Up Space (`G-CLOUDDRIVE-FILES-PIN`), which call `Pin` and
`FreeUpSpace`, for files and folders.

- They show only if every selected item is a local regular file or a real
  directory (not a symlink) strictly below a root that the plugin finds in
  `/proc/self/mountinfo` with a `fuse.tuna-clouddrive` mount on top; if one
  item is not, neither shows. A drive's root, a GVfs location and a path that
  is not UTF-8 have neither. A folder has no other item of this menu. So only with `--placeholders`. Without the mount, `FreeUpSpace` removes
  the file from the real folder and Files could not bring it back. If the table
  cannot be read or understood, neither shows.
- Always Keep on This Device is hidden if every selected item is a file known
  to be pinned; Free Up Space always shows. A selection with a folder always
  shows it, also if the folder is pinned, as pinning it again also keeps the
  files below it that were freed one by one. Building the menu makes no D-Bus call:
  the plugin reads `ListPinned` when the service appears and at each
  `StatusChanged`, and follows `PinnedChanged`. While it does not know the set,
  as with a service that has no `ListPinned`, both show.
- Calls do not block Files and wait up to an hour. A refusal is one
  notification with a fixed text chosen by the error name, without a path. The
  bus has one name, `Failed`, for open and for held files, so its text names
  both. Without an answer from the service, the text does not say that the
  call failed.
- Several files and folders get one call each, the next once the last is
  answered, as the service works on one file of a drive at a time and a waiting
  call would run out of time. A failure does not stop the rest; any failures
  are one notification at the end, with a fixed text for the method and no
  path. Files quitting before the end leaves the rest without a call
  (*unverified*).
- A single folder has its own fixed text for each method, whatever failed, also
  without an answer. The service may have kept or freed part of the folder, and
  leaves unsynced, changed, open and held files as they are, so the text says
  that some files may not have been kept or freed.
- They are **untested in a running Nautilus**, and the test stands in for the
  mount check.

**Files emblems (slice 4).** The same plugin adds a `Nautilus.InfoProvider` that
shows the sync state of each file (`G-CLOUDDRIVE-FILES-EMBLEMS`).

- It tells Files at once that it is done, and adds the emblem when the answer
  arrives: nautilus-python cannot set the handle that Nautilus needs for an
  update that completes later.
- It asks `GetState`, without blocking and for at most 10 seconds, only about a
  local regular file strictly below a root from `ListFolders`. Other paths,
  folders, symlinks and addresses that are not `file:` get no call.
- At most four calls run at once; the other files wait, the newest first. Only
  the answer to the newest query for a file counts, so a late one adds no
  emblem.
- `synced` is `object-select-symbolic`, `syncing` `view-refresh-symbolic`,
  `online-only` `weather-overcast-symbolic`, `web-only` `web-browser-symbolic`
  and `error` `dialog-warning-symbolic`. A file that the drive does not know,
  such as one it never uploads, and any failed call give no emblem and no log
  line.
- `ItemStateChanged` has Files ask again about that file. When the folders
  change, or the service leaves, it asks again about the files below them. No
  signal tells that the folders changed, so they are read again at each
  `StatusChanged`; an account change that leaves the status as it was is
  noticed at the next one.
- Limits: only the last 10,000 files that Files asked about are refreshed.
  Once the folders are listed, files outside them are not kept, so those already
  shown when a new folder appears get an emblem only when Files asks again.
  `GetState` reads and hashes a downloaded file, so emblems in a large folder
  appear slowly, and Files cannot cancel the queries of a folder that it has
  left. Files does not tell the plugin when it drops a file's emblems itself, as
  on Reload: an answer that arrives before Files asks again is added too, so a
  state that changed in between may leave two emblems until the next refresh.
  A file on a drive's GVfs location has none. This has **not been tried inside a
  running Nautilus**, so how the emblems look and refresh there is unconfirmed.

**Version history (#1979).** `ListVersions` lists the earlier versions of a file,
and `RestoreVersion` restores one.

- Listing is read-only: asking never creates, restores or deletes a version. It
  downloads nothing, changes no state and does not wait for a transfer.
- The current version is not in the list. The newest is first, and versions of
  the same time are in the order of their ids.
- An empty list means that the file has a history but no earlier version. A file
  for which the service offers no history is `NoVersions`. A folder is
  `NotFound`, and a web-only item `WebOnly`.
- An id is opaque and untrusted. If any is empty, longer than 1024 bytes, has a
  control character or occurs twice, the whole call is `Failed`, and the id is
  not in the error or logged.
- The WebDAV engine reads Nextcloud's versions with `PROPFIND`, depth 1, on
  `<server>/remote.php/dav/versions/<user id>/versions/<fileid>/`. Each entry is a
  version: the last part of its path is the id, `getlastmodified` the time and
  `getcontentlength` the size. The request goes to an address made of the
  account's own, the user id and the file id, never to one from a listing.
- The user id can differ from the name used to sign in. It is in an address of
  the form `<server>/remote.php/dav/files/<user id>`. But GOA gives every Nextcloud
  account the address `<server>/remote.php/webdav`, which does not have it. There,
  each call first asks `<server>/remote.php/dav/` for `current-user-principal`
  (RFC 5397), with `PROPFIND`, depth 0. The answer must be exactly
  `<server>/remote.php/dav/principals/users/<user id>/` on the same host. The id is
  decoded as one part of the path and encoded again. An empty one, `.`, `..` or one
  with a slash is refused, and so is an answer without a principal: the call is
  `Failed`, and no request is made with it.
- Current Nextcloud servers list the current version there too, with the file's
  own modification time. So an entry with that time is left out. Older servers do
  not list it, and then every entry is kept. Limit: an earlier version with
  exactly the same time as the current one cannot be told apart from it, and is
  left out too.
- The file is looked up before and after. If its `fileid`, ETag or modification
  time changed meanwhile, the call is `Failed`, as the version that was current
  could pass for an earlier one. A later call can succeed.
- A file is `NoVersions` if it has no numeric `fileid`, if the server has no
  versions app (404), or if the account's address is at or below neither
  `remote.php/dav/files/<user id>` nor `remote.php/webdav`, as on other WebDAV
  servers. The same holds for `remote.php/webdav` if the server has no
  `remote.php/dav/` (404).
- An entry from anywhere else, a folder, a missing or malformed time or size, or
  a list without the collection itself fails the whole call. So does a file
  without a valid modification time. Nothing but `ListVersions` needs these
  properties.
- This has been tested only against the small test server, **not against a real
  Nextcloud**.

*Restoring.* `RestoreVersion` takes an id from `ListVersions`.

- An id that the rules above refuse, or that is not listed, is `NotFound`, and is
  not in the error or logged. A file without a history is `NoVersions`, and a
  web-only item `WebOnly`.
- Nothing local is overwritten or uploaded for it. A file with local content must
  equal the last synced content, and the remote must still have that revision,
  else the call is `UnsyncedChanges`. A held file is `Failed`.
- The engine is given the revision the core expects, and changes nothing if the
  file has another one.
- A placeholder stays one and nothing is downloaded. A file with local content is
  then downloaded as by a sync, so a save made meanwhile becomes a conflict
  copy. Its pin stays.
- If that download fails, the call fails although the restore has happened. The
  old local content and base stay, and a later sync fetches the restored
  content.
- It works while syncing is paused.
- The WebDAV engine sends a `MOVE` of
  `<server>/remote.php/dav/versions/<user id>/versions/<fileid>/<version id>`
  with the `Destination` `<server>/remote.php/dav/versions/<user id>/restore/target`,
  as Nextcloud's `files_versions` app expects. Both addresses are made of the
  account's own, the user id, the file id and the version id as one path part.
  An id that is empty, `.`, `..`, has a slash or is not in the listing sends no
  `MOVE`.
- Race: a `MOVE` cannot name the revision of the file it replaces. The engine
  checks the file's ETag right before it, and a change between the two is not
  noticed. The server saves the content it replaces as a version first, unless
  it already has one with the same modification time, and then gives the file the
  time of the restored version. So in that case the replaced content is not kept.
- The server ignores a failed rollback and can still answer success. So the file
  is looked up afterwards, and an unchanged ETag is `Failed`.
- Restore has been tested only against stand-ins, **not against a real
  Nextcloud**.

Later slices of #1979:

1. Share: creating, changing and removing shares (Share, below). Listing them
   is done. The rest changes who can see a file. Its design passed a
   [security review](#security-review); the code of each slice needs its own.
2. A Send to target that other apps can use through a share portal. Files can
   now send into a drive folder. This repository has no share portal; other apps
   can save into the drive folder with their file chooser.

**Share (#1979).** Only reading is implemented (`ListShares`, `ListShareIds`
and `FindRecipients`), and the refusal of share requests (below).
**Creating, changing and removing shares are not implemented**. The design of their confirmation passed
two [security reviews](#security-review) with required changes; the code needs
its own. The design is for Nextcloud's OCS Share API, at
`<server>/ocs/v2.php/apps/files_sharing/api/v1/shares`, the only service with an
engine. Every request there has the header `OCS-APIRequest: true`, as does the sharee
search, which is below the same `v1/`.

| What a person does | OCS request | State |
| --- | --- | --- |
| See who has a file | `GET shares?path=<path>&reshares=true` | `ListShares`, and Sharing in the Files menu |
| Share with a person or a group | `POST shares` with `path`, `shareType` 0 (person) or 1 (group), `shareWith`, `permissions` | Not implemented |
| Make a public link | `POST shares` with `path`, `shareType` 3, `permissions` | Not implemented |
| Change view or edit access | `PUT shares/<share id>` with `permissions` | Not implemented |
| Remove a share | `DELETE shares/<share id>` | Not implemented |

- *People.* A recipient is a person or a group of the server, found by the
  server's sharee search (`GET .../sharees`, `FindRecipients`) and chosen from its
  answer, so that a typed name never picks somebody by accident. The search asks
  only for `shareType` 0 and 1, with `lookup=false`, and a recipient is accepted
  only when both its kind and its id equal those of the request. Sharing with a
  person on another server and by mail are out of scope at first.
- *Link scope.* Either named people and groups only, or anybody with the link (a
  public link). The first is the default.
- *Access.* View is read (`permissions` 1). Edit of a file adds update (3).
  Nothing grants the right to share on (16).
- *Removing.* It removes one share, which takes away neither copies already made
  nor access given another way. It needs the id of the share, which `ListShares`
  does not give; `ListShareIds` does.

Security rules, for every slice:

- Nothing widens access without an explicit confirmation by the person that names
  who will get access: the people, the group, or "anyone with the link". Adding
  edit access is widening too.
- Copy Link stays as it is: the file's own page (`GetWebUrl`). It never creates a
  share.
- A public link is view-only by default.
- Link tokens, share URLs and recipient names are never logged or put in errors.
  Listing gives no token or URL.
- Answers of the server are untrusted. No request goes to an address from one,
  and the person is never offered one: the service builds a public link itself
  (*The link*, below).

*A caller on the session bus.* The service **cannot** tell a person's click from
any other program that may call it, so no method can prevent silent sharing by
checking who calls, or by taking a "confirmed" argument. The confirmation must
not be the caller's: a call only asks, and nothing is sent without the person's
answer in the design below. If that cannot be built, the service must not create,
change or remove shares. This protects the service's interface only: a program
that is not sandboxed can ask GOA for the account's password and call Nextcloud
itself. A sandboxed app must not be given this bus name.

**Confirming a share change (#3088).** A design that **passed two
[security reviews](#security-review) with required changes**, which are in the
text below. Of it, these are implemented: `ListShareIds`, `FindRecipients`, the
three `Request…` members up to the person's answer, with the rules that refuse
without a dialog and the service's busy and pause rules, the service's checks of
the compositor and the prompter and its calls of them, the reads after a yes
(the file, the share and a new recipient again, and the list of all the
account's shares before what would be a `POST`, with `Changed`, `Offline` and
`Failed`), the compositor's
`org.tuna.Shell.Identity`, the shell's logic
(`crates/shell-host/src/share_prompt.rs`), the shell's check of its caller
(`share_prompt/caller.rs`) and, in the GTK shell, `Confirm` and `Cancel` with
their dialog, `ShowLink` with the link offer and `Warn` with the warning
(`crates/shell-gtk/src/share_prompter.rs` and `share_prompter/service.rs`).
[Runa's](#runas-prompter) has the same. A `Confirm` dialog, the offer and a
warning are on screen one at a time, in that order of precedence. The built
service and the GTK shell's prompter are tested together as far as a no
(`G-CLOUDDRIVE-SHARE-PROMPT-SERVICE`): in a nested shell, with a stand-in
compositor and server and both executable checks unchanged, each kind of request
opens the real dialog, a no reaches the caller as `Declined` and the server
receives no change. The service, that prompter and the real compositor are
tested together on the DRM backend on vkms
(`G-CLOUDDRIVE-SHARE-PROMPT-CONFIRM`,
[#3383](https://github.com/tuna-os/tuna-desktop/issues/3383)): a uinput
keyboard's press on the confirming button sends one request, and Cancel, a
locked session, a missing prompter and an unchecked one send nothing. That
service is a test build with sending on; the server, Online Accounts and logind
are stand-ins. A yes is also tested with the service as shipped, whose sending
is on (`G-CLOUDDRIVE-SHARE-PROMPT-DRM`): on vkms, with the real compositor
declaring the shell's prompter, Tab and Return from a uinput keyboard confirm
`RequestShare` for a person and `RequestShareRemoval` of a public link. The
caller gets success, and the stand-in server, which answers as Nextcloud does,
receives exactly one `POST` with only the confirmed file, share type, recipient
and permissions, and exactly one `DELETE` of that share, each read back. Escape
gives `Declined` and sends nothing. A yes by pointer or touch is not tested
with the real shell, and **`ShowLink` and `Warn` are still untested between the
service and the real shell**: that gate confirms a person's share and a removal,
which call neither. **Sending is on in the shipped service**
(`Confirmation::default()` sets `send_share_changes`); only a test turns it off,
to see that a yes alone then sends nothing. The sending code has had its
[security review](#review-of-the-services-share-code), which says what shows
each [condition](#conditions) and covers the switch-on. The service sends the
one confirmed request, makes the checks after sending, removes what the table
under *After sending* says, calls `ShowLink` and `Warn`, and refuses to change a
public link to edit (`UnsupportedShare`), as
[measured](#measured-against-nextcloud-3504) Nextcloud would widen an older link
without the password or expiry that it enforces. `Warn` goes only to the
prompter that confirmed, not to a restarted shell. Limits of the dialog as it is: confirming
from keyboard input (Tab and Return from a uinput keyboard) is tested with the real
compositor, shell and service in a DRM session on vkms, with a stand-in logind
and server (`G-CLOUDDRIVE-SHARE-PROMPT-CONFIRM` and
`G-CLOUDDRIVE-SHARE-PROMPT-DRM`; the first for a new share with a person only), but confirming by pointer or touch
and confirming in a nested shell are not tested; a press is dated by its event's time on
`CLOCK_MONOTONIC`, which the compositor also gives the on-screen keyboard's keys
since [#3248](https://github.com/tuna-os/tuna-desktop/pull/3248), and input
stamped otherwise, as by a nested compositor, confirms nothing;
the second [condition](#conditions) (accessibility through `xdg-dbus-proxy`,
XTEST) is tested in a nested shell on Ubuntu 26.04
(`G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION`), with Flatpak 1.16.1's proxy rules but
no real sandbox, and for XTEST only, not the RemoteDesktop portal or libei; its
accessibility half is also tested on the GTK widgets under Xvfb
(`G-CLOUDDRIVE-SHARE-A11Y`). A dialog that does not fit on the smallest
screen is refused rather than scrolled, and a press does not confirm once it no
longer fits; and blanking the screen without locking it does not restart the
delay. The shell prompter has had its
[security review](#review-of-the-shell-prompter), and the service's share code
[its own](#review-of-the-services-share-code). Other code that creates, changes
or removes a share needs its own security review, and must meet the review's
[conditions](#conditions), before it merges.

*Requests.* The service has these members. None of them answers a
confirmation, and no other member or signal does.

| Member | Signature | Meaning |
| --- | --- | --- |
| `FindRecipients` | `ss → a(sss)` | People and groups of the server of the file at the first argument that match the second: kind, id, display name |
| `ListShareIds` | `s → a(ssssssx)` | The file's shares: id, kind, access, recipient's name, then the label, the creator's display name and the creation time in Unix seconds. An id is not a link token |
| `RequestShare` | `ssss → ()` | Path, `person`, `group` or `public-link`, recipient id (empty for a link), `view` or `edit` |
| `RequestShareChange` | `sss → ()` | Path, share id, `view` or `edit` |
| `RequestShareRemoval` | `ss → ()` | Path, share id |

- A `Request…` call returns once the person has answered and the server has, so
  the caller must allow minutes.
- All three need the confirmation, also removing and narrowing: another program
  could otherwise take away access that people rely on.
- Files only, not folders: a folder share also covers what is added later, and
  needs its own review. The file must be `synced` or `online-only`, since what is
  shared is the server's content; otherwise `UnsyncedChanges`.
- `FindRecipients` tells names from the server's directory to any program that
  may call the service, and `ListShareIds` tells it share ids, names, labels and
  times. `FindRecipients` takes at least 2 characters, not counting spaces
  around them, which the server drops, or control, invisible and combining
  characters, and gives at most 20, only
  people and groups of this server (the search asks only for `shareType` 0 and
  1), and never asks a global lookup server (`lookup=false`).
  It sends one `GET` with `itemType=file` and `perPage=20`, and returns exact
  matches first, without duplicates. A name over 1024 bytes or with a control
  character or line or paragraph separator fails the whole call, as does an id
  that is empty, over 1024 bytes or holds one of these or a format or
  default-ignorable character.
  Whitespace and format and default-ignorable characters around the query do
  not count and are not sent, as the server trims whitespace before it
  searches. Such characters inside it do not count either. A query with fewer
  than 2 characters that count, or with a
  control character or line or paragraph separator (NUL included, which the
  server also trims), is `Failed` and nothing is sent.
  A file that cannot be shared is refused as by `ListShares`; as the request
  does not name the file, one that the drive does not know is `NotFound`.
  Neither member gives a link, a token or a share's address.
- A share id is 1 to 20 ASCII digits; anything else from a caller or the server
  is refused before it can reach an address. Two shares with one id cannot be
  told apart, so a list that has them refuses every request. A change or removal takes only a
  share that the server lists for the file at the path, with that file's id. So
  the dialog cannot name one file while the request changes a share of another.
- Changes and removals take only shares with a person or a group of this server
  and public links (`shareType` 0, 1 and 3). Any other, including a person on
  another server (6, which `ListShares` gives as `person`), a mail or a chat
  room, is `UnsupportedShare`: the dialog cannot say who it is for. The person
  uses the server's own page.
- Changes and removals also take only a share that the account made (`uid_owner`)
  or one of a file that the account owns (`uid_file_owner`), both compared with
  the account's user id, which can differ from the name used to sign in. Any
  other is `UnsupportedShare`, without a dialog, as is every one if the user id
  cannot be learned. Nextcloud answers the `DELETE` of a group share by a member
  of the group who is neither by removing only that member's own access: the
  group keeps the share, and the answer is a success.
- A removal also requires the server's `can_delete` on the share, and a change
  its `can_edit`. A share with a person whose id is the account's own user id is
  refused. A missing or false field, or such a recipient, is `UnsupportedShare`,
  without a dialog: deleting a group share that the person received only removes
  their own access. These rules are for `RequestShareChange` and
  `RequestShareRemoval`; the removal of a new share after a `POST` follows the
  rule for new shares, below.
- New errors: `Declined`, `Busy`, `NoConfirmation`, `Changed`,
  `UnsupportedShare` and `CheckShare`. `CheckShare` means a request may have
  reached the server and what the server holds is not known to be what was
  confirmed.

*The path to the person.* The shell, not the service, shows the dialog. It can
draw above every client and knows whether the session is locked; a window of the
service could be covered or imitated. The shell serves
`org.tuna.Shell.SharePrompter1` at `/org/tuna/Shell/SharePrompter` under the
name `org.tuna.Shell.SharePrompter`. Its `Busy` error is
`org.tuna.Shell.SharePrompter1.Error.Busy`.

| Member | Signature | Meaning |
| --- | --- | --- |
| `Confirm` | `a{sv} → b` | Show the request. `true` only if the person pressed the confirming button. A `Busy` error while a link offer is open or during a pause (below) |
| `Cancel` | `() → ()` | Close the open dialog; `Confirm` returns `false` |
| `ShowLink` | `s → ()` | Offer to copy a new public link, naming its file and drive; returns once the offer is shown. Fails while the session is locked |
| `Warn` | `a{sv} → ()` | Say, in fixed text with the file's name, that the person must check its shares on the server. While the session is locked, accepted and held until unlock |

The keys of `Confirm`, each required where listed and unknown elsewhere. `Warn`
takes only `file-name`.

| Key | Type | Value | Where |
| --- | --- | --- | --- |
| `operation` | `s` | `share`, `change` or `remove` | Always |
| `recipient-kind` | `s` | `person`, `group` or `public-link` | Always |
| `file-name`, `path`, `drive` | `s` | The file's name, its path in the drive and the drive's name | Always |
| `host` | `s` | The server's host name in ASCII, with any port | Always |
| `recipient-name`, `recipient-id` | `s` | Display name and server id | `person`, `group` |
| `new-access` | `s` | `view` or `edit`: the access asked for | `share`, `change` |
| `access` | `s` | `view` or `edit`: the share's access now | `change`, `remove` |
| `creator-name`, `creator-id` | `s` | Who made the share | `change`, `remove` |
| `can-share-on` | `b` | The share also lets them share the file on | `change`, `remove` of a `person` or `group` share |
| `link-label` | `s` | The link's label, empty if none | `change`, `remove` of a `public-link` |
| `created` | `x` | When the link was made, Unix seconds | `change`, `remove` of a `public-link` |

- **`Confirm` fails closed.** The shell refuses a request with a missing, unknown
  or wrongly typed field, with an error other than `Busy` and without a dialog.
  The fields carry only values, such as names and ids: the shell writes all
  fixed text itself.
- **The answer is the reply to the service's own call.** There is nothing for a
  bus caller to call or emit to answer it. The service accepts a reply only to
  its pending call and only from the unique name it sent that call to, and checks
  both itself.
- *Which connection is the shell.* The service asks the compositor for the
  unique names the supervised shell declared to it (`DeclareBusName`,
  [ADR 0010](0010-same-uid-trusted-identity.md)), and calls the owner of
  `org.tuna.Shell.SharePrompter` only if it is one of them. It calls that unique
  name, never the well-known one, and starts no prompter. So a genuine
  `tuna-shell-gtk` that a program started on a compositor of its own, to press
  the button there, is not accepted: it declared nothing to the compositor that
  owns `org.tuna.Shell.Identity`.
- The compositor serves `org.tuna.Shell.Identity1.ListShellNames` (`() → as`,
  at `/org/tuna/Shell/Identity`) under the name `org.tuna.Shell.Identity`, held
  from session start and not replaceable
  ([#3174](https://github.com/tuna-os/tuna-desktop/issues/3174)). The
  service would call the unique name that owns it, after checking that it runs the
  installed `tuna-compositor`.
- *Only the hardware session.* A compositor takes `org.tuna.Shell.Identity` only
  when it runs a person's session on its DRM backend: never nested (winit), and
  never as the greeter. Otherwise, where no Tuna compositor runs (another
  desktop), a program could start the genuine one nested in a compositor of its
  own, which would take the name, start the genuine shell and feed it input, and
  every check would pass. So a nested developer session cannot change shares.
  This is not proof against a native program: the compositor takes its devices
  from whatever seat service libseat's environment names (`SEATD_SOCK`), and
  `LIBSEAT_BACKEND=noop` skips the seat daemon (not tried), so do not rely on
  its being unable to run on the DRM backend without the real seat.
- *Executables.* The service checks the compositor and the prompter, and the
  shell checks that the caller of its four members runs the installed
  `tuna-clouddrive` and owns `org.tuna.CloudDrive`. Installed means the same
  file as the one of that name beside the checker's own executable, owned by
  root and not writable by group or others. Same file means the same device and
  inode, taken by `stat` of `/proc/<pid>/exe` itself: the text of that link is a
  path in the process's mount namespace and proves nothing. The process is read
  through the
  `ProcessFD` of `GetConnectionCredentials`: it must name the reported PID, and
  be alive before and after `/proc/<pid>/exe` is read. A bus without
  `ProcessFD` (dbus-daemon before 1.15.8, dbus-broker before 34) gives only a PID that may have been
  reused, so there the check fails and no share can be changed. (The capture
  check, `installed_executable`, compares paths and falls back to the PID, so it
  cannot be used as it is.)
- A check that fails means `NoConfirmation` in the service, and a refused call in
  the shell. Tests replace the checks in code; the binaries have no switch or
  variable that does.
- The shell takes `Cancel` only from the connection whose dialog is open, and
  one `ShowLink` only from the connection whose public link it has just
  confirmed. It checks the address itself, by the rules of `GetWebUrl`: an
  absolute `https` address with a host, no user name or password, and no
  whitespace or control characters.
- *The link offer* names the file and the drive. The shell takes both from the
  confirmation it has just answered with `true` for that connection, so
  `ShowLink` takes only the address. Only a confirmed public link allows one,
  and the next `Confirm`, or that connection leaving, ends the allowance. The
  offer stays until the person copies or closes it, at most 2 minutes. While it
  is open, the shell shows no other share
  dialog: it refuses `Confirm` with a `Busy` error, which the service returns as
  `Busy`. This also holds for a restarted service.
- *Locked session.* `ShowLink` fails. If the session locks after the offer is
  shown, the offer is hidden and returns after unlock; hidden, it still counts
  as open, and its 2 minutes run on. The shell accepts and holds a `Warn` and
  shows it after unlock. Neither the offer, the warning nor the file's name is
  ever drawn on the lock screen.
- *Inactive session.* While the person's session is not the active one (logind),
  or the shell cannot tell whether it is locked or active, it is treated as
  locked: the bus name may belong to a session nobody is looking at.
- *A restarted shell.* A request keeps the unique name it sent `Confirm` to.
  `ShowLink` goes only there. `Warn` may go to a new shell that passes the same
  checks.

*What the person sees.* A system-modal dialog, titled for the operation (share,
change access, remove access), with:

- the file's name and its path in the drive, the drive's name and the server's
  host name;
- who gets or loses access: whether it is a person or a group, its display name
  **and** server id, as two people can have one display name and a group can be
  named like a person, or "Anyone with the link". Name and id are separate,
  labelled lines, as a name can be written to look like an id. An id, here and
  below, is always shown in full, never shortened or scrolled out of view. If it
  does not fit, the request is refused: the shell shows no dialog and answers
  with an error;
- for a change or a removal, who made the share (display name and id), as one
  person can have several shares of a file. For a public link also its label, or
  that it has none, and when it was made, to the second. If another link of the
  file has the same label, creator and time, as the dialog would show them, the
  request is `UnsupportedShare`;
- for a change or a removal, in fixed text, that those named may still have
  access, or edit access, another way: a group, a link, a shared folder, another
  share, or a link or share they made. A removal dialog says that this share
  ends, and never that access ends. For a removal of a share with a person or a
  group, it also says that links and shares they made of the file may stay or be
  removed, depending on the server. Nextcloud 35.0.4 deletes their public links
  and keeps their further shares
  ([measured](#measured-against-nextcloud-3504)). Other versions may differ, so
  the dialog promises neither;
- the access, "can view" or "can edit"; for a change, both before and after. A
  share with a person or group that also lets them share the file on says so.
  A change (`PUT` with 1 or 3) takes that right (16) away, and then the "after"
  text says so;
- that the program asking is unknown, so to confirm only what they just asked
  for;
- Cancel, which has the focus and is what Escape does, and Share, Change Access
  or Remove Access. The second button works only once the dialog has been
  actually on screen with focus for 1 second, so that typing or a click meant for
  something else does not confirm. The second starts again whenever the dialog
  was covered or hidden or lost focus. A click or key press that began before the
  delay ended does not count.
- The dialog learns that it is covered only by losing the focus, so the
  compositor lets nothing cover it that leaves it the focus. While it, the link
  offer or a warning is up, shell surfaces that take no keyboard (notification
  banners, the OSD) stay below it, and no client's drag icon, cursor surface or
  switcher thumbnail is drawn over it. A shell dialog that takes the keyboard
  still goes above, and the delay starts again when it has gone. While such a
  dialog is above, the prompt does not have the keyboard, so shell surfaces
  stack as without a prompt: the on-screen keyboard and the input method's
  candidates can go over that dialog. They go below the prompt again when it
  gets the keyboard back.

The confirming button has no accelerator and is not an action exported on D-Bus
(`org.gtk.Actions`), and no bus member, control command, variable or option
presses it. Nothing shown is cut off in the middle or pushed out of view: long
text wraps or scrolls, and both buttons stay visible.

All of this comes from the service's own records and the server's answers, not
from the caller's text. The service looks up the recipient id and the share id on
the server and refuses one it does not find. Names are plain text, never markup,
at most 1024 bytes; a control character or a line or paragraph separator (U+2028,
U+2029) refuses the request, and characters that reorder text or are invisible
(Unicode format and default-ignorable characters, such as zero-width ones) show
as `�`. An id with any of
these refuses the request. A path with such characters shows them as `�`. The
host name is shown in its ASCII (punycode) form.

*No answer, no share.* Only a `true` reply lets the service send a request.

| Case | Result |
| --- | --- |
| Cancel, Escape or the dialog closed | `Declined` |
| No answer in 2 minutes | The shell closes the dialog and replies `false`. The service gives up after 130 seconds, calls `Cancel` and ignores a later reply: `Declined` |
| The session is locked or inactive, or becomes so while the dialog is open | No dialog or it closes: `Declined` |
| No prompter, one that fails a check, or no dialog can be shown (another desktop) | `NoConfirmation`. There is no fallback to a notification, a terminal or a window of the service |
| The prompter leaves the bus or replies with another type or an error other than `Busy` | `NoConfirmation` |
| The caller leaves the bus, or the drive is closed, before the request is sent | `Cancel`; nothing is sent |
| Another request is unfinished, a link offer is open, a dialog closed in the last 10 seconds, or the 10 minute pause (below) is running | `Busy`, without a dialog |

A request is unfinished from the moment the service accepts a `Request…` until
everything it leads to has ended: the dialog, the server call, the checks, any
removal, and the replies to `ShowLink` and `Warn` or their timeouts (10 seconds
each). The caller leaving or the drive closing after the request is sent does
not end it.

The 10 seconds start after every dialog closes, confirmed or not, whatever
closed it: the person, the timeout, the lock, the caller leaving, the drive
closing or an error. Otherwise a program could show one recipient, leave, and at
once put a dialog for another in the same place, or follow a confirmed request
with a look-alike. The shell keeps the same pause itself, so restarting the
service does not end it.

After 3 dialogs in a row close without a confirmation, both the service and the
shell answer `Busy` for 10 minutes, so that a program cannot keep asking until
the person gives in. A confirmation resets the count, and it starts again at 0
when the 10 minutes end. Each keeps its own count and pause, in memory only, so
a restart of one does not end the other's.

*After a yes.* Just before sending, the service reads the file's id, that it is
still a file, and the share again, and applies the rules for which shares it
takes again. Before a `POST` it also lists all the
account's shares (`GET shares` without a path) and keeps their ids. If it cannot read or list these, it sends
nothing: `Offline` or `Failed`. If the file, or anything the dialog showed of
the share or the recipient, is different, it sends nothing and the call is
`Changed`. Otherwise it sends one request with exactly the confirmed values.
It sends no `expireDate`, `password` or `attributes`, so that the server's
defaults for links apply. A server that requires a password refuses a new link,
which is `Failed`. It does not refuse a change of an older link without one
([measured](#measured-against-nextcloud-3504)).
Nothing is queued, retried or stored, so a restart or being offline loses the
request, never repeats it. A confirmation is used once.

*After sending.* The call succeeds only if the server's state is what was
confirmed. After a `POST` or a `PUT` the service reads the share by its id and
compares the file (by file id, not path), the kind, the recipient and the
permissions (view is 1, edit is 3; the right to share on, which the server may
give a public link, is not compared for a link). Nothing else is compared: an
expiry date that the server added is not a difference. After a `DELETE` it asks for the
share by its id, and only the API's own "no such share" counts as gone. A list by
path would not do: the file may have been renamed meanwhile.

A share is *new* only if its id was not in the list made before the `POST` and
the account made it (`uid_owner` is the account's user id, which can differ from
the name used to sign in). The `POST` is the only request after which the
service may remove a share, and it removes only a new one. So a server that answers with a
share that existed before cannot make the service delete something the person
was never shown, or offer its link.

| What happened | What the service does |
| --- | --- |
| The request never left, as the server could not be reached | `Offline`; nothing changed |
| The server refused it | `Failed` if reading again shows no change, else `CheckShare` |
| The answer to a `POST` names a share that is not new | `CheckShare`. Nothing is removed and no link is offered |
| A new share grants more than was confirmed: another file, kind or recipient, or a permission that was not confirmed | Removes that share: `Failed`. If removing fails or is unclear, `CheckShare` |
| A new share differs in its permissions in any other way, or a changed one differs in file, kind, recipient or permissions | `CheckShare`. It changes nothing more, as that change was not confirmed |
| No clear answer (timeout, lost connection, server error, unreadable answer), or the check after it cannot be made | `CheckShare`. The request is not sent again |
| A new public link has no usable token or address, or `ShowLink` fails or does not reply in 10 seconds | Removes the link, as nobody has been given it: `Failed`. If removing fails or is unclear, `CheckShare` |

Once a request is sent, the caller leaving or the drive closing does not stop
these checks. For every `CheckShare` the service also calls `Warn`, so that the
person is told even if the caller has gone or ignores the error. If the prompter
has gone too, only the caller is told.

Limit: nothing is stored, so if the service exits, crashes or is stopped (logout,
restart) after sending a request, the checks, `ShowLink`, any removal and `Warn`
that have not happened never do. A share may then be other than confirmed, and a
new public link may stay on the server without the person having been given it
or told. It shows in Sharing and on the server's own page. Likewise, a warning
held for a locked session is lost if the shell exits before unlock.

*The link.* A new public link is never returned to the caller, logged or stored.
The service does not use the server's `url`. It reads only `token`, requires 1
to 32 ASCII letters, digits or hyphens, and builds
`<account's address>/index.php/s/<token>`, where the account's address is taken,
as by `GetWebUrl` for `/f/<id>`, up to `remote.php`. It gives the link only to
`ShowLink` of the prompter that confirmed it, and only if it passes the checks
of `GetWebUrl`, which the shell repeats. Once the
offer is shown, the link stays on the server, also if the person closes it
without copying or its 2 minutes end.

*What this does not stop.* A native program of the same user can do without the
dialog (GOA's password). It can also get around or forge it:

- by injecting code into the shell, the service or the compositor
  (`LD_PRELOAD`, or `ptrace` where allowed);
- by pressing the button over AT-SPI;
- by running the genuine compositor on a seat service of its own, or with none:
  `libseat` follows `SEATD_SOCK`, and `LIBSEAT_BACKEND=noop` skips the seat
  daemon (not tried). The rule against nested and greeter compositors stays;
- by giving a private file a harmless name before asking to share it, which the
  dialog cannot detect;
- by passing an executable check: it connects to the bus, hands the connection
  to a child, and replaces itself with the genuine binary, which `ProcessFD`
  then truthfully names. While the service is not running, which is the default
  today, it can so own `org.tuna.CloudDrive`, show a dialog with made-up
  content and offer any `https` address to copy. That changes no share by
  itself, but can mislead. The prompter is not open to this, as its name must
  also be a declared one;
- while no compositor owns `org.tuna.Shell.Identity` (another desktop, or before
  or after a Tuna session's compositor holds it), by owning it that way and
  naming its own prompter. So `NoConfirmation` there holds only against programs
  that do not do this;
- by starting a genuine binary with an environment of its choice, which may
  point the service or the shell at other settings, accounts or a proxy, so that
  a dialog says something false.

[ADR 0010](0010-same-uid-trusted-identity.md), accepted for v1, puts such
programs out of scope. The [security reviews](#security-review) accept that for
this design. Such programs include coding agents that run as the user.
`tuna-mcp` must not get a tool that requests or confirms shares. A program that controls remote input with the person's consent can
press the button too. The server can lie about names, ids, labels and what a
share grants. A program that may call the service can put up a dialog again
after each pause, at most 3 in a row before the 10 minute pause; it gets nothing
without a yes. Names that only look alike
(homoglyphs) are not detected. A copied link is on the clipboard like any other
text.

*Tests an implementation owes,* against the WebDAV test server, a stand-in
compositor and a stand-in prompter:

- each row of the first table sends no request, and each row of the second has
  its stated result, requests and `Warn`;
- after a yes, a changed file, share or recipient, or a list of shares that
  cannot be made, sends nothing;
- a `POST` answered with a share that existed before removes nothing and offers
  no link;
- a folder, a file that is not `synced` or `online-only`, a share or recipient id
  the server does not list, shares of other kinds and indistinguishable links
  are refused without a dialog;
- `FindRecipients` refuses one character and gives at most 20;
- a name from the server with a control character or over 1024 bytes refuses the
  request, and characters that reorder text, there or in a path, show as `�`;
- after each way of closing a dialog, confirmed or not, including the caller
  leaving and the timeout, the next request is `Busy` for 10 seconds, in the
  service and in the shell;
- a share id of another file, or one that is not digits, is refused without a
  dialog; `ListShareIds` gives no link or token;
- a group share of another person's file that a third person made, with the
  account in the group, is refused without a dialog and sends no `DELETE` or
  `PUT`; so is any other share that the account did not make of a file it does
  not own, and every share when the user id cannot be learned. A share it made,
  or one of its own file, is accepted, also with a sign-in name that differs from
  the user id;
- the dialog of a change or removal says that access may remain another way; that
  of a removal says that this share ends and never that access ends, and for a
  person or group promises neither that their links and shares stay nor that they
  are removed;
- a file replaced by another or by a folder after the yes sends nothing, and one
  replaced after the last read gets its new share removed;
- a removal is confirmed by the share's id, also when the file was renamed;
- an invisible character or a line separator in a name, id, label or path is
  treated as above, and links that look the same are refused;
- a reply or signal from another connection changes nothing;
- a compositor or prompter that fails the executable check, or a prompter whose
  name was not declared, gets no call; so does a process whose `exe` link reads
  as the installed path but is another inode, and every process on a bus without
  `ProcessFD`, the genuine one too;
- the shell refuses a caller that fails its check, `Cancel` or `ShowLink` from
  another connection, a second `ShowLink`, one that follows no confirmation and
  every address `GetWebUrl` would refuse;
- the dialog is given what the server and the service's records say, the request
  sent equals it, and no link or name is returned, stored or in output;
- when the caller leaves, and separately when the drive closes, after the request
  reaches the server and before it answers, the check, any removal and `Warn`
  still happen;
- a second request is `Busy` while the first is unfinished, and the shell refuses
  `Confirm` while a link offer is open, also for a restarted service;
- the link offer names the confirmed file;
- a removal of a share without `can_delete`, a change of one without `can_edit`
  (each missing or false) and either of a share whose recipient is the account
  are `UnsupportedShare`, without a dialog or a request;
- a public link is built from the account's address and `token`, whatever `url`
  says, also for a server below a path; a missing token, an empty one, one of 33
  characters or one with another character removes the new link;
- no request holds `expireDate`, `password` or `attributes`; a link to which the
  server added an expiry succeeds, and a server that requires a password gives
  `Failed`;
- the sharee search asks only for `shareType` 0 and 1, with `lookup=false`, and a
  recipient found with another kind or only a similar id is refused;
- after 3 dialogs in a row without a confirmation, the service and, separately,
  the shell answer `Busy` for 10 minutes and not after; a confirmation between
  them resets the count;
- a `Confirm` with a missing, unknown or wrongly typed field shows no dialog;
- `tuna-mcp` has no tool that requests or confirms a share;
- on a locked session `ShowLink` fails and the link is removed, and `Warn` is
  accepted and shown after unlock; a lock while an offer is open hides it until
  unlock. Nothing of these is drawn on the lock screen.

The real compositor needs its own tests that `ListShellNames` lists only the
names of the live supervised shell, that `org.tuna.Shell.Identity` cannot be
replaced, and that a nested or greeter compositor does not take it. The shell's
dialog needs tests for what it shows, the focus, Escape, the delay, the timeout
and the lock, and its link offer for the 2 minute limit. It also needs them for:
the dialog saying whether the recipient is a person or a group; an id shown in
full, and one that does not fit refused; a zero-width character shown as `�`; the
"after" text of a change that takes away the right to share on; the delay
counting only while the dialog is on screen with focus, starting again after
focus is lost, and ignoring a click or key press that began before it ended;
all fixed text being the shell's own;
the delay starting again after the dialog was covered, long names leaving every
field and both buttons visible, an inactive session, no exported action that
presses the button, and a compositor on the headless backend not taking the name.

*Review outcome:* passed with required changes, which are in the text above
([Security review](#security-review)).

*Listing.* `ListShares` takes the local path of a file and gives, for each share,
(kind, access, name).

- The kind is `person` (share types 0 and 6), `group` (1), `public-link` (3) or
  `other`. The access is `edit` if the permissions have update, create or delete,
  else `view`. The name is the recipient's display name, or empty. A public link
  has none. A name over 1024 bytes or with a control character fails the whole
  call.
- It gives no link, token, recipient id or share id.
- It tells recipients' names to any program that may call the service.
- `ListShareIds` takes the same path and gives, for each share, (id, kind,
  access, name, label, creator's display name, creation time). It sends the same
  `GET`. An id that is not 1 to 20 ASCII digits or that two shares have, a missing creator or creation
  time, or a name or label over 1024 bytes or with a control character or line
  or paragraph separator fails the whole call. Showing invisible characters as
  `�` is left to the dialog.
- The WebDAV engine sends one `GET`, to an address made of the account's own and
  the file's path below the user's files, for both forms of the account's address
  (`remote.php/webdav` and `remote.php/dav/files/<user id>`).
- A file that cannot be shared is `NoSharing`: the address is of neither form, or
  the server answers 404 without the API's own "no such path" (the sharing app is
  off, or it is not Nextcloud). That answer is `NotFound`.
- Malformed data fails the whole call.
- A folder is `NotFound` if the drive knows a file below it or the server says a
  share is of a folder. Limit: as only the one `GET` is sent, a folder with
  neither gives an empty list.
- Limits: only shares of the file itself are listed, not those of a folder above
  it, so **an empty list does not mean that nobody else can see the file**. With
  `reshares`, what the server lists of other people's shares is up to it.
- Tested only against the small test server, **not against a real Nextcloud**.

**Overall status and pause (#1978).**

- The state is the first that applies of:
  1. `paused`;
  2. `error`: a file failed, or the last listing of the remote failed for a
     reason other than being offline;
  3. `offline`: the last attempt to reach the service found it offline;
  4. `syncing`: at least one file is syncing or waiting for a sync;
  5. `up-to-date`.
- The number of files is given in every state. Neither member names a file or
  an account, or repeats an engine's error text.
- `GetStatus` uses the states last reported for the files, plus local changes
  the file watch has seen and no sync has taken. A pending path counts only if
  a sync would upload it, so what a sync wrote itself, ignored files and
  stand-ins do not count. An overflow of watch events counts as one waiting
  change. It reads only those pending paths, not the whole tree, asks the
  engine nothing and answers during a transfer. After a start, nothing is
  counted before the first sync. A held file counts as waiting if the remote
  has its name too, as `GetState` says `syncing` for it.
- An answer from the service ends `offline`. Only a listing that works ends the
  error of a failed one. A new file that failed before it had a record is an
  error until a later sync gets through without such a failure.
- `StatusChanged` is sent only if the state or the number differs from the last
  one sent, or, for the first, from that at the start. The service checks after
  each file event, at the end of each call about a file, after `SetPaused`, when
  an automatic pause starts or ends, and when the file watch reports a change.
- `SetPaused` does not wait for a transfer, and repeating a value is not an
  error. While paused, a sync contacts no engine, and says so in
  `SyncReport::paused`. A sync that is running finishes its current file and
  stops before the next. `Pin`, `FreeUpSpace` and opening a file are a person's
  explicit requests and still work.
- `SetPaused(false)` after a pause starts a sync at once, if the service syncs
  by itself (below).
- Limit: the pause is kept in memory only, so it ends with the service.
- *Automatic pause.* `service::follow_conditions` makes the service pause by itself
  on a metered connection and in power-saver mode. The policy is in the service,
  so it also holds without the shell. `serve` alone follows nothing.
  - The reasons are `user`, `metered` and `power-saver`. Syncing is paused while a
    person paused it, or while an automatic reason applies that is not overridden.
    `GetPauseReason` gives the first that applies, in that order. The state is
    `paused` for each of them.
  - An automatic pause acts like one by a person: explicit requests still work, and
    its end starts one sync at once. A change from one reason to another starts none.
  - `SetPaused(false)` ends a person's pause and overrides the automatic reasons that
    apply at that moment, each until it ends. So the next metered connection pauses
    again, and so does a reason that starts later. If nothing applies, nothing is
    stored.
  - `PauseReasonChanged` is sent only if the reason differs from the last one sent;
    at the start there is none. Neither member names a network or an account.
  - Metered is `Metered` of NetworkManager with the value yes or guessed yes. Power
    saver is `ActiveProfile` of the power profiles service with the value
    `power-saver`, read from `org.freedesktop.UPower.PowerProfiles`, or from
    `net.hadess.PowerProfiles` if the first gives no value.
  - Changes are followed by signals, which count only from the owner of the name. No
    service is started. One that is absent, leaves, does not answer within 2 seconds
    or answers with a wrong type pauses nothing, and nothing is logged.
  - It returns after the first read and must be called before `start_syncing`, so that
    no first sync runs on a metered connection. Dropping its handle ends the
    automatic pauses.
  - Limits: a sync that is running finishes its current file on the metered
    connection. Tested only against stand-ins, **not against a real NetworkManager
    or power profiles service**.

**When a sync runs.** `service::start_syncing` makes a service sync its drives by
itself, on a timer. `serve` alone starts nothing. The timer comes before a file
watch because a watch cannot see remote changes, so a timer is needed anyway.
The file watch only brings the next sync forward.

- Each drive has a thread of its own, also one that is added later, so a slow drive
  does not delay another and no sync runs on a D-Bus thread. The first sync runs at
  once. The next is due a delay after the last one ended, so syncs of a drive never
  overlap or queue up.
- The delay is 20 times what the last sync took, at least 5 minutes and at most
  1 hour, because each sync reads and hashes every file in the folder.
  A sync lists each folder of the remote once and takes the revision of each file
  from that. It asks for the revision of a file only if the file has local
  content that differs from what was last synced, is pinned, or is no longer in
  the listing. Online-only and web-only files, and files unchanged since the
  last sync, cost no request, so a sync of an unchanged tree makes none per file.
- After a sync that failed, or in which a file failed, the delay is twice the one
  before, or twice the normal one if that is longer, up to 1 hour. A wrong password
  must not hammer the server, and a large upload that was refused must not be sent
  again every 5 minutes. A sync without failures resets it.
- While paused no sync starts. The end of a pause resets the delay and starts a
  sync at once. If one is still running, one more follows it.
- **The file watch.** Each drive has an inotify watch on every folder that a
  sync enters. A file that is closed after writing, moved in or newly created
  starts a sync once the drive has had no such event, and no further write, for
  5 seconds (`Schedule::quiet`). Writing that goes on cannot put the sync off
  past the timer. Deletions and moves out start none, so what deleting does is
  unchanged. Before an early sync, one of the files reported must differ from
  what was last synced, so that what a sync downloads starts no other.
- The watch may shorten the 5 minutes after a short sync, but not the wait after
  a failed one, or a pause. It does not wait for 20 times what the last sync
  took: it uploads only the files that it reported, with no listing, so the
  cost is that of those files. A sync of the whole drive that the watch asks
  for, after lost events, still waits for it. So does a save of a file
  that is held: it is not uploaded, and only a sync of the drive lists it as
  held.
- A folder that cannot be watched, for example at the person's limit of
  watches, is left to the timer. If the kernel drops events, the drive counts as
  changed. The watches end with the drive's worker.
- A sync sends the same signals as a call does.
- Dropping the handle ends the waits and starts no further sync. A running sync
  finishes; the drop does not wait for it. The threads also end when the
  connection closes, after a running sync. They keep the connection open, so the
  handle must be dropped before a graceful shutdown.
- Nothing is logged, as paths, accounts and error texts may be private.
- Limits:
  - A remote change may wait as long as the delay, and so may a local one that
    the watch does not see, such as one made by another machine on a shared file
    system. Coming back online does not shorten it, and time in suspend may not
    count.
  - The file watch has been tried only in tests, not with real applications.
  - One file that always fails slows its whole drive to one sync an hour.
  - A file that an app saves in parts may be uploaded half-written, and again by
    a later sync.

**Shell integration (#1978).** The Quick Settings tile uses this. Item 4 has
search and, for the service only, Recent:

1. Done: a "Cloud Drives" tile in Quick Settings, with Pause/Resume and Open
   folder (`crates/shell-gtk/src/cloud_drives.rs`). It is hidden while no service
   owns the bus name, the service lists no folder or its status is not known, so
   users do not see it before a service is installed. No signal tells that the
   folders changed: the tile reads them when the service appears, when its menu
   opens and, while it knows of none, at each `StatusChanged`. Proved in the
   nested shell against a stub service.
2. Done, except Sign in again, which waits for the next account slice:
   notifications for conflicts, with Show Conflict, for errors and for what was
   left unsynced. Conflicts share one
   notification that counts the files until the user closes or uses it. The shell
   reads the folders again first and ignores a conflict that is not below one of
   them. An error is told once, until everything is up to date or the service
   leaves. Limits: a conflict signalled while the shell is not running is not
   shown, and an error names no file or drive. Proved like the tile.
   - *Left unsynced.* For `UnsyncedCounted`, a notification gives the number, or
     says for -1 that it could not be checked, and says that the files stay in
     the folder on this device. It names the folder by the last part of its
     root, shown like a held path, because the drive is no longer listed. It
     shows without a tile and stays when the service leaves. A new signal for
     the same root replaces it. For 0 it says that the account is no longer
     connected and that the folder is still on this device.
     Limit: a count signalled while the shell is not running is not shown.
     Proved like the tile (`G-CLOUD-DRIVES-UNSYNCED`, `cloud_drives_unsynced_*`).
   - *Remove the folder.* Except for -1, the notification has Remove Folder…,
     which activating it does too, also from the date menu after its banner
     timed out, was closed or was taken by the lock screen, where its card then
     has the button; using it closes the date menu. That only calls
     `ListUnsynced` and opens a
     dialog with every path it returns, saying that the whole folder moves to
     the Trash. Cancel has the focus and is what Escape and closing answer. Only
     Move to Trash calls `RemoveFolder`, with the strings as `ListUnsynced` sent
     them, one call for a root at a time. After `UnsyncedChanged` the shell
     offers to review a new list, and never sends it by itself. After any other
     `RemoveFolder` error it says to check the folder and the Trash, because the
     folder may be there although the call failed. A failed `ListUnsynced` says
     that nothing was removed. Both offer the list again, except after
     `InvalidPath` or without the service. A dialog that another one replaces
     leaves its notification again. The notification and dialog go once
     `ListFolders` lists the root again, and the dialog and any pending reply go
     when the service leaves or changes. Proved against a stub service
     (`G-CLOUD-DRIVES-REMOVE`, `cloud_drives_removal_*`).
   - Limits: a notification that was used or removed from the list does not come
     back, so after Cancel the shell offers no other way to remove the folder.
     The list holds 50 notifications; when it is full the sender with the most
     gives up its oldest, so it can still be pushed out. No signal
     tells that an account is back: the shell sees it only at its next read of
     the folders, and until then the service refuses the removal. Notifications
     are saved, but what their actions do is not: after a shell restart the
     restored card has no button, and activating it only takes it off the
     list.
3. Done: automatic pause on metered connections and in power-saver mode. The
   service has it, with an override and the reason over D-Bus (Overall status and
   pause, above). The unchecked tile shows the reason ("Metered",
   "Power saver"; a longer sentence does not fit it), and its click overrides
   the pause. A pause by the user, or for a reason the shell does not know, is
   only "Paused". Limit: the tile is proved in the nested shell only against a
   stub service.
4. Search: done in the service for Nextcloud, and the provider is installed (its
   `.ini` and `org.tuna.CloudDrive.desktop`). Recent is below.
   - GNOME Shell, and so this shell, ignores a provider whose app entry should not
     show (`NoDisplay`). So "Cloud Drives" is a visible app, in the Tuna session
     only, and opens the Online Accounts settings. There is no D-Bus activation
     file and nothing starts the service. While it does not run, the shell's call
     fails at once: no results, no row and no delay to other results.
   - The service serves `org.gnome.Shell.SearchProvider2` on its own name, at
     `/org/tuna/CloudDrive/SearchProvider`. The shell already queries providers
     asynchronously with a 5 second deadline (`crates/shell-common/src/providers.rs`),
     so it cannot hold up local results.
   - `Engine::search` is read-only. An engine without it says "not supported". The
     WebDAV engine sends Nextcloud's `SEARCH` for files whose name contains every
     word typed, in any order, below the drive's own root, and drops any result
     outside it. The words are literal. Other WebDAV servers are not searched.
   - Only the drives that are open are searched, so no request is made for an
     account whose Files switch is off in GOA. A search that is waiting, or asking
     for the user id, when the switch is turned off sends nothing further; a
     request already sent cannot be taken back. A query below 3 characters is not
     sent. A pause stops syncing only, not a search.
   - The drives are searched at the same time, for 3 seconds at most. One that is
     slow or fails gives nothing. Each drive has at most 3 searches running, and
     of those that wait only the latest is sent. On a server so slow that all 3
     are still running, the last query typed can get no results. Each drive gives
     5 results at most, and they take turns, because the shell shows only the
     first 3.
   - A result's description is the drive's name. Activating it opens the file's web
     address through the desktop portal (`OpenURI`), if it has one, and downloads
     nothing. `LaunchSearch` does nothing.
   - Limits: results appear only when a person has started the service by hand
     (`systemctl --user start tuna-clouddrive.service`). Not tested against a real
     Nextcloud or portal.

**Recent (#2940).** What Recent lists depends on what each service knows:

| Service | Recent lists | State |
| --- | --- | --- |
| Nextcloud | The files modified last. It has no equivalent of a "viewed by me" time. | `ListRecent` |
| Google Drive | The files the person viewed last (`viewedByMeTime`). | Deferred until there is an engine |
| OneDrive | Undecided. Graph's own list, `/me/drive/recent`, is [deprecated](https://learn.microsoft.com/en-us/graph/api/drive-recent) and stops returning data after November 2026. | Decide with its engine |

A cloud-only entry opens at its web address (`GetWebUrl`, through the desktop
portal) until placeholders are on disk, and as the local file after that. A file
that is on this device opens as that file.

- `ListRecent` returns `(path, modified in Unix seconds)` for the open drives,
  the newest first, at most 20 for each drive. It downloads and changes nothing.
  `Engine::recent` is read-only; the WebDAV engine sends Nextcloud's `SEARCH`
  below the drive's own root, ordered by `getlastmodified`. Results outside the
  drive or without a valid time are dropped. Other WebDAV servers are not asked.
- It honors `org.gnome.desktop.privacy remember-recent-files`, read with
  `gsettings` at each call. Unless that says `true`, the list is empty and no
  request is sent; so too if it cannot be read.
- As for search, only open drives are asked, so none for an account whose Files
  switch is off, the drives have 3 seconds together, and each has at most 3
  requests running. A pause does not stop it.
- Limits: nothing calls `ListRecent` yet. Showing the entries in the file chooser
  needs placeholders on disk and the document portal. Not tested against a real
  Nextcloud.

**So far.** `crates/clouddrive` has the contract, the `Engine`
trait, the sync core with its store and its scan for new local files, the timer
that syncs the drives, the automatic pause, the WebDAV engine, and the drives for
Nextcloud accounts, which follow GOA while the service runs, and the service binary
with its user unit, tested against an
in-memory remote, a WebDAV test server and a stand-in for GOA.
The Files menu plugin has Open in Browser, Copy Link, Version History and a
read-only Sharing view. Shares can be listed, but the shipped service does not
create, change or remove them.
The packages ship the service binary and its user unit, but nothing enables or
starts it. The packages install the plugin too, so its items appear only while
someone runs the service, and it has not been tested inside a running Nautilus.
A placeholder is a record and an explicit
open call, not a file on disk.

**Next slices**, in order:

1. Done: the choice to remove the folder of an account that was disabled or
   removed. The service has `ListUnsynced` and `RemoveFolder`, and the shell's
   dialog lists the unsynced files and asks for a clear yes (Shell integration,
   above).
2. Done: a file watch that wakes the timer, so that a local change syncs soon
   (When a sync runs, above).
3. Placeholders on disk, and the document portal. Sub-slices 3a-1 to 3g-2a
   under [Placeholders on disk](#placeholders-on-disk) are done; 3g-2b's
   `V-CLOUDDRIVE-MOUNT` gate passes (3g-2b, below). The service mounts drive folders
   only with `--placeholders` (the packaged unit is unchanged).
4. Emblems and conflict notifications in Files. Done: the emblems (above) and
   the shell's notifications of conflicts. Always Keep on This Device and Free
   Up Space are in the Files menu of mounted drives only, untested in a running
   Nautilus (above), for files and folders, also several at once, without Keep
   where every one is a pinned file.
5. OneDrive and Google Drive. Decided: a native engine for each, read-only
   first, and no rclone ([OneDrive and Google Drive](#onedrive-and-google-drive)).
   The read-only OneDrive engine (`onedrive.rs`) and its accounts (Microsoft
   365 accounts in GOA with Files on, in `~/OneDrive`) exist against a mock
   Graph server and a GOA stand-in only: they have not been tried against a
   real Microsoft account. The write probe (`onedrive/probe.rs`) exists and
   has run only against the mock. Nothing else of the slice is implemented.

## Placeholders on disk

**Decided; sub-slices 3a-1, 3a-2a, 3a-2b, 3b, 3c, 3d-1, 3d-2a,
3d-2b-1, 3d-2b-2a, 3d-2b-2b, 3e-1, 3e-2a, 3e-2b, 3f, 3g-1 and 3g-2a are implemented, and 3g-2b's VM gate passes.** This is the design
of next slice 3. Of what follows, only the public root and content folder apart,
size and time in listings, the catalogue and its file, a mount of them
([`mount`](../../crates/clouddrive/src/mount.rs)), what keeps programs from
downloading everything ([`guard`](../../crates/clouddrive/src/guard.rs)) and the
service's use of them for
new folders under `--placeholders` exist. The packaged unit does not pass that
option, so by default a placeholder is not on disk for anyone. Where it says
*unverified*, it is a reading of source or documentation, or an expectation,
that nobody has tried.

The mount of 3a-2a differs from the design below in this. It shows no extended
attributes, and a download does not set the content file's time to the remote one. A process
waiting for a download cannot interrupt it.

As built in 3d-1:

- The files open through a mount are counted per drive and path, until the
  kernel releases them or the mount is gone. `Drive::open` outside a mount does
  not count.
- A sync leaves such a file as it is and reports no error: it shows as syncing
  until a sync after it is closed. It fetches nothing for it. A local change is
  still uploaded; if both sides changed, the conflict copy is made only once the
  file is closed.
- `FreeUpSpace` of it is `Failed`. `Pin` and `RestoreVersion` succeed, and the
  local content follows later.
- Nothing starts a sync when a file is closed: the next one that runs for
  another reason updates it.
- The scan and the file watch leave out files named `.xdp-*`, in real folders
  too.

As built in 3d-2a:

- The mount is read-write. Writing, `truncate`, `O_TRUNC`, `fsync`, making files
  and folders, and `chmod`, `chown` and times of local items work on the content
  folder. `chmod` drops the set-user-ID, set-group-ID and sticky bits. Of the
  root, only the times can be set. A local item shows the owner and times of
  its content file, and the mount shows the free space of the content folder's
  file system.
- Writing to or truncating an online-only file downloads it first, as `open`
  does, with the same limit and refused readers, also when it is truncated to
  nothing. `chmod`, `chown` and times of it, or of a server folder that the
  content folder does not have, are `EPERM`.
- A new file or folder never takes a name that is shown: that is `EEXIST`, also
  for an online-only one. `.Trash` and `.Trash-<uid>` at the root are `EPERM`.
- A handle that can write is in the open-file count of 3d-1 before its file is
  opened or made. A local change is uploaded also while the file is open.
- `unlink`, `rmdir`, every `rename`, `link`, `symlink` and `mknod` are `EPERM`,
  on local files too. So are new files named `.goutputstream-*` or `.xdp-*`,
  which are made to be renamed over a file and could not be removed.
- Until 3d-2b, an app that saves by renaming a temporary file over the file
  fails to, unless it then writes in place, as GLib is expected to
  (*unverified*; the save through the document portal, which renames, is
  checked by `G-CLOUDDRIVE-MOUNT-FLATPAK`, 3g-1, and GLib's own is not). A temporary or lock file of another name that an app makes
  stays, and is uploaded.
- Setting an extended attribute is not supported.

As built in 3d-2b-1, which lifts some of the refusals of 3d-2a:

- Local files and symbolic links can be removed and renamed, also over an
  online-only file, which is not downloaded. `unlink` and `rename` of an
  online-only file, `rmdir`, `rename` of a folder, `link`, `symlink` and
  `mknod` are `EPERM`; that includes folders that only this device has.
  `RENAME_EXCHANGE` is `EINVAL`.
- `.goutputstream-*` and `.xdp-*` files can be made. The scan and the file
  watch still leave them out, so one that stays is not uploaded.
- A name is marked hidden if the remote may have the file. The mark is kept in
  the catalogue's file with the revision it hides: the one that the local
  content was based on, else the listed one, which the catalogue now keeps. So
  a newer version that was not downloaded shows at once. An upload that ends
  after the file was removed or renamed moves the mark to what it uploaded.
- A new file, or a rename, can take a hidden name. `mkdir` of it is `EPERM`, as
  the remote's file would be in the folder's way. So is renaming a symbolic
  link onto a name where the remote may have a file.
- A file that is replaced or removed while open stays readable and writable
  through its handle, and `ftruncate` works on it. Its name stays held until it
  is closed, so a sync does not update what took its place before then.
- Stand-ins are treated as other local files.

As built in 3d-2b-2a, which lifts the refusal of `rmdir` and `rename` for
folders that only this device has:

- A server folder is one that the catalogue has from a listing, or with a file
  below it that has a base, a remote revision or a hidden mark. So a folder is
  one from the upload of a file in it, before any listing and after a restart.
- A folder can be renamed over an empty folder that only this device has.
  Inode numbers and open-file protection follow it.
- A folder is not renamed to a deeper place if something in it would then be
  too deep (`EINVAL`): the mount would not show it, and it would not be synced.
- A folder renamed while a file in it is uploaded keeps the upload: the server
  then has the file under the old name, which is hidden, and the next sync
  uploads it under the new one. The old folder then shows, empty, as a server
  folder.
- A folder whose file was removed during its upload is a server folder.
- A folder that shows nothing but holds what the mount does not show, such as a
  pipe or a temporary file of the service, is `ENOTEMPTY`.

As built in 3d-2b-2b, which lifts the refusal of `link` and `symlink`:

- A symbolic link is made in the content folder, with any target, which the
  service never follows. It is shown and read back, and not synced. A shown
  name, also of an online-only item, is `EEXIST`. A name where the remote may
  have a file, hidden ones included, is `EPERM`.
- A hard link can be made of a local file or symbolic link. Of an online-only
  item, the mount's `.nomedia` or a folder it is `EPERM`. It never replaces
  anything. A file may take a hidden name, as a new file may; a symbolic link
  may not. A sync uploads each name of a file as a file of its own.
- This differs from a real folder. Each name has its own inode number, so
  programs cannot tell that two names are one file, though `stat` reports the
  link count of the content file. The kernel caches each name's content by
  itself, so a program that holds one open may not see what is written through
  the other until it opens again. And the names can come apart: a download or
  Free up space replaces or removes one name and never writes into the file, so
  the other keeps the old content.
- While a file is open through the mount, every name of it is left alone, also
  once the name it was opened by is removed.

3a-2b differs from the design below, or does not yet have it, in this:

- `folders.json` records a layout only for `entering`, `mounted` and `leaving`
  accounts (`entering` since 3e-2b), and is then version 2; an account without
  one has a real folder.
- A start leaves the `mounted` state only without the option (3e-1, below):
  every `mounted` folder is moved back. With it, a running service moves one
  back when its drive is closed or the account has none (3e-2b, below).
- Unmounting at the end and detaching a dead mount came with 3e-2a, below.
- A failure is told on stderr only. There is no notification.
- A new folder whose content folder is not empty, left from before, stays a
  real folder.

As built in 3e-1, *Leaving* at start:

- A start without the option moves every `mounted` or `leaving` folder back,
  also of accounts that are disabled or removed, before any drive is opened and
  without asking Online Accounts. A start with the option only finishes
  `leaving` ones, and, since 3e-2b, `entering` ones, which the service may then
  enter again.
- A mount point that is on another file system than the home folder, as a live
  mount is, or a dead one that could not be detached (3e-2a), is left alone, and
  so is the record.
- A `mounted` record whose mount point is missing is left alone too: only a
  `leaving` one can have had it removed by the service.
- A move that fails is tried again at the next start, not at the next listing of
  the accounts.
- The moved folder keeps the content folder's mode, 0700.

As built in 3e-2a, *stopping and crashing*:

- On `SIGTERM`, and when the session bus goes away, the service ends following
  the accounts, waits for a folder that is being opened, and unmounts every
  folder, lazily if it is busy. Then it exits successfully. A busy mount can
  delay that by up to 5 seconds (read in `fuser`'s source). A `SIGTERM` that
  comes during the start is acted on after it.
- A start, with or without the option, first looks in `/proc/self/mountinfo` at
  the public root of each `mounted` or `leaving` account. It runs
  `fusermount3 -u -z` only if the topmost mount there has the type
  `fuse.tuna-clouddrive` and listing it fails with "Transport endpoint is not
  connected". If detaching fails, the record stays and the account has no drive.

As built in 3e-2b, *entering existing folders and leaving while running*:

- With the option, an account whose folder is a real one (not new) is entered:
  `data/<id>/files` must not exist, the folder must be a directory, not a
  symlink, on the file system of `data/<id>`. `entering` and the folder's inode
  are recorded and synced, the folder is renamed to the content folder without
  replacing, an empty mount point is made, both parent folders are synced, the
  drive is opened and mounted, and `mounted` is recorded. If it cannot be
  entered, nothing moves and the folder stays a real one. If anything fails
  after the rename, the mount is dropped and the folder is moved back, and
  stderr says so in a fixed text; if that fails too, the account has no drive
  and the record stays `entering`.
- A start finds `entering` at any step: with the content folder there (the
  rename was made, and the mount point is missing, empty or a dead mount that
  was detached) it is moved back like `leaving`, and stops if the mount point
  has files; with the folder still at the root and nothing at the content
  folder, the record is cleared.
- A running service moves a folder back, under the same lock as other changes
  of the names, when its drive is closed, before the unsynced files are counted
  or `RemoveFolder` is offered. After each listing of the accounts that Online
  Accounts gave, it also moves back every recorded folder of an account that
  has no drive, is not being asked for a password and has no try due.
  The same is done for an account whose try to open a drive ends on a later
  turn than its listing without a drive, once: the password question ends with
  no password or a failure, the open fails, or the wait for an old drive to
  close ends and the try after it fails. Such a turn comes with no change of
  Online Accounts, so waiting for the next listing would leave the folder an
  empty mount point. A move back that fails is not tried again until the next
  listing or try.
- The mount reads the attributes and space of its root through the descriptor
  the drive holds, so an old, lazily unmounted session goes on serving open
  files and working directories after the folder was renamed.
- *How the service detects that an old mount ended:* `Mounted` has a flag that
  the session's thread and the thread for downloads clear when the last of them
  is dropped, which is after the kernel has released the last open file or
  working directory. The served folder keeps the flag after the mount is
  dropped. `RemoveFolder` is `Failed`, and moves nothing, while the root is
  still in the set of mount points (not yet moved back) or the flag is set,
  checked again once the drive's operation is done. A move is also
  checked against the root: `ListUnsynced` and `RemoveFolder` accept the folder
  at the content folder's old place or at the root.
- This is tested against the mock remote in the `clouddrive-mount` CI job, which
  has `/dev/fuse` (`G-CLOUDDRIVE-MOUNT-MOVE`). How a real Files window behaves
  while its folder is entered or left is still *unverified*.

### Mechanism

Placeholders are provided by a per-user FUSE file system mounted at the drive's
root. `tuna-clouddrive` serves it over the existing sync core. Downloaded
content is kept in a backing folder (the *content folder*) outside the mount.
It is opt-in, off by default until it is proven, and the real folder of today
stays the default and the fallback when FUSE is not available.

Reasons:

- Apps get an ordinary path, and every access to a file that is not downloaded
  reaches the service, which can download it or fail. No app can mistake a
  placeholder for empty content.
- It needs no privilege of the service: the kernel's FUSE driver and the
  setuid helper `fusermount3`.
- The sync core keeps working on real files, in the content folder. Its scan
  and the file watch never go through the mount.

The alternatives are under [Alternatives](#alternatives).

**One drive, two places.** The *public root* (such as `~/Nextcloud`) is what
D-Bus, `ListFolders`, the shell and apps see. The content folder is where the
core's files are: `tuna-clouddrive/<account id>/files` in `$XDG_DATA_HOME` or
`~/.local/share`, mode 0700 up to the account's folder. It holds only downloaded
and local files. The store keeps naming the public root, as a store for another
root is rejected and the drive would then hold every local file. What checks
that the drive's folder is still in its place, as before counting unsynced
files, checks where the content is: the content folder while mounted. The
service never opens anything below its own mount, as it could wait for itself.

### The catalogue

The mount answers `stat` and `readdir` from a catalogue, never from the network.

- A listing gives each file's size and modification time, where the service
  tells them (`RemoteItem`). The catalogue keeps them, with the folders, in
  memory and, for a mounted drive, in its own file
  beside the store, written like the store, so that they are known offline and
  after a restart. Its loss costs no local content: online-only files are then
  not shown until the next listing.
- It also keeps an inode number for each path, also for what the mount shows
  from the content folder only. A number is not reused, stays through a
  download and a restart and, from 3d-2b-1, follows a rename. The kernel builds a FUSE file handle
  from this number and a generation
  ([`fuse_encode_fh`](https://github.com/torvalds/linux/blob/master/fs/fuse/inode.c)),
  and the document portal stores the handle of a document's folder, so numbers
  that change at a restart would break stored documents.
  `G-CLOUDDRIVE-MOUNT-FLATPAK` (3g-1) restarts the service and reopens both
  documents of its Flatpak app by their document-portal paths; its result is
  the record, not this sentence.
- The file is `<store>.catalogue`, such as `drive-<id>.json.catalogue`, and
  is removed with the store. New numbers are saved before they are shown, with
  a mark above all of them, past which the next start begins. It also begins no
  lower than the time (seconds since 1970 × 2²⁰), so that a lost file, or a
  save that failed, does not bring old numbers back. **Limit:** they can come
  back if that happens and the clock was set back, or more than a million
  numbers were given for each second. A failed save is not reported; it is
  tried again. The numbers do not fit in 32 bits, so a program built without
  large file support may fail to `stat` in the mount (*unverified*).
- A file whose size is not known fails `stat` with an I/O error. It is never
  shown with size 0: the kernel then reads nothing and reports the end of the
  file.
- A folder shows the entries of the content folder and, where it has none of
  the name, those of the catalogue. Names that the core rejects are not shown.
  Until the first listing, only the content folder is shown.
- Web-only items are left out of the catalogue: they have no bytes and no size.
  Only their `.tuna-web` stand-ins show, which the core puts in the content
  folder ([`place_stand_ins`](../../crates/clouddrive/src/drive.rs)).
- A new remote file appears at the next sync, not when a folder is listed.

### Operations

*Online-only* is a file in the catalogue only. *Local* is a file in the content
folder, whether downloaded, pinned or new. The table is about files; folders
are below it.

| Operation | Online-only, online | Online-only, offline | Local, online or offline |
| --- | --- | --- | --- |
| `stat`, `access` | The catalogue's size and time; no download | The same | The content file's |
| `readdir` | No download | The same | No download |
| Extended attributes | None; setting one is refused | The same | Those of the content file (`user.*`) |
| `open` | Downloads the whole file, then opens it | Fails with `ENETUNREACH` | Opens the content file |
| `read` | After `open` | No handle to read | Reads the content file |
| `write` | After `open` has downloaded | Cannot be opened | Writes the content file; a later sync uploads it |
| `truncate`, `O_TRUNC` | Downloads first, then truncates | Fails as `open` | Truncates the content file |
| `chmod`, `chown`, times | Refused, no download | The same | On the content file (`chown` as usual for a user) |
| `rename` of it | `EPERM` | `EPERM` | See below |
| `rename` onto it | Replaces it locally, no download | The same | An ordinary replace |
| `unlink` | `EPERM` | `EPERM` | See below |
| `link` to it | `EPERM` | `EPERM` | A hard link |
| `mmap` | After `open`, so it maps the whole content | Cannot be opened | Read and write mappings |

- A download goes to a temporary file and is renamed into place, as in a sync,
  so a failed or partial one is never visible. A failure fails the `open`; no
  empty or short file is created.
- An `open` downloads also while syncing is paused: the person or their app
  asked for this file. It uploads nothing.
- Truncating downloads first so that the file keeps its base, and the upload of
  the new content names the revision it replaces.
- The download sets the content file's time to the remote one, so that
  downloading does not look like a change.
- The base is in the path's record in the store, which the mount does not
  change. A file made or renamed to a path whose record has no base has none:
  if the remote has other content there, the next sync keeps both. A record can
  still have a base when its local file has gone since the last sync, as after
  `unlink` or `rename`. A new file at such a name takes that base, and replaces
  the remote file without a conflict copy if that file has not changed. This is
  accepted, as it is what the real folder does today. Clearing the base instead
  would make a conflict of every editor that saves by renaming the old file to
  a backup and writing a new one.
- The mount uses cached mode with write-through, without the writeback cache,
  which the
  [kernel documentation](https://github.com/torvalds/linux/blob/master/Documentation/filesystems/fuse/fuse-io.rst)
  calls unsuitable for network file systems. `direct_io` is not used, as it
  turns shared `mmap` off.
- **The core does not replace, remove or free up a file while the mount has it
  open.** The sync leaves it for later, and `FreeUpSpace` is refused. Otherwise a
  write through the old handle would be lost, and old and new content could mix
  in the kernel's cache. An `open` of that path waits while the core replaces
  it. A file that stays open is not updated until it is closed.
- `RENAME_EXCHANGE` is refused.
- Symbolic links of the content folder are shown and can be made; they are not
  synced, as today. Hard links of local files work, as Send to Cloud Drive needs
  them. Pipes, sockets and devices cannot be made.
- An `open` that downloads waits for the drive's running operation, so it can
  wait for a whole sync. Reading a local file does not wait.

**Delete and rename.** Whether a local deletion should delete the remote file is
still open. Until it is answered nothing is deleted or renamed on the server,
and:

- `unlink` or `rename` of a local file does to the content folder what it does
  to the real folder today. The core treats the old name as today: its
  placeholder remains, a new file uploads, a pinned file is downloaded again.
- So that the old name does not come back at once as online-only, the catalogue
  marks it hidden: it is not shown, and a new file, but no folder, may take the
  name. The mark
  goes when the remote revision changes, the file is pinned or downloaded, or
  a file is made there. A lost catalogue shows the name again.
- `unlink` and `rename` of an online-only file are refused: nothing local would
  change, and the person would believe the cloud file was gone or moved.
- A *server folder* is one that the catalogue has, from a listing or as the
  parent of a file that the core has since uploaded. `rmdir` of it, `rename` of
  it and `rename` onto it are `EPERM`, also when it shows nothing: nothing is
  removed or renamed on the server, so it would come back, or stay behind empty
  under its old name. So `rm -r` removes the local files and then fails on the
  folder. This differs from the real folder of today, where such a folder can
  be removed. It can be once a listing no longer has it.
- Any other folder is removed and renamed as usual, except that a rename cannot
  take anything in it past the depth limit of 128 levels for a file and 127 for
  a folder.
- Making a file or folder in a server folder that the content folder does not
  have yet makes that folder there first. Until then, its mode and times cannot
  be changed.
- A stand-in is a local file: it opens, renames and is removed as in the real
  folder today, so a removed one is put back at the next listing. The path of a
  web-only item itself does not show (`ENOENT`). A file made there is a local
  file, which the sync reports as an error, as today.
- `.Trash` and `.Trash-<uid>` cannot be made at the root of the mount, or trashed
  files would be uploaded from there. Files should then offer only permanent
  deletion, which is the `unlink` above (*unverified*).

**Offline** changes nothing for local files, pinned or not: they open, change,
rename and delete as above, and the changes upload later.

### Keeping programs from downloading everything

`stat`, `readdir` and extended attributes never download, and the sync's scan and
the file watch read the content folder. But any program that *opens* files
downloads them: thumbnailers, indexers, content search, `grep -r`, a backup or a
virus scanner. GLib counts only NFS, CIFS, SMB and `fuse.sshfs` as remote
([`is_remote_fs_type`](https://github.com/GNOME/glib/blob/main/gio/glocalfile.c)),
so this mount looks local and Files will try to make thumbnails. Calling the
mount `sshfs` to change that is not done: it would mislead other software and
stops no program that opens files anyway. Instead:

1. **A limit in the service**, which holds for every program. Opens may start at
   most 20 downloads, or 1 GiB, in 60 seconds, over all drives; one larger file
   is let through when nothing else was in that time. Further opens of
   online-only files fail with `EAGAIN` and one notification says why. Local
   files, `Pin` and syncing pinned files are not limited. So copying or searching
   a large online-only folder fails part way, loudly; "Always keep on this
   device" is the way to get it all. The numbers may change with use.
2. **Known background readers** are refused downloads: the programs named by the
   installed `.thumbnailer` files, and LocalSearch's indexer and extractor, by the
   requesting process. A program can pass for another, so this only saves
   traffic (*unverified*: what a sandboxed thumbnailer's process looks like).
3. **A `.nomedia` file** at the root that exists only in the mount, never
   uploaded, and only where the drive has no file of that name, asks
   LocalSearch to skip the tree (*unverified*, as is whether its default
   settings would index a drive folder at all).

As built in 3c:

- The limit counts the size that the listing gave, not what the download then
  has. A download that started and failed counts; one that could not start, as
  offline, does not. The notification is sent at most once in 60 seconds and
  names no file.
- The `.thumbnailer` files are read once, when the first drive is mounted, so a
  thumbnailer installed later is not known until the service starts again. A
  name without a folder is looked up in the service's `PATH`. Shells,
  interpreters and launchers that `Exec` names (such as `env`, `sh`, `python`,
  `flatpak` or `bwrap`) are never refused, and no `.thumbnailer` file that
  begins with one adds a program. LocalSearch's indexer and extractor are known by
  the file names of their executables. The indexer was added after
  `V-CLOUDDRIVE-MOUNT` got a `GET` for `picture.png` at mount (main run
  52705251498): `localsearch-3` was the one program then waiting on a reply of
  the mount.
- **An open with `O_NOATIME` starts no download** and fails with `EAGAIN`,
  whoever asks. GLib opens a file so when its name alone does not tell its type,
  to read the first bytes of it, and falls back to the name when that fails.
  shared-mime-info gives `*.png` two types (`image/png`, and `image/apng` with a
  lower weight), so Files, and any program that lists types with GLib, opened
  every PNG file of a folder it showed. In main run 52769660712
  `V-CLOUDDRIVE-MOUNT` found a thread of `nautilus` itself waiting for
  `picture.png`. The error is not `EPERM`, after which GLib opens the file again
  without the flag. Copying and opening a file with GLib do not use the flag. A
  backup program that does, to keep access times, gets the error for
  online-only files.
- The requesting process is known by `/proc/<pid>/exe`. One that cannot be read
  is let through. **A sandboxed thumbnailer may not be recognised**: what its
  process looks like from outside the sandbox is *unverified*. The limit still
  holds for it.

A VM test must record what Files, its thumbnailers, its search and LocalSearch
open in a mounted drive of a stock session.

### Moving between a real folder and the mount

The folder is moved by one `rename`, never copied, so every file in it, synced or
not, held or not, and all that the scan leaves out, moves unchanged. Nothing is
uploaded, overwritten or deleted by the move. The content folder must be on the
same file system, else the drive stays a real folder.

`folders.json` records each account's layout and the inode number of its
folder: `folder`, `entering`, `mounted` or `leaving`. It gets a new format
version only once an account is not `folder`. It is written and synced to disk
before each step. A move runs with no operation of the drive under way.

- *Entering:* record `entering`; rename the public root to the content folder,
  without replacing; make an empty public root; mount; record `mounted`.
- *Leaving*: record `leaving`; unmount, lazily if the mount is busy; remove the
  empty mount point, which fails if anything is in it; rename the content folder
  to the public root, without replacing; record `folder`. It is for the option
  being off and for every account without an open drive: disabled, removed,
  needing attention, without a password, or about to reopen at a new address.
  That includes one found so at start, once the try to open it has ended: an
  account that waits for the keyring to be unlocked is not moved meanwhile.
  While Online Accounts cannot list the accounts, no account is moved for want
  of a drive, as today. If a step fails, the record stays `leaving`, no drive is
  opened, and it is tried again at the next listing of the accounts or start.
- *A lazy unmount* takes the drive out of its path at once, but open files and
  working directories in it stay. The service goes on serving them from the
  content folder, through the descriptors it holds, until the last one is gone
  (the *old mount*; how the service learns that is *unverified*) or the service
  stops, when they fail as after a crash. What they write lands in the moved
  folder. Opens of online-only files through them fail. If the account is
  mounted again meanwhile, the core also leaves alone what is open in an old
  mount.
- *After a crash*, the recorded inode tells where the folder is, and the service
  finishes or undoes the step. In the states where it expects an empty mount
  point but finds files there, or finds the recorded folder in neither place, it
  changes nothing, opens no drive for the account and says so. Both places are
  left as they are.
- The service reads the layout on every start, with or without the option. It
  never takes an empty mount point for the drive's folder.
- A file that a program has open from the real folder while it is entered stays
  the same file, so what it writes lands in the content folder. The mount does
  not know that it is open, so the core treats it as it does today.
- An older service that does not know the layout refuses the newer
  `folders.json` and opens no drive. The files stay in the content folder.
- The only thing ever removed is an empty directory.

### When the service stops or crashes

- The underlying mount point is mode 0500, so while nothing is mounted a save
  there fails instead of landing in a folder that the next mount would hide. It
  is 0700 only while mounting, as `fusermount3` requires write access; the
  service changes it back through a descriptor opened before the mount
  (*unverified*).
- **Stopped** (logout, `systemctl stop`): the service handles `SIGTERM` and
  unmounts, lazily if the mount is busy. The person sees an
  empty folder that cannot be written. The files are safe in the content folder
  and on the server, and return when the service runs. Turning the option off
  and starting the service moves them back.
- **Crashed or killed:** every access fails with "Transport endpoint is not
  connected". At start the service looks in `/proc/self/mountinfo` for a mount of
  its own type at the public root that is dead, detaches it with
  `fusermount3 -u -z` and mounts again. It detaches no other file system.
  `Restart=on-failure` already starts it again.
- Every write that returned is in the content file, as writes go through. Pages
  of a shared writable mapping that the kernel had not sent yet are lost with
  the service (*unverified*).
- If the mount fails (no `/dev/fuse`, no helper, refused), the drive stays a
  real folder, or becomes one by *Leaving*, and the service says so.

### What stays of the data-safety rules

All of the rules under [Decision](#decision) hold, as the core does not change
for them: it works on the content folder as it did on the real one.

- *Conflicts* keep both versions; the copy appears in the mount.
- *Held files* are local files and stay held. They show and open as any other.
- *Remote deletion:* none. An unchanged local copy of a remotely deleted file
  goes, once it is not open; a changed one is uploaded again.
- *Temporary files* of the core are never deleted and are not shown in the mount.
- *The scan* gains one name to leave out: `.xdp-*`, the document portal's
  temporary files (below). Today's real folder has this gap too.
- *The file watch* watches the content folder, so it sees what apps write through
  the mount. Changes that a sync makes there send no `inotify` event to a
  program watching the mount, so an open Files window may not refresh by itself
  (*unverified*).
- *`RemoveFolder`* and `ListUnsynced` list as today. A closed account's folder
  has been moved back (*Leaving*) and is trashed as today, so restoring it from
  the Trash gives a real folder at the old place; its online-only files are only
  on the server. `RemoveFolder` is `Failed`, and nothing moves, while the folder
  is not yet `folder` or an old mount of it is still in use: a program could
  otherwise go on writing into the Trash.
- *`FreeUpSpace`* keeps its checks, and is refused for an open file.

### Flatpak

Read from the main branches of xdg-desktop-portal on 2026-12-25. None of this had
been run. Sub-slice 3g-1 runs the first half of the test below,
`G-CLOUDDRIVE-MOUNT-FLATPAK`, and 3g-2a its Flatpak part of the second,
`G-CLOUDDRIVE-MOUNT-FLATPAK-LIVE`, in a nested session on CI; each item they
check is named, and their recorded results in the ledger and `steps.json` are
the evidence.

- An app without access to the home folder gets a chosen file through the
  document portal, with no extra permission. The portal runs as the same user,
  so it can reach a FUSE mount without `allow_other`
  (checked by `G-CLOUDDRIVE-MOUNT-FLATPAK`: the app reads the chosen file, and
  first fails to read the drive's own path).
- To register a chosen file the portal frontend *opens* it
  ([`xdp-documents.c`](https://github.com/flatpak/xdg-desktop-portal/blob/main/desktop-portal/xdp-documents.c)).
  That was expected to download an online-only file, and to make the choice
  fail offline. On CI (Ubuntu 24.04, run 52769660712) it does neither: the
  chooser gives the file without a download, and the app's first read
  downloads it, or fails offline. `G-CLOUDDRIVE-MOUNT-FLATPAK` accepts both,
  and looks for a file left behind by the failed try.
  For a new file it opens the folder, which downloads nothing. During a long
  download, `G-CLOUDDRIVE-MOUNT-FLATPAK-LIVE` holds the `GET` of `slow.txt` on
  the mock server, and records in `steps.json` whether the chooser waits for
  the download (`chooser_downloads`). If it does not, the app's read of the
  file starts the download. It requires that after the release the app reads
  the file with its content, and that no `.xdp-*` file is left or sent.
- The portal checks that the descriptor and the path are the same inode
  ([`validate_fd`](https://github.com/flatpak/xdg-desktop-portal/blob/main/document-portal/document-portal.c)),
  which the numbers of the catalogue provide.
- A save through the document portal writes `.xdp-<name>-XXXXXX` in the real
  folder and renames it over the file
  ([`document-portal-fuse.c`](https://github.com/flatpak/xdg-desktop-portal/blob/main/document-portal/document-portal-fuse.c)).
  The mount allows both, and the scan leaves the temporary file out
  (checked by `G-CLOUDDRIVE-MOUNT-FLATPAK`: the saved contents reach the mock
  server, and no `.xdp-` name reaches it or stays in the mount).
- Persistent documents after a restart of the service depend on stable file
  handles (checked by `G-CLOUDDRIVE-MOUNT-FLATPAK`, which reopens both files by
  their document-portal paths; the recent-files list is not read, and stays
  *unverified*).
- An app with home access gets the real path.
  `G-CLOUDDRIVE-MOUNT-FLATPAK-LIVE` starts a second app, made from the same
  binary with `filesystems=home;`, reads a file of the mount by its real path,
  and leaves the app running while the service is killed with `SIGKILL` and
  started again. The same process then reads an online-only file. The gate
  accepts two outcomes and records which: it reads the file (the sandbox sees
  the mount that was made after it started), or it fails with an error that
  the app answers within 40 seconds, which is a clean failure and no hang. If
  it failed, a new launch of the app must read the file. A read that hangs, or
  returns other content, fails the gate. The outcome (`sees_the_remade_mount`
  in `steps.json`) is the result of the first CI run, and until then it is
  *unverified*; it depends on how Flatpak shares mounts with a running sandbox.
- Whether a download on the document portal's thread stalls other documents
  is recorded, not assumed. While `slow.txt` is held, `G-CLOUDDRIVE-MOUNT-FLATPAK-LIVE`
  reads a document that was granted before, in the already running app without
  filesystem permissions and in a new launch of it, and records for each
  whether it was read or stalled for 20 seconds (`stalls_other_documents`).
  A stall is allowed only if the read ends with the right content after the
  release. A new launch of an app calls the document portal, so it may stall
  where a read in the running app does not.

*The test that settles these* has two halves.

- 3g-1 (`G-CLOUDDRIVE-MOUNT-FLATPAK`, [`tuna-clouddrive-flatpak-proof`](../../scripts/tuna-clouddrive-flatpak-proof)):
  in a nested session with the real portals, the document portal and the
  permission store, a Flatpak app without filesystem permissions chooses an
  online-only file through the chooser, reads it, saves a change, and saves a
  new file. After a restart of the service it reopens both by their
  document-portal paths. The contents reach the mock server and no `.xdp-` file
  does. With the server unreachable, choosing an online-only file fails and
  creates no file. The service is the built binary with `--placeholders`, and
  Online Accounts is a stand-in. The first run on CI is what settles each item
  above; until it is green they stay unverified.
- 3g-2a (done, `G-CLOUDDRIVE-MOUNT-FLATPAK-LIVE`, the same script): a second
  app with `--filesystem=home`, already running, reads a file after the
  service was killed and started again, and the chooser and the document
  portal during a download that the mock server holds, as the items above
  describe. The mock server answers each connection on a thread of its own,
  so that a held download stops no other request, and holds a `GET` for 180
  seconds at most.
- 3g-2b (done; `V-CLOUDDRIVE-MOUNT`, `scripts/lib/vm_app_integration.py`
  and `packaging/marlin/vm-lane/tuna-vm-app-integration`): for the booted stock
  Marlin session (`marlin-vm-integration`), checks that
  `tuna-clouddrive.service` is inactive by default with its hardened shipped
  unit and `/usr/share/tuna-desktop/examples/tuna-clouddrive/placeholders.conf`,
  copies that example drop-in, runs `systemctl --user daemon-reload`, verifies
  `systemctl --user show` reports `NoNewPrivileges=no`, `LockPersonality=no`,
  `RestrictRealtime=no` and `--placeholders` in `ExecStart`, stops any
  running `goa-daemon`, starts the GOA/WebDAV stand-in (verifying it owns
  `org.gnome.OnlineAccounts`) and `tuna-clouddrive.service`, verifies
  `~/Nextcloud` mounts via `fusermount3` with `.nomedia` and zero `GET`s on
  mount, opens `~/Nextcloud` in real Nautilus, navigates via `Ctrl+L` to
  `docs/` and back, triggers Files search (`Ctrl+F`) while asserting zero
  `GET` requests and an empty content folder and only recording thumbnailers,
  LocalSearch units/processes, open FDs on the mount and journal lines in
  `app-integration/clouddrive-mount.json`, verifies opening `unread.txt`
  downloads and reads its expected content (also after a browsing failure, so
  that the run shows whether an opener is recorded), and cleans up afterwards
  (including restoring `goa-daemon` via D-Bus activation if stopped).
  Thumbnailers and LocalSearch are only recorded, not asserted.

  Earlier runs on main failed with a `GET` for `picture.png` while Files only
  listed, navigated and searched; the refusal of an open with `O_NOATIME`
  (above) was added for it. Main run 52892124078 (commit 55009a31a) passes:
  no `GET` until the explicit read of `unread.txt`. The service also logs each
  download that an open starts or refuses, without a file name or path, and the
  gate records these lines (`downloads` in `clouddrive-mount.json`).

### Crate, runtime and packages

- [`fuser`](https://github.com/cberner/fuser), MIT. Version 0.23.0 needs Rust
  1.85 and links no libfuse, so building needs no new system package. It speaks
  the protocol in Rust and mounts through `fusermount3` (or with `mount(2)`
  where the process may). Its README says that it is now developed mainly by a
  coding agent, so the version is pinned in `Cargo.lock` and updates are
  reviewed. Without default features it adds `fuser`, `nix` 0.32 and their
  `log`, `parking_lot`, `smallvec`, `zerocopy`, `bitflags`, `libc` and
  `memoffset`, of which `nix` and `fuser` are new to the lockfile. It answers
  requests on one thread, so the mount downloads on another. Its interrupt
  behaviour is *unverified*. It logs through `log`, and may log names at debug
  level: the service installs no logger, and must not without filtering it.
- Runtime: `/dev/fuse` and `fusermount3` (package `fuse3`). Since FUSE is
  optional, the .deb and Fedora packages add `fuse3` to `Recommends`, and Arch
  to `optdepends` (package names on Fedora and Arch *unverified*).
- **The unit.** `NoNewPrivileges=yes` stops the setuid helper, and in a user
  unit `LockPersonality=` and `RestrictRealtime=` imply it (*unverified*). The
  packaged unit stays as it is. The opt-in is a drop-in, shipped as an example
  that nothing installs into place, which sets those three to `no` and starts the
  service with `--placeholders`. So turning placeholders on lowers the hardening
  of a process that holds app passwords.
- AppArmor's profile for `fusermount3` in newer Ubuntu releases may limit where
  and how it mounts (*unverified*).

### Sub-slices

Each is one pull request, leaves the default unchanged, and adds its gate to
the parity ledger. Tests of a real mount need `/dev/fuse` and `fusermount3`, so
they are in a test target of their own, `crates/clouddrive/tests/mount.rs`,
built only with the `mount-tests` feature. A plain `cargo test` or `cargo
clippy --all-targets` leaves it out without saying so. Run it with `cargo test
-p tuna-clouddrive --features mount-tests --test mount`. They are not marked
`#[ignore]`: the `ratchet` check counts those against a budget. The
`clouddrive-mount` job of the `desktop-proofs` lane lints the target and runs
it, on a hosted `ubuntu-24.04` runner with `fuse3` installed, where the mounts
work and a missing `/dev/fuse` fails the job.
The Flatpak proof of 3g-1 runs in the same job, for the same reason: the
container pods of `desktop-proofs` have no `/dev/fuse`.

| # | Scope | Named cargo tests | Gate |
| --- | --- | --- | --- |
| 3a-1 (done) | Public root and content folder apart; size and time in listings; a catalogue in memory, without web-only items. No mount. Mock remote and WebDAV test server | `crates/clouddrive/tests/catalogue.rs`, `the_content_folder_is_watched_and_not_the_public_root` | `G-CLOUDDRIVE-CATALOGUE-CORE` |
| 3a-2a (done) | Read-only mount of the catalogue as a library feature, `open` downloads; the CI job with `/dev/fuse`. Mock remote. The service does not use it | `mount_listing_and_stat_download_nothing`, `mount_open_downloads_the_whole_file`, `mount_open_offline_fails_and_creates_nothing`, `mount_leaves_web_only_items_out`, `mount_stat_of_an_unknown_size_fails` | `G-CLOUDDRIVE-MOUNT` |
| 3a-2b (done) | `--placeholders`, which mounts only a newly made, empty drive folder; the layout record, by which a `mounted` folder is mounted again and never taken for a real one | `a_mounted_folder_without_the_option_becomes_a_real_one`, `a_mounted_folder_cannot_be_removed` | `G-CLOUDDRIVE-MOUNT` |
| 3b (done) | Stored catalogue and stable inode numbers | `catalogue_lists_offline_after_a_restart`, `inode_numbers_survive_a_restart_and_a_download`, `lost_catalogue_keeps_local_files` | `G-CLOUDDRIVE-MOUNT-CATALOGUE` |
| 3c (done) | Download limit, background readers, `.nomedia` | `opens_beyond_the_download_limit_fail`, `pin_is_not_limited`, `a_thumbnailer_open_downloads_nothing`, `an_open_that_keeps_the_access_time_downloads_nothing` | `G-CLOUDDRIVE-MOUNT-LIMIT` |
| 3d-1 (done) | Files open through the mount are left alone; `.xdp-*` left out. The mount stays read-only | `sync_leaves_an_open_file_alone`, `mount_open_file_is_left_alone_until_closed`, `portal_temporary_files_are_not_uploaded` | `G-CLOUDDRIVE-MOUNT-OPEN` |
| 3d-2a (done) | Writes and truncate; new files and folders; `chmod` and times of local items. Delete, rename and links are refused | `mount_write_uploads`, `mount_write_of_an_online_only_file_offline_changes_nothing`, `mount_write_conflict_keeps_both` | `G-CLOUDDRIVE-MOUNT-WRITE` |
| 3d-2b-1 (done) | Replace, delete and rename of files, with the hidden marks | `mount_replace_of_an_online_only_file_keeps_both`, `mount_delete_and_rename_change_nothing_remote`, `a_new_file_at_a_freed_name_takes_its_base`, `mount_open_file_is_left_alone_after_a_rename` | `G-CLOUDDRIVE-MOUNT-WRITE` |
| 3d-2b-2a (done) | Delete and rename of folders, the server folders, and stand-ins as above | `mount_refuses_to_remove_or_rename_a_server_folder`, `mount_removes_and_renames_local_folders`, `mount_rename_of_a_folder_during_an_upload_loses_nothing`, `stand_ins_act_as_in_a_real_folder`, `mount_refuses_special_files_and_online_only_changes` | `G-CLOUDDRIVE-MOUNT-WRITE` |
| 3d-2b-2b (done) | Links, as above | `mount_makes_symlinks_that_are_not_synced`, `mount_hard_links_local_files`, `mount_refuses_links_over_remote_files` | `G-CLOUDDRIVE-MOUNT-WRITE` |
| 3e-1 (done) | Leaving at start without the option, and recovery of a move that stopped | `a_mounted_folder_without_the_option_becomes_a_real_one`, `a_crash_at_each_step_of_a_move_loses_nothing` (leaving only), `files_in_the_mount_point_stop_the_move` | `G-CLOUDDRIVE-MOUNT-MOVE` |
| 3e-2a (done) | Unmounting on `SIGTERM`, and detaching the service's own dead mount at start | `a_dead_mount_is_replaced`, `a_live_mount_is_not_detached`, `only_a_dead_mount_of_this_file_system_is_detached`, `sigterm_unmounts_the_folder`, `the_service_process_ends_successfully_on_sigterm` | `G-CLOUDDRIVE-MOUNT-STOP` |
| 3e-2b (done) | Entering existing folders, recovery of entering, leaving while the service runs, lazy unmounts at run time, disabled or removed accounts with the option on, `RemoveFolder` of a mounted folder; `--placeholders` takes existing folders | `entering_and_leaving_keep_every_file`, `a_crash_at_each_step_of_a_move_loses_nothing` (entering too), `removal_of_a_mounted_folder_lists_unsynced_files`, `a_busy_mount_is_detached_and_loses_nothing`, `removal_waits_for_the_old_mount`, `an_account_without_a_drive_is_moved_back`, `an_existing_folder_is_not_mounted_under_the_option`, `an_existing_folder_that_cannot_be_mounted_stays_a_real_one` | `G-CLOUDDRIVE-MOUNT-MOVE` |
| 3f (done) | Packages' `fuse3`, the example drop-in, the notification of a failed mount | `the_drop_in_turns_placeholders_on`, `a_failed_mount_keeps_the_real_folder`, `a_mounted_folder_that_cannot_be_mounted_again_is_told_once` | `G-CLOUDDRIVE-MOUNT-DEB` |
| 3g-1 (done) | The Flatpak half of the VM test above: a sandboxed app chooses, reads and saves in a mounted drive through the portals, across a restart, and offline | `tuna-clouddrive-flatpak-proof`, with the helper tests in `scripts/tests/test_clouddrive_flatpak_proof.py` | `G-CLOUDDRIVE-MOUNT-FLATPAK` |
| 3g-2a (done) | A `--filesystem=home` app, already running, across a kill and restart of the service; the chooser and the document portal during a held download | `tuna-clouddrive-flatpak-proof`, with the helper tests in `scripts/tests/test_clouddrive_flatpak_proof.py`, `a_held_download_stalls_no_other_request` and the examples' unit tests | `G-CLOUDDRIVE-MOUNT-FLATPAK-LIVE` |
| 3g-2b (done) | What Files, thumbnailers and LocalSearch open in a mounted drive, in a stock session with the packaged service and the example drop-in (asserts the unit, drop-in, FUSE mount, Nautilus navigation/search with zero `GET`s, explicit read and cleanup; only records thumbnailers and LocalSearch) | `scripts/lib/vm_app_integration.py`, `packaging/marlin/vm-lane/tuna-vm-app-integration`, and unit tests in `scripts/tests/test_vm_app_integration.py` | `V-CLOUDDRIVE-MOUNT` |

With the option, an existing real folder is entered, and a mounted one is moved
back when its account is disabled, removed or has no drive (3e-2b). If a move or
the mount fails, the service opens no drive for it and says so, and
`RemoveFolder` of it is `Failed`. A dead mount that cannot be detached is left
for the person, and its account is skipped meanwhile. A folder whose first mount
fails is recorded as `folder` and is a real one. Then the service posts one
notification, which names the folder and says that it is kept as a normal synced
folder, once the real folder is open. A folder that was mounted and cannot be
mounted again at the start gets one notification too, which says that the drive
is not opened. It posts it once for each account ID while it runs, so a later
try, after the drive was closed and opened again, or after the account was
removed and added again, does not repeat it, and it does not remember it across
a restart. Making placeholders the default is not part of these, and
needed 3g-2b first.

## OneDrive and Google Drive

**Decided for slice 5; only the read-only OneDrive engine is implemented, and
only against a mock.** Google Drive has no engine, and neither service has been
tried against a real account. The sources were read for GNOME Online
Accounts (GOA) 3.58.1, rclone 1.76.1, Microsoft Graph's documentation at
`79d86eb` and Drive v3's discovery document, revision `20261215`. *Unverified*
marks what they do not answer.

[goa-google]: https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/blob/3.58.1/src/goabackend/goagoogleprovider.c#L146-148
[goa-option]: https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/blob/3.58.1/meson_options.txt#L8
[goa-graph]: https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/blob/3.58.1/src/goabackend/goamsgraphprovider.c#L113-121
[goa-token]: https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/blob/3.58.1/src/goabackend/goaoauth2provider.c#L1996
[graph-session]: https://github.com/microsoftgraph/microsoft-graph-docs-contrib/blob/79d86eb17cf882c136cee0c7c3152b58f222aa93/api-reference/v1.0/api/driveitem-createuploadsession.md
[graph-put]: https://github.com/microsoftgraph/microsoft-graph-docs-contrib/blob/79d86eb17cf882c136cee0c7c3152b58f222aa93/api-reference/v1.0/api/driveitem-put-content.md#request-headers
[graph-item]: https://github.com/microsoftgraph/microsoft-graph-docs-contrib/blob/79d86eb17cf882c136cee0c7c3152b58f222aa93/api-reference/v1.0/resources/driveitem.md#L90
[drive-api]: https://www.googleapis.com/discovery/v1/apis/drive/v3/rest
[drive-revisions]: https://developers.google.com/workspace/drive/api/guides/manage-revisions
[drive-scopes]: https://developers.google.com/workspace/drive/api/guides/api-specific-auth
[rclone-od-update]: https://github.com/rclone/rclone/blob/v1.76.1/backend/onedrive/onedrive.go#L3102-L3120
[rclone-od-session]: https://github.com/rclone/rclone/blob/v1.76.1/backend/onedrive/onedrive.go#L2835
[rclone-od-cutoff]: https://github.com/rclone/rclone/blob/v1.76.1/backend/onedrive/onedrive.go#L165
[rclone-od-types]: https://github.com/rclone/rclone/blob/v1.76.1/backend/onedrive/api/types.go#L289
[rclone-drive]: https://github.com/rclone/rclone/blob/v1.76.1/backend/drive/drive.go#L4517
[rclone-object]: https://github.com/rclone/rclone/blob/v1.76.1/fs/types.go#L83-L101
[rclone-env]: https://github.com/rclone/rclone/blob/v1.76.1/fs/configmap.go#L13
[rclone-memory]: https://github.com/rclone/rclone/blob/v1.76.1/docs/content/docs.md?plain=1#L1364
[rclone-refresh]: https://github.com/rclone/rclone/blob/v1.76.1/lib/oauthutil/oauthutil.go#L350
[rclone-mount]: https://rclone.org/commands/rclone_mount/#vfs-file-caching
[rclone-bisync]: https://rclone.org/bisync/

### (a) Does a GOA token reach the files?

- **OneDrive: yes, by the source.** The Microsoft 365 provider asks for
  [`files.readwrite` and `files.readwrite.all`][goa-graph]. Unverified: that a
  real account's token is accepted, and that an account signed in with an older
  GOA has these scopes. The engine treats a refusal as "Sign in again".
- **Google Drive: not with a stock GOA.** The provider asks for the
  [Drive scope only when built with `google_files`][goa-google], which is
  [off by default][goa-option]. Ohio ships stock GOA. Turning it on is step 3 of
  [ADR 0017](0017-google-drive-gvfs-backend.md), which this slice does not
  change. The scope is also [restricted][drive-scopes]. Unverified: that
  Google grants it to GOA's OAuth client, and that an existing account gains it
  without signing in again.

### (b) Revisions and stale uploads

- **OneDrive.** A file has a [`cTag`][graph-item], which changes with its
  content. An [upload session][graph-session] documents `if-match`, and answers
  `412` for another eTag or cTag. A new file takes the conflict behaviour
  `fail`; a name taken meanwhile is `409` at the last fragment. The
  [single `PUT`][graph-put] documents no condition, so the engine must not use
  it to replace a file. **Unverified:** whether a file changed *after* the
  session was created is refused at the last fragment. The documented way to
  ask again is `deferCommit` with a commit that carries `if-match`, and that
  commit differs between personal and business accounts.
- **OneDrive, empty files.** A session completes with the last byte range, and
  an empty file has none, which is why rclone
  [uses a session only above zero bytes][rclone-od-update]. Until a conditional
  way is measured, `upload` of an empty file answers `Unsupported`, both for a
  new file and for one truncated to nothing, and sends nothing, so a stale
  revision changes nothing either.
- **Google Drive: there is no conditional write.** `files.update` and
  `files.create` of the [v3 API][drive-api] take no precondition, and a file
  has no ETag. It has `headRevisionId` and `version`, which an engine can only
  read before it writes. `files.create` has no parameter that refuses a name
  already taken. So neither form of `upload` can keep its promise.

### (c) Tokens

GOA's `GetAccessToken` gives a token and its lifetime, and renews a cached one
with [10 minutes or less left][goa-token].

- **Native engine.** It asks GOA for each token and holds it in memory only,
  wiped on drop, as the service holds a Nextcloud password.
- **rclone** can take a remote wholly from [environment variables][rclone-env],
  including the token, and keep its
  [configuration in memory][rclone-memory]. Without a refresh token it
  [cannot renew an expired one][rclone-refresh], and another process cannot
  change its environment, so each transfer needs a new process (or a way that
  was not studied). Other programs of the same user can read the environment,
  as the [security review](#security-review) accepts.

### (d) bisync and the VFS mount

Neither is needed. The core decides what to transfer and when, keeps pins,
revisions and conflict copies, and has its own mount. [bisync][rclone-bisync]
would keep a second set of decisions and listings over whole trees. The
[VFS cache][rclone-mount] documents no pinning of single files and would be a
second mount. An engine only lists and transfers.

### rclone or a native engine

| | rclone behind the trait | Native engine for each provider |
| --- | --- | --- |
| Revision of a file | Its [file interface][rclone-object] has none. It [reads the OneDrive cTag][rclone-od-types] but does not give it out, and does not read Drive's revision | `cTag`, `headRevisionId` |
| `replaces` on OneDrive | By default every non-empty file goes through an [upload session][rclone-od-update] ([no cutoff][rclone-od-cutoff]), [created without `if-match`][rclone-od-session]. `--header-upload` does not reach that request | `if-match` on the session |
| `replaces` on Drive | [Unconditional update][rclone-drive] | Check, then upload |
| Reuse | Two backends already written, with paging and retries | `webdav.rs` as the model: exact-length content, status mapping, paging limits, test server |
| Cost | A packaged and supervised binary | Two API clients |

**Decision: a native Rust engine for each provider, and no rclone.** rclone
cannot keep `upload`'s promise, and what it would save is less than what has
to be checked around it.

- **OneDrive:** native, **read-only first**. Uploads come only after the
  unverified answer in (b) is measured. If a stale commit is not refused, it
  stays read-only until a later decision says how both versions are kept.
- **Google Drive:** native, **read-only**, and only after its token is
  measured. Writing needs a later decision, because the check before an upload
  leaves a race: another writer's save between the two is replaced as the head
  revision. Drive [keeps the earlier revision][drive-revisions], but may purge
  it after 30 days, or sooner above 100 revisions. A candidate, not decided, is
  to list the revisions after each upload and save one that came in between as
  a conflicted copy. Two creations of one name give two files.

Read-only means that `upload`, `restore` and `delete` answer `Unsupported`, so
no local change reaches the server. The sync core does not change, and no local
content is lost:

- **The server's file is as last synced.** The local change stays at its path
  and shows as an error.
- **The server has another version**, also of a file first made here under a
  name the server has. The server's version takes the path and the local one
  becomes a "(conflicted copy)", which stays on this device and shows as an
  error, since its upload is refused too.

### Sub-slices of slice 5

Each is one pull request, with the named tests against a mock server and its
gate cited by [P-EX-CLOUDDRIVE](../parity/P-EX-CLOUDDRIVE.md).

1. **OneDrive engine, read-only** (`onedrive_lists_and_fetches`,
   `onedrive_keeps_a_local_change`; `G-CLOUDDRIVE-ONEDRIVE`): listing with
   paging and limits, `cTag` as the revision, download without sending the
   token to the download address, hostile names, `429`, an expired token. A
   changed local file is kept in both cases of read-only above, and nothing is
   written to the server. **Done, against a mock only**
   (`crates/clouddrive/src/onedrive.rs`, `crates/clouddrive/tests/onedrive.rs`,
   `crates/clouddrive/tests/support/graph.rs`): it has not been tried against
   a real Microsoft account, and OneDrive does not work for users. A `429` or `503` is
   `EngineError::Offline` and a `401` is an `Other` that says to sign in
   again, as the trait has no separate error for either.
2. **OneDrive accounts** (`onedrive_account_follows_files_switch`,
   `onedrive_token_is_not_stored`, with the GOA stand-in;
   `G-CLOUDDRIVE-ONEDRIVE-ACCOUNT`): Microsoft 365 accounts with Files on, a
   token for each request, never written to disk or logged. **Done, against
   the GOA stand-in and a Graph mock only**
   (`crates/clouddrive/src/accounts.rs`, `crates/clouddrive/tests/follow.rs`,
   `crates/clouddrive/tests/support/goa.rs`): an account of provider type
   `ms365`, or `ms_graph`, which is what GOA's own Microsoft provider names
   itself, that has an `OAuth2Based` interface and `FilesDisabled` false gets a
   read-only drive in `~/OneDrive` (`OneDrive 2` for a second one, as for
   Nextcloud). Its engine asks `GetAccessToken` at each request, with a
   60-second limit, and keeps the token only in `Zeroizing` memory. The token
   is checked as a plain header value, the user name as text without control
   characters, and a missing or refused one is `NoToken`, so the account has no
   folder until the next listing. Switching Files off or removing the account
   goes the way of a Nextcloud account: unsynced files are told, and only a
   clear yes removes the folder. Nothing starts the service by default, and
   OneDrive is read-only and has not been tried against a real Microsoft
   account; in particular, that GOA's token is accepted by Graph is
   unverified.
3. **Measure the OneDrive write** (a probe;
   `onedrive_probe_reports_each_status`, `G-CLOUDDRIVE-ONEDRIVE-PROBE`). On a
   personal and a business account, in a scratch folder: send `if-match` with a
   stale cTag; then change the file between session creation and the last
   fragment; then repeat with `deferCommit`. For an empty file, try the single
   `PUT` with a stale `if-match`, and as a new file under a taken name with the
   conflict behaviour `fail`. Record each status and the content that
   remained. Someone with such accounts must run it; the mock cannot
   answer. **Done, against a mock only**
   (`crates/clouddrive/src/onedrive/probe.rs`, the example
   `onedrive-write-probe`, `crates/clouddrive/tests/onedrive.rs` and
   `crates/clouddrive/tests/support/graph.rs`): `Probe` is a type apart from `OneDrive`, which
   stays read-only. It writes only to `probe-*.txt` files below a scratch
   folder that it is told (never the root), reads the token from a
   `TokenSource` (the example reads it from standard input), sends it only to
   the Graph address and not to a session's upload address, and reports only
   statuses and the content the server kept. The commit of a `deferCommit`
   session is a `POST` to the upload address with `if-match`, which is the
   business-account form; the personal-account form is one more thing the runs
   must show. The test checks that the probe reports what the mock answers, for
   a server that refuses every condition and for one that lets a session
   overwrite a changed file; it has not run on a personal or a business
   account, and nothing yet says whether slice 4 is needed.
4. **OneDrive uploads**, only if 3 shows a refusal
   (`onedrive_stale_upload_changes_nothing`,
   `onedrive_taken_name_is_a_conflict`,
   `onedrive_change_during_a_session_is_a_conflict`,
   `onedrive_empty_upload_is_unsupported`; `G-CLOUDDRIVE-ONEDRIVE-UPLOAD`).
   Each refusal changes nothing on the server, and where the server has another
   version, the next sync keeps a conflicted copy. An empty file stays
   `Unsupported` unless 3 shows that a conditional way refuses both cases.
5. **Measure the Google token** (a probe; `gdrive_probe_reports_the_scopes`,
   `G-CLOUDDRIVE-GDRIVE-PROBE`). With a GOA built with `google_files` and a
   freshly added account, record the scopes of the token and the answer to one
   `files.list`. Someone with such a system and account must run it.
   **Done, against the GOA stand-in and a mock only**
   (`crates/clouddrive/src/gdrive.rs`, `crates/clouddrive/src/gdrive/probe.rs`,
   the example `gdrive-token-probe`, `crates/clouddrive/tests/gdrive.rs` and
   `crates/clouddrive/tests/support/google.rs`; gate
   `G-CLOUDDRIVE-GDRIVE-PROBE`): `Probe` gets one token from a `TokenSource`
   (`goa_token_source` asks the `google` account's
   `OAuth2Based.GetAccessToken`; the example can read standard input instead),
   holds it in `Zeroizing` memory only and sends it to Google's `tokeninfo`
   (in a form body, never an address) and, as a bearer token, to one Drive v3
   `files.list` with `pageSize=1`. Plain `http` goes only to a loopback IP
   address, as for `OneDrive::new`, and no redirect is followed: a `3xx` is
   the answer. It records the two statuses, the scopes, how many files the
   page held and whether there is a next page, and the `reason` code of a
   refusal (such as `insufficientPermissions`); no file name or id, no message
   of Google's, and no text that holds the token. The tests run it with a
   token that has the Drive scope, one that lacks it and one that Google
   refuses. It has not run on a system with a GOA built with `google_files`
   and a freshly added Google account; someone with such a system must run
   `gdrive-token-probe`, and until then it is unknown whether the token
   reaches Drive, so sub-slice 6 does not start.
6. **Google Drive engine and accounts, read-only**, only if 5 succeeds
   (`gdrive_lists_and_fetches`, `gdrive_keeps_a_local_change` for both cases
   of read-only above,
   `gdrive_two_files_of_one_name_overwrite_nothing`; `G-CLOUDDRIVE-GDRIVE`):
   `headRevisionId` as the revision, Google Docs as web-only, and two files of
   one name reported.

## Alternatives

| | GVFS as it is | rclone | Native engine |
| --- | --- | --- | --- |
| Services | Those GVFS has a backend for; its Google backend is deprecated | OneDrive, Google Drive and WebDAV (Nextcloud) | Each one written here |
| Offline files | No | bisync keeps full copies; a VFS mount caches what was read | Whatever we build |
| Files on demand | Reads go to the network each time | VFS mount, through FUSE | Whatever we build |
| Cost | None | A runtime dependency to package and supervise | The largest by far |

- **GVFS as it is.** Rejected: it does not meet the need.
- **rclone.** Rejected for OneDrive and Google Drive: it cannot refuse a stale
  upload as the trait demands
  ([rclone or a native engine](#rclone-or-a-native-engine)).
- **A native engine.** Chosen for WebDAV, and for OneDrive and Google Drive, at
  the cost of two more service APIs.
- **Choosing the engine before the contract.** Rejected: its model would leak
  into the interface the shell and apps depend on.

For placeholders on disk, instead of the FUSE mount:

- **Stub or sparse files** in the real folder. Rejected: an app, or the sync's
  own scan, could read one as real empty or zero content, and upload it over the
  file.
- **fanotify pre-content hooks**, which hold an access to a real file until it
  is filled. Rejected for a user service: the pre-content class needs
  `CAP_SYS_ADMIN` according to
  [fanotify_init(2)](https://man7.org/linux/man-pages/man2/fanotify_init.2.html),
  so it would take a privileged helper. The kernel version that its access
  events need was not checked.
- **GVfs.** Rejected: it gives apps no guaranteed `path()`, and has no offline
  files.

## Open questions

None of these has been verified. Of the issue's acceptance list and the service
as it is:

- An account enabled in GOA should get a folder with no further setup. This is
  still unmet: nothing enables or starts the service.
- Syncing has not been tried against a real Nextcloud.

For OneDrive and Google Drive, what
[slice 5](#onedrive-and-google-drive) marks as unverified:

- Is a stale OneDrive upload session refused when the file changes after it
  was created?
- Can an empty OneDrive file be uploaded with a condition that is enforced?
- Does a GOA Google token reach Drive on a system built with `google_files`?
- May Google Drive ever be written to, given its check-then-upload race?

For the WebDAV engine:

- Does it work with a real Nextcloud? Tried only for share changes. Not tried
  for syncing: its ETags, folder answers, brute-force protection, and names that
  it changes, for example to another Unicode form.

For placeholders on disk:

- What the [Placeholders on disk](#placeholders-on-disk) design marks as
  *unverified*, above all whether Flatpak apps can open and save through the
  document portal, whether the unit drop-in lets `fusermount3` mount, and what a
  stock session opens by itself.
- Is it acceptable that turning placeholders on lowers the unit's hardening, or
  should a separate process without app passwords do the mounting?

For the service itself:

- Is the watch's quiet period of 5 seconds long enough that a file saved in
  parts is not uploaded half-written? It has not been tried with real
  applications.
- Should deleting a local file delete the remote one, and how is that told
  apart from a lost or unmounted folder?

## Consequences

- The shell, Files and apps can be built against `org.tuna.CloudDrive1` while
  the engines for some services are still open.
- An engine must provide a revision for each file and refuse a stale upload.
  A service without conditional uploads needs a check in its engine, and has a
  race that the engine must document.
- Each sync walks the whole folder, and reads and hashes every file in it. So the
  delay between two grows with what a sync takes.
- `GetState` reads and hashes a downloaded file. Emblems for large folders
  need a cheaper check.
- The overall status goes through all records after each file event. Large
  drives will need a running count first.
- The exchange rename needs `RENAME_EXCHANGE` from the file system. Without
  it a download over an existing file fails and changes nothing.

## Evidence

- `crates/clouddrive/tests/sync.rs`: states, pinning, free up space,
  conflicts, races, hostile names, symlinks, new local files, what the scan
  leaves out or reports, clashes of a file with a folder, web addresses,
  earlier versions and restoring them, shares, web-only items, the overall status and pausing.
- `crates/clouddrive/src/tree.rs`: the scan's limits on depth, unreadable
  folders and other file systems.
- `crates/clouddrive/tests/folders.rs`: keeping and freeing whole folders.
- `crates/clouddrive/tests/store.rs`: restarts, rejected and out-of-date
  stores, held local files and when they are downloaded, and failed saves.
- `crates/clouddrive/src/schedule.rs`: the delays and their limits.
- `crates/clouddrive/src/pause.rs`: the reasons of a pause, their order and when an
  override ends.
- `crates/clouddrive/tests/contract.rs`: the interface on a private bus.
  CI records it as `G-CLOUDDRIVE-PLACEHOLDER`, `G-CLOUDDRIVE-PIN`,
  `G-CLOUDDRIVE-CONFLICT`, `G-CLOUDDRIVE-RESTART`, `G-CLOUDDRIVE-NEWFILE`,
  `G-CLOUDDRIVE-WEB-URL`, `G-CLOUDDRIVE-GVFS-URL`, `G-CLOUDDRIVE-VERSIONS`, `G-CLOUDDRIVE-SHARES`,
  `G-CLOUDDRIVE-WEB-ONLY`, `G-CLOUDDRIVE-WEB-OPEN`,
  `G-CLOUDDRIVE-FILES-MENU`, `G-CLOUDDRIVE-FILES-VERSIONS`,
  `G-CLOUDDRIVE-FILES-SHARES`, `G-CLOUDDRIVE-FILES-SEND`,
  `G-CLOUDDRIVE-FILES-PIN`, `G-CLOUDDRIVE-FILES-EMBLEMS`, `G-CLOUDDRIVE-WEBDAV`,
  `G-CLOUDDRIVE-WEBDAV-VERSIONS`, `G-CLOUDDRIVE-RESTORE`,
  `G-CLOUDDRIVE-WEBDAV-RESTORE`, `G-CLOUDDRIVE-STATUS`,
  `G-CLOUDDRIVE-SCHEDULE`, `G-CLOUDDRIVE-AUTO-PAUSE`, `G-CLOUDDRIVE-ACCOUNT`,
  `G-CLOUDDRIVE-ACCOUNT-LIVE`, `G-CLOUDDRIVE-SERVICE`, `G-CLOUDDRIVE-HELD`
  (listing and accepting held files) and `G-CLOUDDRIVE-CLOSED-UNSYNCED` for ledger row
  [P-EX-CLOUDDRIVE](../parity/P-EX-CLOUDDRIVE.md). The Files menu tests run the
  plugin's own functions with PyGObject; only the launcher, the clipboard, the two
  dialogs, the folder chooser and, for Sharing and Send to Cloud Drive, the
  notification are stand-ins. `the_files_menu_sends_a_file_into_a_drive_over_the_bus`
  sends a file and syncs it to the mock remote.
- `crates/clouddrive/src/process.rs`: which folders the process uses, and the checks of
  its state folder.
- `crates/clouddrive/tests/process.rs`: the arguments, failed starts, and that the unit
  fits the service and nothing starts it.
- `scripts/tuna-gtk-shell-proof --cloud-drives-only`: the Quick Settings tile
  and the notifications against a stub service, as `G-QS-CLOUD-DRIVES`,
  `G-QS-CLOUD-DRIVES-REASON`, `G-QS-CLOUD-DRIVES-ABSENT` and
  `G-CLOUD-DRIVES-NOTIFY`.
- `scripts/tests/test_nautilus_clouddrive.py`: when the menu items show, that
  building the menu calls nothing, refused addresses, each failure message, the
  rows and caveat of Sharing, its dialog's widgets with a stand-in for GTK, and
  what Send to Cloud Drive copies, refuses and leaves behind.
- `crates/clouddrive/tests/accounts.rs`: which accounts are used, their folders
  across restarts, refusals and failures, and that nothing private is told,
  against the stand-in for GOA in
  `crates/clouddrive/tests/support/goa.rs`.
- `crates/clouddrive/tests/follow.rs`: accounts that change while the service runs,
  also during a transfer, a pause and a password question, a restart of GOA, and
  signals from another sender, against the same stand-in.
- `crates/clouddrive/tests/webdav.rs`: the WebDAV engine under a drive, against
  the test server.
- Open: a real GOA, a real Nextcloud for more than share changes, OneDrive and
  Google Drive, the menu in a running Files and the Flatpak portal journey.

## Security review

The design had two reviews, both by an AI agent. The first is below, the second
under [Second review](#second-review).

An AI agent (Claude) did the first review on 2026-12-25, on the maintainer's delegated
authority. It is **not an independent audit by a person**. It reviewed the design
under *Confirming a share change (#3088)* as merged at
[`88e1358d4`](https://github.com/tuna-os/tuna-desktop/commit/88e1358d409c199dc7282a92be548728d701dbea),
and records the result for
[#3088](https://github.com/tuna-os/tuna-desktop/issues/3088).

**Verdict: passed with required changes.** The changes are made in the design
above. The pass covers the design only. Each pull request that adds code to
create, change or remove shares needs its own security review before it merges,
and must meet the conditions below. It does not change the status of ADR 0010.

### What was covered

- The design, against `crates/compositor/src/capture_security.rs`, `DeclareBusName`
  in the control protocol and the GTK shell, the DRM backend's use of libseat,
  the share listing of the WebDAV engine, the service's user unit and ADR 0010.
- Flatpak's accessibility bus proxy
  ([`flatpak-run-dbus.c`](https://github.com/flatpak/flatpak/blob/main/common/flatpak-run-dbus.c))
  and Nextcloud's
  [`ShareAPIController.php`](https://github.com/nextcloud/server/blob/master/apps/files_sharing/lib/Controller/ShareAPIController.php),
  with what removing a share does in its
  [share manager](https://github.com/nextcloud/server/blob/master/lib/private/Share20/Manager.php)
  and
  [share provider](https://github.com/nextcloud/server/blob/master/lib/private/Share20/DefaultShareProvider.php),
  all read from their main branches on the review date, not from a pinned or
  shipped version.

**Not covered:** any share-changing code (there is none); any run against a real
Nextcloud, Flatpak, GOA or session; Nextcloud's link password and expiry rules;
team folders and other share providers than the default one; Flatpak portals'
remote-desktop permissions; other sandboxes than Flatpak.

### Accepted: native programs of the same user

For this design only, they are out of scope. Such a program gets the account's
app password from GOA and calls Nextcloud itself, so no dialog of this service
can stop it from sharing. That reason holds whatever is decided about ADR 0010.
The forgeries listed above can also mislead the person; a program that can do
that can already draw its own window. The dialog is for everyone else: it keeps a
sandboxed app that was allowed to call the service, and a mistaken program, from
changing shares without the person's yes. This relies on no sandboxed app having
the bus name by default, and nothing in the repository grants it. An app with the
whole session bus or with GOA counts as a native program.

### Findings

| # | Finding in the reviewed design | Disposition |
| --- | --- | --- |
| 1 | Nothing required a share id to belong to the file in the request, so the dialog could name one file while another's share was changed or removed | Fixed in the design |
| 2 | A share id from a caller could reach the request address unchecked | Fixed: digits only |
| 3 | "The same file" could be met by comparing the text of `/proc/<pid>/exe`, which another mount namespace can fake; the existing capture check does compare paths and falls back to the PID | Fixed: device and inode, and no fallback |
| 4 | A removal was checked by listing shares, which by path reports "gone" after a rename | Fixed: asked by share id |
| 5 | The 10 second pause did not follow a confirmed dialog, so a look-alike could appear right after a yes | Fixed |
| 6 | The 1 second delay did not start again after the dialog was covered | Fixed |
| 7 | Line separators and invisible characters were neither refused nor marked; long or look-alike text could hide or imitate an id | Fixed in the design; homoglyphs are accepted |
| 8 | Nothing kept the button from being an exported D-Bus action or having a test switch | Fixed |
| 9 | The session bus name can belong to a session that is not on screen | Fixed: treated as locked |
| 10 | It was open whether a fake seat service can run the genuine compositor | Not verified; assumed possible. Only a native program can, so it is accepted |
| 11 | A stale `ShowLink` allowance, and which shell gets `ShowLink` and `Warn` after a restart, were unspecified | Fixed |
| 12 | `FindRecipients` and `ListShareIds` disclose directory and share data to any caller | Accepted: the bus name is not given to sandboxed apps. The search is limited to this server |
| 13 | A file replaced between the last read and the `POST` is shared until the check removes it, and the server may already have notified the recipient | Accepted: the API has no condition to send. A public link is not offered |
| 14 | A service that exits after sending leaves the checks, a removal or `Warn` undone | Accepted as the stated limit: a link nobody was given stays visible in Sharing |
| 15 | A program may repeat dialogs after each pause | Accepted: nothing is shared without a yes. The second review added a 10 minute pause after 3 in a row |
| 16 | A member of a group who neither made its share nor owns the file could confirm "remove access: group", and Nextcloud would remove only the member's own access | Fixed: only shares the account made or of its own files are changed or removed |
| 17 | Removing a share with a person or a group also deletes public links made through it, and keeps what they shared with people or groups, which the dialog did not say | Fixed: said in the dialog. Accepted: the service cannot tell which are affected. The second review read the server differently, so the dialog now promises neither |

No change was needed for these:

- **Who answers.** Only the reply to the service's own call, from the unique name
  it called, counts. That name must be one the supervised shell declared, and the
  GTK shell already declares the connection it would serve the prompter on.
- **Accessibility.** The Flatpak proxy lets a sandboxed app embed its own tree and
  query or notify the registry. It has no rule that calls another app's widgets
  or generates input (condition 2).
- **Remote input.** A sandboxed app that the person gave control of the desktop
  can press the button. It could as well share in a browser.
- **Busy and lock handling.** Every unclear case ends without a request.

### Answers to "open for the review"

- **The 1 and 10 second delays** are accepted, with findings 5 and 6.
- **Nextcloud permissions and link defaults.** As read, a public link gets the
  requested permissions, plus the share bit on some servers, which the design
  already leaves out of the comparison. For a person or group share the
  controller forces read and adds no share bit. It adds no password or
  expiry; what the share manager adds is **not verified**. The design fails closed
  if the server does otherwise (condition 4), except that an added expiry is
  accepted (second review).
- **The race** between the last read and the request cannot be closed with this
  API. Finding 13; a permission change replaces only the permissions, with the
  confirmed value.

### Conditions

Share-changing code does not merge until each is met by a test. Where one cannot
be met, the code must refuse the change.

1. Every test under *Tests an implementation owes*, and those for the compositor
   and shell after it.
2. A client behind `xdg-dbus-proxy` with Flatpak's accessibility rules cannot
   find and press the confirming button, and X11 test input (XTEST) from an X
   client does not reach the dialog.
3. A compositor takes `org.tuna.Shell.Identity` only on the DRM backend in a
   person's session: not nested, headless or as the greeter.
4. Against a real Nextcloud, with its version recorded: each kind of share at
   view and edit, a server that enforces a link password and one that enforces
   expiry, the answer for a removed share id, and `uid_owner` with a sign-in name
   that differs from the user id. Also a group share that someone else made of
   someone else's file, with the account in the group (no `DELETE` is sent and
   the account keeps its access), and the removal of a share whose recipient made
   a public link and a further share. Any difference from the design ends in no
   share, a removed share or `CheckShare`, never in success. Also a server with a
   default link expiry and one that requires link passwords, each run for create,
   change and remove before share changes are turned on for people; the added
   expiry is not a difference. Record what removing a share does to the links and
   shares its recipient made.
5. Its own security review of the code.

### Measured against Nextcloud 35.0.4

`scripts/tuna-nextcloud-share-probe` sends the requests of condition 4 to a real
Nextcloud **35.0.4** (SQLite, default apps) and fails if an answer differs from
the ones below. CI runs it on the official `nextcloud:35.0.4-apache` image,
pinned by digest (`G-CLOUDDRIVE-NEXTCLOUD-SHARES`). It measures the server
only; what the service does there is
[below](#measured-with-the-service).

| Case | Answer |
| --- | --- |
| Person and group share at view (1) and edit (3), changed to the other | As requested; no password or expiry |
| Public link at view and edit, changed to the other | 17 and 19: the server adds the right to share on (16) |
| A removed share id, or one that never existed | `GET` and `DELETE`: 404, `Wrong share ID, share does not exist` |
| Signed in with the e-mail address | `uid_owner`, `uid_file_owner` and the principal give the user id, not the address |
| A group share a third person made of another's file, seen by a member | `can_edit` and `can_delete` false |
| That member's `DELETE` | Success. The member loses the share and the file (404); the group share stays |
| Removing a person or group share whose recipient made a public link and a further share | The link is deleted; the further share stays and its `uid_owner` becomes the file's owner |
| Default or enforced link expiry: new link | The server adds an expiry, about 7 days ahead |
| Enforced link password: new link without one | 403, `Passwords are enforced for link and mail shares` |
| Enforced link password: new link with one | `share_with` is `redacted`, not empty |
| Any of the three policies: person share | Unaffected |
| Any of the three policies: an older link without expiry or password, changed to edit | **Success, and it still has neither** |
| Any of the three policies: change or removal of a link | Succeeds |
| More than 20 new shares by one account in 10 minutes | 429 with an empty body, not an OCS answer |

For the code that changes shares:

- Widening an older link on a server that enforces passwords or expiry is a
  **difference from the design**, which expects such a server to refuse. By
  condition 4 it must not end in success, so that code has to refuse the change.
- It must not compare `share_with` of a public link.
- It must take a 429 without a body as a refusal.

### Measured with the service

`crates/clouddrive/tests/nextcloud.rs` runs the service's share code, with
sending turned on by the test, against Nextcloud **35.0.4** (SQLite, default
apps) through the WebDAV engine. CI runs it on a fresh container of the image
above (`G-CLOUDDRIVE-SHARE-NEXTCLOUD`). The compositor and the prompter are
stand-ins, and the engine gives new public links as `https` although the test
server speaks `http`. Each case is checked by what the server then holds.

| Case | With the service |
| --- | --- |
| Person and group share at view and edit: new, changed to the other, removed | As confirmed |
| New public link at view and edit, then removed | As confirmed; the offered link has the server's token |
| Public link changed to edit | `UnsupportedShare`, no dialog, nothing sent |
| Public link changed to view | As confirmed; expiry and password stay as they were |
| A share id that was removed before the request | `NotFound`, no dialog, nothing sent |
| A share removed while its dialog is open | `Changed`, nothing sent |
| Signed in with the e-mail address: person share new, changed, removed | As confirmed |
| A third person's group share, with the account in the group: change, removal | `UnsupportedShare`, no dialog, nothing sent; the account keeps the file |
| Removal of a person or group share whose recipient made a public link and a further share | The share and the link are gone; the further share stays, now the owner's |
| Default or enforced expiry: new link | Success; the server added an expiry |
| Enforced link password: new link | `Failed`; no share, no link offered |
| Each of the three policies: change to view and removal of an older and a newer link | As confirmed |
| Each of the three policies: person share new, changed, removed | As confirmed |

Under the password policy the service cannot make a link, so the newer link
that it changes and removes there is made on the server with a password.

No difference from the design needed a change of the service. With these rows
the test asserts the cases of [condition](#conditions) 4, so it is met for
Nextcloud 35.0.4; other versions are not measured. The limit on new shares
(429) is not run against the service here.

### Second review

Claude did this review on 2026-12-25 at the request of the repository owner. It
is **not an independent audit by a person**. It checked the design as it was at
[`c196ff3cf`](https://github.com/tuna-os/tuna-desktop/commit/c196ff3cf), and is
recorded on [#3088](https://github.com/tuna-os/tuna-desktop/issues/3088). It read
Nextcloud's source (`master`), Flatpak's accessibility bus filter, `dbus-broker`
and `libseat`; no real Nextcloud server was used.

**Outcome: passed with required changes**, which are now in the design above.
The conditions above stay, and ADR 0010 stays Proposed.

### Review of the shell prompter

Claude, an AI agent, did this review on 2026-12-26 on the maintainer's delegated
authority, for [#3175](https://github.com/tuna-os/tuna-desktop/issues/3175)
(condition 5). It is **not an independent audit by a person**. It reviewed the
code at
[`71ef99bbb`](https://github.com/tuna-os/tuna-desktop/commit/71ef99bbb), and the
fixes below were made with it.

**Verdict: passed with the fixes below, for the shell prompter only.** The
service's sending code did not exist at the reviewed commit. It was merged
since, turned off, and this review does not cover it; it has
[its own review](#review-of-the-services-share-code). Condition 4 has since been
[measured with the service](#measured-with-the-service) on Nextcloud 35.0.4.

#### Covered

- `crates/shell-host/src/share_prompt.rs` and `share_prompt/` (the caller check,
  the request and its text, the delay, pauses and link offer), and
  `crates/shell-gtk/src/share_prompter.rs`.
- Their wiring: the lock state and logind's `Active` in the shell, the
  connection declared with `DeclareBusName` and which control sessions the
  compositor publishes names of, and what the compositor draws over a layer
  surface. Layer surfaces and the session lock are the supervised shell's only,
  and input-method popups the IBus bridge's only (`lib.rs`, `protocols.rs`).
  X11 override-redirect windows are drawn below the Overlay layer
  (`runtime.rs`, `scene_elements`).

**Not covered:** the service and any sending code; a session on real hardware; a
real Flatpak sandbox; the RemoteDesktop portal and libei; the clipboard on the
Tuna compositor; monitors plugged in while a dialog is open; GTK,
gtk4-layer-shell and Smithay themselves. What the compositor leaves out is tested
by the stacking order, by which pointer a frame chooses and by the elements the
drag icon and switcher renderers return, not by comparing drawn pixels.

No finding: the caller check refuses on every missing fact; `Cancel` and
`ShowLink` work only for the connection concerned; an unknown lock or session
state counts as locked, also while the shell reconnects to the compositor;
names reach plain-text labels only and the address never reaches the screen or
a log; and no action, bus member, control command, variable or option confirms.

#### Findings

| # | Finding | Disposition |
| --- | --- | --- |
| 1 | The documented limit (a surface that takes no focus does not restart the delay) was open to ordinary and sandboxed clients: a drag icon, and a cursor surface while a button is held, are of any size and drawn over every layer surface | Fixed in the compositor: neither is drawn over a share prompt (`layer.rs`, `drawn_dnd_icon`, `drawn_cursor_image`), for the pointer and a tablet tool's cursor |
| 2 | A notification banner, whose text any app chooses, or the OSD, mapped after the dialog, was drawn over it | Fixed: while the prompt has the keyboard, only a surface that takes it goes above (`layer_layout`); under a newer dialog, surfaces stack as without a prompt, so the on-screen keyboard can type into it |
| 3 | The switcher's window images, if it was open, are drawn over every layer | Fixed: not drawn while a share prompt is up (`a_share_prompt_leaves_out_the_switchers_window_images`) |
| 4 | Whether the card fits was checked only when it was built, so a press could confirm after the screen shrank and pushed lines out of view | Fixed: checked again at the press |
| 5 | Owed tests were missing for long names that fit, for focus lost by the real widgets, and for an `exe` link that reads as the installed path | Added |
| 6 | Blanking the screen without locking it does not restart the delay | Accepted limit: it takes a press on a button the person cannot see, within the dialog's 2 minutes |
| 7 | A key meant for something else can close the link offer or a warning, which have no delay | Accepted: it shares nothing; the link stays listed in Sharing |
| 8 | A warning that no longer fits after an unlock is held unshown | Accepted: it follows a `Confirm` dialog that fit and showed more |
| 9 | With the visual bell on, any client can flash the screen over the dialog | Accepted: a flat colour, no content of the client's |

A native program of the same user can still cover or forge the dialog
([above](#accepted-native-programs-of-the-same-user)).

#### Runa's prompter

Runa's prompter was built after this review, on 2026-12-26, and the review above does not cover it.
It serves the bus with the GTK shell's code, which moved to `share_prompter/service.rs` for that
and does what it did, and has its own dialog and its own judgement of a press
(`runa/src/share_prompt.rs`). Claude, the AI agent that wrote it, checked it against this ADR's
requirements while building it. That is neither a review by somebody else nor **an independent audit
by a person**.

Two things differ from the GTK dialog. A press is not dated by its event's time, which Runa's toolkit
does not give; the button opens later instead, once everything sent before has been handled
([how](../spec/runa/prompts.md#sharing-from-a-cloud-drive)). And the confirming button offers assistive
technology no action, where the GTK button has one that does nothing. The table there says which test
checks what.

#### Tests owed by the shell

`share_prompt_*` are in `crates/shell-host`, `share_prompter_*` in
`crates/shell-gtk`; most of these run in `runa/` as well. "Widgets" is `share_prompter_dialog_on_real_widgets`.

| Requirement | Tests |
| --- | --- |
| The caller check refuses; also another inode behind an `exe` link that reads as the installed path, and a bus without `ProcessFD` | `share_prompt_caller_refuses_a_sender_that_does_not_own_the_name`, `…_another_inode`, `…_an_exe_link_that_reads_as_the_installed_path`, `…_without_a_pidfd`, `share_prompter_refuses_a_caller_that_fails_the_check` |
| `Cancel` or `ShowLink` from another connection, a second `ShowLink`, one after no confirmation | `share_prompter_ignores_cancel_and_leaving_of_another_connection`, `share_prompter_refuses_a_link_not_confirmed_twice_or_with_a_bad_address`, `share_prompt_allows_no_link_offer_without_that_confirmation` |
| Every address `GetWebUrl` refuses | `share_prompt_takes_only_an_https_address_without_a_user` |
| `Busy` for 10 seconds after each way of closing | `share_prompt_pauses_after_every_way_of_closing`, `share_prompter_replies_to_each_way_of_closing` |
| 10 minutes after 3 without a yes; a yes resets | `share_prompt_pauses_long_after_three_dialogs_without_a_yes` |
| `Busy` while a dialog or link offer is open, also for a restarted service | `share_prompter_ignores_cancel_and_leaving_of_another_connection`, `share_prompt_is_busy_while_a_link_offer_is_open_for_two_minutes` |
| The offer names the confirmed file; its 2 minutes | `share_prompt_allows_one_link_offer_after_a_confirmed_public_link`, `share_prompter_is_busy_while_the_link_offer_is_open_for_two_minutes` |
| Locked: `ShowLink` fails, `Warn` is held, an offer is hidden, nothing drawn | `share_prompter_hides_the_link_offer_while_locked_or_inactive`, `share_prompter_holds_a_warning_until_unlock_and_dismissal` |
| Lock and inactive session | `share_prompt_declines_unless_unlocked_and_active`, `share_prompter_shows_nothing_unless_unlocked_and_active`, `share_prompter_counts_as_active_only_if_logind_says_so` |
| Missing, unknown or wrongly typed field: no dialog | `share_prompt_refuses_missing_unknown_and_wrongly_typed_fields`, `share_prompter_refuses_bad_and_oversized_requests_without_a_dialog` |
| Names with control characters, separators, over 1024 bytes; zero-width shown as `�` | `share_prompt_refuses_control_characters_and_long_names`, `share_prompt_shows_invisible_characters_and_refuses_them_in_ids` |
| Person or group; "after" text losing the right to share on; change and removal wording; all fixed text the shell's | `share_prompt_shows_who_and_what_access_in_the_shells_words`, `share_prompt_words_a_removal_as_the_end_of_one_share`, `share_prompt_writes_each_dialog_line_for_line`, `share_prompt_warns_in_the_shells_words` |
| An id in full; one that does not fit refused | `share_prompt_shows_invisible_characters_and_refuses_them_in_ids`, widgets |
| What it shows, focus, Escape, timeout | Widgets |
| Long names leave every field and both buttons visible | Widgets |
| The delay: only on screen with focus, again after focus is lost, not for an earlier press | `share_prompt_delay_counts_only_on_screen_with_focus`, `share_prompter_press_counts_only_if_it_began_after_the_delay`, `share_prompter_dates_a_press_by_its_event`, widgets |
| Again after the dialog was covered | `only_what_takes_the_keyboard_covers_the_share_prompt`, `a_share_prompt_is_not_covered_by_a_drag_icon_or_a_client_cursor`, `a_share_prompt_leaves_out_the_drag_icon`, `a_share_prompt_replaces_a_clients_pointer_and_tablet_cursor`, `a_share_prompt_leaves_out_the_switchers_window_images` (`crates/compositor`), widgets (focus) |
| No exported action presses the button | Widgets; `G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION` for accessibility and XTEST |
| A headless compositor does not take the name | `nested_headless_and_greeter_compositors_do_not_take_the_name` |

### Review of the service's share code

Claude, an AI agent, did this review on 2026-12-26 on the maintainer's delegated
authority, for [#3173](https://github.com/tuna-os/tuna-desktop/issues/3173)
(condition 5). It is **not an independent audit by a person**. It reviewed the
code at
[`a429e6b32`](https://github.com/tuna-os/tuna-desktop/commit/a429e6b32), and the
fix below was made with it.

**Verdict: passed with the fix below, for the service's share code.** This did
not turn sending on. At that commit the service and the shell's prompter had not
been tested together; since then `G-CLOUDDRIVE-SHARE-PROMPT-SERVICE` does so as
far as a no, and `G-CLOUDDRIVE-SHARE-PROMPT-CONFIRM` and
`G-CLOUDDRIVE-SHARE-PROMPT-DRM`
([#3383](https://github.com/tuna-os/tuna-desktop/issues/3383)) test them
together with the compositor, a yes included.

#### Switching sending on

An AI agent reviewed the diff that turns sending on
([#3088](https://github.com/tuna-os/tuna-desktop/issues/3088)); like the review
above it is **not an independent audit by a person**. The diff makes
`Confirmation::default()` set `send_share_changes` and extends the DRM gate; it
adds no caller and no `tuna-mcp` tool, and Files has none. What shows each
condition: 1 and 4 are the tests and measurements named under *Conditions*; 2 is
`G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION` and `G-CLOUDDRIVE-SHARE-A11Y`; 3 is the
identity tests; 5 is this review. `G-CLOUDDRIVE-SHARE-PROMPT-DRM` shows the
switch itself with the real compositor, shell and service: one `POST` or
`DELETE` with only the confirmed values after a keyboard yes, and nothing after
Escape. Not shown: a pointer or touch yes, and `ShowLink` and `Warn` between the
service and the real shell.

#### Covered

- `crates/clouddrive/src/service/confirm.rs`, the share members and `confirm` of
  `service.rs`, `drive/share.rs`, `drive/share/send.rs`, `drive/outcome.rs` and
  the sharing requests and answer parsing of `webdav.rs`.
- The caller leaving, the drive closing, a service restart, busy and pause
  rules, public link handling, and what is returned, stored or written.
- That `ureq` 3.6.0 does not retry a request and reports a failed connection
  only before writing one.

**Not covered:** the shell and the compositor (their tests are only named
below); the service with the shell's prompter; a session on real hardware; a new
run against a real Nextcloud; a real Flatpak sandbox; the Files plugin; zbus,
`ureq` (beyond the above), TLS and the XML parser. The service with the shell's
prompter has been tested since this review (above).

No other way was found to send a request without a yes from the checked
prompter's own reply, to send it twice, or to remove a share that is not new.
The service installs no logger, and `Debug` shows neither a link nor its token.

#### Findings

| # | Finding | Disposition |
| --- | --- | --- |
| 1 | Before sending, whether the drive had closed was read before the bus was asked whether the caller was still there, so a drive that closed while the bus answered was not noticed and the request was sent | Fixed: read after the reply (`a_drive_that_closes_while_the_bus_is_asked_about_the_caller_is_noticed`) |
| 2 | Several owed tests ran only with sending off, or were missing | Added (below) |
| 3 | A caller that leaves, or a drive that closes, between that last check and the request leaving does not stop it | Accepted: the person has confirmed it, and no check can be at the same instant as the send |
| 4 | The file's content can change between the dialog and the request, also by the caller writing to it and a sync uploading it; its id stays, so the new content is shared | Accepted: a share is of the file, and shows later content in any case |
| 5 | With an account at an `http` address, a new public link is made and then removed, as its address cannot be offered | Accepted: the stated row of *After sending*; a removal that fails is `CheckShare` |

A native program of the same user can still do without the dialog
([above](#accepted-native-programs-of-the-same-user)).

#### Tests owed by the service

The rows follow *Tests an implementation owes*, then the compositor's and the
shell's. "On" marks a test of the service with sending on. Service tests are in
`crates/clouddrive` and use the WebDAV test server and the stand-ins.

| Requirement | Tests |
| --- | --- |
| No request for each row of *No answer, no share* | On: `every_way_a_dialog_closes_is_followed_by_busy_with_sending_on_over_the_bus`, `nothing_is_sent_without_a_yes_and_a_share_as_shown_over_the_bus`, `without_a_checked_prompter_and_its_own_reply_nothing_is_sent_with_sending_on_over_the_bus`, `a_caller_that_leaves_stops_nothing_once_the_request_is_sent_over_the_bus` (before sending), `a_drive_that_closes_stops_nothing_once_the_request_is_sent_over_the_bus` (before sending). Lock and inactive session are the shell's: `share_prompt_declines_unless_unlocked_and_active` |
| Each row of *After sending*: result, requests and `Warn` | On: `a_request_that_cannot_leave_is_offline_over_the_bus`, `a_refused_change_is_failed_only_if_nothing_changed_over_the_bus`, `only_a_new_share_that_grants_more_than_confirmed_is_removed_over_the_bus`, `a_change_without_a_clear_answer_or_check_is_to_be_checked_over_the_bus`, `a_new_public_link_is_only_offered_by_the_prompter_over_the_bus` |
| After a yes, a changed file, share or recipient, or no list of shares, sends nothing | On: `after_a_yes_what_changed_on_the_server_is_changed_over_the_bus`, `after_a_yes_what_cannot_be_read_is_offline_or_failed_over_the_bus` |
| A `POST` answered with an older share removes nothing and offers no link | On: `only_a_new_share_that_grants_more_than_confirmed_is_removed_over_the_bus` |
| Folder, unsynced file, unlisted ids, other kinds, look-alike links: no dialog | On: `a_request_that_breaks_a_rule_has_no_dialog_and_sends_nothing_with_sending_on_over_the_bus` |
| `FindRecipients` refuses one character and gives at most 20 | `a_recipient_search_counts_only_what_is_searched_for_over_the_bus`, `a_recipient_search_gives_at_most_20_people_and_groups` |
| Unusable names refuse; reordering characters show as `�` | On: `a_request_that_breaks_a_rule_has_no_dialog_and_sends_nothing_with_sending_on_over_the_bus`; `a_checked_prompter_is_shown_what_the_server_says_and_nothing_is_sent_over_the_bus`, `share_requests_that_break_a_rule_are_refused_over_the_bus` |
| `Busy` for 10 seconds after each way of closing | On: `every_way_a_dialog_closes_is_followed_by_busy_with_sending_on_over_the_bus`; shell: `share_prompt_pauses_after_every_way_of_closing` |
| Share id of another file or not digits; `ListShareIds` gives no link or token | On: `a_request_that_breaks_a_rule_has_no_dialog_and_sends_nothing_with_sending_on_over_the_bus`; `the_share_ids_of_a_webdav_file_are_listed_over_the_bus` |
| Ownership, also an unknown user id and another sign-in name | On: `a_request_that_breaks_a_rule_has_no_dialog_and_sends_nothing_with_sending_on_over_the_bus`, `a_share_the_account_made_or_of_its_own_file_is_sent_over_the_bus`; real server: `G-CLOUDDRIVE-SHARE-NEXTCLOUD` |
| Wording of change and removal dialogs | `share_prompt_words_a_removal_as_the_end_of_one_share`, `share_prompt_writes_each_dialog_line_for_line` |
| Replaced after the yes sends nothing; after the last read, the new share is removed | On: `after_a_yes_what_changed_on_the_server_is_changed_over_the_bus`, `a_file_replaced_after_the_last_read_gets_its_new_share_removed_over_the_bus` |
| A removal is told by the id, also of a renamed file | On: `a_confirmed_change_is_sent_once_with_only_what_the_dialog_showed_over_the_bus` |
| Invisible characters and separators in name, id, label, path; look-alike links | On: `a_request_that_breaks_a_rule_has_no_dialog_and_sends_nothing_with_sending_on_over_the_bus`; `a_file_or_drive_name_that_breaks_text_is_not_shown`, `characters_that_reorder_text_or_are_not_seen_are_shown_as_replacements` |
| A reply or signal from another connection changes nothing | On: `without_a_checked_prompter_and_its_own_reply_nothing_is_sent_with_sending_on_over_the_bus` |
| Failed executable check, undeclared name, other inode, no `ProcessFD`: no call | On: `without_a_checked_prompter_and_its_own_reply_nothing_is_sent_with_sending_on_over_the_bus`; `another_inode_at_the_installed_path_fails`, `without_a_process_fd_of_the_live_pid_even_the_genuine_one_fails`, `share_prompt_caller_refuses_an_exe_link_that_reads_as_the_installed_path` |
| The shell refuses other callers, links and addresses | [Tests owed by the shell](#tests-owed-by-the-shell) |
| Dialog from server and records, request equal to it; no link or name returned, stored or written | On: `no_link_or_name_is_returned_stored_or_written_with_sending_on_over_the_bus` |
| Caller leaves or drive closes after the request arrives: check, removal and `Warn` still happen | On: `a_caller_that_leaves_stops_nothing_once_the_request_is_sent_over_the_bus`, `a_drive_that_closes_stops_nothing_once_the_request_is_sent_over_the_bus` |
| `Busy` while unfinished; `Confirm` refused during a link offer, also after a restart | On: `a_caller_that_leaves_stops_nothing_once_the_request_is_sent_over_the_bus`, `a_link_offer_without_a_reply_keeps_the_request_unfinished_and_removes_the_link_over_the_bus`, `nothing_is_sent_without_a_yes_and_a_share_as_shown_over_the_bus` (the prompter's `Busy`); shell: `share_prompter_ignores_cancel_and_leaving_of_another_connection` |
| The link offer names the confirmed file | `share_prompt_allows_one_link_offer_after_a_confirmed_public_link` |
| `can_delete`, `can_edit`, own account as recipient | On: `a_request_that_breaks_a_rule_has_no_dialog_and_sends_nothing_with_sending_on_over_the_bus` |
| Link from address and token, also below a path; an unusable token removes it | On: `a_new_public_link_is_only_offered_by_the_prompter_over_the_bus`; `a_link_is_made_of_the_accounts_address_and_a_usable_token` |
| No `expireDate`, `password` or `attributes`; added expiry succeeds; required password fails | On: `a_confirmed_change_is_sent_once_with_only_what_the_dialog_showed_over_the_bus`, `a_new_public_link_is_only_offered_by_the_prompter_over_the_bus`; real server: `G-CLOUDDRIVE-SHARE-NEXTCLOUD` |
| Sharee search parameters; other kind or similar id refused | `recipients_of_a_webdav_drive_are_found_over_the_bus`; on: `a_request_that_breaks_a_rule_has_no_dialog_and_sends_nothing_with_sending_on_over_the_bus` |
| 10 minute pause after 3 without a yes; a yes resets | On: `every_way_a_dialog_closes_is_followed_by_busy_with_sending_on_over_the_bus`; `three_dialogs_without_a_yes_pause_share_changes_for_ten_minutes_over_the_bus`, `share_prompt_pauses_long_after_three_dialogs_without_a_yes` |
| A wrong `Confirm` field shows no dialog | `share_prompt_refuses_missing_unknown_and_wrongly_typed_fields` |
| `tuna-mcp` has no share tool | `no_tool_requests_or_confirms_a_share` |
| Locked session: `ShowLink` fails and the link is removed; `Warn` held; offer hidden | On: `a_new_public_link_is_only_offered_by_the_prompter_over_the_bus` (a failed offer); `share_prompter_hides_the_link_offer_while_locked_or_inactive`, `share_prompter_holds_a_warning_until_unlock_and_dismissal` |
| A restart sends nothing again | On: `a_restarted_service_does_not_send_a_request_again_over_the_bus` |
| The compositor lists only the live shell; the name cannot be replaced | `only_the_live_supervised_shells_names_are_listed`, `the_name_cannot_be_replaced` |
| A nested or greeter compositor does not take the name | `nested_headless_and_greeter_compositors_do_not_take_the_name`, `nested_and_greeter_compositors_leave_the_identity_name_free` |
| The shell's dialog and link offer | [Tests owed by the shell](#tests-owed-by-the-shell) |

#### Conditions

1. Met: each owed requirement has a test above.
2. Met as far as its gate goes: `G-CLOUDDRIVE-SHARE-PROMPT-ISOLATION` (and
   `G-CLOUDDRIVE-SHARE-A11Y` for accessibility) run in CI, not in this review,
   with Flatpak's proxy rules but no real sandbox, and XTEST only.
3. Met: `nested_headless_and_greeter_compositors_do_not_take_the_name` and
   `nested_and_greeter_compositors_leave_the_identity_name_free`.
4. Met for Nextcloud 35.0.4 ([measured](#measured-with-the-service),
   `G-CLOUDDRIVE-SHARE-NEXTCLOUD`).
5. This review.
