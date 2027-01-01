# ADR 0017: Google Drive returns to Files through a Drive v3 gvfs backend

- Status: Accepted (#1976); revisable until the backend ships. The ruling
  was made by hive-lite, the delegated decision agent, on the maintainer's
  behalf.
- Date: 2026-12-22
- Owner: project
- Related: [#1976](https://github.com/tuna-os/tuna-desktop/issues/1976),
  [#1977](https://github.com/tuna-os/tuna-desktop/issues/1977) (offline
  cloud files), [#1979](https://github.com/tuna-os/tuna-desktop/issues/1979)
  (Google Docs, Sheets and Slides),
  [#1980](https://github.com/tuna-os/tuna-desktop/issues/1980) (the parent
  issue), [the accounts and sign-in design](../design/accounts-sso.md),
  [the accounts, collaboration and office design](../design/accounts-collab-office.md)

## Context

A Google account in GNOME Online Accounts (GOA) gives no Google Drive
location in Files. #1976 found this on Ohio 20261216: the image has
`gvfsd-onedrive`, but no `gvfsd-google` and no `google.mount`.

The old backend cannot simply be switched back on. gvfs 1.62 turns its
`google` build option off by default and marks it deprecated. That backend
uses libgdata, which requires libsoup 2.4. libsoup 2 is end-of-life, and
Ohio's upstreams, freedesktop-sdk and gnome-build-meta, ship only libsoup 3.

Two switches are off, not one:

1. **gvfs** has no Google backend, so nothing can mount a `google-drive`
   location.
2. **GOA** 3.58 has a build option of its own, `google_files`, which is also
   off by default. With it off, the Google provider neither offers Files nor
   requests the Drive scope, so its token cannot reach Drive.

A gvfs backend alone therefore will not make Drive appear. GOA's switch
alone would offer a Files toggle that does nothing.

## Options

**A. Build gvfs with `-Dgoogle=true`, plus libgdata and libsoup 2.** This is
the least work: three elements in Ohio. But it puts an unmaintained library
and an HTTP stack that gets no upstream security fixes in the process that
handles Google account tokens, behind an option gvfs has deprecated.

**B. Write a Drive v3 REST backend for gvfs on libsoup 3.** It takes the
place of the old backend and is shaped like the OneDrive one, which gvfs
maintains. It is more work, and Ohio carries the patch until upstream takes
it. Every library it needs is maintained.

**C. Rely only on the `tuna-clouddrive` service proposed in #1977.** That is
an offline layer: it would complement a plain Files location, not replace
one. This ADR does not decide it.
[ADR 0020](0020-cloud-drive-service.md#onedrive-and-google-drive) has since
decided a read-only Google Drive engine for it, which is not implemented.

**D. Leave Drive out.** No work and no risk, but an account that people
already have in Online Accounts keeps showing no files, while Microsoft 365
has a backend.

## Decision

Choose **B**. Option A is rejected, also as a stopgap.

1. **Where it lives.** The backend is a gvfs patch carried downstream in
   tuna-os/ohio. It is structured like the OneDrive backend and written to
   be proposed upstream. Posting it upstream is a separate step for a
   person.
2. **Tokens.** They come only from GOA, at run time. The backend stores no
   credential and never logs a token, in debug output either.
3. **Address and libraries.** It keeps the `google-drive` URI scheme, which
   GOA already publishes when `google_files` is on. It uses neither libgdata
   nor libsoup 2.
4. **Both switches together.** GOA's `google_files` stays off in shipped
   images until the backend passes its mock-server tests. The same Ohio
   change then enables both, so users never see a Files switch that does
   nothing.
5. **Files are addressed by ID.** Drive allows several files with the same
   name in one folder. Display names are for presentation only.
6. **Google Docs, Sheets and Slides.** These have no ordinary byte content.
   The first version shows them but does not offer to save over them.
   Exporting them or opening them in the browser is later work (#1979).
7. **Delete means trash.** Deleting a file moves it to Drive's trash. The
   backend does not delete permanently.

## Consequences

- Drive stays missing from Files until slice 3 ships. Nothing changes for
  users with this ADR.
- Ohio carries a gvfs patch and must rebase it on each gvfs release until
  upstream accepts it. Upstream may ask for changes or decline it.
- The project maintains a Drive API client that handles account tokens.
  Changes to it need security review.
- The old backend's build option is deprecated, so the patch must settle how
  the new backend is enabled without bringing libgdata back.
- #1977 remains free to choose its own design. An offline layer is not a
  precondition for the backend, or the other way round.
- The decision is reversible until the backend ships: dropping the patch and
  leaving `google_files` off restores today's behaviour.

## Implementation slices

The backend work is in tuna-os/ohio, in this order:

1. **Read-only.** List folders and download files, tested against a mock
   Drive server. The tests cover duplicate names, Google Docs files, and
   that no token reaches the logs. Not in the shipped image.
2. **Write, rename and trash**, against the same mock server.
3. **Enable it.** One change turns on the backend and GOA's `google_files`,
   and adds `google` to the image check for gvfs backends.
   [tuna-os/ohio#266](https://github.com/tuna-os/ohio/pull/266) proposes
   that check for OneDrive; it was open when this ruling was made.
4. **Qualify Google and OneDrive with real accounts.** On the installed
   image: sign in through GOA, find the location in the Files sidebar, then
   open, save, rename, delete and check the trash. A person has to do this.

## Evidence

Read from upstream source; nothing in the decision is implemented:

- gvfs 1.62.0:
  [`meson_options.txt`](https://gitlab.gnome.org/GNOME/gvfs/-/blob/1.62.0/meson_options.txt)
  has `google` false and deprecated, and `onedrive` true. Its `meson.build`
  requires libgdata for the first, msgraph for the second, and libsoup 3.
- libgdata's
  [`meson.build`](https://gitlab.gnome.org/GNOME/libgdata/-/blob/main/meson.build)
  requires `libsoup-2.4`.
- GOA 3.58.1:
  [`meson_options.txt`](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/blob/3.58.1/meson_options.txt)
  has `google_files` false. In
  [`goagoogleprovider.c`](https://gitlab.gnome.org/GNOME/gnome-online-accounts/-/blob/3.58.1/src/goabackend/goagoogleprovider.c)
  the Files feature, the Drive scope and the `google-drive` URI are all
  compiled only when it is on.
- gnome-build-meta's `gnome-51` branch builds those two releases, gvfs with
  `-Dgoogle=false` and GOA without setting `google_files`.

Open, and not to be read as facts:

- Whether the OAuth client that GOA uses is still permitted the Drive scope.
  Settle this before slice 3, since Drive cannot work without it.
- Whether existing Google accounts must sign in again to grant that scope.
- OneDrive's behaviour end to end. The backend is in the image, but it is
  unqualified with a real account.
