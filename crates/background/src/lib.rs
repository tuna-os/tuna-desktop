//! GNOME background picture settings (#1366).
//!
//! The shell reads `org.gnome.desktop.background` and
//! `org.gnome.desktop.screensaver` into [`PictureSettings`] and publishes
//! them, as JSON [`BackgroundMetadata`], in the private wallpaper drop the
//! compositor reads; the in-process wallpaper decoder composes placement and
//! shading from them. None of those consumers needs the shell-control wire
//! protocol, so the types live here, with no Wayland, GTK, GLib or framing
//! dependency. They are not control-protocol messages.
//!
//! Stability: internal. This crate is not published and makes no SemVer
//! promise for its Rust API. The JSON representation is the wallpaper drop's
//! format, read by the compositor from the shell (both ship together).

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Placement {
    None,
    Wallpaper,
    Centered,
    Scaled,
    Stretched,
    #[default]
    Zoom,
    Spanned,
}
impl Placement {
    pub fn from_key(value: &str) -> Option<Self> {
        Some(match value {
            "none" => Self::None,
            "wallpaper" => Self::Wallpaper,
            "centered" => Self::Centered,
            "scaled" => Self::Scaled,
            "stretched" => Self::Stretched,
            "zoom" => Self::Zoom,
            "spanned" => Self::Spanned,
            _ => return None,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
#[serde(rename_all = "kebab-case")]
pub enum Shading {
    #[default]
    Solid,
    Horizontal,
    Vertical,
}
impl Shading {
    pub fn from_key(value: &str) -> Option<Self> {
        Some(match value {
            "solid" => Self::Solid,
            "horizontal" => Self::Horizontal,
            "vertical" => Self::Vertical,
            _ => return None,
        })
    }
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PictureSettings {
    pub placement: Placement,
    pub shading: Shading,
    pub primary: [u8; 3],
    pub secondary: [u8; 3],
}
impl Default for PictureSettings {
    fn default() -> Self {
        Self {
            placement: Placement::Zoom,
            shading: Shading::Solid,
            primary: [2, 60, 136],
            secondary: [87, 137, 202],
        }
    }
}
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct BackgroundMetadata {
    pub version: u32,
    pub desktop: PictureSettings,
    pub lock: PictureSettings,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata() -> BackgroundMetadata {
        BackgroundMetadata {
            version: 1,
            desktop: PictureSettings::default(),
            lock: PictureSettings {
                placement: Placement::Spanned,
                shading: Shading::Vertical,
                primary: [0, 0, 0],
                secondary: [255, 255, 255],
            },
        }
    }

    /// The wallpaper drop's metadata line, byte for byte as the shell
    /// published it when the types lived in `tuna-shell-control`.
    #[test]
    fn json_drop_line_is_unchanged() {
        let json = serde_json::to_string(&metadata()).unwrap();
        assert_eq!(
            json,
            r#"{"version":1,"desktop":{"placement":"zoom","shading":"solid","primary":[2,60,136],"secondary":[87,137,202]},"lock":{"placement":"spanned","shading":"vertical","primary":[0,0,0],"secondary":[255,255,255]}}"#
        );
        assert_eq!(
            serde_json::from_str::<BackgroundMetadata>(&json).unwrap(),
            metadata()
        );
    }

    /// Postcard is positional: variant indices and field order are pinned,
    /// as they encoded before the move out of `tuna-shell-control`.
    #[test]
    fn postcard_body_is_positional_and_unchanged() {
        let mut buf = [0u8; 32];
        let bytes = postcard::to_slice(&metadata(), &mut buf).unwrap();
        assert_eq!(
            bytes,
            &[1, 5, 0, 2, 60, 136, 87, 137, 202, 6, 2, 0, 0, 0, 255, 255, 255][..]
        );
        let back: BackgroundMetadata = postcard::from_bytes(bytes).unwrap();
        assert_eq!(back, metadata());
    }

    #[test]
    fn unknown_fields_and_keys_are_rejected() {
        assert!(serde_json::from_str::<PictureSettings>(
            r#"{"placement":"zoom","shading":"solid","primary":[0,0,0],"secondary":[0,0,0],"extra":1}"#
        )
        .is_err());
        assert_eq!(Placement::from_key("zoom"), Some(Placement::Zoom));
        assert_eq!(Placement::from_key("tile"), None);
        assert_eq!(Shading::from_key("vertical"), Some(Shading::Vertical));
        assert_eq!(Shading::from_key("radial"), None);
    }
}
