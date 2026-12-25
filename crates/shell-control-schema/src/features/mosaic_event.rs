//! What the user just did in Mosaic mode, for the layout's tour (#2015).
//!
//! The compositor sends one for each action, in order, and never which
//! window it was. What happens while the session is locked is not reported,
//! and nothing is replayed to a shell that connects later.

use serde::{Deserialize, Serialize};

/// Something the user did in Mosaic mode, which a step of the layout's tour
/// can wait for. Shipped, so another action is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum MosaicEvent {
    /// A new window joined the arrangement.
    WindowOpened,
    /// An arranged or stashed window closed.
    WindowClosed,
    /// A window did not fit: it became the floating transient, or moves to a
    /// workspace of its own where `overflow` is `new-workspace`.
    WindowOverflowed,
    /// The user's pointer or touch drag of a window ended, or a keyboard
    /// swap changed two windows' places.
    WindowDropped,
    /// The session left Mosaic.
    LayoutLeft,
}

impl crate::Feature for MosaicEvent {
    const NAME: &'static str = "mosaic_event";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::MosaicEvent as E;
    use crate::features::{decode, encode, FeatureBody};

    #[test]
    fn a_mosaic_event_is_one_byte_that_never_changes() {
        for (byte, event) in [
            E::WindowOpened,
            E::WindowClosed,
            E::WindowOverflowed,
            E::WindowDropped,
            E::LayoutLeft,
        ]
        .into_iter()
        .enumerate()
        {
            // The event alone: nothing says which window it was.
            let body = encode(&event).unwrap();
            assert_eq!(body.as_bytes(), [byte as u8]);
            assert_eq!(decode::<E>(&body), Ok(event));
        }
        assert!(decode::<E>(&FeatureBody::new(vec![5])).is_err());
    }
}
