# ADR 0013: Coding-agent access through an allowlisted MCP server

- Status: Proposed (#1914, epic #1916); owner decision pending
- Date: 2026-12-15
- Owner: project (decision pending)
- Related: [agent tools](../agent-tools.md), [settings map](../settings-map.md),
  [extensions](../extensions.md), [security model](../security-model.md)

## Context

Omarchy ships an agent skill that lets coding agents configure the desktop
by editing its configuration files directly; agents sometimes break themes
that way. Tuna Desktop's configuration is GSettings, which an agent can
also corrupt or misuse by writing dconf directly, guessing keys, or
changing security controls such as extension capabilities.

## Decision

1. Ship an Agent Skill (`SKILL.md`) that teaches agents Tuna's settings,
   extensions, logs and the portal screenshot path, and requires them to
   propose each change and wait for the user's confirmation, prefer the
   MCP tools, and never edit dconf databases.
2. Ship `tuna-mcp`, a stdio-only MCP server whose write tools are typed
   and allowlisted: only schemas the settings map documents, values
   checked against the schema's type and range through GSettings, extension
   switching only for installed manifests through the shell's own
   `enabled-extensions` key, and no way to write
   `revoked-capabilities` or `disable-user-extensions`. Every write returns
   the old value and an undo call.
3. Implement the protocol's stdio JSON-RPC directly rather than with the
   `rmcp` SDK, whose server needs a tokio runtime the workspace keeps out.
4. Register nothing automatically: users add the server and link the skill
   to the agent they choose.

## Alternatives

- **Skill only, agents run `gsettings`.** Type-checked, but any schema and
  key is reachable and nothing returns an undo; kept as the fallback the
  skill describes when the server is not registered.
- **`rmcp`.** Less protocol code to own, but tokio plus about 17 new crates
  for five methods.
- **A D-Bus API on the shell.** More power (live state, actions) but a new
  trusted surface in the shell process; not needed for settings.

## Consequences

- The allowlist must follow the settings map; a unit test fails when they
  disagree.
- The server runs with the user's own rights. It narrows what a
  well-behaved agent does through it; it is not a sandbox against an agent
  that can also run shell commands, which is why the skill's
  confirmation rule and the agent's own permission prompts remain.
- New MCP revisions need a version added to `PROTOCOL_VERSIONS`.
