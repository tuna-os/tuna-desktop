//! GNOME Shell's IBus candidate popup (`js/ui/ibusCandidatePopup.js`)
//! and the panel half of `js/misc/ibusManager.js`.
//!
//! GNOME Shell is IBus's *panel*: it starts `ibus-daemon --panel
//! disable` (so no `ibus-ui-gtk3` runs) and owns
//! `org.freedesktop.IBus.Panel` on IBus's own bus through
//! `IBus.PanelService`. The daemon then routes to that name what an
//! input context cannot show itself: `tuna-ibus-bridge`, like GNOME
//! Shell's input method, declares preedit but not lookup-table or
//! auxiliary-text capabilities, so the engine's candidates arrive here
//! (`UpdateLookupTable`, `ShowLookupTable`, `HideLookupTable`,
//! `UpdateAuxiliaryText`...) together with the focused context's
//! `SetCursorLocation` (global coordinates, from the bridge).
//!
//! The popup is GNOME's: `.candidate-popup-content` holding the
//! preedit and auxiliary texts and the candidate area, one
//! `.candidate-box` per candidate on the page (an index label and the
//! text), the cursor's row `:selected`, page buttons when there is
//! more than one page, vertical unless the table asks for horizontal.
//! It sits 6px (the boxpointer's `-arrow-rise`) under the cursor
//! rectangle. A click on a candidate is the panel's `CandidateClicked`
//! signal, a page button `PageUp`/`PageDown`, the wheel
//! `CursorUp`/`CursorDown`, as `IBus.PanelService` emits them.

use std::cell::{Cell, RefCell};
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
pub use tuna_ibus::text as ibus_text;
use tuna_ibus::{address as ibus_address, debug};

const PANEL_NAME: &str = "org.freedesktop.IBus.Panel";
const PANEL_PATH: &str = "/org/freedesktop/IBus/Panel";
/// IBUS_BUS_NAME_FLAG_ALLOW_REPLACEMENT | IBUS_BUS_NAME_FLAG_REPLACE_EXISTING,
/// as `IBus.PanelService` requests the name.
const NAME_FLAGS: u32 = 1 | 2;
/// ibusCandidatePopup.js MAX_CANDIDATES_PER_PAGE.
const MAX_CANDIDATES_PER_PAGE: usize = 16;
/// ibusCandidatePopup.js DEFAULT_INDEX_LABELS.
const DEFAULT_INDEX_LABELS: [&str; MAX_CANDIDATES_PER_PAGE] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "a", "b", "c", "d", "e", "f",
];
/// IBUS_ORIENTATION_HORIZONTAL (VERTICAL and SYSTEM draw vertically).
const HORIZONTAL: i32 = 0;
/// `.popup-menu-boxpointer { -arrow-rise: $base_padding }`: the gap
/// between the cursor rectangle and the popup.
const ARROW_RISE: i32 = 6;
/// Transparent room around the content for its box-shadow (the
/// content's CSS margin in style.css).
const SHADOW: i32 = 6;
/// With a fixed `IBUS_ADDRESS` (no address file to watch), how often to
/// look for IBus's bus while not connected to it.
const RETRY: Duration = Duration::from_secs(2);

/// org.freedesktop.IBus.Panel, as ibus's `ibuspanelservice.c` declares it.
const XML: &str = r#"<node>
  <interface name="org.freedesktop.IBus.Panel">
    <method name="UpdatePreeditText"><arg direction="in" type="v"/><arg direction="in" type="u"/><arg direction="in" type="b"/></method>
    <method name="ShowPreeditText"/>
    <method name="HidePreeditText"/>
    <method name="UpdateAuxiliaryText"><arg direction="in" type="v"/><arg direction="in" type="b"/></method>
    <method name="ShowAuxiliaryText"/>
    <method name="HideAuxiliaryText"/>
    <method name="UpdateLookupTable"><arg direction="in" type="v"/><arg direction="in" type="b"/></method>
    <method name="ShowLookupTable"/>
    <method name="HideLookupTable"/>
    <method name="CursorUpLookupTable"/>
    <method name="CursorDownLookupTable"/>
    <method name="PageUpLookupTable"/>
    <method name="PageDownLookupTable"/>
    <method name="CandidateClickedLookupTable"><arg direction="in" type="u"/><arg direction="in" type="u"/><arg direction="in" type="u"/></method>
    <method name="RegisterProperties"><arg direction="in" type="v"/></method>
    <method name="UpdateProperty"><arg direction="in" type="v"/></method>
    <method name="FocusIn"><arg direction="in" type="o"/></method>
    <method name="FocusOut"><arg direction="in" type="o"/></method>
    <method name="DestroyContext"><arg direction="in" type="o"/></method>
    <method name="SetCursorLocation"><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="i"/></method>
    <method name="SetCursorLocationRelative"><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="i"/></method>
    <method name="Reset"/>
    <method name="StartSetup"/>
    <method name="StateChanged"/>
    <method name="HideLanguageBar"/>
    <method name="ShowLanguageBar"/>
    <method name="ContentType"><arg direction="in" type="u"/><arg direction="in" type="u"/></method>
    <method name="PanelExtensionReceived"><arg direction="in" type="v"/></method>
    <method name="ProcessKeyEvent"><arg direction="in" type="u"/><arg direction="in" type="u"/><arg direction="in" type="u"/><arg direction="out" type="b"/></method>
    <method name="CommitTextReceived"><arg direction="in" type="v"/></method>
    <signal name="CursorUp"/>
    <signal name="CursorDown"/>
    <signal name="PageUp"/>
    <signal name="PageDown"/>
    <signal name="PropertyActivate"><arg type="s"/><arg type="u"/></signal>
    <signal name="PropertyShow"><arg type="s"/></signal>
    <signal name="PropertyHide"><arg type="s"/></signal>
    <signal name="CandidateClicked"><arg type="u"/><arg type="u"/><arg type="u"/></signal>
  </interface>
</node>"#;

/// An IBusLookupTable as the panel receives it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LookupTable {
    pub page_size: u32,
    pub cursor_pos: u32,
    pub cursor_visible: bool,
    pub round: bool,
    pub orientation: i32,
    /// Every candidate, not just the page's.
    pub candidates: Vec<String>,
    /// Index labels for the page's rows (often none).
    pub labels: Vec<String>,
}

/// A serialized IBusLookupTable: `v` holding `("IBusLookupTable",
/// a{sv}, u page_size, u cursor_pos, b cursor_visible, b round,
/// i orientation, av candidates, av labels)` (ibuslookuptable.c).
pub fn lookup_table(value: &glib::Variant) -> Option<LookupTable> {
    let mut table = value.clone();
    while table.is_type(glib::VariantTy::VARIANT) {
        table = table.as_variant()?;
    }
    if table.try_child_value(0)?.str()? != "IBusLookupTable" {
        return None;
    }
    let texts = |list: glib::Variant| -> Vec<String> {
        (0..list.n_children())
            .map(|i| ibus_text(&list.child_value(i)).unwrap_or_default())
            .collect()
    };
    Some(LookupTable {
        page_size: table.try_child_value(2)?.get()?,
        cursor_pos: table.try_child_value(3)?.get()?,
        cursor_visible: table.try_child_value(4)?.get()?,
        round: table.try_child_value(5)?.get()?,
        orientation: table.try_child_value(6)?.get()?,
        candidates: texts(table.try_child_value(7)?),
        labels: texts(table.try_child_value(8)?),
    })
}

/// What the candidate area shows of a table: its current page.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub indexes: Vec<String>,
    pub candidates: Vec<String>,
    /// The highlighted row on this page.
    pub cursor: Option<usize>,
    pub vertical: bool,
    /// Previous and next enabled, when there is more than one page.
    pub buttons: Option<(bool, bool)>,
}

impl LookupTable {
    /// ibusCandidatePopup.js's update-lookup-table handler.
    pub fn page(&self) -> Page {
        let n = self.candidates.len();
        let page_size = (self.page_size as usize).max(1);
        let pages = n.div_ceil(page_size);
        let page = self.cursor_pos as usize / page_size;
        let start = (page * page_size).min(n);
        let end = ((page + 1) * page_size).min(n);
        let candidates: Vec<String> = self.candidates[start..end]
            .iter()
            .take(MAX_CANDIDATES_PER_PAGE)
            .cloned()
            .collect();
        let indexes = (0..candidates.len())
            .map(|i| {
                self.labels
                    .get(i)
                    .filter(|l| !l.is_empty())
                    .cloned()
                    .unwrap_or_else(|| DEFAULT_INDEX_LABELS[i].to_owned())
            })
            .collect();
        let row = self.cursor_pos as usize % page_size;
        Page {
            indexes,
            cursor: (self.cursor_visible && row < candidates.len()).then_some(row),
            candidates,
            vertical: self.orientation != HORIZONTAL,
            buttons: (pages >= 2)
                .then_some((self.round || page > 0, self.round || page + 1 < pages)),
        }
    }
}

/// Where the content's top-left goes, in the monitor's coordinates:
/// `ARROW_RISE` under the cursor rectangle, left edges aligned (the
/// boxpointer on St.Side.TOP, alignment 0), flipped above the cursor
/// when it would leave the monitor's bottom and kept on the monitor.
pub fn place(
    cursor: (i32, i32, i32, i32),
    monitor: (i32, i32, i32, i32),
    size: (i32, i32),
) -> (i32, i32) {
    let (cx, cy, _, ch) = cursor;
    let (mx, my, mw, mh) = monitor;
    let (w, h) = size;
    let x = (cx - mx).min(mw - w).max(0);
    let below = cy - my + ch + ARROW_RISE;
    let y = if below + h <= mh {
        below
    } else {
        (cy - my - ARROW_RISE - h).max(0)
    };
    (x, y)
}

fn ibus_installed() -> bool {
    std::env::var_os("IBUS_ADDRESS").is_some()
        || std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("ibus").is_file()))
}

struct Row {
    row: gtk::Box,
    index: gtk::Label,
    label: gtk::Label,
}

#[derive(Default)]
struct State {
    cursor: Option<(i32, i32, i32, i32)>,
    preedit_visible: bool,
    aux_visible: bool,
    table_visible: bool,
    /// The window's top-left in global coordinates, once placed.
    origin: (i32, i32),
    /// The monitor the window is on (its geometry).
    monitor: Option<(i32, i32, i32, i32)>,
}

pub struct CandidatePopup {
    window: gtk::Window,
    content: gtk::Box,
    preedit: gtk::Label,
    aux: gtk::Label,
    area: gtk::Box,
    rows: Vec<Row>,
    buttons: gtk::Box,
    previous: gtk::Button,
    next: gtk::Button,
    state: RefCell<State>,
    conn: RefCell<Option<gio::DBusConnection>>,
    connecting: Cell<bool>,
    /// The address file changed while a connection attempt was running.
    missed: Cell<bool>,
    log_pending: Cell<bool>,
    properties: Rc<crate::ibus_property_menu::PropertyMenu>,
    /// IBus's address directory, whose changes mean a daemon (re)started.
    address_monitor: RefCell<Option<gio::FileMonitor>>,
    /// The next try while not connected, when there is no monitor.
    retry: RefCell<Option<glib::SourceId>>,
}

impl CandidatePopup {
    fn new(
        app: &gtk::Application,
        properties: Rc<crate::ibus_property_menu::PropertyMenu>,
    ) -> Rc<Self> {
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.add_css_class("tuna-ibus-candidates");
        window.set_title(Some("Input Method Candidates"));
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::IBUS_CANDIDATES_NAMESPACE));
        window.set_anchor(Edge::Top, true);
        window.set_anchor(Edge::Left, true);
        window.set_exclusive_zone(-1);
        // Never the keyboard: the text field keeps it (and with it the
        // input method) while a candidate is clicked.
        window.set_keyboard_mode(KeyboardMode::None);

        let content = gtk::Box::new(gtk::Orientation::Vertical, 6);
        content.add_css_class("candidate-popup-content");
        // Holds the popup's padding as its margin (style.css).
        let inner = gtk::Box::new(gtk::Orientation::Vertical, 6);
        inner.add_css_class("candidate-popup-inner");
        content.append(&inner);
        let preedit = gtk::Label::new(None);
        preedit.add_css_class("candidate-popup-text");
        preedit.set_xalign(0.0);
        preedit.set_visible(false);
        inner.append(&preedit);
        let aux = gtk::Label::new(None);
        aux.add_css_class("candidate-popup-text");
        aux.set_xalign(0.0);
        aux.set_visible(false);
        inner.append(&aux);

        let area = gtk::Box::new(gtk::Orientation::Vertical, 0);
        area.add_css_class("candidate-area");
        area.add_css_class("vertical");
        let rows: Vec<Row> = (0..MAX_CANDIDATES_PER_PAGE)
            .map(|_| {
                let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
                row.add_css_class("candidate-box");
                let index = gtk::Label::new(None);
                index.add_css_class("candidate-index");
                // GNOME's St.Label fills the row and draws its text at the
                // top; a GtkLabel centres it.
                index.set_yalign(0.0);
                let label = gtk::Label::new(None);
                label.add_css_class("candidate-label");
                label.set_xalign(0.0);
                row.append(&index);
                row.append(&label);
                row.set_visible(false);
                area.append(&row);
                Row { row, index, label }
            })
            .collect();
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        buttons.add_css_class("candidate-page-button-box");
        let previous = gtk::Button::from_icon_name("go-up-symbolic");
        previous.add_css_class("candidate-page-button");
        previous.add_css_class("candidate-page-button-previous");
        previous.set_hexpand(true);
        let next = gtk::Button::from_icon_name("go-down-symbolic");
        next.add_css_class("candidate-page-button");
        next.add_css_class("candidate-page-button-next");
        next.set_hexpand(true);
        buttons.append(&previous);
        buttons.append(&next);
        buttons.set_visible(false);
        area.append(&buttons);
        area.set_visible(false);
        inner.append(&area);
        window.set_child(Some(&content));

        let ui = Rc::new(Self {
            window,
            content,
            preedit,
            aux,
            area,
            rows,
            buttons,
            previous,
            next,
            state: RefCell::default(),
            conn: RefCell::new(None),
            connecting: Cell::new(false),
            missed: Cell::new(false),
            log_pending: Cell::new(false),
            properties,
            address_monitor: RefCell::new(None),
            retry: RefCell::new(None),
        });
        ui.wire();
        let weak = Rc::downgrade(&ui);
        ui.properties.set_unavailable(Rc::new(move || {
            if let Some(ui) = weak.upgrade() {
                // No call to ui.reset(): that would recursively reset the
                // property connection that is in the middle of its refresh.
                *ui.state.borrow_mut() = State::default();
                ui.window.set_visible(false);
            }
        }));
        ui
    }

    /// Clicks, page buttons and the wheel become the panel's signals.
    fn wire(self: &Rc<Self>) {
        for (i, row) in self.rows.iter().enumerate() {
            let click = gtk::GestureClick::new();
            click.set_button(0);
            let weak = Rc::downgrade(self);
            click.connect_released(move |gesture, _, _, _| {
                if let Some(ui) = weak.upgrade() {
                    let button = gesture.current_button();
                    let state = gesture.current_event_state().bits();
                    if debug() {
                        eprintln!("tuna-shell-gtk: ibus candidate {i} clicked (button {button})");
                    }
                    ui.emit(
                        "CandidateClicked",
                        Some((i as u32, button, state).to_variant()),
                    );
                }
            });
            row.row.add_controller(click);
        }
        let weak = Rc::downgrade(self);
        self.previous.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.emit("PageUp", None);
            }
        });
        let weak = Rc::downgrade(self);
        self.next.connect_clicked(move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.emit("PageDown", None);
            }
        });
        let scroll = gtk::EventControllerScroll::new(
            gtk::EventControllerScrollFlags::VERTICAL | gtk::EventControllerScrollFlags::DISCRETE,
        );
        let weak = Rc::downgrade(self);
        scroll.connect_scroll(move |_, _, dy| {
            if let Some(ui) = weak.upgrade() {
                if dy < 0.0 {
                    ui.emit("CursorUp", None);
                } else if dy > 0.0 {
                    ui.emit("CursorDown", None);
                }
            }
            glib::Propagation::Stop
        });
        self.area.add_controller(scroll);
    }

    /// A signal on the panel object, as `IBus.PanelService` emits it;
    /// the daemon passes it to the focused context's engine.
    fn emit(&self, signal: &str, args: Option<glib::Variant>) {
        let Some(conn) = self.conn.borrow().clone() else {
            return;
        };
        if let Err(e) = conn.emit_signal(None, PANEL_PATH, PANEL_NAME, signal, args.as_ref()) {
            eprintln!("tuna-shell-gtk: IBus panel: {signal}: {e}");
        }
    }

    /// One call from the daemon.
    fn method(self: &Rc<Self>, method: &str, params: &glib::Variant) {
        {
            let mut state = self.state.borrow_mut();
            match method {
                "UpdatePreeditText" => {
                    self.preedit
                        .set_label(&ibus_text(&params.child_value(0)).unwrap_or_default());
                    state.preedit_visible = params.child_value(2).get::<bool>().unwrap_or(false);
                }
                "ShowPreeditText" => state.preedit_visible = true,
                "HidePreeditText" => state.preedit_visible = false,
                "UpdateAuxiliaryText" => {
                    self.aux
                        .set_label(&ibus_text(&params.child_value(0)).unwrap_or_default());
                    state.aux_visible = params.child_value(1).get::<bool>().unwrap_or(false);
                }
                "ShowAuxiliaryText" => state.aux_visible = true,
                "HideAuxiliaryText" => state.aux_visible = false,
                "UpdateLookupTable" => {
                    if let Some(table) = lookup_table(&params.child_value(0)) {
                        self.set_table(&table.page());
                    }
                    state.table_visible = params.child_value(1).get::<bool>().unwrap_or(false);
                }
                "ShowLookupTable" => state.table_visible = true,
                "HideLookupTable" => state.table_visible = false,
                "SetCursorLocation" => {
                    state.cursor = params.get::<(i32, i32, i32, i32)>();
                }
                // GNOME closes the popup when the context loses focus.
                "FocusOut" => {
                    state.preedit_visible = false;
                    state.aux_visible = false;
                    state.table_visible = false;
                }
                _ => return,
            }
        }
        self.update_visibility();
    }

    /// CandidateArea.setCandidates, setOrientation and updateButtons.
    fn set_table(&self, page: &Page) {
        for (i, row) in self.rows.iter().enumerate() {
            let shown = i < page.candidates.len();
            row.row.set_visible(shown);
            if shown {
                row.index.set_label(&page.indexes[i]);
                row.label.set_label(&page.candidates[i]);
            }
            if page.cursor == Some(i) {
                row.row.set_state_flags(gtk::StateFlags::SELECTED, false);
            } else {
                row.row.unset_state_flags(gtk::StateFlags::SELECTED);
            }
        }
        if page.vertical {
            self.area.set_orientation(gtk::Orientation::Vertical);
            self.area.remove_css_class("horizontal");
            self.area.add_css_class("vertical");
            self.previous.set_icon_name("go-up-symbolic");
            self.next.set_icon_name("go-down-symbolic");
        } else {
            self.area.set_orientation(gtk::Orientation::Horizontal);
            self.area.remove_css_class("vertical");
            self.area.add_css_class("horizontal");
            self.previous.set_icon_name("go-previous-symbolic");
            self.next.set_icon_name("go-next-symbolic");
        }
        self.buttons.set_visible(page.buttons.is_some());
        if let Some((previous, next)) = page.buttons {
            self.previous.set_sensitive(previous);
            self.next.set_sensitive(next);
        }
    }

    /// _updateVisibility: shown while any of its parts is, under the
    /// cursor.
    fn update_visibility(self: &Rc<Self>) {
        let (visible, cursor) = {
            let state = self.state.borrow();
            self.preedit.set_visible(state.preedit_visible);
            self.aux.set_visible(state.aux_visible);
            self.area.set_visible(state.table_visible);
            (
                state.preedit_visible || state.aux_visible || state.table_visible,
                state.cursor.unwrap_or_default(),
            )
        };
        if !visible {
            self.window.set_visible(false);
            return;
        }
        self.reposition(cursor);
        // Shrink to the new content: a layer surface keeps its last
        // size unless asked for its natural one.
        self.window.set_default_size(1, 1);
        self.window.present();
        if debug() && !self.log_pending.replace(true) {
            let weak = Rc::downgrade(self);
            self.window.add_tick_callback(move |window, _| {
                let Some(ui) = weak.upgrade() else {
                    return glib::ControlFlow::Break;
                };
                if ui.log_rows(window) {
                    ui.log_pending.set(false);
                    glib::ControlFlow::Break
                } else {
                    glib::ControlFlow::Continue
                }
            });
        }
    }

    /// Put the window on the monitor under the cursor, its content at
    /// [`place`].
    fn reposition(&self, cursor: (i32, i32, i32, i32)) {
        let display = WidgetExt::display(&self.window);
        let monitors: Vec<gdk::Monitor> = (0..display.monitors().n_items())
            .filter_map(|i| display.monitors().item(i)?.downcast::<gdk::Monitor>().ok())
            .collect();
        let contains = |m: &&gdk::Monitor| {
            let g = m.geometry();
            cursor.0 >= g.x()
                && cursor.0 < g.x() + g.width()
                && cursor.1 >= g.y()
                && cursor.1 < g.y() + g.height()
        };
        let monitor = monitors.iter().find(contains).or(monitors.first());
        let geometry = monitor
            .map(|m| {
                let g = m.geometry();
                (g.x(), g.y(), g.width(), g.height())
            })
            .unwrap_or((0, 0, 1280, 800));
        let (_, natural) = self.content.preferred_size();
        // The natural size includes the shadow's margin.
        let size = (natural.width() - 2 * SHADOW, natural.height() - 2 * SHADOW);
        let (x, y) = place(cursor, geometry, size);
        let (left, top) = ((x - SHADOW).max(0), (y - SHADOW).max(0));
        let mut state = self.state.borrow_mut();
        if state.monitor != Some(geometry) {
            if let Some(monitor) = monitor {
                self.window.set_monitor(Some(monitor));
            }
            state.monitor = Some(geometry);
        }
        self.window.set_margin(Edge::Left, left);
        self.window.set_margin(Edge::Top, top);
        state.origin = (geometry.0 + left, geometry.1 + top);
    }

    /// Log each shown candidate's rectangle in global coordinates (for
    /// the proof's click), once laid out: whether it was.
    fn log_rows(&self, window: &gtk::Window) -> bool {
        if !window.is_mapped() {
            return !window.is_visible();
        }
        let (ox, oy) = self.state.borrow().origin;
        let (sx, sy) = window.surface_transform();
        let mut lines = Vec::new();
        let vertical = self.area.orientation() == gtk::Orientation::Vertical;
        let mut previous_end = None;
        for (i, row) in self.rows.iter().enumerate() {
            if !row.row.is_visible() || !self.area.is_visible() {
                continue;
            }
            let Some(b) = row.row.compute_bounds(window) else {
                return false;
            };
            let (minimum, _) = row.row.preferred_size();
            // Tick callbacks run before layout. Positive old allocations
            // can put every newly shown row at the same origin; do not
            // publish those as coordinates for pixel checks or clicks.
            if b.width() < minimum.width() as f32 || b.height() < minimum.height() as f32 {
                return false;
            }
            let (start, length) = if vertical {
                (b.y(), b.height())
            } else {
                (b.x(), b.width())
            };
            if previous_end.is_some_and(|end| start < end) {
                return false;
            }
            previous_end = Some(start + length);
            lines.push(format!(
                "tuna-shell-gtk: ibus candidate {i} {} at {} {} {} {}",
                row.label.label(),
                ox + (sx + f64::from(b.x())).round() as i32,
                oy + (sy + f64::from(b.y())).round() as i32,
                b.width().round() as i32,
                b.height().round() as i32,
            ));
        }
        for line in lines {
            eprintln!("{line}");
        }
        true
    }

    /// Hide everything (the bus went away).
    fn reset(&self) {
        self.properties.reset();
        *self.state.borrow_mut() = State::default();
        self.window.set_visible(false);
    }

    /// Connect to IBus's bus unless connected (or connecting). Without
    /// a bus, or with a stale address, the address directory's next
    /// change tries again ([`CandidatePopup::watch_address_dir`]).
    fn connect(self: &Rc<Self>) {
        if self.conn.borrow().is_some() || self.connecting.get() {
            return;
        }
        let Some(address) = ibus_address() else {
            self.retry_later();
            return;
        };
        self.connecting.set(true);
        let weak = Rc::downgrade(self);
        gio::DBusConnection::for_address(
            &address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None,
            gio::Cancellable::NONE,
            move |result| {
                let Some(ui) = weak.upgrade() else { return };
                ui.connecting.set(false);
                let missed = ui.missed.replace(false);
                match result {
                    Ok(conn) => ui.serve(conn),
                    // The address file changed mid-attempt: use the new one.
                    Err(_) if missed => ui.connect(),
                    // A stale address (the daemon gone): try again later.
                    Err(_) => ui.retry_later(),
                }
            },
        );
    }

    /// Try again on a one-shot timeout, only when no address directory
    /// is watched (a fixed `IBUS_ADDRESS`, or the watch failed).
    fn retry_later(self: &Rc<Self>) {
        if self.address_monitor.borrow().is_some() || self.retry.borrow().is_some() {
            return;
        }
        let weak = Rc::downgrade(self);
        let id = glib::timeout_add_local_once(RETRY, move || {
            if let Some(ui) = weak.upgrade() {
                ui.retry.take();
                ui.connect();
            }
        });
        *self.retry.borrow_mut() = Some(id);
    }

    /// The IBus bus closed (the daemon exited or restarted).
    fn closed(self: &Rc<Self>) {
        if self.conn.borrow_mut().take().is_none() {
            return;
        }
        eprintln!("tuna-shell-gtk: IBus panel: the IBus bus closed");
        self.reset();
        self.connect();
    }

    /// Watch the directory IBus writes its address file into
    /// (`ibus_get_socket_path`): a daemon writes it each time it starts,
    /// so its changes stand in for polling `ibus address`.
    fn watch_address_dir(self: &Rc<Self>) {
        let dir = match std::env::var_os("IBUS_ADDRESS_FILE") {
            Some(file) => PathBuf::from(file).parent().map(PathBuf::from),
            None => Some(glib::user_config_dir().join("ibus").join("bus")),
        };
        let Some(dir) = dir else { return };
        // GIO polls for a directory that does not exist yet; IBus
        // creates this one with the same mode itself.
        let _ = std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&dir);
        let monitor = match gio::File::for_path(&dir)
            .monitor_directory(gio::FileMonitorFlags::NONE, gio::Cancellable::NONE)
        {
            Ok(monitor) => monitor,
            Err(e) => {
                eprintln!(
                    "tuna-shell-gtk: IBus panel: cannot watch {}: {e}",
                    dir.display()
                );
                return;
            }
        };
        let weak = Rc::downgrade(self);
        monitor.connect_changed(move |_, _, _, event| {
            let written = matches!(
                event,
                gio::FileMonitorEvent::Created
                    | gio::FileMonitorEvent::Changed
                    | gio::FileMonitorEvent::ChangesDoneHint
                    | gio::FileMonitorEvent::MovedIn
                    | gio::FileMonitorEvent::Renamed
            );
            if let Some(ui) = weak.upgrade().filter(|_| written) {
                ui.missed.set(ui.connecting.get());
                ui.connect();
            }
        });
        *self.address_monitor.borrow_mut() = Some(monitor);
    }

    /// Serve org.freedesktop.IBus.Panel on IBus's bus and take its name.
    fn serve(self: &Rc<Self>, conn: gio::DBusConnection) {
        let info = match gio::DBusNodeInfo::for_xml(XML) {
            Ok(node) => node.lookup_interface(PANEL_NAME),
            Err(e) => {
                eprintln!("tuna-shell-gtk: IBus panel interface: {e}");
                return;
            }
        };
        let Some(info) = info else { return };
        self.properties.connect(&conn);
        let weak = Rc::downgrade(self);
        let registered = conn
            .register_object(PANEL_PATH, &info)
            .method_call(move |conn, sender, _, _, method, params, invocation| {
                if matches!(
                    method,
                    "RegisterProperties"
                        | "UpdateProperty"
                        | "FocusIn"
                        | "FocusOut"
                        | "DestroyContext"
                        | "ContentType"
                ) {
                    let Some(ui) = weak.upgrade() else {
                        invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.Disconnected",
                            "Panel no longer available",
                        );
                        return;
                    };
                    if let Err(error) = ui.properties.method(&conn, sender, method, &params) {
                        // An unsupported new property peer does not suppress
                        // the existing daemon FocusOut candidate-hide path.
                        if method == "FocusOut" && sender == Some("org.freedesktop.DBus") {
                            invocation.return_value(None);
                            ui.method(method, &params);
                            return;
                        }
                        invocation.return_dbus_error(error, "Property call rejected");
                        return;
                    }
                }
                if method == "ProcessKeyEvent" {
                    // The emoji extension's keys; GNOME's panel takes none.
                    invocation.return_value(Some(&(false,).to_variant()));
                } else {
                    invocation.return_value(None);
                }
                if let Some(ui) = weak.upgrade() {
                    ui.method(method, &params);
                }
            })
            .build();
        if let Err(e) = registered {
            eprintln!("tuna-shell-gtk: IBus panel object: {e}");
            self.retry_later();
            return;
        }
        let weak = Rc::downgrade(self);
        let owned_conn = conn.clone();
        conn.call(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "RequestName",
            Some(&(PANEL_NAME, NAME_FLAGS).to_variant()),
            glib::VariantTy::new("(u)").ok(),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
            move |reply| {
                let code = reply.map(|r| r.child_value(0).get::<u32>());
                if let Some(ui) = weak.upgrade() {
                    ui.properties
                        .name_acquired(&owned_conn, matches!(code, Ok(Some(1 | 4))));
                }
                match code {
                    // DBUS_REQUEST_NAME_REPLY_PRIMARY_OWNER / ALREADY_OWNER.
                    Ok(Some(1 | 4)) => {
                        // One write: eprintln! writes each format piece
                        // separately, and the IBus bridge shares this
                        // stderr, so its lines could split the proof's
                        // marker (journey run 40988329984).
                        let line = format!(
                            "tuna-shell-gtk: IBus panel: owns {PANEL_NAME} on the IBus bus\n"
                        );
                        eprint!("{line}");
                    }
                    Ok(code) => {
                        eprintln!("tuna-shell-gtk: IBus panel: {PANEL_NAME} not owned ({code:?})")
                    }
                    Err(e) => eprintln!("tuna-shell-gtk: IBus panel: RequestName: {e}"),
                }
            },
        );
        // GDBus emits `closed` on this (the main) thread's context.
        let weak = Rc::downgrade(self);
        conn.connect_local("closed", false, move |_| {
            if let Some(ui) = weak.upgrade() {
                ui.closed();
            }
            None
        });
        let gone = conn.is_closed();
        self.conn.replace(Some(conn));
        if gone {
            self.closed();
        }
    }
}

/// Become IBus's panel when IBus is installed: connect to its bus when
/// its address file appears or changes (tuna-ibus-bridge starts the
/// daemon), and again after the bus closes.
pub fn start(app: &gtk::Application, properties: Rc<crate::ibus_property_menu::PropertyMenu>) {
    if !ibus_installed() {
        return;
    }
    let ui = CandidatePopup::new(app, properties);
    if std::env::var("IBUS_ADDRESS")
        .ok()
        .is_none_or(|a| a.is_empty())
    {
        ui.watch_address_dir();
    }
    ui.connect();
    // The popup lives as long as the shell, like the windows it owns.
    std::mem::forget(ui);
}

/// The candidate popup with a page of three and its page buttons, for the
/// accessible bounds test.
#[cfg(test)]
pub(crate) fn bounds_preview(
    app: &gtk::Application,
    vertical: bool,
) -> (gtk::Window, Box<dyn std::any::Any>) {
    let properties = crate::ibus_property_menu::PropertyMenu::new(Rc::new(|| false));
    let ui = CandidatePopup::new(app, properties);
    ui.set_table(&Page {
        indexes: ["1", "2", "3"].map(str::to_owned).to_vec(),
        candidates: ["a", "b", "c"].map(str::to_owned).to_vec(),
        cursor: Some(0),
        vertical,
        buttons: Some((true, true)),
    });
    ui.state.borrow_mut().table_visible = true;
    ui.update_visibility();
    (ui.window.clone(), Box::new(ui))
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_ibus::text_variant as text;

    fn texts(items: &[&str]) -> glib::Variant {
        glib::Variant::array_from_iter_with_type(
            glib::VariantTy::VARIANT,
            items.iter().copied().map(text),
        )
    }

    /// A table as libibus serializes one.
    fn serialized(
        page_size: u32,
        cursor: u32,
        orientation: i32,
        items: &[&str],
        labels: &[&str],
    ) -> glib::Variant {
        glib::Variant::from_variant(&glib::Variant::tuple_from_iter([
            "IBusLookupTable".to_variant(),
            glib::VariantDict::new(None).end(),
            page_size.to_variant(),
            cursor.to_variant(),
            true.to_variant(),
            false.to_variant(),
            orientation.to_variant(),
            texts(items),
            texts(labels),
        ]))
    }

    #[test]
    fn a_serialized_lookup_table_is_read_like_libibus() {
        let v = serialized(5, 1, 2, &["你", "尼", "泥"], &[]);
        assert_eq!(
            v.as_variant().unwrap().type_().as_str(),
            "(sa{sv}uubbiavav)"
        );
        let table = lookup_table(&v).unwrap();
        assert_eq!(table.page_size, 5);
        assert_eq!(table.cursor_pos, 1);
        assert!(table.cursor_visible);
        assert!(!table.round);
        assert_eq!(table.orientation, 2);
        assert_eq!(table.candidates, ["你", "尼", "泥"]);
        assert!(table.labels.is_empty());
        // Not a table.
        assert_eq!(lookup_table(&text("ni")), None);
    }

    #[test]
    fn raw_and_nested_lookup_variants_decode_without_native_type_assertions() {
        let boxed = serialized(5, 1, 2, &["你", "尼"], &[]);
        let expected = lookup_table(&boxed);
        assert_eq!(lookup_table(&boxed.as_variant().unwrap()), expected);
        assert_eq!(lookup_table(&glib::Variant::from_variant(&boxed)), expected);
        for value in ["not a container".to_variant(), 42u32.to_variant()] {
            assert_eq!(lookup_table(&value), None);
        }
    }

    #[test]
    fn the_page_holds_the_cursor_with_gnome_index_labels() {
        let table = lookup_table(&serialized(5, 1, 2, &["你", "尼", "泥"], &[])).unwrap();
        let page = table.page();
        assert_eq!(page.candidates, ["你", "尼", "泥"]);
        assert_eq!(page.indexes, ["1", "2", "3"]);
        assert_eq!(page.cursor, Some(1));
        // SYSTEM draws vertically, as in GNOME.
        assert!(page.vertical);
        assert_eq!(page.buttons, None);
    }

    #[test]
    fn later_pages_and_labels_and_horizontal_tables() {
        let items = ["a", "b", "c", "d", "e", "f", "g"];
        let table = LookupTable {
            page_size: 3,
            cursor_pos: 4,
            cursor_visible: true,
            round: false,
            orientation: HORIZONTAL,
            candidates: items.iter().map(|s| s.to_string()).collect(),
            labels: vec!["x".into(), String::new()],
        };
        let page = table.page();
        assert_eq!(page.candidates, ["d", "e", "f"]);
        assert_eq!(page.indexes, ["x", "2", "3"]);
        assert_eq!(page.cursor, Some(1));
        assert!(!page.vertical);
        assert_eq!(page.buttons, Some((true, true)));
        // The last page: no next unless the table wraps around.
        let last = LookupTable {
            cursor_pos: 6,
            ..table.clone()
        }
        .page();
        assert_eq!(last.candidates, ["g"]);
        assert_eq!(last.buttons, Some((true, false)));
        let round = LookupTable {
            cursor_pos: 0,
            round: true,
            ..table.clone()
        }
        .page();
        assert_eq!(round.buttons, Some((true, true)));
        // A hidden cursor highlights nothing.
        let hidden = LookupTable {
            cursor_visible: false,
            ..table
        }
        .page();
        assert_eq!(hidden.cursor, None);
    }

    #[test]
    fn the_popup_sits_under_the_cursor_and_stays_on_the_monitor() {
        let monitor = (0, 0, 1280, 800);
        // 6px under a 20px-tall cursor, left edges aligned.
        assert_eq!(place((100, 200, 2, 20), monitor, (120, 110)), (100, 226));
        // Near the right edge: pulled back onto the monitor.
        assert_eq!(place((1250, 200, 2, 20), monitor, (120, 110)), (1160, 226));
        // Near the bottom: flipped above the cursor.
        assert_eq!(place((100, 750, 2, 20), monitor, (120, 110)), (100, 634));
        // A second monitor's coordinates are its own.
        assert_eq!(
            place((1380, 200, 2, 20), (1280, 0, 1280, 800), (120, 110)),
            (100, 226)
        );
    }

    /// GNOME 51.2's popup under the proofs' engine, from
    /// `ibus-candidates.json` of `gnome-reference-capture` run 51494957184
    /// (docs/gnome-parity.md lists every figure). Rectangles are
    /// `(x, y, width, height)` on a 1280x800 stage.
    mod gnome51 {
        pub const MONITOR: (i32, i32, i32, i32) = (0, 0, 1280, 800);
        pub const CARET: (i32, i32, i32, i32) = (433, 419, 0, 32);
        pub const POPUP: (i32, i32, i32, i32) = (433, 457, 68, 119);
        pub const ARROW_RISE: i32 = 6;
        pub const SPACING: i32 = 6;
        pub const ROWS: [(i32, i32, i32, i32); 3] =
            [(440, 464, 54, 35), (440, 499, 54, 35), (440, 534, 54, 35)];
        /// The first row's index label and candidate text.
        pub const INDEX: (i32, i32, i32, i32) = (452, 470, 12, 23);
        pub const TEXT: (i32, i32, i32, i32) = (464, 470, 15, 23);
        pub const FONT_PX: f64 = 14.666;
    }

    /// `property` of the popup's style.css rule for `selector`.
    fn css(selector: &str, property: &str) -> &'static str {
        let rule = format!("\nwindow.tuna-ibus-candidates{selector} {{");
        let body = include_str!("style.css")
            .split_once(&rule)
            .unwrap_or_else(|| panic!("no rule for {selector}"))
            .1;
        body[..body.find('}').unwrap()]
            .split(';')
            // A declaration may follow a comment.
            .map(|d| d.rsplit("*/").next().unwrap().trim())
            .find_map(|d| d.strip_prefix(&format!("{property}: ")))
            .unwrap_or_else(|| panic!("{selector} has no {property}"))
    }

    #[test]
    fn the_popup_is_placed_where_gnome_51_placed_it() {
        assert_eq!(ARROW_RISE, gnome51::ARROW_RISE);
        let (x, y, width, height) = gnome51::POPUP;
        assert_eq!(
            place(gnome51::CARET, gnome51::MONITOR, (width, height)),
            (x, y)
        );
    }

    #[test]
    fn the_popup_is_styled_like_gnome_51s() {
        let content = " .candidate-popup-content";
        // GNOME's 6px padding inside a 1px border.
        assert_eq!(css(" .candidate-popup-inner", "margin"), "7px");
        assert_eq!(css(content, "outline"), "1px solid #424247");
        assert_eq!(css(content, "outline-offset"), "-1px");
        assert_eq!(css(content, "border-radius"), "12px");
        assert_eq!(css(content, "background-color"), "#36363a");
        assert_eq!(css(content, "color"), "#ffffff");
        assert_eq!(css(content, "margin"), format!("{SHADOW}px"));
        let row = " .candidate-box";
        assert_eq!(css(row, "padding"), "6px 12px");
        assert_eq!(css(row, "border-radius"), "8px");
        assert_eq!(css(" .candidate-index", "padding"), "0 6px 0 0");
        assert_eq!(css(" .candidate-index", "color"), "#9b9b9d");
        // The selected row is the session accent, GNOME's blue by default.
        let selected = " .candidate-box:selected";
        assert_eq!(css(selected, "background-color"), "@accent_bg_color");
        assert_eq!(css(selected, "color"), "@accent_fg_color");
        assert_eq!(crate::logic::accent_hex("blue"), "#3584e4");
        // 11pt at 96 dpi.
        assert!(css("", "font-family").starts_with("\"Adwaita Sans\""));
        let points: f64 = css("", "font-size").trim_end_matches("pt").parse().unwrap();
        assert!((points * 96.0 / 72.0 - gnome51::FONT_PX).abs() < 0.001);
    }

    /// The popup [`CandidatePopup::new`] builds, laid out by GTK from the
    /// engine's table: its rows sit where GNOME 51.2's do, given labels as
    /// high as GNOME's (that height is the CJK font's), and the index text
    /// is at the top of its row. The gtk-shell job runs this alone under
    /// private Xvfb with `TUNA_REQUIRE_IBUS_CANDIDATES_GTK=1`, as
    /// gtk::init() takes the default main context for good, and requires
    /// its pass marker; anywhere else it skips.
    #[test]
    fn actual_gtk_candidate_rows_are_laid_out_like_gnome_51s() {
        if std::env::var("TUNA_REQUIRE_IBUS_CANDIDATES_GTK").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_candidate_rows_are_laid_out_like_gnome_51s: needs TUNA_REQUIRE_IBUS_CANDIDATES_GTK=1");
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        gtk::init().expect("actual GTK display required");
        let css = gtk::CssProvider::new();
        css.load_from_string(include_str!("style.css"));
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
        );
        let app = gtk::Application::builder()
            .application_id("org.tuna.IbusCandidatesProof")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let properties = crate::ibus_property_menu::PropertyMenu::new(Rc::new(|| false));
        let ui = CandidatePopup::new(&app, properties);
        for row in &ui.rows {
            row.label.set_size_request(-1, gnome51::TEXT.3);
        }
        // Latin texts: no fallback font can make a label higher than that.
        let table = serialized(5, 0, 2, &["a", "b", "c"], &[]);
        ui.method(
            "UpdateLookupTable",
            &glib::Variant::tuple_from_iter([table, true.to_variant()]),
        );
        let shown = &ui.rows[..gnome51::ROWS.len()];
        let end = std::time::Instant::now() + Duration::from_secs(10);
        while shown.iter().any(|row| row.label.height() == 0) {
            assert!(
                std::time::Instant::now() < end,
                "the popup was never laid out"
            );
            if !glib::MainContext::default().iteration(false) {
                std::thread::sleep(Duration::from_millis(2));
            }
        }

        // `(x, y, width, height)` from the popup's top-left, as GNOME's.
        let bounds = |widget: &gtk::Widget| {
            let b = widget.compute_bounds(&ui.content).unwrap();
            [b.x(), b.y(), b.width(), b.height()].map(|v| v.round() as i32)
        };
        let [left, top, width, height] = bounds(ui.content.upcast_ref());
        let (popup_x, popup_y, popup_width, popup_height) = gnome51::POPUP;
        assert_eq!(height, popup_height);
        for (i, (row, (x, y, w, h))) in shown.iter().zip(gnome51::ROWS).enumerate() {
            let [row_x, row_y, row_width, row_height] = bounds(row.row.upcast_ref());
            assert_eq!(
                (row_x - left, row_y - top, row_height),
                (x - popup_x, y - popup_y, h),
                "row {i}"
            );
            // Widths follow the font; the room beside the row does not.
            assert_eq!(width - row_width, popup_width - w, "row {i}");
            let [index_x, index_y, index_width, index_height] = bounds(row.index.upcast_ref());
            let [text_x, text_y, _, text_height] = bounds(row.label.upcast_ref());
            let (gnome_x, gnome_y, _, gnome_height) = gnome51::INDEX;
            assert_eq!(
                (index_x - row_x, index_y - row_y, index_height),
                (
                    gnome_x - gnome51::ROWS[0].0,
                    gnome_y - gnome51::ROWS[0].1,
                    gnome_height
                ),
                "index {i}"
            );
            assert_eq!(
                (text_x, text_y, text_height),
                (index_x + index_width, index_y, index_height),
                "text {i}"
            );
            // Lower than its label, the digit would sink if it were centred.
            let digit = row.index.layout().pixel_size().1;
            assert!(digit + 2 <= index_height, "{digit}px digit {i}");
            assert_eq!(row.index.layout_offsets().1, 0, "digit {i} is at the top");
            assert_eq!(
                row.row.state_flags().contains(gtk::StateFlags::SELECTED),
                i == 0
            );
        }
        assert!(ui.rows[shown.len()..].iter().all(|r| !r.row.is_visible()));
        assert!(!ui.buttons.is_visible(), "one page has no page buttons");
        // Between the texts and the candidates, when both show.
        assert_eq!(ui.content.spacing(), gnome51::SPACING);
        println!(
            "IBUS-CANDIDATE-ROWS pass the candidate rows and their labels sit where GNOME 51.2's do, the index at the top of its row"
        );
    }
}
