//! What the user just did in scroll mode, for the layout's tour (#2015).
//!
//! The compositor sends one for each action, in order, and never which
//! window it was. What happens while the session is locked is not reported,
//! and nothing is replayed to a shell that connects later.

use serde::{Deserialize, Serialize};

/// Something the user did in scroll mode, which a step of the layout's tour
/// can wait for. Shipped, so another action is another feature.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum LayoutEvent {
    WindowOpened,
    ColumnFocused,
    ColumnMoved,
    /// The column took another of the preset widths, or its full width or
    /// back (a double click on its side edge).
    ColumnWidthCycled,
    /// The column grew or shrank to a width of its own.
    ColumnWidthAdjusted,
    WindowJoinedColumn,
    WindowLeftColumn,
    /// The user slid the view along the strip: by drift keys or a swipe,
    /// with the focus, the columns and their widths as they were, or by
    /// holding a dragged window at the screen's edge (reported while it is
    /// held, whatever the drop then does).
    ViewMoved,
    WorkspaceSwitched,
    /// Also when the view followed the window there.
    WindowMovedToWorkspace,
    OverviewOpened,
    /// The session left scroll mode.
    LayoutLeft,
}

impl crate::Feature for LayoutEvent {
    const NAME: &'static str = "layout_event";

    fn is_valid(&self) -> bool {
        true
    }
}

#[cfg(test)]
mod tests {
    use super::LayoutEvent as E;
    use crate::features::{decode, encode, FeatureBody};

    #[test]
    fn a_layout_event_is_one_byte_that_never_changes() {
        for (byte, event) in [
            E::WindowOpened,
            E::ColumnFocused,
            E::ColumnMoved,
            E::ColumnWidthCycled,
            E::ColumnWidthAdjusted,
            E::WindowJoinedColumn,
            E::WindowLeftColumn,
            E::ViewMoved,
            E::WorkspaceSwitched,
            E::WindowMovedToWorkspace,
            E::OverviewOpened,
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
        assert!(decode::<E>(&FeatureBody::new(vec![12])).is_err());
    }
}
