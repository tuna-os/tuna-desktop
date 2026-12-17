# tuna-background

GNOME's background picture settings: how a wallpaper is placed on an
output and which colors and shading fill around it. The shell reads them
from `org.gnome.desktop.background` and `org.gnome.desktop.screensaver`
and publishes them in the private wallpaper drop; the compositor reads the
drop and the in-process wallpaper decoder composes them. None of those
needs the shell-control wire protocol, so the types live here, serde-only.

## Public API (`src/lib.rs`)

- `Placement`: `picture-options` (`none`, `wallpaper`, `centered`,
  `scaled`, `stretched`, `zoom`, `spanned`); `from_key` parses the
  GSettings value.
- `Shading`: `color-shading-type` (`solid`, `horizontal`, `vertical`);
  `from_key` parses the GSettings value.
- `PictureSettings`: placement, shading and the primary and secondary RGB
  colors; the default is GNOME's.
- `BackgroundMetadata`: the versioned desktop and lock-screen settings
  line of the wallpaper drop.

The JSON form (kebab-case variant names, unknown fields rejected) is the
wallpaper drop's format between the shell and the compositor. Tests are
inline in `src/lib.rs` and pin its JSON and postcard bytes.

## Dependents

`tuna-wallpaper`, `tuna-compositor` (`wallpaper` module), `tuna-shell-gtk`
(`background_settings`).

Stability: internal, not published, no SemVer promise — see the
[API stability policy](../../docs/api-stability.md).
