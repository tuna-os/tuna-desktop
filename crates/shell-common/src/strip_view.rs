//! The top panel's position bar for scroll mode (#2010, PaperWM's window
//! position bar): a track for the whole strip of columns with the part in
//! view drawn bright on it. The compositor reports the view
//! (`Message::StripView`), so the bar moves with focus changes, swipes and
//! workspace switches. [`strip_view_bar`](crate::strip_view_bar) draws it.
//!
//! The strip runs left to right in every text direction, and so does the
//! bar.

use tuna_shell_control::{StripView, STRIP_VIEW_SCALE};

/// The part in view is never drawn narrower than this.
const MIN_THUMB: f64 = 6.0;

/// Whether the bar shows: a lone column has no position in the strip.
pub fn shown(view: Option<StripView>) -> Option<StripView> {
    view.filter(|view| view.columns > 1)
}

/// The column step for a wheel over the top bar turned by `dy` (positive:
/// down): 1 focuses the column to the right, -1 the one to the left, as in
/// PaperWM. `None` leaves the scroll alone: there is no strip to move along.
pub fn wheel_step(dy: f64, view: Option<StripView>) -> Option<i32> {
    shown(view)?;
    (dy != 0.0).then_some(if dy > 0.0 { 1 } else { -1 })
}

/// The part in view on a bar `width` wide, as (left edge, width).
pub fn thumb(view: StripView, width: f64) -> (f64, f64) {
    let at = |part: u32| f64::from(part) * width / f64::from(STRIP_VIEW_SCALE);
    let thumb = (at(view.end) - at(view.start)).max(MIN_THUMB).min(width);
    (at(view.start).min(width - thumb), thumb)
}

/// The bar's tooltip and accessible name.
pub fn text(view: StripView) -> String {
    let percent = |part: u32| (part * 100 + STRIP_VIEW_SCALE / 2) / STRIP_VIEW_SCALE;
    let column = match view.focused {
        Some(focused) => format!("Column {} of {}", focused + 1, view.columns),
        None => format!("{} columns", view.columns),
    };
    format!(
        "{column}, showing {}–{}% of the strip",
        percent(view.start),
        percent(view.end)
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const VIEW: StripView = StripView {
        columns: 4,
        focused: Some(1),
        start: 250,
        end: 750,
    };

    #[test]
    fn strip_position_bar_shows_from_two_columns() {
        assert_eq!(shown(None), None);
        assert_eq!(shown(Some(StripView { columns: 1, ..VIEW })), None);
        let two = StripView { columns: 2, ..VIEW };
        assert_eq!(shown(Some(two)), Some(two));
    }

    #[test]
    fn panel_wheel_steps_along_a_strip_of_several_columns() {
        assert_eq!(wheel_step(1.0, Some(VIEW)), Some(1));
        assert_eq!(wheel_step(-1.0, Some(VIEW)), Some(-1));
        // Several detents in one event are still one step.
        assert_eq!(wheel_step(3.0, Some(VIEW)), Some(1));
        assert_eq!(wheel_step(0.0, Some(VIEW)), None);
        // Another layout, and a lone column.
        assert_eq!(wheel_step(1.0, None), None);
        let one = StripView { columns: 1, ..VIEW };
        assert_eq!(wheel_step(1.0, Some(one)), None);
    }

    #[test]
    fn strip_position_bar_draws_the_part_in_view() {
        assert_eq!(thumb(VIEW, 64.0), (16.0, 32.0));
        let whole = StripView {
            start: 0,
            end: STRIP_VIEW_SCALE,
            ..VIEW
        };
        assert_eq!(thumb(whole, 64.0), (0.0, 64.0));
        // A sliver of a long strip stays visible, and inside the bar.
        let sliver = |start| StripView {
            start,
            end: start + 1,
            ..VIEW
        };
        assert_eq!(thumb(sliver(0), 64.0), (0.0, MIN_THUMB));
        assert_eq!(thumb(sliver(999), 64.0), (64.0 - MIN_THUMB, MIN_THUMB));
    }

    #[test]
    fn strip_position_bar_names_the_column_and_the_range() {
        assert_eq!(
            text(StripView {
                start: 165,
                end: 834,
                ..VIEW
            }),
            "Column 2 of 4, showing 17–83% of the strip"
        );
        let unfocused = StripView {
            focused: None,
            ..VIEW
        };
        assert_eq!(text(unfocused), "4 columns, showing 25–75% of the strip");
    }
}
