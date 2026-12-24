//! Blur my Shell's `static-blur` keys (#1946): which shell parts show the
//! wallpaper blurred once, instead of the live scene blurred each frame.
//!
//! The shell sends both on each connection and again when one changes. Until
//! then, and for a peer without this feature, the compositor blurs live.

use serde::{Deserialize, Serialize};

/// The parts whose blur is static. Shipped, so another part is another
/// feature.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct StaticBlur {
    /// The top bar.
    pub panel: bool,
    /// The dash and the dock.
    pub dash_to_dock: bool,
}

impl crate::Feature for StaticBlur {
    const NAME: &'static str = "static_blur";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::StaticBlur;
    use crate::features::{decode, encode, FeatureBody};

    #[test]
    fn static_blur_roundtrips_as_two_bytes_that_never_change() {
        for (bytes, panel, dash_to_dock) in [
            ([0, 0], false, false),
            ([1, 0], true, false),
            ([0, 1], false, true),
            ([1, 1], true, true),
        ] {
            let value = StaticBlur {
                panel,
                dash_to_dock,
            };
            let body = FeatureBody::new(bytes.to_vec());
            assert_eq!(encode(&value).unwrap(), body);
            assert_eq!(decode::<StaticBlur>(&body).unwrap(), value);
        }
        assert!(decode::<StaticBlur>(&FeatureBody::new(vec![2, 0])).is_err());
        // Live until the shell says otherwise.
        assert_eq!(
            StaticBlur::default(),
            StaticBlur {
                panel: false,
                dash_to_dock: false
            }
        );
    }
}
