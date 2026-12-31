# Overview search result composition

Status: **current behaviour recorded; open decisions called out**. The
rules in [Chosen rules](#chosen-rules) are the contract new sources must
follow. The [emergent behaviours](#emergent-behaviours) describe what the
code does today without a design having chosen it; they are not a contract
and each has an owner issue or a decision to make.

Scope: the overview search surface in `crates/shell-gtk` (the app row and
the provider sections under the entry). It does not define Compass's own
launcher list, and it does not design the optional search overlay (#1646).
It does define the composition contract that overlay must preserve.

Related: #57 (SearchProvider2 in the overview), #1516 (result keyboard
navigation), #1646 (search overlay), #1686/#1687 (Compass launcher
placement and windows), #1710 (provider reload), #1756 (installed-image
suite provider journey), #1758. Compass's side is
[Compass integration](compass-integration.md) (PR #1690, section
"Search").

## The three result sources

| Source | What it returns | How a result opens | Limit in the overview |
|---|---|---|---|
| Shell app search | Installed apps matching the query, ranked by `rank_apps` in `crates/shell-common/src/logic.rs`: name prefix, then word prefix, then name/generic-name/keyword/app-id substring; discovery order breaks ties. `org.tuna.shell.search fuzzy-app-search` appends fuzzy matches, off by default. | Launches the app, or raises its running window. | 6 tiles, one row (`MAX_RESULTS`). |
| SearchProvider2 providers | Documents, mail, rooms and anything else a provider returns from `GetInitialResultSet`/`GetResultMetas` (`crates/shell-common/src/providers.rs`). | The provider's `ActivateResult`; the section's app icon calls `LaunchSearch`. | 3 result ids per provider per query (`MAX_ROWS`), then one section per provider with results. |
| Compass | **Not a separate source in the overview.** Compass is one SearchProvider2 provider among the others (below). Its launcher's local results are private to Compass and never sent to the shell. | Its provider's `ActivateResult`/`LaunchSearch`. | The same 3 rows as every provider. |

The five suite apps (Letters, Tables, Decks, Lifafa, Mandelbrot) are five
independent providers, not one suite source. Each has its own `.ini`, bus
name, ordering position and failure. A query that matches a document,
mail and a room can therefore produce three separate sections.

### How a provider becomes a source

`providers::select` follows GNOME 51 and #57:

- the provider's `DesktopId` names an installed app;
- `org.gnome.desktop.search-providers` decides it: `disable-external`
  turns every external provider off, `disabled` drops one, `enabled`
  opts in a `DefaultDisabled` one, and `sort-order` ranks them; unlisted
  providers follow in desktop-id order;
- one provider per desktop id: the first data directory wins, so a user
  provider shadows a system provider for the same app;
- only version 2 `.ini` files with `DesktopId`, `BusName` and `ObjectPath`
  are used.

Settings are read when the shell binds to the session bus. Reloading on a
settings change or an app install is #1710; PR #1711 implements it. Until
that lands, "the source set" is a startup snapshot, which is an emergent
limitation rather than a decision.

## Query lifecycle

For every changed query:

1. The shell cancels the previous query's `gio::Cancellable`, removes all
   provider sections, and clears the first-provider-hit fallback.
2. `providers::terms` splits on whitespace and lowercases. An empty query
   hides the provider area and stops.
3. App matching runs synchronously and rebuilds the app row first.
4. Every selected provider is asked independently and asynchronously.
   Its section is created up front, invisible, in provider order, so a
   reply fills the section where the provider belongs regardless of when
   it arrives.
5. A provider reply is `GetInitialResultSet`, then `GetResultMetas` for
   the first `MAX_ROWS` ids. Both calls are asynchronous and cancellable.
   There is no `GetSubsearchResultSet` call and no debounce: every
   keystroke starts a fresh search.

All of steps 1-5 are current behaviour. Step 4's stable section order is
chosen (GNOME parity); the absence of subsearch and debounce in step 5 is
emergent.

## Chosen rules

These are the composition contract. A new result source, including a
Compass provider or the future overlay, follows them unless its own
accepted design says otherwise.

### Ordering and grouping

1. **Apps first, then providers, top to bottom.** The app row is the
   first group; provider sections follow it in provider selection order
   (`sort-order`, then unlisted providers by desktop id). This is GNOME
   51's layout, and it is what
   `crates/shell-gtk/src/search_nav.rs` navigates (Down/Up cross from the
   app row into provider sections).
2. **A section belongs to its provider, not to a relevance rank.** There
   is no global merge sort across providers. A provider's results keep
   the order the provider returned; a section never interleaves with
   another. This keeps provenance visible: the app icon, rows and
   activation all belong to one app.
3. **A section appears only when it has displayable results.** Empty
   replies, failed calls and replies whose metas are all malformed leave
   the section invisible. There is no empty heading and no error row.
   (That silence has a cost; see [Failure visibility](#failure-visibility).)
4. **The app icon in a section is a separate action, not a result.** It
   calls `LaunchSearch` ("open this app on the query"). Its rows call
   `ActivateResult`. Activating either closes the overview.

Why not merge by relevance: providers return ids in their own order and
there is no shared score, so a global sort would be arbitrary. GNOME
keeps provider sections too. Grouping also makes a sandbox activation
failure attributable to one app instead of a missing row in a mixed
list.

### Caps

| Cap | Value | Applied where | Chosen or emergent |
|---|---|---|---|
| App tiles | 6 | `rank_apps` limit in `show_results` | Chosen: one GNOME-style row of 145 px tiles. |
| Provider result ids | 3 | `MAX_ROWS`, before `GetResultMetas` | Chosen: GNOME's list rows. |
| Compass provider results | 10 offered, 3 shown | Compass serves at most 10; the shell takes the first 3 | The shell cap is chosen; the 10 is Compass's own bound. |
| Compass's own provider client | 10 described per provider | `compass-search-provider` `max_results` | Compass's choice, not the overview's. |

The provider cap is applied to ids **before** metadata is fetched. A
malformed meta among the first three therefore means fewer than three
rows, with no backfill from later ids. That is emergent, not a desired
rule; it falls out of the order of the two D-Bus calls. It is recorded
so a test does not assume backfilling.

### Deduplication

- **Providers are deduplicated by desktop id**, first data directory
  wins. This is GNOME's rule and prevents a user and a system copy of
  the same provider both answering.
- **There is no deduplication between sources.** The Files app tile and
  a Files provider result can both show, and two providers can return
  the same document. The shell does not know they are the same item:
  ids are only unique within one provider, and activation must go to the
  provider that owns the result. The app row and provider sections are
  different groups with different actions, so collapsing them would
  remove a valid action rather than a duplicate.
- **There is no deduplication within a provider's reply** beyond taking
  the first three ids. A provider that repeats an id returns a repeated
  row.

### Default result and activation

`search_nav::Selection` owns the default:

- the first result of the app row when it has one, otherwise the first
  result row of the first **visible** provider section in provider
  order (the provider's app-icon button is skipped);
- while the entry has the keys, that result has the `:selected` style
  and the accessible SELECTED state, and Enter activates it; a screen
  reader hears its name once per query, about half a second after the
  results settle;
- once focus moves into the results, Enter activates the focused result
  instead.

This ordering is chosen. The timing of provider replies is not: see
[Default stability](#default-stability).

There is also a `first_remote_hit` field, filled by the first provider
to answer. The Enter handler consults it only when no default result
widget exists at all, which normally means no results are visible. It
is an implementation fallback, not a cross-provider ranking rule; a
design must not read "first reply wins" into the code.

## Timeout and failure behaviour

The current implementation, observed from `providers.rs`:

| Event | What happens now | Visible to the person |
|---|---|---|
| Provider not installed, disabled, or `disable-external` set | Filtered out before any query; no section. | Nothing. |
| Bus name cannot be activated (sandbox/service file missing, crashed app) | The D-Bus call errors; the reply becomes an empty id list; the section stays invisible. No log line. | Nothing. Other sources still work. |
| `GetInitialResultSet` takes longer than 5 s | The call times out and is treated as empty. | Nothing; the section stays invisible. Other sources still work. |
| `GetResultMetas` fails or takes longer than 5 s | The reply becomes an empty list; the section stays invisible. | Nothing. |
| Provider returns ids but all metas are malformed | Those metas are dropped; no rows, no backfill. | Nothing. |
| Provider returns no results for the query | Section stays invisible. | Nothing. |
| Slow provider answers after other providers | Its section appears in its fixed position; the selection is refreshed, which can move the default. | Results appear in place; the default can move under the pointer/keys. |
| New query while an old one is in flight | Old calls are cancelled, old sections removed; a late callback has no visible section to fill. | Only the new query's results. |
| Query becomes empty | Provider box hidden, calls cancelled. | No provider results. |
| No app matches | App row hidden; provider sections can still show. | Provider results only. |
| No provider matches either | Provider box hidden. | No results at all. There is no "No results" message in this overview today. |

Two properties are deliberate: a slow or failing provider never blocks
app results or other providers, and a newer query replaces older work.
Everything else in this table is emergent from using one `gio::DBusConnection::call`
per method with `CALL_TIMEOUT_MS` and mapping every error to an empty
list. In particular:

- **5 s is per D-Bus call, not per query.** `GetInitialResultSet` and
  `GetResultMetas` each get a fresh 5 s. A provider that answers the
  first call in 4.9 s can take another 5 s for the second.
- **There is no overall deadline or debounce.** N keystrokes make N
  calls per provider.
- **Failure is indistinguishable from an empty answer**, including in
  the logs. This is the behaviour #1756 is most likely to hit with a
  Flatpak provider whose service file or sandbox activation is wrong.

## Compass

Compass appears in the overview in two independent ways. Neither merges
Compass's launcher results into the shell.

### Compass as one provider

Compass ships `org.tunaos.compass.search-provider.ini` with
`DefaultDisabled=true` (Compass's `shell_search.rs`, compass#482). When
the user or distribution enables it through `enabled`, it is an ordinary
provider for composition:

- its section sits wherever `sort-order` puts
  `org.tunaos.compass.desktop`;
- the shell shows at most the first 3 of the 10 results Compass serves;
- `ActivateResult` runs the command/extension/shortcut Compass offered;
- the section's app icon calls `LaunchSearch`.

Compass serves only its runnable catalogue: built-in commands,
extension commands and shortcuts/quicklinks. It never serves clipboard
history, window titles, file results or AI answers through this provider. That is a privacy
choice in the Compass integration design: provider results go to
whichever shell asks. It is not a shell-side filter.

`LaunchSearch` currently opens Compass empty: Compass's
`EngineBackend::launch_search` ignores the terms and sends `Show`. The
integration design says it opens the launcher with the query. That gap
is tracked against Compass rather than papered over here; the overview
contract is only that the section's app icon calls `LaunchSearch`.

A future local-AI provider (compass#483) is another ordinary provider,
off everywhere by default. It gets no special position, cap or ranking
from the shell. If its presence needs a distinct section or a generated
label, that is a new design decision, not something to infer from this
document.

### Compass as a consumer of providers

Compass also reads the same `.ini` files and queries the same
SearchProvider2 providers (compass#428; `compass-search-provider` landed
in compass#434). That is a second, independent composition:

- Compass queries concurrently, with its own 1.5 s default per-call
  timeout and a 10-result default cap;
- it supports `GetSubsearchResultSet`, which the overview does not;
- its ranking against local Compass results is Compass's to define, and
  the engine/IPC/UI wiring is still open in compass#428.

So "Compass sees the same providers" means the same source set, not the
same order, caps or timeout as the overview. This document governs only
the shell's overview. Nothing in it requires Compass to copy the shell's
rules.

## Emergent behaviours

These are the places where code exists but no decision does. They are
listed so a reviewer does not mistake them for agreed design.

### Default stability

Chosen (#1759): the default is the first result of the first provider
**that has answered**, in provider order, and it then **stays** until the
query changes (`search_nav::keep_or_first`). A provider that answers
later, even one earlier in provider order, does not take the default, so
the highlight, the accessible SELECTED state and the Enter target never
move under the person typing. A new query drops the old results and the
default is resolved afresh. The app row is built synchronously before any
provider answers, so with an app hit the default is always the first app.
"First app, else first provider" is the chosen order; "hold until every
provider settles" was rejected because it needs a settle deadline (the
5 s per-call timeout) and a loading state.

### Failure visibility

A provider whose sandbox activation fails, whose bus name has no owner,
or which times out leaves no trace in the UI or the shell log. This is
emergent. Chosen direction: at least log the provider, bus name and
failure class, and keep the UI quiet so a missing optional provider is
not an error dialog. The logging/diagnostic work is #1760. #1756 must
distinguish "provider not loaded", "provider failed" and "provider
returned nothing" in its evidence, or a broken provider will look like
a passing empty section.

### End-to-end budget

5 s per D-Bus call is emergent. Two calls can take about 10 s for one
keystroke. Whether the intended budget is per call or per provider per
query is undecided. The chosen requirement is only that app results and
other providers are never delayed by it; the timeout is not a latency
budget for a healthy provider.

### Reload and subsearch

Startup-only provider discovery (#1710), no `GetSubsearchResultSet` and
no debounce are emergent. None of them is part of the composition
contract. #1710/PR #1711 owns reload; subsearch and debounce need their
own measurement before a design changes them.

### Compass's `LaunchSearch` terms

The overview passes the query. Compass currently discards it. That is an
emergent Compass limitation, not a shell decision that `LaunchSearch`
should ignore the query.

## Assertions for #1756

#1756's installed-image journey must assert composition, not only "each
provider answered". These are the required assertions. They are written
as journey steps, and #1756 adds them; a smaller nested reference proof
with deterministic providers is the recommended way to keep the same
rules covered on every pull request.

The marlin-vm lifecycle boot asserts all of them but
`J-SEARCH-COMPOSE-COMPASS`, which has the report-only leg below
(`scripts/lib/vm_search_gates.py`,
[vm-lifecycle](../vm-lifecycle.md)) with deterministic fixture providers.
There a failed activation is a bus name without an owner, and the gate
reads its D-Bus error itself, because the shell does not log it yet
(#1760). The FlatPark builds of Letters, Tables and Decks, whose sandbox
activation no fixture stands in for, have a report-only leg
([vm-lifecycle](../vm-lifecycle.md#report-only-flatpark-suite-search)). In its
first run ([51395463699](https://github.com/tuna-os/tuna-desktop/actions/runs/51395463699))
no provider was started, because the journey lacked the opt-in that Flatpak's
`DefaultDisabled` requires: a Flatpak-installed provider stays off in the
overview until it is switched on in Settings > Search, or an image ships a
default for `enabled`. The journey now opts the apps in,
and all three providers passed on `main` in
[run 51452332841](https://github.com/tuna-os/tuna-desktop/actions/runs/51452332841)
(2026-12-23). Lifafa and Mandelbrot wait for their FlatPark entries
(tuna-os/gtk-office-suite#2836).

The same report-only leg asserts `J-SEARCH-COMPOSE-COMPASS` as
`V-SUITE-SEARCH-COMPASS` (`scripts/lib/vm_suite_search.py`, #2654) with
FlatPark's Compass. Installed but not enabled, it shows no section. The journey
first grants it the window list, so the shell's modal prompt does not block the
next search and Compass could list windows if it wanted to. Once it is in
`enabled`, a search it answers shows exactly one Compass section of at most 3
rows. None of them holds the title of an open window, which is also the
clipboard's text, or is labelled as generated, and a search for that title gets no
Compass section at all. It does not assert the section's place among the others,
which `J-SEARCH-COMPOSE-SOURCES` proves for any provider. It has not run on a
guest yet.

| Assertion | What it must prove on the installed image |
|---|---|
| `J-SEARCH-COMPOSE-SOURCES` | With the suite providers enabled, the app row is first and each provider has its own section in provider selection order (`sort-order`, then unlisted by desktop id). A provider answering later still appears in its configured position, not after a later provider that answered first. |
| `J-SEARCH-COMPOSE-CAPS` | No more than 6 app tiles and no more than 3 rows per provider; a provider offering more does not push another provider down or fill more rows. |
| `J-SEARCH-COMPOSE-DEDUP` | One provider per desktop id, and no cross-source collapsing: an app that is also a provider keeps its app tile and its provider section. |
| `J-SEARCH-COMPOSE-SLOW` | A provider slower than 5 s does not delay app results or other providers; its section is absent, and the overview stays usable. |
| `J-SEARCH-COMPOSE-FAIL` | A provider whose sandbox/bus activation fails does not block other providers, and the journey records the failure separately from "no matches" (journal or shell log once failure logging lands). |
| `J-SEARCH-COMPOSE-ACTIVATE` | Enter on the default and activation of a row reach the provider that owns the result; the section's app icon reaches that app's `LaunchSearch`. |
| `J-SEARCH-COMPOSE-CANCEL` | A newer query replaces the old results; a late answer from the cancelled query never appears. |
| `J-SEARCH-COMPOSE-COMPASS` | With the Compass provider enabled, Compass is one ordinary section in configured order, capped at 3, with no clipboard/window/AI results; with it disabled (Tuna's default), it contributes nothing. |

For the nested reference proof, four deterministic providers cover the
contract without depending on suite indexing: one answers after 2 s
with five results, one answers immediately with four, one has no bus
name owner (a failed activation), and one answers after 7 s (beyond the
5 s per-call deadline). That is how ordering, caps, failure and timeout
become testable instead of incidental. The fixture should also keep its
provider apps out of the app row, and use distinct app names so the
first default is deterministic.

## Evidence and tests

- Provider selection and deduplication:
  `selection_follows_gnome_settings`, `ini_needs_version_2_and_every_key`,
  `desktop_ids_match_with_or_without_the_suffix` in
  `crates/shell-common/src/providers.rs`.
- Result navigation and the app-row-before-provider-sections tree:
  `crates/shell-gtk/src/search_nav.rs` tests.
- Nested proofs in `scripts/tuna-gtk-shell-proof`:
  `G-SEARCH-PROVIDER` (a provider result lists), `G-SEARCH-ACTIVATE`
  (its activation reaches the provider and closes the overview),
  `G-SEARCH-VIEW`, `G-SEARCH-KEYNAV` and `G-SEARCH-LEAK`.
- Installed image: the `J-SEARCH-COMPOSE-*` gates of
  `scripts/lib/vm_search_gates.py`, whose harness logic
  `scripts/tests/test_vm_search_gates.py` checks.
- Ledger: `docs/parity/P-OV-04.md` cites these proofs.
- Compass-side evidence lives in Compass: `shell_search_files.rs` checks
  the shipped `.ini`, and `compass-search-provider` has client and
  private-bus tests.

## Open decisions

1. **Per-call or per-query timeout?** Recommendation: a 5 s budget per
   provider per query, because two sequential 5 s calls can hold a
   query open for about 10 s and are never what the person asked for.
   Needs measurement against real suite providers before a constant is
   chosen.
2. **Default stability rule.** Pick one of the two examples above and
   test it; this is a UX decision the emergent code does not settle.
3. **What does a failed provider show, if anything?** This document
   recommends logs only and a quiet UI. A visible error/status is a
   design decision for #1756's findings and #1646's overlay.
4. **Does the future overlay keep the 3-row cap?** #1646's "Show All"
   is the natural place for more rows; the overview's cap stays until
   that design lands.