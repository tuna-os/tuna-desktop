# ADR 0029: Build the shell on Rune as a proof of concept, on a branch

- Status: Done. Accepted by the owner for a proof of concept only; [0027](0027-rune-shell.md) made it the
  shell to come and brought it to `main` ([#2569](https://github.com/tuna-os/tuna-desktop/issues/2569)). [0018](0018-rune-ui-framework-evaluation.md) and
  [0006](0006-gtk4-libadwaita-shell.md) held for `main` until then
- Date: 2026-12-23
- Owner: project
- Related: [RFC 0001](../rfc/0001-runa-tuna.md), [specs](../spec/runa/README.md),
  [#2353](https://github.com/tuna-os/tuna-desktop/issues/2353),
  [#2569](https://github.com/tuna-os/tuna-desktop/issues/2569) (what happens next),
  epic [#2570](https://github.com/tuna-os/tuna-desktop/issues/2570)

This was ADR 0023 on the branch until it took in `main`, whose ADR 0023 is about remote assistance.

## Context

ADR 0018, accepted for `main`, decides against Rune, mostly from reading its code. Since it was written
[rune-adwaita](https://github.com/hanthor/rune-adwaita) has given Rune libadwaita's look, and a
patch there lets a bar open popup menus: two of the gaps ADR 0018 named. The owner chose to try
it. Tuna Desktop has no users whom a branch could break.

## Decision

1. **Build it, on a branch.** `main` stays on GTK 4 and libadwaita and gains no Rune dependency.
2. **Keep it a separate Cargo workspace,** `runa/`, with its own lock file and toolchain, so the
   rest of the repository builds as before.
3. **Replace only the shell process.** Compositor, control protocol and `tuna-shell-host` are
   shared and unchanged. Runa uses the GTK shell's layer namespaces, so the compositor treats both
   the same.
4. **Looks go into rune-adwaita,** as `adw::shell`. `runa/` has state and behaviour.
5. **Measure against the GTK shell** with the method of [gnome-parity.md](../gnome-parity.md).
   `runa/parity.tsv` holds the limit for each element, and limits only go down.
6. **Security surfaces only draw.** They were left out at first, and were built on this branch
   when the owner asked for them. The compositor keeps the lock and checks its password; the GTK
   shell's services ask for all other passwords and permission. Both need a security review before
   they go further ([lock-screen.md](../spec/runa/lock-screen.md),
   [prompts.md](../spec/runa/prompts.md)).

## What happens next (#2569)

Runa continues as an experiment, on this branch only. `main` stays on GTK 4 and libadwaita, with no
Rune dependency.

**First, what could rule Rune out:** [#2562](https://github.com/tuna-os/tuna-desktop/issues/2562)
(Orca reads open menus) and [#2564](https://github.com/tuna-os/tuna-desktop/issues/2564) (real
hardware, and no Vulkan driver). The other Runa feature issues wait for these two. If either shows a
blocker that cannot be fixed, work stops and the branch is kept for reference.

**The project decides again when all of these hold:**

- it unlocks a session, and its lock screen and password dialogs have passed a security review;
- Orca reads open menus;
- it draws without a Vulkan driver;
- its memory and frame times on real hardware are no worse than the GTK shell's.

Meeting this bar does not replace the GTK shell: that needs a new ADR. `runa/` does not move to a
repository of its own now; that is asked again only if the bar is met.

## Consequences

- Until that review Runa is not for `main`. On 2026-12-24 the owner asked to ship it in TunaOS's
  Ohio image all the same. It goes there as an extra session that a person has to pick at the
  login screen, called experimental; Tuna Desktop's own session stays the default and is unchanged.
- Runa follows `main` only where it has to. Ohio takes the compositor and the GTK shell from `main`
  and only Runa from the branch; the compositor accepts a shell of an older control protocol.
- Rune and rune-adwaita are pinned by revision, and one patch to Rune is carried.
- `runa/` depends on several crates of this repository, and on files of the GTK shell, some
  of which were split for it. When the control protocol changes, the branch
  must follow.
- Dropping it costs nothing: delete the branch.
- ADR 0018 is accepted for `main`. Replacing the GTK shell would need a new ADR.
