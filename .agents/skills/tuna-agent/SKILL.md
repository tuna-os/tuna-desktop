---
name: tuna-agent
description: Run Tuna Desktop headless and drive it - read the UI as text, click, type, take screenshots and check logs. Use to reproduce a desktop or shell bug, check a change to the compositor, the GTK shell or an app end to end, or capture screenshots for an issue or pull request.
---

# Drive Tuna Desktop

`scripts/tuna-agent` runs an isolated headless session. It cannot touch the
user's own desktop. Full guide: `docs/agent-testing.md`.

1. Build what you changed (`just build`), then `scripts/tuna-agent start`.
   A rebuilt binary needs `stop` and `start`.
2. `scripts/tuna-agent snapshot` (add `--app NAME` to shorten it) lists every
   visible control with a `[ref=eN]`.
3. Act: `click e12`, `click button:System`, `fill "search box:Search" text`,
   `key super`, `open gnome-calculator`, `run gsettings set …`.
4. Snapshot again; refs go stale when the UI changes. Take a `screenshot` and
   look at it when appearance matters: a snapshot does not show clipping,
   overlap or colour.
5. `scripts/tuna-agent logs --problems`, then `scripts/tuna-agent stop`.

Use `--name` (or `TUNA_AGENT_SESSION`) when others may be running a session.

Before calling something a bug: repeat it on a release build (a debug build is
slow enough to cause races a person never sees), and check that it is not the
missing system bus, PAM or logind. Compare with GNOME 51's behaviour, which is
the reference, and with `docs/parity-ledger.md`.
