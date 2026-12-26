//! A notification card expanding and collapsing, as `Message.expand` and
//! `unexpand` do (`messageList.js:643-695` at gnome-shell 51.0): over
//! `MessageTray.ANIMATION_TIME` the body's height and the action area ease
//! out quad and the expand button turns over. The button's ease names no
//! mode, so it has Clutter's default, ease-out cubic.
//!
//! The height is motion, so Reduced Motion lands the card at once, as it
//! does a notification group (`group_animation.rs`); so do animations off.
use crate::transient::{ease_out_cubic, ease_out_quad, lerp, Frame, MotionBin, Player, BANNER_MS};
use gtk::prelude::*;
use gtk4 as gtk;
use std::cell::Cell;
use std::rc::Rc;

/// `LabelExpanderLayout`: an expanded body shows up to six lines.
pub const EXPANDED_LINES: i32 = 6;

/// What a card draws: how far the body is between one line and its
/// expanded height, the action area's vertical scale, and the button's
/// angle in degrees.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CardFrame {
    pub expansion: f64,
    pub actions: f64,
    pub angle: f64,
}

impl CardFrame {
    pub fn rest(expanded: bool) -> Self {
        let open = if expanded { 1.0 } else { 0.0 };
        Self {
            expansion: open,
            actions: open,
            angle: 180.0 * open,
        }
    }
}

/// The card `t` of the way from the drawn frame `from` to expanded or
/// collapsed.
pub fn frame(from: CardFrame, expanded: bool, t: f64) -> CardFrame {
    let to = CardFrame::rest(expanded);
    let size = ease_out_quad(t);
    CardFrame {
        expansion: lerp(from.expansion, to.expansion, size),
        actions: lerp(from.actions, to.actions, size),
        angle: lerp(from.angle, to.angle, ease_out_cubic(t)),
    }
}

/// The body's height, in whole pixels rounded down as
/// `LabelExpanderLayout` gives it.
pub fn body_height(one_line: i32, expanded: i32, expansion: f64) -> i32 {
    lerp(f64::from(one_line), f64::from(expanded), expansion).floor() as i32
}

/// The body label of a card and the bin that clips it to its height.
type Body = (glib::WeakRef<gtk::Label>, glib::WeakRef<MotionBin>);

/// Drives one card's body, action area and button.
pub struct CardExpansion {
    body: Option<Body>,
    actions: Option<glib::WeakRef<MotionBin>>,
    arrow: glib::WeakRef<MotionBin>,
    drawn: Rc<Cell<CardFrame>>,
    player: Player,
}

/// The height of `label` at `width` with `lines` lines.
fn height_with(label: &gtk::Label, lines: i32, width: i32) -> i32 {
    label.set_lines(lines);
    label.measure(gtk::Orientation::Vertical, width).1
}

impl CardExpansion {
    /// A collapsed card: `body` in its clipping bin, `actions` in theirs,
    /// and the button's icon in `arrow`.
    pub fn new(
        body: Option<(&gtk::Label, &MotionBin)>,
        actions: Option<&MotionBin>,
        arrow: &MotionBin,
    ) -> Self {
        if let Some(actions) = actions {
            actions.set_visible(false);
        }
        Self {
            body: body.map(|(label, bin)| (label.downgrade(), bin.downgrade())),
            actions: actions.map(|bin| bin.downgrade()),
            arrow: arrow.downgrade(),
            drawn: Rc::new(Cell::new(CardFrame::rest(false))),
            player: Player::new("card-expand"),
        }
    }

    /// Expand or collapse from what is drawn now, over [`BANNER_MS`] when
    /// `animate` and the card is on screen. A shrinking body keeps its
    /// expanded lines until it ends. `done` runs once the card rests; a
    /// reversal drops it.
    pub fn set(&self, expanded: bool, animate: bool, done: impl FnOnce() + 'static) {
        self.player.stop();
        let body = self
            .body
            .as_ref()
            .and_then(|(label, bin)| Some((label.upgrade()?, bin.upgrade()?)));
        let actions = self.actions.as_ref().and_then(|bin| bin.upgrade());
        let Some(arrow) = self.arrow.upgrade() else {
            return;
        };
        let from = self.drawn.get();
        let width = body.as_ref().map(|(_, bin)| bin.width());
        let run =
            animate && crate::transient::motion_allowed() && arrow.is_mapped() && width != Some(0);
        // The one-line and expanded heights the body eases between.
        let heights = body.as_ref().filter(|_| run).map(|(label, bin)| {
            let one = height_with(label, 1, bin.width());
            (one, height_with(label, EXPANDED_LINES, bin.width()))
        });
        if expanded {
            if let Some(actions) = &actions {
                actions.set_visible(true);
            }
        }
        let drawn = self.drawn.clone();
        let (body_bin, actions_bin, turned) = (
            body.as_ref().map(|(_, bin)| bin.downgrade()),
            actions.as_ref().map(|bin| bin.downgrade()),
            arrow.downgrade(),
        );
        let apply = move |f: CardFrame| {
            drawn.set(f);
            if let Some(bin) = body_bin.as_ref().and_then(|b| b.upgrade()) {
                let extent = match heights {
                    Some((one, full)) if full > 0 => {
                        f64::from(body_height(one, full, f.expansion)) / f64::from(full)
                    }
                    _ => 1.0,
                };
                bin.set_frame(Frame {
                    extent,
                    ..Frame::REST
                });
            }
            if let Some(bin) = actions_bin.as_ref().and_then(|b| b.upgrade()) {
                bin.set_unfold(f.actions);
            }
            if let Some(arrow) = turned.upgrade() {
                arrow.set_rotation(f.angle, (0.5, 0.5));
            }
        };
        let apply = Rc::new(apply);
        let land = {
            let apply = apply.clone();
            let label = body.as_ref().map(|(label, _)| label.downgrade());
            let actions = actions.as_ref().map(|bin| bin.downgrade());
            move || {
                if let Some(label) = label.and_then(|l| l.upgrade()) {
                    label.set_lines(if expanded { EXPANDED_LINES } else { 1 });
                }
                // At rest the bin takes the label's own height.
                apply(CardFrame::rest(expanded));
                if let Some((_, bin)) = body {
                    bin.set_frame(Frame::REST);
                }
                if let Some(actions) = actions.and_then(|a| a.upgrade()) {
                    actions.set_visible(expanded);
                }
                done();
            }
        };
        if run {
            self.player.play(
                &arrow,
                BANNER_MS,
                move |t| {
                    // Reduced Motion turned on mid-way snaps it too.
                    let t = if crate::transient::motion_allowed() {
                        t
                    } else {
                        1.0
                    };
                    apply(frame(from, expanded, t));
                },
                land,
            );
        } else {
            land();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::transient::progress;

    fn near(a: f64, b: f64) {
        assert!((a - b).abs() < 1e-9, "{a} != {b}");
    }

    #[test]
    fn a_card_expands_and_collapses_over_200_ms() {
        let (shut, open) = (CardFrame::rest(false), CardFrame::rest(true));
        assert_eq!(BANNER_MS, 200.0);
        assert_eq!(frame(shut, true, 0.0), shut);
        assert_eq!(frame(shut, true, 1.0), open);
        assert_eq!(frame(open, false, 1.0), shut);
        // Height and actions ease out quad, the button ease out cubic.
        let half = frame(shut, true, 0.5);
        near(half.expansion, 0.75);
        near(half.actions, 0.75);
        near(half.angle, 180.0 * 0.875);
        let half = frame(open, false, 0.5);
        near(half.expansion, 0.25);
        near(half.actions, 0.25);
        near(half.angle, 180.0 * 0.125);
        assert_eq!(body_height(20, 120, 0.0), 20);
        assert_eq!(body_height(20, 120, half.expansion), 45);
        assert_eq!(body_height(20, 120, 1.0), 120);
        assert_eq!(body_height(20, 25, 0.5), 22, "whole pixels, rounded down");
    }

    /// The card gnome-shell 51.2 expanded and collapsed
    /// (`tests/gnome-reference/message-motion.js`), at each sampled time.
    #[test]
    fn a_card_expands_and_collapses_as_in_the_gnome_51_capture() {
        let reference: serde_json::Value = serde_json::from_str(include_str!(
            "../../../tests/gnome-reference/message-motion-reference.json"
        ))
        .unwrap();
        for (name, expanded) in [("card-expand", true), ("card-collapse", false)] {
            let family = &reference["families"][name];
            let eased: Vec<_> = family["transitions"]
                .as_array()
                .unwrap()
                .iter()
                .map(|t| {
                    assert_eq!(t["duration_ms"], BANNER_MS, "{name}: {t}");
                    assert_eq!(t["delay_ms"], 0, "{name}: {t}");
                    (
                        t["actor"].as_str().unwrap(),
                        t["property"].as_str().unwrap(),
                        t["mode"].as_str().unwrap(),
                    )
                })
                .collect();
            assert_eq!(
                eased,
                [
                    ("body", "@layout.expansion", "EASE_OUT_QUAD"),
                    ("action", "scale-y", "EASE_OUT_QUAD"),
                    ("button", "rotation-angle-z", "EASE_OUT_CUBIC"),
                ],
                "{name}"
            );
            let samples = family["samples"].as_array().unwrap();
            let times: Vec<_> = samples
                .iter()
                .map(|s| s["t_ms"].as_f64().unwrap())
                .collect();
            assert_eq!(times, [0.0, 50.0, 100.0, 150.0, 200.0], "{name}");
            let height = |s: &serde_json::Value, actor: &str| s[actor]["size"][1].as_f64().unwrap();
            let (shut, open) = if expanded {
                (&samples[0], &samples[4])
            } else {
                (&samples[4], &samples[0])
            };
            let one_line = height(shut, "body") as i32;
            let full = height(open, "body") as i32;
            // GNOME's action area keeps its padding at scale 0 (the card
            // is that much taller as soon as it shows): only the rest of
            // its height eases, as the whole of Tuna's does.
            let padding = height(shut, "action");
            let area = height(open, "action") - padding;
            for (sample, ms) in samples.iter().zip(times) {
                let near = |what: &str, tuna: f64, gnome: f64, tolerance: f64| {
                    assert!(
                        (tuna - gnome).abs() <= tolerance,
                        "{name} at {ms} ms: {what} {tuna}, GNOME {gnome}"
                    );
                };
                let t = progress(ms, BANNER_MS, true);
                let f = frame(CardFrame::rest(!expanded), expanded, t);
                let body = body_height(one_line, full, f.expansion);
                near("body", f64::from(body), height(sample, "body"), 0.0);
                let scale = |axis: usize| sample["action"]["scale"][axis].as_f64().unwrap();
                near("actions x", 1.0, scale(0), 0.0);
                near("actions y", f.actions, scale(1), 0.001);
                let turned = sample["button"]["rotation"].as_f64().unwrap();
                near("angle", f.angle, turned, 0.001);
                // Whole pixels: `set_unfold` rounds the area's share up,
                // GNOME down.
                let share = (area * f.actions - 1e-6).ceil();
                near(
                    "actions height",
                    share,
                    height(sample, "action") - padding,
                    1.0,
                );
                let card = height(shut, "card") + f64::from(body - one_line) + share;
                near("card", card, height(sample, "card"), 1.0);
                assert_eq!(sample["card"]["opacity"], 255, "{name} at {ms} ms");
            }
        }
    }

    #[test]
    fn a_reversed_card_starts_from_its_drawn_frame() {
        let drawn = frame(CardFrame::rest(false), true, 0.25);
        assert_eq!(frame(drawn, false, 0.0), drawn);
        assert_eq!(frame(drawn, false, 1.0), CardFrame::rest(false));
        let back = frame(drawn, false, 0.5);
        near(back.expansion, drawn.expansion * 0.25);
        near(back.angle, drawn.angle * 0.125);
    }

    #[test]
    fn a_card_lands_at_once_with_animations_off() {
        let t = progress(0.0, BANNER_MS, false);
        assert_eq!(
            frame(CardFrame::rest(false), true, t),
            CardFrame::rest(true)
        );
    }
}
