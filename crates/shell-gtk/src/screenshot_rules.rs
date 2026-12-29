//! What the screenshot UI ([`crate::screenshot_ui`]) selects with the pointer,
//! names its files and reads of the compositor's answers. No GTK in here.

use gio::glib;

use crate::screenshot_selection::Rect;

/// `.screenshot-ui-area-selector-handle`: 24px.
pub const HANDLE: f64 = 24.0;
/// What a press at a point grabs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Grab {
    /// A corner handle: 0 top-left, 1 top-right, 2 bottom-left, 3 bottom-right.
    Corner(u8),
    /// Inside the selection: move it.
    Move,
    /// Elsewhere: draw a new one.
    New,
}

/// What a press at (`x`, `y`) grabs on `sel`.
pub fn hit(sel: &Rect, x: f64, y: f64) -> Grab {
    let corners = [
        (sel.x, sel.y),
        (sel.x + sel.w, sel.y),
        (sel.x, sel.y + sel.h),
        (sel.x + sel.w, sel.y + sel.h),
    ];
    for (i, (cx, cy)) in corners.iter().enumerate() {
        if (x - cx).hypot(y - cy) <= HANDLE / 2.0 + 4.0 {
            return Grab::Corner(i as u8);
        }
    }
    if x >= sel.x && x <= sel.x + sel.w && y >= sel.y && y <= sel.y + sel.h {
        Grab::Move
    } else {
        Grab::New
    }
}

/// The selection after dragging `grab` from `start` (the selection
/// then), pressed at `press` and moved by `delta`, kept on a `screen`
/// sized output.
pub fn drag(
    grab: Grab,
    start: Rect,
    (px, py): (f64, f64),
    (dx, dy): (f64, f64),
    (width, height): (f64, f64),
) -> Rect {
    let span = |a: f64, b: f64| (a.min(b), (a - b).abs());
    match grab {
        Grab::Move => Rect {
            x: (start.x + dx).clamp(0.0, (width - start.w).max(0.0)),
            y: (start.y + dy).clamp(0.0, (height - start.h).max(0.0)),
            ..start
        },
        Grab::New => {
            let (x, w) = span(px, (px + dx).clamp(0.0, width));
            let (y, h) = span(py, (py + dy).clamp(0.0, height));
            Rect { x, y, w, h }
        }
        Grab::Corner(c) => {
            // The opposite corner stays put.
            let (fx, fy) = (
                if c % 2 == 0 {
                    start.x + start.w
                } else {
                    start.x
                },
                if c < 2 { start.y + start.h } else { start.y },
            );
            let (mx, my) = (
                if c % 2 == 0 {
                    start.x
                } else {
                    start.x + start.w
                },
                if c < 2 { start.y } else { start.y + start.h },
            );
            let (x, w) = span(fx, (mx + dx).clamp(0.0, width));
            let (y, h) = span(fy, (my + dy).clamp(0.0, height));
            Rect { x, y, w, h }
        }
    }
}

/// GNOME's file name: `Screenshot From 2026-10-02 03-18-00.png`.
pub fn file_name(now: &jiff::civil::DateTime) -> String {
    format!("Screenshot From {}.png", now.strftime("%Y-%m-%d %H-%M-%S"))
}

/// One window as the compositor's `ScreenshotWindows` answers it.
#[derive(Debug, Clone, PartialEq)]
pub struct ShotWindow {
    pub id: u64,
    pub title: String,
    pub focused: bool,
    /// Its slot in the selector: logical pixels local to `output`.
    pub slot: Rect,
    /// The connector of the monitor whose selector it is in.
    pub output: String,
    pub path: String,
}

/// The type of a `ScreenshotWindows` reply.
pub const WINDOWS_REPLY: &str = "(a(tsbiiiiss))";

/// Unpack a `ScreenshotWindows` reply, [`WINDOWS_REPLY`].
pub fn parse_windows(reply: &glib::Variant) -> Vec<ShotWindow> {
    let Some(list) = reply.try_child_value(0) else {
        return Vec::new();
    };
    list.iter()
        .filter_map(|w| w.get::<(u64, String, bool, i32, i32, i32, i32, String, String)>())
        .map(
            |(id, title, focused, x, y, w, h, output, path)| ShotWindow {
                id,
                title,
                focused,
                slot: Rect {
                    x: f64::from(x),
                    y: f64::from(y),
                    w: f64::from(w),
                    h: f64::from(h),
                },
                output,
                path,
            },
        )
        .collect()
}

/// Which window starts selected: the focused one, and none when no window
/// in the selector is focused (GNOME's `UIWindowSelector.capture()` checks
/// only the window that `has_focus()`).
pub fn initially_selected(focused: &[bool]) -> Option<usize> {
    focused.iter().position(|&f| f)
}

/// What Capture takes in Window mode.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum WindowCapture {
    /// The checked window of the selector.
    Window(usize),
    /// Nothing: there are windows and none is checked.
    Nothing,
    /// There is no selector: the compositor could not picture the windows.
    Fallback,
}

/// What Capture takes, given which of the selector's windows are checked
/// (GNOME's `_saveScreenshot` saves nothing with none checked).
pub fn window_capture(checked: &[bool]) -> WindowCapture {
    match checked.iter().position(|&c| c) {
        Some(window) => WindowCapture::Window(window),
        None if checked.is_empty() => WindowCapture::Fallback,
        None => WindowCapture::Nothing,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::screenshot_selection::initial_selection;
    use gio::prelude::*;

    #[test]
    fn the_first_selection_is_a_centred_quarter() {
        assert_eq!(
            initial_selection(1280.0, 800.0),
            Rect {
                x: 480.0,
                y: 300.0,
                w: 320.0,
                h: 200.0
            }
        );
    }

    #[test]
    fn drags_move_resize_and_draw() {
        let sel = initial_selection(1280.0, 800.0);
        assert_eq!(hit(&sel, 480.0, 300.0), Grab::Corner(0));
        assert_eq!(hit(&sel, 800.0, 500.0), Grab::Corner(3));
        assert_eq!(hit(&sel, 640.0, 400.0), Grab::Move);
        assert_eq!(hit(&sel, 100.0, 100.0), Grab::New);
        let moved = drag(
            Grab::Move,
            sel,
            (640.0, 400.0),
            (10.0, -20.0),
            (1280.0, 800.0),
        );
        assert_eq!((moved.x, moved.y, moved.w), (490.0, 280.0, 320.0));
        // Pulling the bottom-right corner past the top-left flips it.
        let flipped = drag(
            Grab::Corner(3),
            sel,
            (800.0, 500.0),
            (-400.0, -300.0),
            (1280.0, 800.0),
        );
        assert_eq!(
            flipped,
            Rect {
                x: 400.0,
                y: 200.0,
                w: 80.0,
                h: 100.0
            }
        );
        let drawn = drag(
            Grab::New,
            sel,
            (100.0, 100.0),
            (50.0, 40.0),
            (1280.0, 800.0),
        );
        assert_eq!(
            drawn,
            Rect {
                x: 100.0,
                y: 100.0,
                w: 50.0,
                h: 40.0
            }
        );
        // Moves stay on the screen.
        let edge = drag(
            Grab::Move,
            sel,
            (640.0, 400.0),
            (2000.0, 0.0),
            (1280.0, 800.0),
        );
        assert_eq!(edge.x, 960.0);
    }

    #[test]
    fn files_are_named_like_gnome() {
        let t = jiff::civil::date(2026, 10, 2).at(3, 18, 0, 0);
        assert_eq!(file_name(&t), "Screenshot From 2026-10-02 03-18-00.png");
    }

    #[test]
    fn the_window_selector_reads_the_compositors_answer() {
        let windows = vec![
            (
                3u64,
                "Alpha".to_owned(),
                false,
                100i32,
                120i32,
                400i32,
                300i32,
                "DP-1".to_owned(),
                "/run/a.png".to_owned(),
            ),
            (
                5u64,
                "Beta".to_owned(),
                true,
                520,
                120,
                400,
                300,
                "HDMI-1".to_owned(),
                "/run/b.png".to_owned(),
            ),
        ];
        let reply = (windows,).to_variant();
        assert_eq!(reply.type_().as_str(), "(a(tsbiiiiss))");
        let parsed = parse_windows(&reply);
        assert_eq!(parsed.len(), 2);
        assert_eq!(parsed[1].title, "Beta");
        assert_eq!(
            parsed[1].slot,
            Rect {
                x: 520.0,
                y: 120.0,
                w: 400.0,
                h: 300.0
            }
        );
        // Each window names the monitor its slot is on.
        assert_eq!(parsed[0].output, "DP-1");
        assert_eq!(parsed[1].output, "HDMI-1");
        assert_eq!(parsed[1].path, "/run/b.png");
    }

    #[test]
    fn only_the_focused_window_starts_selected() {
        assert_eq!(initially_selected(&[false, true]), Some(1));
        assert_eq!(initially_selected(&[false, false]), None);
        assert_eq!(initially_selected(&[]), None);
    }

    #[test]
    fn window_capture_saves_the_checked_window_nothing_or_falls_back() {
        assert_eq!(window_capture(&[false, true]), WindowCapture::Window(1));
        assert_eq!(window_capture(&[false, false]), WindowCapture::Nothing);
        assert_eq!(window_capture(&[]), WindowCapture::Fallback);
    }
}
