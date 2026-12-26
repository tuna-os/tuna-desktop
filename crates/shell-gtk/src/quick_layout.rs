//! The user's own order of the quick settings toggles, and which of them they hid
//! (`org.tuna.shell.quick-settings` `layout` and `hidden`).

/// The editor's groups, each under its heading, in order.
pub const QS_CATEGORIES: [&str; 5] = [
    "Connectivity",
    "Device",
    "Personalization",
    "Privacy",
    "Accessibility",
];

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

/// The editor's two reorder buttons.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QsMove {
    Up,
    Down,
}

/// The full stored order after moving toggle `id` one place within its
/// editor group: it trades places with the nearest registered toggle of
/// its own category, and every other id keeps its position, including
/// stored ids not registered now (an extension's while it is off). `None`
/// when `id` is already first or last in its group.
pub fn quick_settings_move(
    registered: &[(String, &str)],
    stored: &[String],
    id: &str,
    direction: QsMove,
) -> Option<Vec<String>> {
    let category = |id: &str| {
        registered
            .iter()
            .find(|(other, _)| other == id)
            .map(|(_, category)| *category)
    };
    let moved = category(id)?;
    let mut order: Vec<String> = Vec::with_capacity(stored.len() + registered.len());
    for id in stored.iter().chain(registered.iter().map(|(id, _)| id)) {
        if !order.contains(id) {
            order.push(id.clone());
        }
    }
    let index = order.iter().position(|other| other == id)?;
    let same_group = |other: &usize| category(&order[*other]) == Some(moved);
    let neighbour = match direction {
        QsMove::Up => (0..index).rev().find(same_group),
        QsMove::Down => (index + 1..order.len()).find(same_group),
    }?;
    order.swap(index, neighbour);
    Some(order)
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

    /// Toggles whose categories interleave, as the shipped ones do.
    fn interleaved() -> Vec<(String, &'static str)> {
        [
            ("wifi", "Connectivity"),
            ("bluetooth", "Connectivity"),
            ("printers", "Device"),
            ("mobile-network", "Connectivity"),
            ("ext", "Personalization"),
        ]
        .map(|(id, category)| (id.to_owned(), category))
        .to_vec()
    }

    #[test]
    fn a_move_steps_over_other_categories() {
        let toggles = interleaved();
        let down = quick_settings_move(&toggles, &[], "bluetooth", QsMove::Down).unwrap();
        assert_eq!(
            down,
            ["wifi", "mobile-network", "printers", "bluetooth", "ext"]
        );
        let up = quick_settings_move(&toggles, &down, "bluetooth", QsMove::Up).unwrap();
        assert_eq!(
            up,
            ["wifi", "bluetooth", "printers", "mobile-network", "ext"]
        );
    }

    #[test]
    fn a_move_keeps_an_absent_toggles_place() {
        let mut toggles = interleaved();
        let ext = toggles.pop().unwrap();
        let stored = ["ext", "wifi", "bluetooth", "printers", "mobile-network"].map(str::to_owned);
        let saved = quick_settings_move(&toggles, &stored, "bluetooth", QsMove::Up).unwrap();
        assert_eq!(
            saved,
            ["ext", "bluetooth", "wifi", "printers", "mobile-network"]
        );
        toggles.push(ext);
        let registered: Vec<_> = toggles.into_iter().map(|(id, _)| id).collect();
        assert_eq!(quick_settings_order(&registered, &saved, &[]), saved);
    }

    #[test]
    fn a_move_past_the_end_of_a_category_changes_nothing() {
        let toggles = interleaved();
        for (id, direction) in [
            ("wifi", QsMove::Up),
            ("mobile-network", QsMove::Down),
            ("printers", QsMove::Up),
            ("printers", QsMove::Down),
            ("absent", QsMove::Down),
        ] {
            assert_eq!(quick_settings_move(&toggles, &[], id, direction), None);
        }
    }
}
