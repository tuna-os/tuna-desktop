# ADR 0016: Scroll mode stacks workspaces vertically

- Status: Proposed (#1669); owner decision pending
- Date: 2026-12-21
- Owner: project (decision pending)
- Related: [scroll mode and niri](../niri-parity.md), ledger rows P-WM-07
  and P-WM-17 in [the parity ledger](../parity-ledger.md), #1648 (touchpad
  swipes), #1652 (Super+wheel), #2183 (per-workspace view offsets)

## Context

Scroll mode takes niri 26.04 as its reference. In niri each output has its
own workspaces, stacked vertically. Tuna Desktop's scroll mode already
switches workspaces with vertical input: a three-finger up or down swipe
and Super+wheel down or up. The slide it draws is still GNOME's:

- `crates/compositor/src/workspace_slide.rs` places workspaces side by
  side, one output width plus 100px apart, so a vertical swipe moves the
  screen sideways.
- A workspace takes 400 touchpad units of travel, GNOME's
  `TOUCHPAD_BASE_WIDTH`. niri's `WORKSPACE_GESTURE_MOVEMENT` is 300
  ([`src/layout/monitor.rs`](https://github.com/YaLTeR/niri/blob/v26.04/src/layout/monitor.rs)).
- Super+Shift+Page_Down/Up moves only the focused window, as GNOME does.
  niri binds that chord to `move-workspace-down/up`, and
  Super+Ctrl+Page_Down/Up to `move-column-to-workspace-down/up`
  ([`resources/default-config.kdl`](https://github.com/YaLTeR/niri/blob/v26.04/resources/default-config.kdl)).
  Neither niri action exists in scroll mode.

Each workspace already keeps its own strip offset (#2183), which any
arrangement needs.

## Options

**A. Keep GNOME's horizontal slide in scroll mode.** There is one
arrangement to draw and test, and it matches the overview, whose workspaces
stay in a row. But the strip itself scrolls sideways, so a sideways slide
looks like a jump along the strip, and a vertical swipe never moves the
screen with the fingers.

**B. Use niri's layout in scroll mode.** Workspaces are stacked vertically,
with a vertical slide, a 300-unit vertical swipe and niri's two pairs of
Page_Down/Up binds. Sideways then always means columns and vertical always
means workspaces. The cost is a second slide axis, and a chord that changes
meaning with the session mode.

## Decision

Choose **B, in scroll mode only**. The floating layout keeps GNOME's
horizontal slide, 400-unit swipe and key bindings unchanged.

In scroll mode:

1. The next workspace is below and the previous one above. A switch slides
   each participating output vertically by its own height plus a gap. The
   gap is niri's, a tenth of the output's height. Duration, easing,
   reduced motion and edge feedback stay as in `workspace_slide.rs`.
2. A vertical three-finger swipe moves one workspace per 300 touchpad
   units, and the release projection uses the same distance.
3. Super+Ctrl+Page_Down/Up moves the focused column, with all its windows,
   to the workspace below or above, and focus follows it.
4. Super+Shift+Page_Down/Up swaps the active workspace with the one below
   or above, and the moved workspace stays active.

### What this affects

- **Overview.** It stays GNOME's: workspace cards and thumbnails in a row,
  and a sideways three-finger swipe at 400 units. Opening it already
  settles a running slide, so the two arrangements are never drawn
  together.
- **Workspace popup.** Super+Page_Down/Up keeps GNOME's popup, still a row
  of dots: it shows an index and a count, not a direction. The new binds
  show it too, since both change the active workspace's position.
- **`org.tuna.shell.strip touchpad-swipe`** (#1648). `niri`, the default,
  selects the 300-unit vertical swipe. `gnome` keeps GNOME's three-finger
  gestures in scroll mode, so its sideways workspace swipe stays at 400
  units and draws a sideways slide that follows the fingers. Key and wheel
  switches slide vertically under either value.
- **Super+wheel** (#1652). Binds and the 150 ms cooldown do not change.
  Super+wheel down already means the next workspace, and now the slide
  agrees with it.
- **Per-workspace offsets** (#2183). An offset belongs to its workspace, so
  moving a workspace must carry its offset along (`remap_strip_offsets`).
  Moving a column leaves the source workspace's offset in place, subject to
  the usual clamp, and scrolls the target's view only as far as showing the
  column requires.
- **GNOME's window-move keys.** Super+Shift+Page_Down/Up no longer moves a
  single window in scroll mode. The other default accelerators for the same
  action, such as Super+Shift+Alt+Left/Right, still do.

### Per-output strips stay separate

Strip geometry uses the primary output only, and all outputs share one
workspace list. Independent strips and workspaces per output, as in niri,
first need an output model in `crates/compositor/src/windows.rs`: which
output owns a workspace, its strip and its offset, and what happens on
unplug. Until then the vertical stack is one shared list. GNOME's
`workspaces-only-on-primary` still decides which outputs slide.

## Alternatives

- **Also stack the floating layout vertically.** Rejected: GNOME 51 is that
  layout's reference.
- **Add a setting for the slide's axis.** Rejected: the session mode
  already selects it, and a setting would double the combinations to test.
- **Wait for per-output strips.** Rejected: the slide, swipe and binds work
  on the shared workspace list and do not depend on the output model.

## Consequences

- `workspace_slide.rs` needs an axis for each motion. Drawing, output
  clipping and the state snapshot must all use it, where today a placement
  is a horizontal offset.
- With the GTK shell running, Super+Shift+Page_Down/Up is one of the
  accelerators the shell grabs, and the compositor's built-in handler
  stands aside. The scroll-mode chord must win over that grab, and the
  shell's window move must not run as well.
- The shortcuts overlay (`crates/shell-gtk/src/shortcuts_overlay.rs`) and
  the key table in `docs/niri-parity.md` change with the binds.
- The decision is reversible. No setting or saved state depends on it, and
  going back to A restores the horizontal axis, the 400-unit distance and
  GNOME's chord.

## Implementation slices

Once the decision is accepted: in order, one pull request each, tracked in
#1669. Test and assertion names are proposals. Each slice cites its own in
row P-WM-17 when it lands.

1. **Vertical slide drawing.**
   - Acceptance test: a `workspace_slide.rs` unit test finds the next
     workspace below, one output height plus the gap away, with no
     horizontal offset in scroll mode, and GNOME's horizontal placement
     unchanged in the floating layout.
   - Lane: `gtk-shell`, `G-SCROLL-VERTICAL-SLIDE`. A switch frozen
     mid-flight in scroll mode reports and draws a vertical offset; the
     same switch in the floating layout is horizontal.
2. **300-unit swipe.**
   - Acceptance test: 150 units of vertical travel hold the slide halfway
     between two workspaces with `touchpad-swipe` at `niri`. With `gnome`,
     and in the floating layout, halfway takes 200 sideways units.
   - Lane: `gtk-shell`, extending `G-SCROLL-SWIPE`, which already feeds
     synthetic swipes.
3. **Super+Ctrl+Page_Down/Up moves the focused column.**
   - Acceptance test: in `crates/compositor/tests/windows.rs`, a column of
     two windows changes workspace with its order, width and heights
     intact, focus follows, and the source workspace's offset is kept.
     The floating layout does not consume the chord.
   - Lane: `gtk-shell`, `G-SCROLL-COLUMN-TO-WORKSPACE`, with the shell's
     accelerators grabbed.
4. **Super+Shift+Page_Down/Up moves the workspace.**
   - Acceptance test: in `crates/compositor/tests/windows.rs`, two occupied
     workspaces with different offsets swap places, each keeping its
     windows and offset, and the moved one stays active. Moving up from the
     first workspace does nothing. The floating layout still moves only the
     focused window.
   - Lane: `gtk-shell`, `G-SCROLL-MOVE-WORKSPACE`, with the shell's
     accelerators grabbed, checking that the shell does not also move the
     window.
5. **Per-output strips.** Starts with the output model described above,
   which needs its own design before code.
   - Acceptance test: in `crates/compositor/tests/windows.rs`, two outputs
     hold separate strips and offsets, scrolling or switching workspace on
     one leaves the other alone, and unplugging an output moves its
     workspaces to the primary without losing columns.
   - Lane: `hotplug`, `H-SCROLL-OUTPUTS`, which has several outputs on vkms
     and already runs for changes to `windows.rs`.
