# ADR 0026: New shell-control messages are named features, not minors

- Status: Accepted (#2662); mechanism revisable
- Date: 2026-12-24
- Owner: project
- Related: [#2662](https://github.com/tuna-os/tuna-desktop/issues/2662),
  [ADR 0002](0002-shell-control-ipc-envelope.md) (the envelope this extends),
  [API stability policy](../api-stability.md#shell-control-protocol-tuna-shell-control)
  (the steps for contributors)

## Context

Every new message between the compositor and the shell claimed the next
protocol minor and the last place in an enum. Two open pull requests that each
added one claimed the same number and edited the same lines, so the second to
merge was renumbered, reviewed and tested again. The schema crate's
`src/lib.rs` was in 18 of 55 measured conflict rounds, more than any other
file (#2662).

After a package update in a running session, a new shell may meet the old
compositor, or the reverse. That needs a defined result.

## Decision

A new message, command or field is a **named feature**: one file,
`crates/shell-control-schema/src/features/<name>.rs`, with the payload type and
its validation. The file name is the name on the wire. The crate's `build.rs`
finds the files and generates the module list and `FEATURES`, so there is no
shared list to edit.

Minor 0.107 is the last one a new message needs. It appends an envelope:

| Variant | Direction | Carries |
|---|---|---|
| `Message::Features { names }` | both | what the sender understands |
| `Message::Feature { name, body }` | compositor to shell | one payload |
| `CommandKind::Feature { name, body }` | shell to compositor | one payload |

`body` is the postcard encoding of the feature's own type. Decoding bounds the
number of names, their length and characters, and the body's length. `Debug`
shows a body's length and never its bytes.

**Handshake.** Each side sends `Features` once per connection, to a peer of
minor 107 or later, even when its list is empty: the first real feature then
changes no frame sequence.

1. The shell sends `Hello`.
2. The compositor answers with `Hello`, `Features` and `Snapshot`.
3. The shell reads that `Hello` and sends its own `Features`.

The names last as long as the connection. A resync `Hello` keeps them and does
not repeat the lists; a reconnect starts with none. A client that greets and
never sends `Features`, as the greeter does, is a peer with no features.

The shell's list arrives after its first snapshot. State owed to a newcomer
therefore goes through `ControlHub::set_feature_state`, which holds the latest
payload and sends it when the list arrives.

**`Hello` was not extended.** Postcard is positional. An older peer decodes
exactly the fields it knows and rejects a frame with bytes left over, so a
longer `Hello` would end the handshake it is meant to negotiate. A separate
message can be withheld from peers that are too old for it.

**Enum indexes are no longer claimed.** A variant's index is its place in the
enum. Two branches that both append one give one index two meanings until they
are merged and renumbered. A name has one meaning wherever it is defined, and
two branches that pick the same name conflict on the file, which is right.

## Mixed peers

| Shell | Compositor | Result |
|---|---|---|
| before 107 | 107 or later | No control connection. The compositor accepts the `Hello` and sends none of the three variants, but the shell refuses the newer minor. |
| 107 or later | a newer minor than the shell's | No control connection. The compositor accepts the `Hello`; the shell refuses the newer minor. |
| 107 or later | before 107 | Negotiates. The shell sends no list, and `send_feature` returns `None`. |
| 107 or later | same minor, other features | Negotiates. Each side sends only what the other listed. |

The first two rows are one rule, unchanged by this decision: a shell refuses
any compositor whose minor is newer than its own
(`ProtocolVersion::is_compatible_with`). The compositor compares only the major,
so the refusal is the shell's. `ControlClient::await_hello` returns
`IncompatibleVersion`, and `tuna-shell-gtk` logs it and runs without a control
connection.

A shell ignores a feature it has no use for. The compositor answers a feature
command it has no handler for with the typed `UnknownCommand` error. Both keep
the connection.

The last row is the gain. While the minor stands still, builds that differ only
in features negotiate in both directions, where a new minor made an old shell
refuse a new compositor. Minor 107 itself still costs that once, for a shell
from before it.

## Alternatives

- **Assign the minor at merge time.** This was the rule. The renumbering was
  the cost.
- **Extend `Hello`.** Breaks older peers, as above.
- **One sorted list of names in one file.** Two names that sort next to each
  other still conflict.
- **Move the existing messages to features.** Not done. They work, and about
  175 places compare a minor. They stay as they are.

## Consequences

- The guarantee covers the schema crate. Two pull requests that edit the same
  lines of a handler elsewhere can still conflict.
- A shipped payload never changes. A new shape is a new name, and the old file
  stays while a supported peer may send or expect it.
- A payload is encoded twice, once in its body and once in the frame. Bodies
  are bounded at 512 KiB.
- `cargo fmt` does not follow generated `mod` lines, so `just fmt`,
  `just fmt-check` and CI run `rustfmt` on `src/features/` as well.

## Evidence

- `crates/shell-control-schema/tests/feature_merge_tests.rs` merges two
  branches that each add a feature, in both orders, without a conflict and
  with the same tree.
- `crates/shell-control-schema/tests/feature_wire_tests.rs` covers the bounds,
  the validation and `Debug`.
- `crates/compositor/tests/control_features.rs` and `feature_tests` in
  `crates/shell-host/src/control.rs` cover older peers, unlisted features,
  unknown names and reconnects on each side. `feature_tests` also covers the
  shell's refusal of a compositor with a newer minor.
