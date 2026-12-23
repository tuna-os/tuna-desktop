# Runa Tuna: lock screen

**Not built. A maintainer has to decide how first.** This lists what a design has to answer; it
isn't one. The decision is
[#2567](https://github.com/tuna-os/tuna-desktop/issues/2567).

## Today

The compositor owns the lock. It locks after five idle minutes, on request and before suspend. The
shell draws the lock screen through `ext-session-lock-v1` and asks for the password. Runa does
neither, so once the session locks it stays locked. Runa therefore has no Lock button, and this
isn't worked around by turning locking off. For scripted runs, `TUNA_IDLE_TIMEOUT_MS` makes the
wait longer ([environment.md](../../environment.md)).

## What must hold

1. If the shell crashes, stalls or can't draw, the session stays locked and shows nothing of it.
2. Only the process the compositor started can lock or unlock.
3. The password is checked outside the drawing code. It is never logged, never in `Session`, and
   never in the accessibility tree.
4. Every monitor is covered before the session counts as locked, also when one is plugged in.
5. It works with a screen reader, the on-screen keyboard and other keyboard layouts.

## To decide

- Does Runa draw it with Rune's own `ext-session-lock-v1` client, which nobody here has reviewed,
  or does a small separate program do it for both shells?
- Can the GTK shell's authentication code be shared as a crate?
- What happens without a Vulkan driver, when Rune can't draw at all?
- How does this relate to [ADR 0010](../../adr/0010-same-uid-trusted-identity.md) and
  [ADR 0011](../../adr/0011-lock-auth-and-capture-grant-lifecycle.md), which are both still open?

polkit prompts, the keyring and consent dialogs need the same kind of decision.
