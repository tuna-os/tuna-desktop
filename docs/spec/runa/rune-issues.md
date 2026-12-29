# Reports to Rune

What was reported to [Rune](https://github.com/anomalyco/rune)
([#2565](https://github.com/tuna-os/tuna-desktop/issues/2565)), as drafted here. The first two hold for
Rune `fe9b5cfd5` (2026-12-23), and both were open on 2026-12-25.

## Popup menus from a layer-shell surface ([12027](https://github.com/anomalyco/rune/issues/12027))

**Title:** Linux: popup menus can't open from a layer-shell surface

A panel or top bar is a `zwlr_layer_surface_v1`, and its menus should be `xdg_popup`s of it. The
protocol does this with `get_popup` on the layer surface, after creating the popup with a null
`xdg_surface` parent. Rune's `PopupHost` only parents popups to an `xdg_surface`, so a layer-shell
overlay can't open a native popup menu.

We build a desktop shell on Rune and carry a patch for this:
[`rune-layer-popups.patch`](https://github.com/hanthor/rune-adwaita/blob/main/patches/rune-layer-popups.patch).
The overlay publishes its layer surface and latest press, `PopupHost::bind_overlay` uses them, and
the popup is on the accessibility bus and works without a pointer. It comes with tests and an
example, `cargo run -p rune --example panel_menu`. Since Rune takes no pull requests, take from it
whatever is useful. We'd be glad to have this in Rune in any form.

## Text in SVG icons is left out ([12029](https://github.com/anomalyco/rune/issues/12029))

**Title:** `svg_rgba` and themed icons silently drop `<text>`, so some icons are empty

An SVG made only of `<text>` elements, such as `mini.xterm.svg`, rasterizes to a fully transparent
picture through `rune::image::svg_rgba` and `themed_icon_rgba`. There is no error, so a caller
can't tell it from a good icon without reading every pixel.

```xml
<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><text x="1" y="12">X</text></svg>
```

Text in SVGs needs the `svg-text` feature, which neither the default features nor `svg` turn on, and
fonts. We drew the SVG above and XTerm's icon 64 pixels wide at `fe9b5cfd5`, both with `svg_rgba` or
`themed_icon_rgba`, and counted the pixels that aren't transparent:

| | The SVG above | `mini.xterm` |
|---|---|---|
| Default features | 0 | 0 |
| With `svg-text` | 0 | 0 |
| With `svg-text` and a font from `ImageCache::set_default_svg_fonts` | 417 | 1656 |

Every call returned `Ok`. An app that brings its own fonts in `AppSpec::fonts` seems to get them for
SVGs too. One that uses the installed fonts, as ours does, still gets an empty icon with
`svg-text` on.

Could one of these be done?

- Return an error, or say so in the result, when content was left out.
- Let an app opt into the system's fonts for icons, which are files the user installed.
- Say in the documentation of `svg_rgba` and `themed_icon_rgba` that text needs `svg-text` and
  fonts, and that without them it is left out.

## Scrolling in popups ([13290](https://github.com/anomalyco/rune/issues/13290))

**Title:** Popups: a list scrolls in jumps, a fling stops dead, and a layer-shell popup animates at
half rate

Reported 2026-12-28, for `fe9b5cfd5`, with the measurements in [gpu.md](gpu.md#scrolling-the-date-menu):

> A list in a popup scrolls in jumps, and a popup on a layer-shell surface draws every other refresh while it animates. We build a desktop shell on Rune and found three causes at `fe9b5cfd5`:
>
> 1. `configure_child_runtime` (`rune-shell/src/popup/host/runtime.rs`) calls `rt.set_wheel_glide(false)`, so a wheel notch moves a popup's list 120 points in one frame. Windows keep the glide.
> 2. A popup's runtime never gets `set_trackpad_momentum`, so a touchpad fling stops when the fingers lift. Windows get `NATIVE_TRACKPAD_MOMENTUM`, on for Linux.
> 3. With popups parented to a layer surface (our patch, see #12027), popup events wake the overlay with `OverlayHandle::update`. Each update runs the overlay's view and draws it, and the overlay then waits for its own frame callback before it polls the popup again. A popup that animates draws every 32 ms at 60 Hz. `update_if(|_, tx| { tx.wake_after(Duration::ZERO); false })` polls without drawing.
>
> Measured on a Radeon 8060S at 60 Hz, a menu with twenty messages, the wheel turning twelve notches 40 ms apart: before, one frame per notch (median 41 ms between frames) and the top bar drawing four times as often as the menu; after, median 17.7 ms and the bar draws nothing.
>
> Our patch, with tests that fail without it: [`rune-popup-scroll.patch`](https://github.com/hanthor/rune-adwaita/blob/claude/upbeat-dirac-m6jn8d/patches/rune-popup-scroll.patch). Since Rune takes no pull requests, take from it whatever is useful. Point 3 only applies on top of the layer-popup patch; points 1 and 2 apply to every popup.

## Expanded controls on AT-SPI ([13402](https://github.com/anomalyco/rune/issues/13402))

**Title:** Linux AT-SPI: Expandable/Expanded states are never reported

Rune's Linux bridge has no `Expandable` or `Expanded` state, so a menu button built with
`.expanded(true)` doesn't read as open to Orca. We carry
[`rune-wrapper-expanded.patch`](https://github.com/hanthor/rune-adwaita/blob/claude/upbeat-dirac-m6jn8d/patches/rune-wrapper-expanded.patch)
until Rune has it.
