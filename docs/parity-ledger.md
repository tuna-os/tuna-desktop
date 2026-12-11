# Parity ledger

**Baseline:** GNOME 51 as shipped in the TunaOS Marlin GNOME image
(`ghcr.io/tuna-os/marlin:gnome`). Record the image digest used for each
baseline capture in the evidence column.
**Rule:** a row is `pass` only when a test or recorded review compares Tuna Desktop
against baseline evidence. `untested` is not a pass. Undocumented gaps are
not parity (see roadmap change control).

Status values: `pass`, `partial`, `missing`, `deviation` (deliberate, with
rationale and owner), `untested`.

<!-- parity-ledger rows: begin. scripts/lib/parity_ledger.py puts the table back here; see "How to update". -->

The table (columns: ID, GNOME 51 behavior, Tuna Desktop status, Tests,
Evidence / notes, Deviation and owner) has one row per file in
[`docs/parity-ledger/`](parity-ledger/), named after the row's ID, in the
order `docs/parity-ledger/order.txt` gives. `scripts/tuna-ledger render`
prints the whole ledger, this file with every row in place, as one Markdown
file.

<!-- parity-ledger rows: end -->

## Session-notification qualification scope

For P-LK-01 and #556, `scripts/tuna-session-sync-proof` exercises the
production runtime's sleep and seat handlers with simulated notifications.
A supervised real `ControlClient` reconnects across pause/resume, checks
its mapped window/workspace/overview state, then checks that suspend locks
and redacts snapshots and that waking without a shell cannot unlock.
This is nested runtime/control propagation evidence, not physical VT/S3,
libseat fd revocation, KMS scanout or libinput recovery qualification;
those still require a native seat/DRM proof. No row status is upgraded.

## Tests column

Comma-separated references, checked by `scripts/tuna-ledger` in CI
(the `parity-ledger` job):

- `cargo:<name>` names a workspace test, by full path or by its last
  segment (`cargo test -- --list`). The `check` job runs every test, so a
  listed test is a passing test.
- `journey:<ID>` names a state assertion recorded as `<ID> pass` in a
  journey's `assertions.txt` (see `scripts/lib/tuna-introspect.sh`).
- `proof:<ID>` names a stage recorded as `<ID> pass` by any proof whose
  `assertions.txt` the `parity-ledger` job reads: the GTK shell proofs, the
  screen magnifier, on-screen keyboard and lock-auth proofs, the Orca speech
  proofs, the DRM smoke test, the output hotplug stress gates (`H-*`), the
  remote desktop reference (`R-*`), and the marlin-vm installed-image lanes
  (`V-*`).
  `journey:` and `proof:` share one pool, so either prefix resolves any such
  ID. The `--assertions` list in the `parity-ledger` job of
  `.github/workflows/ci.yml` is authoritative. The
  published-image nightly, the Corral `manifest.json` and
  `native-minimize-proof` are not inputs.

A row whose status starts with `pass` must cite at least one test, and
every cited test must exist and pass. CI fails otherwise.

## How to update

Add a row when a GNOME 51 behavior enters scope. Move a row to `pass` only
with a cited test or a recorded review entry (`docs/reviews/`). A row whose
cited test disappears or fails breaks CI.

<!-- parity-ledger split note: begin. Written by scripts/tuna-ledger-split; not part of the assembled ledger. -->

Each row is its own file, `docs/parity-ledger/<ID>.md`: the table header,
its `|---|` line and the one row, so that pull requests that change
different rows never touch the same file.

- To change a row, edit its file.
- To add a row, copy any row file to `docs/parity-ledger/<new ID>.md` and
  rewrite the row. Rows that `docs/parity-ledger/order.txt` does not list
  follow the listed ones, sorted by ID, so a new row needs no other edit;
  list its ID in `order.txt` only to place it elsewhere.
- To remove a row, delete its file and its line in `order.txt`.
- A relative link in a row file resolves from that file, as GitHub renders
  it (`../settings-map.md`); the assembled ledger points it at the same
  file from `docs/`.

`scripts/tuna-ledger render` prints the assembled ledger: the single
Markdown table every ledger tool reads. `scripts/tuna-ledger check` rejects
a row file whose name is not its row's ID, or that holds anything but the
header, the separator and one row.

<!-- parity-ledger split note: end -->

## v1 qualification check

Use `scripts/tuna-ledger check --require-complete` with the same `--tests` and
`--assertions` inputs as the CI ledger check. This stricter mode rejects every
partial, missing, deviation, untested and `pass (nested)` row; a nested-only
proof does not establish the shipped Marlin desktop. It also rejects empty
ledgers and invalid statuses. The normal check still permits incremental work.

Passing this check establishes only the ledger contract. Published image,
daily-driver, gap audit and paired performance evidence remain separate v1 gates.
