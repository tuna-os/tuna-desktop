# ADR 0035: Agent screens, an opt-in headless desktop for coding agents

- Status: Accepted (design only). Decided on 2026-12-29 by the maintainer on
  [#3704](https://github.com/tuna-os/tuna-desktop/issues/3704), to be implemented once Runa is the
  default shell, which it is since 2026-12-30. The [sandbox](../agent-screens.md) is built, off by
  default and in no package; the rest is not.
- Date: 2026-12-29
- Owner: maintainer
- Related: [ADR 0010](0010-same-uid-trusted-identity.md) (same-user trust limits),
  [ADR 0013](0013-coding-agent-tools.md) (`tuna-mcp`),
  [ADR 0027](0027-rune-shell.md) (Runa replaces the GTK shell),
  [agent testing](../agent-testing.md), [agent tools](../agent-tools.md)

## Context

A coding agent that drives a GUI app on the user's desktop takes the user's pointer and keyboard.
An *agent screen* is a separate headless Tuna Desktop session that the agent drives, while the user
can watch it, take over and stop it. The idea comes from
[Olo's Agent Screens](https://github.com/benmyles/olo), which gives each agent its own Wayland
desktop (known from its README and docs; it was not built or run).

What exists today:

- [`scripts/tuna-agent`](../../scripts/tuna-agent) starts private headless sessions and drives them,
  also over MCP. Each has its own display, session and accessibility buses, runtime directory, home
  and settings. It is a development tool in this repository, has no live viewer, and is not a
  sandbox: apps and `run` commands have the user's rights, files and network
  ([what is isolated](../agent-testing.md#what-is-isolated)).
- `tuna-mcp` configures the user's own desktop and cannot click, type or see the screen
  ([ADR 0013](0013-coding-agent-tools.md)).
- Every process of the session user shares one UID, so a separate home or bus address is not a
  boundary by itself ([ADR 0010](0010-same-uid-trusted-identity.md)).
- Epic #1916 (agent integration) does not cover this. Its split between shell and launcher leaves
  open whether this belongs in the desktop at all.

## Decision

Build agent screens, in this narrow form. Everything is off by default.

1. **What is isolated.** The GUI apps on an agent screen run in an OS sandbox, and so does anything
   started through the driver's `run` command. **The agent process itself keeps the user's rights:
   an agent screen is not a sandbox for the agent**, and the documentation and the UI must say so.
2. **Defaults.** A sandboxed process has no access to the user's session bus, the system bus, the
   keyring, secrets or files. Network is off and is turned on per screen. Files cross only through a
   folder the user picks.
3. **Home.** Each screen gets its own home, deleted when the screen closes. Persistent screens can
   be considered later.
4. **Viewer.** It lives in the Agents app
   ([tuna-os/agents](https://github.com/tuna-os/agents)). It opens watch-only. Taking over is an
   explicit action that pauses the agent's input. The desktop itself shows only an indicator with
   Stop.
5. **Ownership.** The session driver and compositor support live in this repository, the viewer in
   tuna-os/agents.
6. **Unchanged.** `tuna-mcp` still cannot click, type or see the screen.

**Release condition:** if the apps cannot be isolated as in points 1 and 2, the feature does not
ship.

## Alternatives

- **Do nothing; keep `scripts/tuna-agent` as a development tool.** No new surface to secure, but
  image users have no driver, cannot watch or stop a session, and its apps can read their files.
- **Ship `tuna-agent` in the image as it is.** The smallest change, but its private home and buses
  look like isolation and are not. Rejected by points 1 and 2.
- **Give `tuna-mcp` input and screen tools.** No second session, but the agent would act on the
  user's own desktop with their pointer and keyboard, and the boundary of ADR 0013 would be gone.
- **Sandbox the agent process too.** A stronger boundary, but coding agents work on the user's
  checkouts and tools, and the desktop does not start or own them. Not part of this feature.
- **A viewer in the shell.** Puts another app's pixels and input inside a trusted process, and the
  GTK shell takes fixes only (ADR 0027).
- **A standalone viewer app.** Keeps the viewer out of the shell, but adds an app beside the Agents
  app, which is already where the user looks for agents.

## Consequences

- The indicator is a new shell feature, so it is built in Runa, not in the GTK shell. This is one
  reason implementation waits for #3651.
- The driver becomes a shipped, supported component, not only a test tool. It is separate from
  `tuna-mcp`, and installing Tuna Desktop enables and registers nothing.
- The sandbox protects the user's data from what runs on the screen. It does not protect it from
  the agent, which can read the screen's folder and act with the user's rights outside the screen.
- An app that needs the system bus, a secret or the user's files does not work on an agent screen.
- Watching and taking over need a path from the compositor to the Agents app that only the user's
  viewer can use.

## Left to implementation

These are not decided here. Each must satisfy the decision above, and the sandbox and the viewer
path need a security review before they ship:

- The sandbox mechanism. It must deny the user's runtime directory and display sockets, including
  abstract sockets, which a shared network namespace would expose when network is turned on. It
  must fail closed: if it cannot be set up, nothing starts on the screen.
- What private session and accessibility buses a screen has, so that the driver can still read the
  UI tree without giving apps a way out.
- The protocol between compositor and viewer, and how it tells the user's viewer from other
  processes of the same user (ADR 0010).

## Evidence

The [sandbox](../agent-screens.md) has tests that try it from inside, run by the `desktop-proofs`
job (`G-AGENT-SCREEN-*`, ledger row [P-EX-AGENT](../parity/P-EX-AGENT.md)). It has
not had its security review. Code for the rest must add tests and a CI gate for each
default in points 1 to 3, including attempts from inside the sandbox to reach the buses, the
user's files and the network.
