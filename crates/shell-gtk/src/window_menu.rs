//! GNOME 51's window menu (windowMenu.js), opened by a header bar's
//! right click (xdg_toplevel.show_window_menu): Take Screenshot, Hide,
//! Maximize or Restore, Move, Resize, Always on Top, Always on Visible
//! Workspace, Move to Workspace Left/Right (not for a window on every
//! workspace), Close; Float Above Mosaic while Tuna's Mosaic layout
//! arranges the window, Float or Tile in scroll mode, and Hide from Screen
//! Sharing with `org.tuna.shell.privacy capture-exclusion` on. Drawn as GNOME's popup
//! menu 7px under the click, first item focused. It opens with
//! BoxPointer's fade alone (`menu.open({fadeOnly: true})`,
//! `windowMenu.js:239`) and closes with its full close (fade, 6px rise,
//! shrink to 96% about the top centre; `PopupMenu.close`, `boxpointer.js:
//! 132-181`), 150 ms ease-out quad, as [`crate::transient`] plays them.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::glib;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};

use crate::transient::{menu_close, menu_open, Frame, MotionBin, Player, MENU_MS};
use tuna_shell_control::WindowAction;
use tuna_shell_host::control::WindowMenuRequest;

/// What an item does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Screenshot,
    Action(WindowAction),
    Close,
}

/// One row of the menu: label, what it does, sensitive, checked.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Row {
    pub label: &'static str,
    pub item: Option<Item>,
    pub sensitive: bool,
    pub checked: bool,
    /// An icon after the label, for a state worth more than a check mark.
    pub icon: Option<&'static str>,
}

/// The cue on a window that is left out of captures.
const HIDDEN_FROM_CAPTURE_ICON: &str = "view-conceal-symbolic";

/// GNOME's rows for this window (`None` item: a separator).
pub fn rows(req: &WindowMenuRequest) -> Vec<Row> {
    let row = |label, item, sensitive, checked| Row {
        label,
        item: Some(item),
        sensitive,
        checked,
        icon: None,
    };
    let mut rows = vec![
        // A window left out of captures has no screenshot to take.
        row(
            "Take Screenshot",
            Item::Screenshot,
            req.capture_excluded != Some(true),
            false,
        ),
        row("Hide", Item::Action(WindowAction::Minimize), true, false),
        row(
            if req.maximized { "Restore" } else { "Maximize" },
            Item::Action(WindowAction::ToggleMaximize),
            true,
            false,
        ),
        row("Move", Item::Action(WindowAction::Move), true, false),
        row("Resize", Item::Action(WindowAction::Resize), true, false),
        // GNOME greys Always on Top out for a maximized window.
        row(
            "Always on Top",
            Item::Action(WindowAction::ToggleAbove),
            !req.maximized,
            req.above,
        ),
        row(
            "Always on Visible Workspace",
            Item::Action(WindowAction::ToggleSticky),
            true,
            req.sticky,
        ),
    ];
    // Tuna's Mosaic layout (#2038); GNOME's own rows otherwise.
    if let Some(floated) = req.mosaic_floated {
        rows.push(row(
            "Float Above Mosaic",
            Item::Action(WindowAction::ToggleMosaicFloat),
            req.mosaic_can_toggle,
            floated,
        ));
    }
    // Scroll mode's floating layer (#1668).
    if let Some(floated) = req.strip_floated {
        rows.push(row(
            if floated { "Tile" } else { "Float" },
            Item::Action(WindowAction::ToggleStripFloat),
            true,
            false,
        ));
    }
    // Tuna's capture exclusion (#1725); GNOME's own rows otherwise.
    if let Some(excluded) = req.capture_excluded {
        rows.push(Row {
            icon: excluded.then_some(HIDDEN_FROM_CAPTURE_ICON),
            ..row(
                "Hide from Screen Sharing",
                Item::Action(WindowAction::ToggleCaptureExclusion),
                true,
                excluded,
            )
        });
    }
    // A window on every workspace has nowhere to move to.
    if req.workspace_left && !req.sticky {
        rows.push(row(
            "Move to Workspace Left",
            Item::Action(WindowAction::MoveToWorkspaceLeft),
            true,
            false,
        ));
    }
    if req.workspace_right && !req.sticky {
        rows.push(row(
            "Move to Workspace Right",
            Item::Action(WindowAction::MoveToWorkspaceRight),
            true,
            false,
        ));
    }
    rows.push(Row {
        label: "",
        item: None,
        sensitive: false,
        checked: false,
        icon: None,
    });
    rows.push(row("Close", Item::Close, true, false));
    rows
}

/// Where a menu of `size` opens for a click at `(x, y)` on a screen of
/// `screen`: 7px below the click (the boxpointer's 6px rise and its
/// edge), kept on the screen.
pub fn place(x: i32, y: i32, size: (i32, i32), screen: (i32, i32)) -> (i32, i32) {
    (
        x.min(screen.0 - size.0).max(0),
        (y + 7).min(screen.1 - size.1).max(0),
    )
}

/// Carries out a chosen item on a window.
pub type Run = Rc<dyn Fn(u64, Item)>;

/// One row of a menu [`WindowMenu::show`] draws.
pub enum Entry {
    /// `PopupSeparatorMenuItem`.
    Separator,
    /// A row; without an `action` it stays visible but greyed.
    Item {
        label: &'static str,
        checked: bool,
        /// [`Row::icon`].
        icon: Option<&'static str>,
        action: Option<Rc<dyn Fn()>>,
    },
}

pub struct WindowMenu {
    window: gtk::Window,
    fixed: gtk::Fixed,
    run: Run,
    shown: RefCell<Option<MotionBin>>,
    player: Player,
    closing: Cell<bool>,
}

impl WindowMenu {
    pub fn new(app: &gtk::Application, run: Run) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.add_css_class("tuna-window-menu");
        window.set_title(Some("Window Menu"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::WINDOW_MENU_NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let fixed = gtk::Fixed::new();
        window.set_child(Some(&fixed));
        let ui = Rc::new(Self {
            window,
            fixed,
            run,
            shown: RefCell::new(None),
            player: Player::new("window-menu"),
            closing: Cell::new(false),
        });
        // A click anywhere but the menu, or Escape, closes it.
        let click = gtk::GestureClick::new();
        click.set_button(0);
        {
            let weak = Rc::downgrade(&ui);
            click.connect_pressed(move |gesture, _, x, y| {
                let Some(ui) = weak.upgrade() else { return };
                let inside = ui.shown.borrow().as_ref().is_some_and(|menu| {
                    menu.compute_bounds(&ui.window).is_some_and(|b| {
                        b.contains_point(&gtk::graphene::Point::new(x as f32, y as f32))
                    })
                });
                if !inside {
                    gesture.set_state(gtk::EventSequenceState::Claimed);
                    ui.close();
                }
            });
        }
        ui.window.add_controller(click);
        let keys = gtk::EventControllerKey::new();
        {
            let weak = Rc::downgrade(&ui);
            keys.connect_key_pressed(move |_, key, _, _| {
                if key == gtk::gdk::Key::Escape {
                    if let Some(ui) = weak.upgrade() {
                        ui.close();
                    }
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        ui.window.add_controller(keys);
        ui
    }

    /// The menu's layer surface window (for the tests that look inside).
    #[cfg(test)]
    pub fn window(&self) -> &gtk::Window {
        &self.window
    }

    /// Open GNOME's menu for `req`.
    pub fn open(self: &Rc<Self>, req: &WindowMenuRequest) {
        let entries = rows(req)
            .into_iter()
            .map(|row| {
                let Some(item) = row.item else {
                    return Entry::Separator;
                };
                // Rows without an action of ours stay visible but greyed.
                let action = row.sensitive.then(|| {
                    let (run, window) = (self.run.clone(), req.window);
                    Rc::new(move || run(window, item)) as Rc<dyn Fn()>
                });
                Entry::Item {
                    label: row.label,
                    checked: row.checked,
                    icon: row.icon,
                    action,
                }
            })
            .collect();
        // windowMenu.js:239: menu.open({fadeOnly: true}).
        self.show(entries, None, req.x, req.y, true);
    }

    /// Open a menu of `entries` with its top-left corner 7px below
    /// `(x, y)`, local to `monitor` (`None`: the compositor's choice of
    /// output, whose first monitor bounds the menu), kept on the screen.
    /// `fade_only` opens with BoxPointer's fade alone, otherwise its full
    /// fade and slide (`PopupMenu.open`'s default).
    pub fn show(
        self: &Rc<Self>,
        entries: Vec<Entry>,
        monitor: Option<gtk::gdk::Monitor>,
        x: i32,
        y: i32,
        fade_only: bool,
    ) {
        self.drop_shown();
        let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
        menu.add_css_class("popup-menu-content");
        let mut first: Option<gtk::Button> = None;
        for entry in entries {
            let (label, checked, icon, action) = match entry {
                Entry::Separator => {
                    let sep = gtk::Box::new(gtk::Orientation::Vertical, 0);
                    sep.add_css_class("popup-separator-menu-item");
                    let line = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                    line.add_css_class("popup-separator-menu-item-separator");
                    line.set_valign(gtk::Align::Center);
                    line.set_vexpand(true);
                    sep.append(&line);
                    menu.append(&sep);
                    continue;
                }
                Entry::Item {
                    label,
                    checked,
                    icon,
                    action,
                } => (label, checked, icon, action),
            };
            let content = gtk::Box::new(gtk::Orientation::Horizontal, 6);
            let ornament = gtk::Image::new();
            ornament.add_css_class("popup-menu-ornament");
            ornament.set_pixel_size(16);
            if checked {
                ornament.set_icon_name(Some("object-select-symbolic"));
            }
            content.append(&ornament);
            let label = gtk::Label::new(Some(label));
            label.set_xalign(0.0);
            content.append(&label);
            if let Some(icon) = icon {
                let icon = gtk::Image::from_icon_name(icon);
                icon.set_hexpand(true);
                icon.set_halign(gtk::Align::End);
                content.append(&icon);
            }
            let button = gtk::Button::builder().child(&content).build();
            button.add_css_class("popup-menu-item");
            if icon.is_some() {
                button.update_property(&[gtk::accessible::Property::Description(
                    "This window is left out of screen sharing and screenshots",
                )]);
            }
            button.set_sensitive(action.is_some());
            if let Some(action) = action {
                let weak = Rc::downgrade(self);
                button.connect_clicked(move |_| {
                    if let Some(ui) = weak.upgrade() {
                        ui.close();
                        action();
                    }
                });
                if first.is_none() {
                    first = Some(button.clone());
                }
            }
            menu.append(&button);
        }
        // 7px below the click (the boxpointer's 6px rise and its edge),
        // kept on the screen.
        let (_, natural) = menu.preferred_size();
        let (w, h) = (natural.width(), natural.height());
        let screen = monitor
            .clone()
            .or_else(|| {
                WidgetExt::display(&self.window)
                    .monitors()
                    .item(0)
                    .and_then(|m| m.downcast::<gtk::gdk::Monitor>().ok())
            })
            .map(|m| m.geometry())
            .map(|g| (g.width(), g.height()))
            .unwrap_or((1280, 800));
        let (x, y) = place(x, y, (w, h), screen);
        let bin = MotionBin::box_pointer(&menu);
        bin.set_frame(Frame {
            opacity: 0.0,
            ..Frame::REST
        });
        self.fixed.put(&bin, f64::from(x), f64::from(y));
        *self.shown.borrow_mut() = Some(bin.clone());
        self.closing.set(false);
        self.window.set_monitor(monitor.as_ref());
        self.window.set_keyboard_mode(KeyboardMode::Exclusive);
        self.window.present();
        // Clicks anywhere reach the menu again (a close emptied them).
        if let Some(surface) = self.window.surface() {
            surface.set_input_region(None);
        }
        if let Some(first) = first {
            first.grab_focus();
        }
        bin.animate(
            &self.player,
            MENU_MS,
            move |_, t| {
                if fade_only {
                    menu_open(t).without_motion()
                } else {
                    menu_open(t)
                }
            },
            || {},
        );
    }

    fn drop_shown(&self) {
        if let Some(old) = self.shown.borrow_mut().take() {
            self.fixed.remove(&old);
        }
    }

    /// `PopupMenu.close`: closed at once for input (keyboard and clicks
    /// pass on, as BoxPointer mutes its input), drawn closing over
    /// [`MENU_MS`] from where it stands, then gone.
    fn close(self: &Rc<Self>) {
        let Some(bin) = self.shown.borrow().clone() else {
            self.window.set_visible(false);
            return;
        };
        if self.closing.replace(true) {
            return;
        }
        self.window.set_keyboard_mode(KeyboardMode::None);
        if let Some(surface) = self.window.surface() {
            surface.set_input_region(Some(&gtk::cairo::Region::create()));
        }
        let from = bin.frame();
        let weak = Rc::downgrade(self);
        bin.animate(
            &self.player,
            MENU_MS,
            move |_, t| menu_close(from, t),
            move || {
                if let Some(ui) = weak.upgrade() {
                    ui.drop_shown();
                    ui.closing.set(false);
                    ui.window.set_visible(false);
                }
            },
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn req(maximized: bool, left: bool) -> WindowMenuRequest {
        WindowMenuRequest {
            window: 7,
            x: 500,
            y: 280,
            maximized,
            above: false,
            sticky: false,
            workspace_left: left,
            workspace_right: true,
            mosaic_floated: None,
            mosaic_can_toggle: false,
            capture_excluded: None,
            strip_floated: None,
        }
    }

    #[test]
    fn mosaic_windows_offer_float_above_mosaic() {
        let float = |mosaic_floated, mosaic_can_toggle| {
            let req = WindowMenuRequest {
                mosaic_floated,
                mosaic_can_toggle,
                ..req(false, false)
            };
            rows(&req)
                .into_iter()
                .find(|r| r.item == Some(Item::Action(WindowAction::ToggleMosaicFloat)))
        };
        assert_eq!(float(None, false), None, "GNOME's menu without Mosaic");
        let tiled = float(Some(false), true).unwrap();
        assert_eq!(tiled.label, "Float Above Mosaic");
        assert!(tiled.sensitive && !tiled.checked);
        let floated = float(Some(true), true).unwrap();
        assert!(floated.sensitive && floated.checked);
        // Maximized, fullscreen or tiled to an edge: the compositor would
        // refuse, so the row is greyed out, not a silent no-op.
        for state in [false, true] {
            let held = float(Some(state), false).unwrap();
            assert!(!held.sensitive);
            assert_eq!(held.checked, state);
        }
    }

    #[test]
    fn scroll_mode_windows_offer_float_or_tile() {
        let label = |strip_floated| {
            rows(&WindowMenuRequest {
                strip_floated,
                ..req(false, false)
            })
            .into_iter()
            .find(|r| r.item == Some(Item::Action(WindowAction::ToggleStripFloat)))
            .map(|r| (r.label, r.sensitive, r.checked))
        };
        assert_eq!(label(None), None, "GNOME's menu outside scroll mode");
        assert_eq!(label(Some(false)), Some(("Float", true, false)));
        assert_eq!(label(Some(true)), Some(("Tile", true, false)));
    }

    #[test]
    fn hide_from_screen_sharing_shows_with_its_setting_and_marks_the_window() {
        let menu = |capture_excluded| {
            let rows = rows(&WindowMenuRequest {
                capture_excluded,
                ..req(false, false)
            });
            let action = Item::Action(WindowAction::ToggleCaptureExclusion);
            let hide = rows.iter().find(|r| r.item == Some(action)).cloned();
            (rows[0].sensitive, hide)
        };
        assert_eq!(menu(None), (true, None), "GNOME's menu without the setting");
        let (screenshot, hide) = menu(Some(false));
        let hide = hide.unwrap();
        assert_eq!(hide.label, "Hide from Screen Sharing");
        assert!(screenshot && hide.sensitive && !hide.checked);
        assert_eq!(hide.icon, None);
        let (screenshot, hide) = menu(Some(true));
        let hide = hide.unwrap();
        assert!(hide.sensitive && hide.checked);
        assert_eq!(hide.icon, Some("view-conceal-symbolic"));
        assert!(!screenshot, "there is no picture of it to take");
    }

    #[test]
    fn rows_follow_gnome_51() {
        let labels: Vec<&str> = rows(&req(false, false)).iter().map(|r| r.label).collect();
        assert_eq!(
            labels,
            [
                "Take Screenshot",
                "Hide",
                "Maximize",
                "Move",
                "Resize",
                "Always on Top",
                "Always on Visible Workspace",
                "Move to Workspace Right",
                "",
                "Close",
            ]
        );
        let maximized = rows(&req(true, true));
        assert_eq!(maximized[2].label, "Restore");
        assert!(
            !maximized[5].sensitive,
            "Always on Top greys out when maximized"
        );
        assert!(maximized
            .iter()
            .any(|r| r.label == "Move to Workspace Left"));
    }

    #[test]
    fn menus_open_7px_below_the_click_and_stay_on_the_screen() {
        assert_eq!(place(100, 120, (200, 150), (1280, 800)), (100, 127));
        // Past the right edge: pushed in; past the bottom: lifted.
        assert_eq!(place(1200, 120, (200, 150), (1280, 800)), (1080, 127));
        assert_eq!(place(100, 780, (200, 150), (1280, 800)), (100, 650));
        // Larger than the screen: the top-left corner stays visible.
        assert_eq!(place(10, 10, (2000, 1000), (1280, 800)), (0, 0));
    }
}
