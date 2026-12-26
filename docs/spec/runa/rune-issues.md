# Reports to Rune

What was reported to [Rune](https://github.com/anomalyco/rune)
([#2565](https://github.com/tuna-os/tuna-desktop/issues/2565)), as drafted here. Both hold for Rune
`fe9b5cfd5` (2026-12-23), and both were open on 2026-12-25.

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
