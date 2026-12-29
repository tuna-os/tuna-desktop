//! The user's own order of the quick settings toggles, and which of them they hid
//! (`org.tuna.shell.quick-settings` `layout` and `hidden`).

/// Every id in `registered` that isn't hidden: the configured ones in their order, then the rest.
pub fn quick_settings_order(
    registered: &[String],
    configured: &[String],
    hidden: &[String],
) -> Vec<String> {
    let mut ordered = Vec::with_capacity(registered.len());
    for id in configured.iter().chain(registered) {
        if registered.contains(id) && !ordered.contains(id) {
            ordered.push(id.clone());
        }
    }
    ordered
        .into_iter()
        .filter(|id| !hidden.contains(id))
        .collect()
}

/// The toggle ids the grid shows, in order. The stored layout and hidden
/// set apply only while editing is on; off is GNOME 51's fixed grid, and
/// leaves the stored values for the next time it is on.
pub fn quick_settings_grid_ids(
    registered: &[String],
    editable: bool,
    layout: &[String],
    hidden: &[String],
) -> Vec<String> {
    if !editable {
        return registered.to_vec();
    }
    quick_settings_order(registered, layout, hidden)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QsMove {
    Earlier,
    Later,
}

fn stored_order(registered: &[String], stored: &[String]) -> Vec<String> {
    let mut order: Vec<String> = Vec::with_capacity(stored.len() + registered.len());
    for id in stored.iter().chain(registered) {
        if !order.contains(id) {
            order.push(id.clone());
        }
    }
    order
}

fn visible_in(order: &[String], registered: &[String], hidden: &[String]) -> Vec<String> {
    order
        .iter()
        .filter(|id| registered.contains(id) && !hidden.contains(id))
        .cloned()
        .collect()
}

/// The stored order after moving `id` one place among the toggles the grid
/// shows. Ids not registered now (an extension's while it is off) and hidden
/// toggles keep their positions. `None` when `id` is not shown or is already
/// first or last.
pub fn quick_settings_move(
    registered: &[String],
    stored: &[String],
    hidden: &[String],
    id: &str,
    direction: QsMove,
) -> Option<Vec<String>> {
    let mut order = stored_order(registered, stored);
    let shown = visible_in(&order, registered, hidden);
    let at = shown.iter().position(|other| other == id)?;
    let neighbour = match direction {
        QsMove::Earlier => at.checked_sub(1)?,
        QsMove::Later => (at + 1 < shown.len()).then_some(at + 1)?,
    };
    let position = |id: &str| order.iter().position(|other| other == id);
    let (a, b) = (position(id)?, position(&shown[neighbour])?);
    order.swap(a, b);
    Some(order)
}

/// The stored order after dropping `id` so that `slot` toggles of the grid
/// come before it (not counting `id` itself). `None` when that is where it is.
pub fn quick_settings_drop(
    registered: &[String],
    stored: &[String],
    hidden: &[String],
    id: &str,
    slot: usize,
) -> Option<Vec<String>> {
    let before = stored_order(registered, stored);
    let mut order = before.clone();
    order.retain(|other| other != id);
    let others = visible_in(&order, registered, hidden);
    let at = match others.get(slot) {
        Some(next) => order.iter().position(|other| other == next)?,
        None => others
            .last()
            .and_then(|last| order.iter().position(|other| other == last))
            .map_or(order.len(), |last| last + 1),
    };
    order.insert(at, id.to_owned());
    (order != before).then_some(order)
}

/// `shown` as the grid draws it while `id` is held: out of its place, and
/// before the toggle now at `slot` unless it is over the hidden tray.
pub fn quick_settings_held(
    shown: Vec<String>,
    id: &str,
    slot: usize,
    over_tray: bool,
) -> Vec<String> {
    let mut ids = shown;
    ids.retain(|other| other != id);
    if !over_tray {
        ids.insert(slot.min(ids.len()), id.to_owned());
    }
    ids
}

/// `hidden` with `id` added or removed.
pub fn quick_settings_hide(hidden: &[String], id: &str, hide: bool) -> Vec<String> {
    let mut hidden: Vec<String> = hidden
        .iter()
        .filter(|other| *other != id)
        .cloned()
        .collect();
    if hide {
        hidden.push(id.to_owned());
    }
    hidden
}

/// Whether a press in the panel picks a toggle up, and so takes the pointer
/// from the widget under it. `travelled` is how far a drag has gone, or
/// `None` for a press and hold.
pub fn quick_settings_picks_up(
    armed: bool,
    toggle_pressed: bool,
    held: bool,
    travelled: Option<f64>,
    drag_distance: f64,
) -> bool {
    armed && toggle_pressed && !held && travelled.is_none_or(|distance| distance >= drag_distance)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn configured_layout_reorders_known_items_and_appends_unknown_items() {
        let registered = [
            "wifi",
            "night-light",
            "dark-style",
            "extension:example:toggle",
        ]
        .map(str::to_owned);
        let configured = ["dark-style", "wifi", "removed-item"].map(str::to_owned);
        let hidden = ["night-light"].map(str::to_owned);

        assert_eq!(
            quick_settings_order(&registered, &configured, &hidden),
            ["dark-style", "wifi", "extension:example:toggle"]
        );
    }

    #[test]
    fn stored_layout_applies_only_while_editable() {
        let registered = [
            "wifi".to_owned(),
            "night-light".to_owned(),
            "dark-style".to_owned(),
            "extension:org.example.Two:first".to_owned(),
            "extension:org.example.Two:second".to_owned(),
        ];
        let layout = ["dark-style", "wifi", "removed-item"].map(str::to_owned);
        let hidden = ["night-light"].map(str::to_owned);

        assert_eq!(
            quick_settings_grid_ids(&registered, false, &layout, &hidden),
            registered,
            "editing off is the fixed grid"
        );
        assert_eq!(
            quick_settings_grid_ids(&registered, true, &layout, &hidden),
            [
                "dark-style",
                "wifi",
                "extension:org.example.Two:first",
                "extension:org.example.Two:second",
            ],
            "unlisted toggles append, and both of one extension's survive"
        );
    }

    fn ids(ids: &[&str]) -> Vec<String> {
        ids.iter().map(|id| (*id).to_owned()).collect()
    }

    #[test]
    fn a_move_swaps_with_the_next_shown_toggle() {
        let registered = ids(&["a", "b", "c", "d"]);
        let hidden = ids(&["b"]);
        let later = quick_settings_move(&registered, &[], &hidden, "a", QsMove::Later).unwrap();
        assert_eq!(later, ["c", "b", "a", "d"]);
        let earlier = quick_settings_move(&registered, &later, &hidden, "a", QsMove::Earlier);
        assert_eq!(earlier.unwrap(), ["a", "b", "c", "d"]);
    }

    #[test]
    fn a_move_keeps_an_absent_toggles_place() {
        let registered = ids(&["wifi", "bluetooth"]);
        let stored = ids(&["ext", "wifi", "bluetooth"]);
        let saved =
            quick_settings_move(&registered, &stored, &[], "bluetooth", QsMove::Earlier).unwrap();
        assert_eq!(saved, ["ext", "bluetooth", "wifi"]);
        let back = ids(&["ext", "wifi", "bluetooth"]);
        assert_eq!(
            quick_settings_order(&back, &saved, &[]),
            ["ext", "bluetooth", "wifi"]
        );
    }

    #[test]
    fn a_move_past_either_end_changes_nothing() {
        let registered = ids(&["a", "b", "c"]);
        for (id, direction) in [
            ("a", QsMove::Earlier),
            ("c", QsMove::Later),
            ("absent", QsMove::Later),
        ] {
            assert_eq!(
                quick_settings_move(&registered, &[], &[], id, direction),
                None
            );
        }
        let hidden = ids(&["b"]);
        assert_eq!(
            quick_settings_move(&registered, &[], &hidden, "b", QsMove::Later),
            None
        );
    }

    #[test]
    fn a_drop_puts_the_toggle_before_the_slot() {
        let registered = ids(&["a", "b", "c", "d"]);
        let drop = |stored: &[&str], id, slot| {
            quick_settings_drop(&registered, &ids(stored), &[], id, slot)
        };
        assert_eq!(drop(&[], "a", 2).unwrap(), ["b", "c", "a", "d"]);
        assert_eq!(drop(&[], "d", 0).unwrap(), ["d", "a", "b", "c"]);
        assert_eq!(drop(&[], "a", 3).unwrap(), ["b", "c", "d", "a"]);
        assert_eq!(drop(&[], "b", 1), None);
    }

    #[test]
    fn a_drop_keeps_hidden_and_absent_toggles_in_place() {
        let registered = ids(&["a", "b", "c"]);
        let stored = ids(&["a", "gone", "b", "c"]);
        let hidden = ids(&["b"]);
        let dropped = quick_settings_drop(&registered, &stored, &hidden, "a", 1).unwrap();
        assert_eq!(dropped, ["gone", "b", "c", "a"]);
        assert_eq!(
            quick_settings_order(&registered, &dropped, &hidden),
            ["c", "a"]
        );
    }

    #[test]
    fn a_held_toggle_sits_at_the_slot_or_leaves_over_the_tray() {
        let shown = ids(&["a", "b", "c"]);
        assert_eq!(
            quick_settings_held(shown.clone(), "a", 2, false),
            ["b", "c", "a"]
        );
        assert_eq!(
            quick_settings_held(shown.clone(), "d", 9, false),
            ["a", "b", "c", "d"]
        );
        assert_eq!(quick_settings_held(shown, "b", 0, true), ["a", "c"]);
    }

    #[test]
    fn hiding_adds_once_and_showing_removes() {
        let hidden = quick_settings_hide(&ids(&["a"]), "b", true);
        assert_eq!(quick_settings_hide(&hidden, "b", true), ["a", "b"]);
        assert_eq!(quick_settings_hide(&hidden, "a", false), ["b"]);
    }

    #[test]
    fn editing_off_never_picks_up() {
        for travelled in [None, Some(8.0), Some(200.0)] {
            assert!(!quick_settings_picks_up(false, true, false, travelled, 8.0));
        }
    }

    #[test]
    fn a_press_with_no_toggle_under_it_never_picks_up() {
        for travelled in [None, Some(8.0), Some(200.0)] {
            assert!(!quick_settings_picks_up(true, false, false, travelled, 8.0));
        }
    }

    #[test]
    fn a_toggle_is_picked_up_at_the_drag_distance_or_by_holding() {
        let picks_up = |travelled| quick_settings_picks_up(true, true, false, travelled, 8.0);
        assert!(!picks_up(Some(7.9)));
        assert!(picks_up(Some(8.0)));
        assert!(picks_up(None));
    }

    #[test]
    fn something_held_is_not_picked_up_again() {
        for travelled in [None, Some(200.0)] {
            assert!(!quick_settings_picks_up(true, true, true, travelled, 8.0));
        }
    }
}
