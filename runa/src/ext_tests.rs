use super::*;
use tuna_extension::protocol::{IconTone, MenuItem};
use tuna_extension::tray::TrayIdentity;

fn model() -> Rc<Model> {
    Model::new(Box::new(|| ()), Box::new(|| ()), Box::new(|_| ()))
}

pub fn indicator(area: IndicatorArea, icon: &str, label: &str) -> Contribution {
    Contribution::Indicator {
        icon: icon.into(),
        label: label.into(),
        tooltip: "Hint".into(),
        area,
        tone: Default::default(),
    }
}

pub fn panel_menu(placement: Option<(PanelBox, u32)>, items: Vec<MenuItem>) -> Contribution {
    Contribution::PanelMenu {
        icon: "a-symbolic".into(),
        label: String::new(),
        tooltip: "Commands".into(),
        items,
        placement: placement.map(|(panel_box, position)| PanelPlacement {
            panel_box,
            position,
        }),
        tone: Default::default(),
    }
}

pub fn toggle(title: &str, active: bool, items: Vec<MenuItem>) -> Contribution {
    Contribution::Toggle {
        title: title.into(),
        subtitle: "Connected".into(),
        icon: "a-symbolic".into(),
        active,
        menu_title: String::new(),
        items,
        tone: Default::default(),
    }
}

/// What the surfaces get when these are drawn, all by the extension `a`.
pub fn drawn(all: Vec<(&str, Contribution)>) -> Same<Shown> {
    let model = model();
    for (key, contribution) in all {
        Draws(model.clone()).draw("a", key, contribution);
    }
    let items = model.items.borrow().clone();
    Same::new(Shown { items, power: None })
}

/// Runs `test` with a host without a process, a bus or settings, in a main context of its own.
fn hosted(test: impl FnOnce(Rc<Extensions>)) {
    let context = glib::MainContext::new();
    let test = || {
        let host = host::Core::new(None, None);
        test(Extensions::over(host, model()));
    };
    context.with_thread_default(test).unwrap();
}

fn keys(model: &Model) -> Vec<(u64, String)> {
    let items = model.items.borrow();
    items.iter().map(|i| (i.n, i.key.clone())).collect()
}

#[test]
fn an_item_stays_itself_until_it_becomes_something_else() {
    let model = model();
    let draws = Draws(model.clone());
    draws.draw("a", "one", panel_menu(None, vec![]));
    draws.draw("a", "two", toggle("T", false, vec![]));
    let before = keys(&model);
    draws.draw(
        "a",
        "one",
        panel_menu(None, vec![MenuItem::action("x", "X")]),
    );
    assert_eq!(keys(&model), before);
    // Another place in the bar is another button, which nothing pressed before may reach.
    draws.draw("a", "one", panel_menu(Some((PanelBox::Left, 0)), vec![]));
    let after = keys(&model);
    assert_eq!(after[0], before[1]);
    assert!(after[1].1 == "one" && after[1].0 != before[0].0);
    assert!(model.find(before[0].0).is_none());
    // The same key of another extension is another item.
    draws.draw("b", "one", toggle("T", false, vec![]));
    draws.remove("b", "two");
    assert_eq!(model.items.borrow().len(), 3);
    draws.stopped("a");
    assert_eq!(model.items.borrow().len(), 1);
}

#[test]
fn a_repeated_answer_is_a_new_one() {
    let model = model();
    let draws = Draws(model.clone());
    let turn = || model.items.borrow()[0].turn;
    draws.draw("a", "t", toggle("T", false, vec![]));
    let first = turn();
    draws.draw("a", "t", toggle("T", false, vec![]));
    assert_ne!(turn(), first, "it may have refused what the user did");
}

#[test]
fn menus_go_where_gnome_puts_them() {
    let own: [&[&str]; 3] = [&["activities"], &["clock"], &["rest", "tray", "system"]];
    let shown = drawn(vec![
        ("plain", indicator(IndicatorArea::Panel, "i", "")),
        ("first", panel_menu(Some((PanelBox::Left, 0)), vec![])),
        ("second", panel_menu(Some((PanelBox::Left, 1)), vec![])),
        ("last", panel_menu(Some((PanelBox::Right, 99)), vec![])),
        ("center", panel_menu(Some((PanelBox::Center, 0)), vec![])),
        ("menu", panel_menu(None, vec![])),
        ("status", indicator(IndicatorArea::QuickSettings, "i", "")),
        ("toggle", toggle("T", false, vec![])),
    ]);
    let [left, center, right] = arranged(own, "rest", &shown.items);
    let names = |slots: Vec<Slot>| -> Vec<String> {
        let name = |slot: Slot| match slot {
            Slot::Own(name) => name.to_uppercase(),
            Slot::Item(n) => shown.item(n).unwrap().key.clone(),
        };
        slots.into_iter().map(name).collect()
    };
    assert_eq!(names(left), ["first", "second", "ACTIVITIES"]);
    assert_eq!(names(center), ["center", "CLOCK"]);
    assert_eq!(
        names(right),
        ["plain", "menu", "REST", "TRAY", "SYSTEM", "last"]
    );
}

#[test]
fn a_decoration_takes_the_items_place() {
    let model = model();
    let draws = Draws(model.clone());
    draws.draw("a", "x", toggle("T", false, vec![]));
    let decoration = Contribution::Decoration {
        anchor: Anchor::QuickSettingsPower,
        tone: tuna_extension::decoration::Tone::Accent,
        badge: None,
    };
    draws.draw("a", "x", decoration);
    assert!(model.items.borrow().is_empty());
}

#[test]
fn an_extensions_own_icon_is_drawn_beside_what_it_found() {
    let ours = std::env::temp_dir().join(format!("runa-ext-icon-{}", std::process::id()));
    let status = ours.join("icons/hicolor/scalable/status");
    std::fs::create_dir_all(&status).unwrap();
    std::fs::write(
        status.join("runa-test-symbolic.svg"),
        r#"<svg xmlns="http://www.w3.org/2000/svg" width="16" height="16"><rect width="9" height="9"/></svg>"#,
    )
    .unwrap();
    let has = |name| icon(name, 48, [(ours.clone(), ())]).is_some();
    assert!(has("runa-test-symbolic"));
    assert!(!has("no-such-icon-symbolic"));
    assert!(icon("runa-test-symbolic", 48, [(PathBuf::from("/nowhere"), ())]).is_none());
    std::fs::remove_dir_all(&ours).unwrap();
}

#[test]
fn answers_that_come_too_late_are_not_shown() {
    let model = model();
    let hit = || {
        vec![Hit {
            id: "one".into(),
            name: "One".into(),
            about: None,
            icon: None,
        }]
    };
    let found = |turn, id: &str| model.found(turn, id.into(), "A".into(), None, hit());
    let ask = |turn| {
        let mut search = model.search.borrow_mut();
        search.turn = turn;
        search.asked = vec![("a".into(), "A".into(), String::new())];
        search.found.clear();
    };
    ask(1);
    found(1, "b");
    found(0, "a");
    assert!(model.search.borrow().found.is_empty());
    found(1, "a");
    assert_eq!(model.search.borrow().found.len(), 1);
    // Nothing of one that stopped stays, and what it sent before doesn't come back.
    Draws(model.clone()).search(SearchUpdate::Gone { extension: "a" });
    found(1, "a");
    assert!(model.search.borrow().found.is_empty());
}

#[test]
fn a_host_that_shows_nothing_changes_nothing() {
    hosted(|extensions| {
        let shown = extensions.shown();
        assert!(shown.items.is_empty() && shown.power.is_none());
        assert!(shown == extensions.shown(), "it is the very same");

        let others = Same::new(vec![]);
        assert!(extensions.with(others.clone()) == others);

        // What isn't for an extension stays the shell's.
        let find = || Cmd::Launcher(Do::Find("ts ohio".into()));
        assert_eq!(extensions.take(find()), Some(find()));
        assert_eq!(extensions.take(Cmd::Lock), Some(Cmd::Lock));
        assert_eq!(extensions.take(Cmd::Extension(Does::Press(7, true))), None);
        let result = Do::Result(Program::Extension("a".into()), "one".into());
        let closes = Some(Cmd::CloseOverview);
        assert_eq!(extensions.take(Cmd::Launcher(result)), closes);
    });
}

#[test]
fn programs_an_extension_stands_for_leave_the_tray() {
    hosted(|extensions| {
        let item = |id, name: &str| TrayItem {
            id,
            name: name.into(),
            label: String::new(),
            tooltip: String::new(),
            icon: Same::default(),
            menu: Vec::new(),
            activates: false,
            identity: TrayIdentity {
                id: name.into(),
                title: String::new(),
                processes: vec![name.into()],
            },
        };
        let all = [item(1, "tailscale"), item(2, "chat")];
        assert_eq!(extensions.tray(&all), all);
        let rule = SupersedeRule {
            process: Some("tailscale".into()),
            ..Default::default()
        };
        Draws(extensions.model.clone()).supersede(vec![rule]);
        assert_eq!(extensions.tray(&all), all[1..]);
        Draws(extensions.model.clone()).supersede(vec![]);
        assert_eq!(extensions.tray(&all), all, "it comes back");
    });
}

#[test]
fn icons_among_the_systems_are_together_by_extension() {
    hosted(|extensions| {
        let draws = Draws(extensions.model.clone());
        let icon = |name| indicator(IndicatorArea::QuickSettings, name, "");
        draws.draw("b", "z", icon("b-z"));
        draws.draw("a", "k", icon("a-k"));
        draws.draw("b", "c", icon("b-c"));
        let asks = match icon("b-t") {
            Contribution::Indicator {
                icon,
                label,
                tooltip,
                area,
                ..
            } => Contribution::Indicator {
                icon,
                label,
                tooltip,
                area,
                tone: IconTone::Warning,
            },
            other => other,
        };
        draws.draw("b", "t", asks);
        let status = extensions.status();
        let icons: Vec<_> = status.iter().map(|s| s.icon.as_str()).collect();
        assert_eq!(icons, ["b-c", "b-t", "b-z", "a-k"]);
        assert_eq!(status[0].label, "Hint");
        assert_eq!(status[1].label, "Hint, warning");
    });
}
