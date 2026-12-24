# Bazaar: show install progress on its dock icon

Decision record for [#1712](https://github.com/tuna-os/tuna-desktop/issues/1712),
with drafts for the Bazaar tracker
([World/bazaar](https://gitlab.gnome.org/World/bazaar)). Not filed yet: a
person files them.

- Status: upstream route approved in #1712; waiting to be filed
- Date: 2026-12-23

## Findings

Bazaar 0.10.1 emits no `com.canonical.Unity.LauncherEntry.Update`. Neither
does `main` at
[`79650ea0`](https://gitlab.gnome.org/World/bazaar/-/tree/79650ea0110694c6345608c26efbbd16f03f7b02)
(0.10.3, 2026-12-23): neither tree contains `LauncherEntry` or
`com.canonical.Unity`. A search of its issues and merge requests for
"LauncherEntry" on the same day found nothing.

Tuna already draws these updates (#1609), so it needs no change:

- [`crates/shell-gtk/src/launcher_entry.rs`](../../crates/shell-gtk/src/launcher_entry.rs)
  listens for `Update` and draws the count badge and progress bar on the dash
  and dock icons.
- `G-DOCK-BADGE` in
  [`scripts/lib/tuna-dock-proof.sh`](../../scripts/lib/tuna-dock-proof.sh)
  proves it with a test app that sends count 7 and progress 0.5. It does not
  run Bazaar.

Two limits remain on Tuna's side:

- With its window closed, Bazaar has a dock icon to draw on only if it is
  pinned.
- Tuna, like Dash to Dock, tells screen readers that a count is "N unread
  notifications", which is the wrong wording for queued apps.

## Decision

- **Option 1, chosen: Bazaar emits the updates.** File the issue below first.
  Send the merge request only if Bazaar's maintainers welcome it, following
  their
  [contributing guide](https://gitlab.gnome.org/World/bazaar/-/blob/main/CONTRIBUTING.md)
  and
  [style rules](https://gitlab.gnome.org/World/bazaar/-/blob/main/CODESTYLE.md).
- **Option 2, rejected: progress on a placeholder icon for the app being
  installed.** Bazaar does not expose its transactions over D-Bus, so the
  shell would need a new Bazaar API or would have to watch libflatpak itself.

Once the merge request exists, link it here and mark #1712 blocked on it.

## Draft issue

Title: **Show transaction progress on the dock icon (LauncherEntry)**

> When Bazaar's window is closed or hidden during an install or update,
> nothing shows how far along it is. The next feedback is the "… Installed"
> notification.
>
> Several docks, including Dash to Dock, Ubuntu Dock and KDE Plasma's task
> manager, draw a progress bar and a count on an app's icon when the app emits
> the `com.canonical.Unity.LauncherEntry.Update` signal on the session bus.
> Bazaar could emit it while transactions run:
>
> ```
> com.canonical.Unity.LauncherEntry.Update(
>   "application://io.github.kolunmi.Bazaar.desktop",
>   {
>     "progress":         <double, 0.0 to 1.0>,
>     "progress-visible": <boolean>,
>     "count":            <int64, apps still queued or in progress>,
>     "count-visible":    <boolean>
>   })
> ```
>
> Both `-visible` values become false when no transaction is running.
>
> Stock GNOME Shell ignores the signal, so nothing changes there. It is a
> plain broadcast signal, so it needs no new dependency, and from reading
> xdg-dbus-proxy it needs no new Flatpak permission either.
>
> Would you accept a small merge request for this? And would you want the
> count as well, or only the progress bar?

## Draft merge request description

For a change that is not written yet. Update it to match the final code, and
fill in the testing section with what was actually run.

Title: **Emit LauncherEntry updates while transactions run**

> Closes #ISSUE.
>
> Emits `com.canonical.Unity.LauncherEntry.Update` for
> `application://io.github.kolunmi.Bazaar.desktop` while transactions run, so
> docks that support it show progress on Bazaar's icon, even with the window
> closed.
>
> | Property | Type | Value |
> |---|---|---|
> | `progress` | `d` | `BzTransactionManager:current-progress` |
> | `progress-visible` | `b` | `active` and not `pending` |
> | `count` | `x` | entries in `all-trackers` that are queued or ongoing |
> | `count-visible` | `b` | `active` and `count` above 0 |
>
> - The count uses trackers, not transactions, because
>   `bz_transaction_manager_add` merges waiting transactions into one.
> - Every update carries all four properties, so a dock that starts midway is
>   correct after the next one.
> - Updates follow the manager's property changes and are sent only when the
>   whole percentage, the count or a visibility changes.
> - When `active` becomes false, whether the work finished, failed, was
>   cancelled or was paused, a last update hides both. Bazaar may keep running,
>   so docks cannot rely on it leaving the bus.
> - Without a session bus connection, nothing is sent.
>
> **Testing**
>
> `dbus-monitor "interface='com.canonical.Unity.LauncherEntry'"` while:
>
> - [ ] installing one app
> - [ ] queueing several apps
> - [ ] cancelling
> - [ ] a transaction fails
> - [ ] installing with the window closed, from the Flatpak build

## Evidence

Read in Bazaar at the commit above: `src/bz-transaction-manager.c`,
`src/bz-application.c`, `src/transaction-notification.c` and
`build-aux/flatpak/io.github.kolunmi.Bazaar.yaml`. The permission claim comes
from `flatpak-proxy.c` in
[xdg-dbus-proxy `72b40c8f`](https://github.com/flatpak/xdg-dbus-proxy/blob/72b40c8f6d9d585cfbdb249690724f740d207087/flatpak-proxy.c),
which passes outgoing signals that have no destination. Bazaar was not built
or run.
