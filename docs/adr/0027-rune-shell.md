# ADR 0027: Tuna Desktop's shell moves to Rune

- Status: Decided by the owner (#2569), and in effect: on 2026-12-26 the owner
  decided to [make Runa the default](#the-switch) and deprecated the GTK shell
- Date: 2026-12-24
- Owner: project
- Supersedes: [ADR 0018](0018-rune-ui-framework-evaluation.md) for the shell
  and the Rune dependency; [ADR 0006](0006-gtk4-libadwaita-shell.md) once the
  switch, which has happened
- Related: [#2569](https://github.com/tuna-os/tuna-desktop/issues/2569),
  [#2570](https://github.com/tuna-os/tuna-desktop/issues/2570) (the Runa epic),
  [ADR 0024](0024-runa-polkit-keyring-consent.md) (password and consent
  dialogs), [ADR 0025](0025-runa-lock-screen.md) (lock screen)

## Context

ADR 0018 rejected [Rune](https://github.com/anomalyco/rune) for the shell from
reading its code, and let Runa, a shell drawn with Rune, continue as an
experiment on the branch `claude/upbeat-dirac-m6jn8d`. The open question was
whether Runa goes past a proof of concept (#2569).

Runa has since answered part of what ADR 0018 held against Rune:

- [rune-adwaita](https://github.com/hanthor/rune-adwaita) gives Rune
  libadwaita's look. Runa is compared with the GTK shell picture by picture.
- A bar can open popup menus, with a patch that Runa carries for Rune.
- It draws on a real GPU, and Tuna Settings is built with the same toolkit.
- Without a working Vulkan driver the session starts the GTK shell instead.

What ADR 0018 says about Rune's stability has not changed: it has no releases,
and it takes issues, not pull requests.

## Decision

**Tuna Desktop's shell will be Runa, drawn with Rune and rune-adwaita.** This
is no longer an experiment that may be dropped. The question is now when it
takes over, not whether.

1. **Runa comes to `main`,** as `runa/`, its own Cargo workspace with its own
   lock file and toolchain. ADR 0018's rule against a Rune dependency on `main`
   ends with that. The rest of the repository builds as before.
   Points 2 and 3 were for the time until [the switch](#the-switch).
2. **The GTK shell stays the default until the switch.** It keeps getting
   fixes. New shell features go to Runa first, unless they are needed before
   the switch.
3. **Until the switch, Runa is opt-in and marked experimental.**
4. **What is missing in Rune or rune-adwaita is fixed there,** and Runa carries
   a patch only until that is possible.
5. The applet contract stays toolkit-neutral, as ADR 0018 decided.

### The switch

On 2026-12-26 the owner decided: Runa is the default now, and the GTK shell is
deprecated. This went before the conditions below were all met.

- `tuna-compositor` and `tuna-session` start `runa-tuna`. The Arch, Fedora and
  Debian packages install it with `tuna-settings`.
- The packages keep `tuna-shell-gtk`. It starts when Runa fails three times
  before it has drawn, as without a Vulkan driver, or when `TUNA_SHELL_BIN`
  names it. It gets fixes, and no new features.
- The Nix flake builds Runa too, since 2026-12-30. Its package can't fetch Rune
  while it builds, so Nix fetches Rune and rune-adwaita first, at the revisions
  `runa/Cargo.toml` names, and `runa/setup` patches those copies.
- `runa.yml`, `runa-gpu.yml` and the `marlin-vm-runa` leg of `ci.yml` test Runa,
  the last one with the Arch package's own session. The other lanes still drive
  the GTK shell, by name.

What was open at the switch:

- a graphics card reset on real hardware while the screen is locked (#3197);
- an independent audit by a person. The switch brings Runa's lock screen and
  password dialogs to real logins, which the owner approved in the
  [2026-12-29 sign-off](0024-runa-polkit-keyring-consent.md#real-logins-and-credentials-2026-12-29).
  The security reviews before it were an agent's;
- speed in the overview. On a Radeon 8060S on 2026-12-25 Runa took about half as
  much CPU time again as the GTK shell, and 4.4 to 6.7 % of its frames came late
  against 0.6 % ([measurements](../spec/runa/gpu.md#result)). It used less
  memory. So the last condition below is met for memory only.

### The conditions set on 2026-12-24

Runa was to become the default when all of these hold:

- the password-handling gaps in #2643 are closed. The owner reports that the
  lock screen (#2671) passed its security review on 2026-12-24. The password and
  consent dialogs passed theirs: the owner's sign-off, for the revisions
  [ADR 0024](0024-runa-polkit-keyring-consent.md#security-review-outcome)
  records, is dated 2026-12-25 (#2642). A later change to the lock screen or the
  dialogs, or to the pinned Rune or rune-adwaita, is reviewed again, as ADR 0025
  says for the lock screen. The sign-off for the #2642 dialogs did not approve
  real login sessions or real credentials; the owner
  [approved them on 2026-12-29](0024-runa-polkit-keyring-consent.md#real-logins-and-credentials-2026-12-29),
  as their acceptance of the risk, with no independent human security audit;
- Orca reads its open menus (#2562), and input methods and the on-screen
  keyboard work (#2563);
- it covers what the GTK shell covers for the parity ledger's rows (#2557 to
  #2561), and CI runs its tests and pixel comparison (#2566);
- a machine without a Vulkan driver still gets a working, locked-when-idle
  session (#2564);
- its memory and frame times on real hardware are no worse than the GTK
  shell's.

The GTK shell is removed later, by its own change, once nothing falls back to
it.

## Where Runa stands

It is on `main`, in `runa/`, and is [the default](#the-switch). Its
[proof lanes](../testing/parity-and-performance.md#runa-against-the-gtk-shell) run there.

On a Radeon 8060S on 2026-12-24, over ten openings of the overview
([run](https://github.com/tuna-os/tuna-desktop/actions/runs/51500518627)): 109 to
118 MiB of memory against 186 MiB for the GTK shell, and 0.47 to 0.51 s of CPU
time against 0.25 s. So memory meets the condition and the overview does not
yet. Orca, input methods, several monitors and a real login have not been
proven.

## Amendment 2026-12-29: the GTK shell is deprecated

The maintainer decided: "Gtk is deprecated now runa". Recorded as:

- The GTK shell (`crates/shell-gtk`) is deprecated, and Runa is its
  replacement.
- The GTK shell gets fixes only. New shell features go to Runa. This replaces
  the earlier exception for features needed before the switch.
- Runa builds some of the GTK shell's toolkit-free files into itself
  (`mod shared` in [`runa/src/main.rs`](../../runa/src/main.rs)). Work on those
  files for a Runa feature is Runa work.

The amendment itself changed no session, package or image, removed no code, and
did not change the conditions above or any security sign-off.
[The switch](#the-switch) did the rest.

## Amendment 2026-12-30: the software Vulkan driver is required

The Arch, Fedora and Debian packages require Mesa's software driver, lavapipe
(`vulkan-swrast` on Arch, part of `mesa-vulkan-drivers` on the others), which
was optional. A computer whose graphics card has no Vulkan driver now starts
Runa, drawn by the processor, and no longer needs the GTK shell. Rune takes
lavapipe last, so a card with a driver still draws. `runa/fallback` checks a
session that has only lavapipe.

The GTK shell still starts when Runa fails three times before it has drawn.

## Alternatives considered

- **Keep Runa an experiment** and decide again later, as ADR 0018 had it. The
  owner decided against it.
- **Switch at once.** Rejected: accessibility is not proven, and features are
  missing.
- **Mix Rune and GTK in one shell process.** Still rejected, for ADR 0018's
  reasons: two event loops, text stacks and accessibility bridges.

## Consequences

- For a while there are two shells to keep in step. Service code both need goes
  into shared crates.
- The project depends on a framework without releases, pinned by revision, and
  maintains rune-adwaita. A Rune update is a change to review, not a routine
  bump.
- The GTK shell's gates find controls by the names and roles GTK publishes.
  Each has to pass with Runa, or gain an equivalent, before the switch.
- The branch had its own ADR 0023 (the proof of concept). That number is taken
  on `main`, so that record is [ADR 0029](0029-runa-tuna-proof-of-concept.md).
