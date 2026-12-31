//! Which window the user just moved to another workspace in scroll mode, for
//! the layout's tour (#2015, #3924).
//!
//! The compositor sends one for each such window, along with
//! [`LayoutEvent::WindowMovedToWorkspace`](super::layout_event::LayoutEvent),
//! under the same conditions. Renumbering the workspaces moves no window.

use serde::{Deserialize, Serialize};

/// The window, by the id the window list gives it. Shipped, so another shape
/// is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct LayoutWindowMoved {
    pub window: u64,
}

impl crate::Feature for LayoutWindowMoved {
    const NAME: &'static str = "layout_window_moved";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::LayoutWindowMoved;
    use crate::features::{decode, encode, FeatureBody};

    #[test]
    fn a_moved_window_round_trips_as_its_id_alone() {
        let moved = LayoutWindowMoved { window: 300 };
        let body = encode(&moved).unwrap();
        assert_eq!(body.as_bytes(), [0xac, 0x02]);
        assert_eq!(decode::<LayoutWindowMoved>(&body), Ok(moved));
        assert!(decode::<LayoutWindowMoved>(&FeatureBody::new(vec![1, 0])).is_err());
    }
}
