# P-EX-10

**Behavior:** Agent quota meter (Tuna addition beyond GNOME 51, opt-in; GNOME 51 has none; after Omarchy's agent usage meter, #1898): a top-bar button with the lowest remaining percentage of the AI agents' binding quota windows, read from a `ccleft serve` endpoint, its menu listing each account's windows and reset times; off reproduces GNOME 51

**Status:** deviation

**Owner:** Deliberate addition; the extension is off by default and inert until an endpoint is set. API v1 cannot colour the label, so the icon carries the state. Not yet: a nested proof lane. Owner: extension ports; tracked in [#1898](https://github.com/tuna-os/tuna-desktop/issues/1898)

**Approved:** James, 2026-12-31

**Tests:**

- cargo:parses_the_captured_readings
- cargo:hidden_while_the_endpoint_is_unset
- cargo:another_computer_needs_allow_remote
- cargo:shows_the_worst_binding_percentage
- cargo:the_menu_lists_every_account_and_window
- cargo:a_down_server_shows_old_readings_then_hides
- cargo:the_broker_accepts_the_menu
- cargo:loop_publishes_refreshes_and_hides_when_unset
- proof:S-RUNA-MARKS

**Evidence:**

`tuna-ext-agent-quota` (`crates/extension-ports/src/agent_quota.rs`, docs/extension-ports.md "Agent Quota") sends `set-panel-menu`;
`org.tuna.extensions.agent-quota endpoint` (default empty: nothing fetched or shown) and `allow-remote` (default false; a non-loopback server needs it).
Polled every 60 s off the event thread;
stale readings stay 15 minutes while the server is down, then the button hides.
Unit-tested against a captured fixture and a stand-in server through a broker session
In a headless Runa session: the meter shows what a stand-in for `ccleft serve` has left, Refresh asks again, and without a server it goes (S-RUNA-MARKS, `runa/marks`).
