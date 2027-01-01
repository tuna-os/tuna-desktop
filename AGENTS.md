## Repository guide

- [docs/README.md](docs/README.md) maps every document and says which are
  living references and which are dated, historical evidence.
- [docs/v1.md](docs/v1.md) is the v1 checklist and its current evidence;
  [docs/parity-ledger.md](docs/parity-ledger.md) explains the ledger, whose
  `docs/parity/<ID>.md` files record each GNOME 51 capability's status and
  the tests that prove it.
- [docs/testing.md](docs/testing.md) runs every CI check locally
  (`just check`, `just proof <name>`) and explains lane selection.
- [docs/agent-testing.md](docs/agent-testing.md) drives a headless session
  (`scripts/tuna-agent start`, `snapshot`, `click button:System`,
  `screenshot`): use it to see a bug or a change for yourself.
- Current behaviour comes from the code, tests, `.github/workflows/ci.yml`
  and `scripts/`; when a document disagrees, fix the document.
- Every feature pull request adds unit tests and an integration gate: an
  assertion in a proof lane of `.github/workflows/ci.yml`, routed to that
  lane by `scripts/ci-select-lanes`, whose assertions reach the
  `parity-ledger` job's `scripts/tuna-ledger check` step and are cited by
  the matching ledger row ([CONTRIBUTING.md](CONTRIBUTING.md#every-feature-ships-with-tests)).

## Brain

The `brain/` directory is an Obsidian vault: persistent memory across
sessions, from [brainmaxxing](https://github.com/poteto/brainmaxxing).

- **Read first.** Read brain files relevant to your task before acting.
- **Write** after mistakes, corrections, or notable codebase learnings.
- **Structure:** One topic per file. Directories with `[[wikilink]]`
  indexes, with no inlined content.
- **Maintain:** Delete outdated notes and stale artifacts.
- This repository is public, so keep personal details, private
  conversation quotes and secrets out of `brain/`.
- The rest of this file wins over a brain principle that disagrees with it.
  `.spektacular/knowledge/` is a separate store that the `spek-*` skills
  manage; link to its notes instead of copying them.

## Which shell gets new features

The GTK shell (`crates/shell-gtk`) is deprecated; Runa (`runa/`) is its
replacement ([ADR 0027](docs/adr/0027-rune-shell.md)).

- Add new shell features to Runa, not to the GTK shell. The GTK shell gets
  fixes only. Shared, toolkit-free files that both shells build
  live in [`crates/shell-common`](crates/shell-common/README.md) (`mod shared`
  in `runa/src/main.rs`); new shared code goes there.
- If an issue asks for a new feature in the GTK shell, build it in Runa, or say
  on the issue why that can't be done.
- Runa is the default and the GTK shell its fallback: keep it working, and
  don't delete it or change which shell starts without a separate decision.

## Working alongside Hive

This repository is worked by Hive, an automated agent fleet that claims
issues labelled `stage/010-actionable` + `approved-direction`. If you are
an agent that is not Hive, feed and unblock that pipeline rather than
running a parallel one. Canonical guidance:
<https://github.com/tuna-os/.github/blob/main/AGENTS.md#working-alongside-hive>

- Don't implement or open a PR covering a `stage/010-actionable` +
  `approved-direction` issue unless James explicitly directs you to;
  skip anything with a live `hive:claim`, `stage/020-claimed`, or
  `stage/030-pr-in-progress`.
- Shape Hive-ready issues (problem, evidence, scope, acceptance
  checklist) instead of writing parallel PRs, and never add
  `approved-direction` to your own filings — that is a human signal.
- An open PR covering an issue locks Hive out of it
  (`stage/040-covered-by-pr`), even if red or abandoned: land promptly
  or close it and release the issue. Resolve review threads promptly.
- Be CI-light: never re-run a full suite to check greenness (cancelled
  ≠ failed), don't push no-op branch updates, batch related changes.
- Label honestly (`epic` is never-claim; `stage/045-needs-decision`
  parks for a maintainer ruling) and don't strip Hive's `stage/*`,
  `agent/*`, or `hive/*` labels.
- Security-sensitive work (auth, crypto, canonicalisation,
  account-recovery, sec-check findings) stays human-gated: shape the
  issue, flag the risk, and stop. The security review of Runa (ADR 0025) is
  excepted: the owner lets an agent do it and fix what it finds.
