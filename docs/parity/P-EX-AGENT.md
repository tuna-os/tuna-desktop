# P-EX-AGENT

**Behavior:** Tuna extra (no GNOME 51 equivalent; Omarchy's agent skill is the model, #1914): an opt-in Agent Skill and the `tuna-mcp` stdio MCP server let a coding agent read and change only the settings the settings map documents, type- and range-checked, switch installed Tuna extensions, and read status and session logs; every write returns its undo; nothing is registered with any agent automatically

**Status:** partial

**Owner:** Tuna extra, opt-in. `set_extension_enabled`, `shell_status` and `recent_logs` are unproven in a live session, and of agent screens ([ADR 0035](../adr/0035-agent-screens.md)) only the sandbox exists, in no package; owner: project ([ADR 0013](../adr/0013-coding-agent-tools.md))

**Tests:**

- cargo:set_setting_writes_an_allowed_key_and_returns_the_undo
- cargo:writes_to_schemas_outside_the_allowlist_are_refused
- cargo:values_are_checked_against_the_key_type_and_range
- cargo:extensions_are_switched_through_enabled_extensions
- cargo:jsonrpc_handshake_list_and_call_round_trip_over_a_pipe
- cargo:tuna_mcp_binary_serves_a_client_session_on_stdio
- cargo:every_schema_the_settings_map_tables_name_is_allowed_or_excused
- proof:G-AGENT-UI
- proof:G-AGENT-APP
- proof:G-AGENT-MCP-LIVE
- proof:G-AGENT-MCP-UI
- proof:G-AGENT-REACH
- proof:G-AGENT-STATE
- proof:G-AGENT-WATCH
- proof:G-AGENT-EXPECT
- proof:G-AGENT-FIXTURE
- proof:G-AGENT-CLEAN
- proof:G-AGENT-SCREEN-OFF
- proof:G-AGENT-SCREEN-FILES
- proof:G-AGENT-SCREEN-BUSES
- proof:G-AGENT-SCREEN-NETWORK
- proof:G-AGENT-SCREEN-HOME

**Evidence:**

Unit and binary tests against the shipped schema on GSettings' memory backend ([agent tools](../agent-tools.md));
`scripts/tuna-agent-proof` runs `tuna-mcp` in a nested session and sees the shell's Dark Style toggle follow `set_setting` and its undo, driving the shell and an app by role and name ([agent testing](../agent-testing.md))
`crates/agent-screen/tests/isolation.rs` tries the [agent screen sandbox](../agent-screens.md) from inside
