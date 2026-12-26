//! The keyboard shortcuts overlay's window: what [`crate::shortcuts_overlay`]
//! lists, drawn with GTK and libadwaita.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use libadwaita as adw;
use libadwaita::prelude::*;

use tuna_shell_control::{MOD_ALT, MOD_CTRL, MOD_LOGO, MOD_SHIFT};

use crate::layout_mode::Layout;
use crate::shortcuts_overlay::{
    empty_state, entries, key_caps, own_bindings, visible, Category, Entry, Watched, NAMESPACE,
    TITLE, TOURS,
};

const CSS: &str = "
.tuna-shortcuts {
  background-color: @dialog_bg_color;
  color: @dialog_fg_color;
  border-radius: 15px;
  box-shadow: 0 1px 3px 1px rgba(0, 0, 0, 0.25), 0 0 0 1px rgba(0, 0, 0, 0.5);
  font-family: \"Adwaita Sans\", \"Cantarell\", sans-serif;
  font-size: 11pt;
}
.tuna-shortcuts .tuna-shortcuts-header { margin: 12px 18px; }
.tuna-shortcuts .tuna-shortcuts-sidebar { background: transparent; padding: 0; margin: 6px; }
.tuna-shortcuts .tuna-shortcuts-results { margin: 12px 18px 18px 18px; }
.tuna-shortcuts .tuna-shortcuts-modifiers { margin: 0 18px 12px 18px; }
.tuna-shortcuts .tuna-shortcuts-footer { margin: 9px 18px; }
.tuna-keycap {
  min-width: 20px;
  min-height: 24px;
  padding: 1px 7px;
  border-radius: 6px;
  background-color: alpha(currentColor, 0.1);
  box-shadow: inset 0 -2px alpha(currentColor, 0.15);
  font-size: smaller;
  font-weight: bold;
}
.tuna-shortcut-row.uses-held .tuna-keycap {
  background-color: @accent_bg_color;
  color: @accent_fg_color;
  box-shadow: inset 0 -2px alpha(black, 0.2);
}
.tuna-shortcut-row.held-dimmed { opacity: 0.45; }
.tuna-modifier-cap:checked .tuna-keycap,
.tuna-modifier-cap.held .tuna-keycap {
  background-color: @accent_bg_color;
  color: @accent_fg_color;
}
.tuna-modifier-cap { padding: 2px; min-height: 0; min-width: 0; }
.tuna-gesture-chip {
  padding: 1px 8px;
  border-radius: 99px;
  background-color: alpha(currentColor, 0.07);
  font-size: smaller;
}
.tuna-scroll-tag {
  padding: 1px 8px;
  border-radius: 99px;
  background-color: alpha(@accent_bg_color, 0.25);
  font-size: smaller;
}
";

/// A chord's caps, side by side.
fn chord_widget(accel: &str) -> Option<gtk::Box> {
    let caps = key_caps(accel)?;
    let chord = gtk::Box::new(gtk::Orientation::Horizontal, 4);
    chord.set_valign(gtk::Align::Center);
    for cap in caps {
        let label = gtk::Label::new(Some(&cap));
        label.add_css_class("tuna-keycap");
        chord.append(&label);
    }
    Some(chord)
}

/// The card's size where the output has room for it; a smaller output, or
/// Large Text, shrinks it down to its content's minimum.
const CARD_SIZE: (i32, i32) = (860, 580);
/// Kept free between the card and the output's edges.
const CARD_MARGIN: i32 = 24;
/// Between a row's title and its chords (libadwaita's `border-spacing`),
/// between the chords, and between their lines when they wrap.
const KEYS_SPACING: i32 = 6;

mod closure_layout {
    use super::*;
    use gtk::subclass::prelude::*;
    use std::cell::OnceCell;

    type Measure = dyn Fn(&gtk::Widget, gtk::Orientation, i32) -> (i32, i32);
    type Allocate = dyn Fn(&gtk::Widget, i32, i32);

    #[derive(Default)]
    pub struct ClosureLayoutImp {
        pub measure: OnceCell<Box<Measure>>,
        pub allocate: OnceCell<Box<Allocate>>,
    }

    #[gtk::glib::object_subclass]
    impl ObjectSubclass for ClosureLayoutImp {
        const NAME: &'static str = "TunaShortcutsLayout";
        type Type = super::ClosureLayout;
        type ParentType = gtk::LayoutManager;
    }

    impl ObjectImpl for ClosureLayoutImp {}

    impl LayoutManagerImpl for ClosureLayoutImp {
        fn request_mode(&self, _: &gtk::Widget) -> gtk::SizeRequestMode {
            gtk::SizeRequestMode::HeightForWidth
        }

        fn measure(
            &self,
            widget: &gtk::Widget,
            orientation: gtk::Orientation,
            for_size: i32,
        ) -> (i32, i32, i32, i32) {
            let (min, nat) = self
                .measure
                .get()
                .map_or((0, 0), |measure| measure(widget, orientation, for_size));
            (min, nat, -1, -1)
        }

        fn allocate(&self, widget: &gtk::Widget, width: i32, height: i32, _: i32) {
            if let Some(allocate) = self.allocate.get() {
                allocate(widget, width, height);
            }
        }
    }
}

gtk::glib::wrapper! {
    /// `GtkCustomLayout`, which gtk-rs does not bind, height for width.
    pub struct ClosureLayout(ObjectSubclass<closure_layout::ClosureLayoutImp>)
        @extends gtk::LayoutManager;
}

impl ClosureLayout {
    /// `measure` returns the minimum and natural size.
    fn new(
        measure: impl Fn(&gtk::Widget, gtk::Orientation, i32) -> (i32, i32) + 'static,
        allocate: impl Fn(&gtk::Widget, i32, i32) + 'static,
    ) -> Self {
        use gtk::subclass::prelude::ObjectSubclassIsExt;
        let layout: Self = gtk::glib::Object::new();
        let _ = layout.imp().measure.set(Box::new(measure));
        let _ = layout.imp().allocate.set(Box::new(allocate));
        layout
    }
}

/// Lay out one child, asking for `natural(orientation, measured)` where
/// there is room and never for more than the child's own minimum.
fn fit_layout(natural: impl Fn(gtk::Orientation, i32) -> i32 + 'static) -> ClosureLayout {
    ClosureLayout::new(
        move |widget, orientation, for_size| {
            let Some(child) = widget.first_child() else {
                return (0, 0);
            };
            let (min, nat, _, _) = child.measure(orientation, for_size);
            (min, natural(orientation, nat).max(min))
        },
        allocate_child,
    )
}

/// The widths of a row's title and keys, each a `(minimum, natural)`, in
/// `width`: both natural sizes where they fit (the title takes the rest),
/// else the title keeps its natural width up to half the spare room and the
/// keys wrap in what is left.
fn split_row(title: (i32, i32), keys: (i32, i32), width: i32) -> (i32, i32) {
    let spare = (width - title.0 - keys.0).max(0);
    let title_width = title
        .1
        .min(title.0 + spare / 2)
        .max(width - keys.1)
        .max(title.0);
    (title_width, (width - title_width).max(keys.0))
}

/// Lay out an `AdwActionRow`'s header: its title, then its keys. `GtkBox`
/// measures wrapping children at other widths than it then gives them, and
/// underestimates their minimum height, which is all `GtkListBox` gives a
/// row: wrapped keys would overlap the next row.
fn row_layout(spacing: i32) -> ClosureLayout {
    fn title_and_keys(header: &gtk::Widget) -> Option<(gtk::Widget, gtk::Widget)> {
        let mut shown = std::iter::successors(header.first_child(), |w| w.next_sibling())
            .filter(|w| w.should_layout());
        Some((shown.next()?, shown.last()?))
    }
    fn width_of(widget: &gtk::Widget) -> (i32, i32) {
        let (min, nat, _, _) = widget.measure(gtk::Orientation::Horizontal, -1);
        (min, nat)
    }
    ClosureLayout::new(
        move |header, orientation, for_size| {
            let Some((title, keys)) = title_and_keys(header) else {
                return (0, 0);
            };
            let (t, k) = (width_of(&title), width_of(&keys));
            if orientation == gtk::Orientation::Horizontal {
                return (t.0 + spacing + k.0, t.1 + spacing + k.1);
            }
            let width = if for_size < 0 {
                t.1 + k.1
            } else {
                for_size - spacing
            };
            let (title_width, keys_width) = split_row(t, k, width);
            let height = title
                .measure(orientation, title_width)
                .1
                .max(keys.measure(orientation, keys_width).1);
            (height, height)
        },
        move |header, width, height| {
            let Some((title, keys)) = title_and_keys(header) else {
                return;
            };
            let (title_width, keys_width) =
                split_row(width_of(&title), width_of(&keys), width - spacing);
            let (title_x, keys_x) = if header.direction() == gtk::TextDirection::Rtl {
                (keys_width + spacing, 0)
            } else {
                (0, title_width + spacing)
            };
            title.size_allocate(&gtk::Allocation::new(title_x, 0, title_width, height), -1);
            keys.size_allocate(&gtk::Allocation::new(keys_x, 0, keys_width, height), -1);
        },
    )
}

fn allocate_child(widget: &gtk::Widget, width: i32, height: i32) {
    if let Some(child) = widget.first_child() {
        child.allocate(width, height, -1, None);
    }
}

/// Split items of these widths into lines no wider than `width` (an item
/// wider than that has its own line).
fn wrap_lines(widths: &[i32], spacing: i32, width: i32) -> Vec<std::ops::Range<usize>> {
    let mut lines = Vec::new();
    let (mut start, mut used) = (0, 0);
    for (i, item) in widths.iter().enumerate() {
        if i > start && used + spacing + item > width {
            lines.push(start..i);
            start = i;
        }
        used = if i == start {
            *item
        } else {
            used + spacing + item
        };
    }
    if start < widths.len() {
        lines.push(start..widths.len());
    }
    lines
}

/// A row's chords, gestures and tags: one line where it fits, else
/// wrapped, each line at the row's end. (`AdwWrapBox` needs libadwaita 1.7.)
fn keys_box() -> gtk::Box {
    fn children(widget: &gtk::Widget) -> Vec<gtk::Widget> {
        std::iter::successors(widget.first_child(), |w| w.next_sibling())
            .filter(|w| w.should_layout())
            .collect()
    }
    fn widths(items: &[gtk::Widget]) -> Vec<i32> {
        items
            .iter()
            .map(|w| w.measure(gtk::Orientation::Horizontal, -1).1)
            .collect()
    }
    fn line_height(line: &[gtk::Widget]) -> i32 {
        line.iter()
            .map(|w| w.measure(gtk::Orientation::Vertical, -1).1)
            .max()
            .unwrap_or(0)
    }
    let keys = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    keys.set_valign(gtk::Align::Center);
    keys.set_margin_top(KEYS_SPACING);
    keys.set_margin_bottom(KEYS_SPACING);
    keys.set_layout_manager(Some(ClosureLayout::new(
        |widget, orientation, for_size| {
            let items = children(widget);
            let widths = widths(&items);
            let gaps = |n: usize| KEYS_SPACING * n.saturating_sub(1) as i32;
            if orientation == gtk::Orientation::Horizontal {
                let min = widths.iter().copied().max().unwrap_or(0);
                return (min, widths.iter().sum::<i32>() + gaps(items.len()));
            }
            let width = if for_size < 0 { i32::MAX } else { for_size };
            let lines = wrap_lines(&widths, KEYS_SPACING, width);
            let height = lines
                .iter()
                .map(|line| line_height(&items[line.clone()]))
                .sum::<i32>()
                + gaps(lines.len());
            (height, height)
        },
        |widget, width, _| {
            let items = children(widget);
            let widths = widths(&items);
            let rtl = widget.direction() == gtk::TextDirection::Rtl;
            let mut y = 0;
            for line in wrap_lines(&widths, KEYS_SPACING, width) {
                let height = line_height(&items[line.clone()]);
                let used = widths[line.clone()].iter().sum::<i32>()
                    + KEYS_SPACING * (line.len() as i32 - 1);
                let mut x = width - used;
                for i in line {
                    let at = if rtl { width - x - widths[i] } else { x };
                    items[i].size_allocate(&gtk::Allocation::new(at, y, widths[i], height), -1);
                    x += widths[i] + KEYS_SPACING;
                }
                y += height + KEYS_SPACING;
            }
        },
    )));
    keys
}

/// How much wider than its minimum the result list is with every row's
/// keys on one line: the width the card asks for.
fn unwrapped_extra(rows: &[(adw::ActionRow, gtk::Box)]) -> i32 {
    let mut wrapped = 0;
    let mut unwrapped = 0;
    for (row, keys) in rows {
        let row_min = row.measure(gtk::Orientation::Horizontal, -1).0;
        let (min, nat, _, _) = keys.measure(gtk::Orientation::Horizontal, -1);
        wrapped = wrapped.max(row_min);
        unwrapped = unwrapped.max(row_min - min + nat);
    }
    unwrapped - wrapped
}

const MODIFIERS: [(u32, &str); 4] = [
    (MOD_LOGO, "Super"),
    (MOD_CTRL, "Ctrl"),
    (MOD_ALT, "Alt"),
    (MOD_SHIFT, "Shift"),
];

fn mods_from_state(state: gtk::gdk::ModifierType) -> u32 {
    use gtk::gdk::ModifierType as M;
    let mut bits = 0;
    if state.contains(M::SUPER_MASK) {
        bits |= MOD_LOGO;
    }
    if state.contains(M::CONTROL_MASK) {
        bits |= MOD_CTRL;
    }
    if state.contains(M::ALT_MASK) {
        bits |= MOD_ALT;
    }
    if state.contains(M::SHIFT_MASK) {
        bits |= MOD_SHIFT;
    }
    bits
}

/// Starts a layout's tour.
type StartTour = Rc<dyn Fn(Layout)>;

/// The overlay.
pub struct ShortcutsOverlay {
    window: gtk::Window,
    fade: crate::transient::ModalFade,
    search: gtk::SearchEntry,
    sidebar: gtk::ListBox,
    results: gtk::Box,
    modifier_caps: Vec<(u32, gtk::ToggleButton)>,
    watched: Watched,
    entries: RefCell<Vec<Entry>>,
    rows: RefCell<Vec<(adw::ActionRow, Entry)>>,
    /// Each row with its keys, for the result list's preferred width.
    row_keys: Rc<RefCell<Vec<(adw::ActionRow, gtk::Box)>>>,
    category: Cell<Category>,
    /// Modifiers physically held in the overlay.
    held: Cell<u32>,
    /// The footer with the tours' controls, hidden until [`Self::set_tour`].
    footer: gtk::Box,
    take_tour: [(Layout, gtk::Button); 3],
    /// Starts a layout's tour.
    tour: RefCell<Option<StartTour>>,
    /// A tour was asked for, and starts once the overlay is gone.
    tour_due: Cell<Option<Layout>>,
}

impl ShortcutsOverlay {
    pub fn new(app: &gtk::Application) -> Rc<Self> {
        if let Some(display) = gtk::gdk::Display::default() {
            let provider = gtk::CssProvider::new();
            provider.load_from_string(CSS);
            gtk::style_context_add_provider_for_display(
                &display,
                &provider,
                gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
            );
        }
        let window = gtk::Window::new();
        window.set_application(Some(app));
        window.set_title(Some(TITLE));
        // The ModalDialog vignette behind it, as the run dialog has.
        window.add_css_class("tuna-end-session");
        window.add_css_class("tuna-shortcuts-window");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(NAMESPACE));
        for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        window.set_keyboard_mode(KeyboardMode::Exclusive);

        let card = gtk::Box::new(gtk::Orientation::Vertical, 0);
        card.add_css_class("tuna-shortcuts");
        card.set_overflow(gtk::Overflow::Hidden);
        card.set_accessible_role(gtk::AccessibleRole::Dialog);
        card.update_property(&[gtk::accessible::Property::Label(TITLE)]);

        let header = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        header.add_css_class("tuna-shortcuts-header");
        let title = gtk::Label::new(Some(TITLE));
        title.add_css_class("title-2");
        title.set_hexpand(true);
        title.set_xalign(0.0);
        title.set_ellipsize(gtk::pango::EllipsizeMode::End);
        let search = gtk::SearchEntry::new();
        search.set_placeholder_text(Some("Search shortcuts"));
        search.set_width_chars(12);
        search.set_max_width_chars(28);
        search.update_property(&[gtk::accessible::Property::Label("Search shortcuts")]);
        let close = gtk::Button::from_icon_name("window-close-symbolic");
        close.add_css_class("circular");
        close.add_css_class("flat");
        close.set_valign(gtk::Align::Center);
        close.set_tooltip_text(Some("Close"));
        close.update_property(&[gtk::accessible::Property::Label("Close")]);
        header.append(&title);
        header.append(&search);
        header.append(&close);
        card.append(&header);

        // ChromeOS's keyboard view, reduced to the modifiers: held or
        // toggled, a cap lights the shortcuts that use it.
        let modifiers = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        modifiers.add_css_class("tuna-shortcuts-modifiers");
        let hint = gtk::Label::new(Some("Hold or select a modifier to see its shortcuts"));
        hint.add_css_class("dimmed");
        hint.set_xalign(0.0);
        hint.set_hexpand(true);
        hint.set_wrap(true);
        modifiers.append(&hint);
        let mut modifier_caps = Vec::new();
        for (bit, name) in MODIFIERS {
            let cap = gtk::Label::new(Some(name));
            cap.add_css_class("tuna-keycap");
            let toggle = gtk::ToggleButton::new();
            toggle.set_child(Some(&cap));
            toggle.add_css_class("flat");
            toggle.add_css_class("tuna-modifier-cap");
            toggle.update_property(&[gtk::accessible::Property::Label(&format!(
                "Show shortcuts using {name}"
            ))]);
            modifiers.append(&toggle);
            modifier_caps.push((bit, toggle));
        }
        card.append(&modifiers);
        card.append(&gtk::Separator::new(gtk::Orientation::Horizontal));

        let body = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        body.set_vexpand(true);
        let sidebar = gtk::ListBox::new();
        sidebar.add_css_class("navigation-sidebar");
        sidebar.add_css_class("tuna-shortcuts-sidebar");
        sidebar.set_selection_mode(gtk::SelectionMode::Browse);
        sidebar.update_property(&[gtk::accessible::Property::Label("Categories")]);
        for category in Category::ALL {
            let row_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
            row_box.set_margin_top(6);
            row_box.set_margin_bottom(6);
            row_box.set_margin_start(6);
            row_box.set_margin_end(6);
            row_box.append(&gtk::Image::from_icon_name(category.icon()));
            let label = gtk::Label::new(Some(category.title()));
            label.set_xalign(0.0);
            row_box.append(&label);
            let row = gtk::ListBoxRow::new();
            row.set_child(Some(&row_box));
            row.update_property(&[gtk::accessible::Property::Label(category.title())]);
            sidebar.append(&row);
        }
        let sidebar_scroll = gtk::ScrolledWindow::new();
        sidebar_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        sidebar_scroll.set_child(Some(&sidebar));
        sidebar_scroll.set_size_request(230, -1);
        body.append(&sidebar_scroll);
        body.append(&gtk::Separator::new(gtk::Orientation::Vertical));
        let results = gtk::Box::new(gtk::Orientation::Vertical, 12);
        results.add_css_class("tuna-shortcuts-results");
        let results_scroll = gtk::ScrolledWindow::new();
        results_scroll.set_policy(gtk::PolicyType::Never, gtk::PolicyType::Automatic);
        results_scroll.set_hexpand(true);
        // The card is as wide as unwrapped keys need, where that fits.
        let row_keys = Rc::new(RefCell::new(Vec::new()));
        let results_fit = gtk::Box::new(gtk::Orientation::Vertical, 0);
        {
            let row_keys = row_keys.clone();
            let results = results.downgrade();
            results_fit.set_layout_manager(Some(fit_layout(move |orientation, nat| match results
                .upgrade()
            {
                Some(results) if orientation == gtk::Orientation::Horizontal => {
                    results.measure(orientation, -1).0 + unwrapped_extra(&row_keys.borrow())
                }
                _ => nat,
            })));
        }
        results_fit.append(&results);
        results_scroll.set_propagate_natural_width(true);
        results_scroll.set_child(Some(&results_fit));
        body.append(&results_scroll);
        card.append(&body);
        let footer = gtk::Box::new(gtk::Orientation::Vertical, 0);
        footer.set_visible(false);
        footer.append(&gtk::Separator::new(gtk::Orientation::Horizontal));
        let footer_row = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        footer_row.add_css_class("tuna-shortcuts-footer");
        let take_tour = TOURS.map(|(layout, title, _)| {
            let button = gtk::Button::with_label(title);
            button.update_property(&[gtk::accessible::Property::Label(title)]);
            button.add_css_class("tuna-shortcuts-tour");
            button.set_halign(gtk::Align::End);
            footer_row.append(&button);
            (layout, button)
        });
        // All at the end of the row.
        take_tour[0].1.set_hexpand(true);
        footer.append(&footer_row);
        card.append(&footer);
        let fit = gtk::Box::new(gtk::Orientation::Vertical, 0);
        fit.set_halign(gtk::Align::Center);
        fit.set_valign(gtk::Align::Center);
        fit.set_margin_top(CARD_MARGIN);
        fit.set_margin_bottom(CARD_MARGIN);
        fit.set_margin_start(CARD_MARGIN);
        fit.set_margin_end(CARD_MARGIN);
        fit.set_layout_manager(Some(fit_layout(|orientation, nat| {
            nat.max(if orientation == gtk::Orientation::Horizontal {
                CARD_SIZE.0
            } else {
                CARD_SIZE.1
            })
        })));
        fit.append(&card);
        window.set_child(Some(&fit));

        let ui = Rc::new(Self {
            fade: crate::transient::ModalFade::new(&window),
            window,
            search,
            sidebar,
            results,
            modifier_caps,
            watched: Watched::new(),
            entries: RefCell::new(Vec::new()),
            rows: RefCell::new(Vec::new()),
            row_keys,
            category: Cell::new(Category::Popular),
            held: Cell::new(0),
            footer,
            take_tour,
            tour: RefCell::default(),
            tour_due: Cell::default(),
        });
        ui.connect();
        ui
    }

    fn connect(self: &Rc<Self>) {
        // Typing anywhere searches (GtkShortcutsWindow's key capture).
        self.search.set_key_capture_widget(Some(&self.window));
        {
            let weak = Rc::downgrade(self);
            self.search.connect_search_changed(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.render();
                }
            });
        }
        {
            let weak = Rc::downgrade(self);
            self.sidebar.connect_row_selected(move |_, row| {
                let (Some(ui), Some(row)) = (weak.upgrade(), row) else {
                    return;
                };
                if let Some(category) = usize::try_from(row.index())
                    .ok()
                    .and_then(|i| Category::ALL.get(i))
                {
                    if ui.category.replace(*category) != *category {
                        ui.render();
                    }
                }
            });
        }
        for (_, toggle) in &self.modifier_caps {
            let weak = Rc::downgrade(self);
            toggle.connect_toggled(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.highlight();
                }
            });
        }
        if let Some(close) = self
            .window
            .child()
            .and_then(|fit| fit.first_child())
            .and_then(|card| card.first_child())
            .and_then(|header| header.last_child())
            .and_downcast::<gtk::Button>()
        {
            let weak = Rc::downgrade(self);
            close.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                }
            });
        }
        // Escape and the overlay's own key close it; held modifiers
        // light their shortcuts.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        {
            let weak = Rc::downgrade(self);
            keys.connect_key_pressed(move |_, key, _, state| {
                let Some(ui) = weak.upgrade() else {
                    return glib::Propagation::Proceed;
                };
                if key == gtk::gdk::Key::Escape || ui.is_own_key(key, state) {
                    ui.close();
                    return glib::Propagation::Stop;
                }
                glib::Propagation::Proceed
            });
        }
        {
            let weak = Rc::downgrade(self);
            keys.connect_modifiers(move |_, state| {
                if let Some(ui) = weak.upgrade() {
                    let held = mods_from_state(state);
                    if ui.held.replace(held) != held {
                        ui.highlight();
                    }
                }
                glib::Propagation::Proceed
            });
        }
        self.window.add_controller(keys);
        {
            let weak = Rc::downgrade(self);
            self.window.connect_close_request(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.close();
                }
                glib::Propagation::Stop
            });
        }
        for (layout, button) in &self.take_tour {
            let (weak, layout) = (Rc::downgrade(self), *layout);
            button.connect_clicked(move |_| {
                if let Some(ui) = weak.upgrade() {
                    ui.tour_due.set(Some(layout));
                    ui.close();
                }
            });
        }
        // The tour starts only once the faded-out overlay is unmapped, and
        // the compositor knows it: until then it holds the keyboard.
        {
            let weak = Rc::downgrade(self);
            self.window.connect_unmap(move |window| {
                let Some(ui) = weak.upgrade() else {
                    return;
                };
                let Some(layout) = ui.tour_due.take() else {
                    return;
                };
                let Some(start) = ui.tour.borrow().clone() else {
                    return;
                };
                let display = gtk::prelude::WidgetExt::display(window);
                glib::idle_add_local_once(move || {
                    display.sync();
                    start(layout);
                });
            });
        }
        // Live: a rebinding while open shows at once.
        for settings in self.watched.all() {
            let weak = Rc::downgrade(self);
            settings.connect_changed(None, move |_, _| {
                if let Some(ui) = weak.upgrade() {
                    if ui.window.is_visible() {
                        ui.reload();
                    }
                }
            });
        }
    }

    /// Whether this press is one of the overlay's own chords (its key,
    /// Shift aside: `<Super>question` is typed with Shift).
    fn is_own_key(&self, key: gtk::gdk::Key, state: gtk::gdk::ModifierType) -> bool {
        let pressed = mods_from_state(state) & !MOD_SHIFT;
        let keyval = gtk::glib::translate::IntoGlib::into_glib(key.to_lower());
        own_bindings(self.watched.own.as_ref()).iter().any(|b| {
            crate::shell_dbus::parse_accelerator(&b.accelerator)
                .is_some_and(|(sym, mods)| sym == keyval && mods & !MOD_SHIFT == pressed)
        })
    }

    /// The card, taken out of the layer window for a test's own window.
    #[cfg(test)]
    pub(crate) fn take_content(&self) -> gtk::Widget {
        let content = self.window.child().expect("the card");
        self.window.set_child(None::<&gtk::Widget>);
        content
    }

    /// Offer the layout tours in the footer; `start` starts one. Not called
    /// where they cannot run, so the controls stay hidden.
    pub fn set_tour(&self, start: impl Fn(Layout) + 'static) {
        self.tour.replace(Some(Rc::new(start)));
        self.footer.set_visible(true);
    }

    pub fn is_open(&self) -> bool {
        self.window.is_visible()
    }

    /// Open, or close when open (the overlay's key toggles it).
    pub fn toggle(&self) {
        if self.is_open() {
            self.close();
        } else {
            self.open();
        }
    }

    pub fn open(&self) {
        self.search.set_text("");
        self.held.set(0);
        self.tour_due.set(None);
        for (_, toggle) in &self.modifier_caps {
            toggle.set_active(false);
        }
        self.category.set(Category::Popular);
        if let Some(row) = self.sidebar.row_at_index(0) {
            self.sidebar.select_row(Some(&row));
        }
        self.reload();
        self.fade.present();
        self.search.grab_focus();
        eprintln!(
            "tuna-shell-gtk: keyboard shortcuts overlay open: {} shortcuts, tour footer visible: {}",
            self.entries.borrow().len(),
            self.footer.get_visible()
        );
    }

    pub fn close(&self) {
        self.fade.hide();
    }

    pub(crate) fn reload(&self) {
        *self.entries.borrow_mut() = entries(&self.watched.read());
        self.render();
    }

    /// Rebuild the result list for the category or search.
    fn render(&self) {
        while let Some(child) = self.results.first_child() {
            self.results.remove(&child);
        }
        let query = self.search.text().to_string();
        let entries = self.entries.borrow();
        let shown = visible(&entries, self.category.get(), &query);
        let mut rows = Vec::new();
        let mut row_keys = Vec::new();
        if shown.is_empty() {
            let (title, description) = empty_state(&query, self.tour.borrow().is_some());
            let empty = adw::StatusPage::builder()
                .icon_name("edit-find-symbolic")
                .title(title)
                .description(description)
                .vexpand(true)
                .build();
            self.results.append(&empty);
        }
        let searching = !query.trim().is_empty();
        let mut groups: Vec<(Category, gtk::ListBox)> = Vec::new();
        for entry in shown {
            // A search groups its finds by category; a category is one list.
            let heading = if searching {
                entry.category
            } else {
                self.category.get()
            };
            let list = match groups.iter().find(|(c, _)| *c == heading) {
                Some((_, list)) => list.clone(),
                None => {
                    let title = gtk::Label::new(Some(heading.title()));
                    title.add_css_class("heading");
                    title.set_xalign(0.0);
                    if groups.is_empty() {
                        title.set_margin_top(0);
                    } else {
                        title.set_margin_top(12);
                    }
                    self.results.append(&title);
                    if heading == Category::Tiling {
                        let note = gtk::Label::new(Some(
                            "Super+Shift+T switches the session between its layout and \
                             scroll mode's strip of columns; the marked shortcuts work only \
                             in scroll mode, or only in the Mosaic layout.",
                        ));
                        note.add_css_class("dimmed");
                        note.set_wrap(true);
                        note.set_xalign(0.0);
                        self.results.append(&note);
                    }
                    let list = gtk::ListBox::new();
                    list.add_css_class("boxed-list");
                    list.set_selection_mode(gtk::SelectionMode::None);
                    list.update_property(&[gtk::accessible::Property::Label(heading.title())]);
                    self.results.append(&list);
                    groups.push((heading, list.clone()));
                    list
                }
            };
            // Titles are markup: custom shortcut names may hold `&` or `<`.
            let row = adw::ActionRow::builder()
                .title(gtk::glib::markup_escape_text(&entry.title).as_str())
                .build();
            row.add_css_class("tuna-shortcut-row");
            let keys = keys_box();
            let tags = [(entry.scroll_mode, "Scroll mode"), (entry.mosaic, "Mosaic")];
            for (_, title) in tags.into_iter().filter(|(only, _)| *only) {
                let tag = gtk::Label::new(Some(title));
                tag.add_css_class("tuna-scroll-tag");
                tag.set_valign(gtk::Align::Center);
                keys.append(&tag);
            }
            for gesture in &entry.gestures {
                let chip = gtk::Box::new(gtk::Orientation::Horizontal, 6);
                chip.add_css_class("tuna-gesture-chip");
                chip.set_valign(gtk::Align::Center);
                chip.append(&gtk::Image::from_icon_name("input-touchpad-symbolic"));
                chip.append(&gtk::Label::new(Some(gesture)));
                keys.append(&chip);
            }
            let chords = entry.accels.iter().filter_map(|a| chord_widget(a));
            for (i, chord) in chords.enumerate() {
                if i > 0 {
                    // "or" stays with its chord when the chords wrap.
                    let or = gtk::Label::new(Some("or"));
                    or.add_css_class("dimmed");
                    let alternative = gtk::Box::new(gtk::Orientation::Horizontal, KEYS_SPACING);
                    alternative.append(&or);
                    alternative.append(&chord);
                    keys.append(&alternative);
                } else {
                    keys.append(&chord);
                }
            }
            row.add_suffix(&keys);
            if let Some(header) = row.first_child().and_downcast::<gtk::Box>() {
                header.set_layout_manager(Some(row_layout(KEYS_SPACING)));
            }
            // AdwActionRow is described by its (empty) subtitle label, and
            // GTK prefers that relation over the description property.
            let widget = row.upcast_ref::<gtk::Widget>();
            widget.reset_relation(gtk::AccessibleRelation::DescribedBy);
            widget.update_property(&[
                gtk::accessible::Property::Label(&entry.title),
                gtk::accessible::Property::Description(&entry.spoken()),
            ]);
            list.append(&row);
            row_keys.push((row.clone(), keys));
            rows.push((row, entry.clone()));
        }
        *self.rows.borrow_mut() = rows;
        *self.row_keys.borrow_mut() = row_keys;
        self.highlight();
    }

    /// Light the rows that use the held or selected modifiers, dim the rest.
    fn highlight(&self) {
        let mut mods = self.held.get();
        for (bit, toggle) in &self.modifier_caps {
            if toggle.is_active() {
                mods |= bit;
            }
            if self.held.get() & bit != 0 {
                toggle.add_css_class("held");
            } else {
                toggle.remove_css_class("held");
            }
        }
        for (row, entry) in self.rows.borrow().iter() {
            let uses = entry.uses(mods);
            if uses {
                row.add_css_class("uses-held");
            } else {
                row.remove_css_class("uses-held");
            }
            if mods != 0 && !uses {
                row.add_css_class("held-dimmed");
            } else {
                row.remove_css_class("held-dimmed");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rows_keys_wrap_only_when_they_do_not_fit() {
        let widths = [100, 50, 80];
        // One line where all fit, exactly included.
        assert_eq!(wrap_lines(&widths, 6, 242).len(), 1);
        assert_eq!(wrap_lines(&widths, 6, 241), [0..2, 2..3]);
        assert_eq!(wrap_lines(&widths, 6, 100), [0..1, 1..2, 2..3]);
        // Too narrow for any: still one item a line, none dropped.
        assert_eq!(wrap_lines(&widths, 6, 10), [0..1, 1..2, 2..3]);
        assert_eq!(wrap_lines(&widths, 6, i32::MAX).len(), 1);
        assert!(wrap_lines(&[], 6, 100).is_empty());
    }

    #[test]
    fn a_rows_title_is_not_squeezed_by_its_keys() {
        let (title, keys) = ((20, 200), (190, 735));
        // Room for both: the title takes the rest.
        assert_eq!(split_row(title, keys, 1000), (265, 735));
        // Tight: the keys wrap, the title stays on one line.
        assert_eq!(split_row(title, keys, 700), (200, 500));
        // Tighter: they share the spare room above their minimums.
        assert_eq!(split_row(title, keys, 410), (120, 290));
        assert_eq!(split_row(title, keys, 210), (20, 190));
        // Keys that need little leave the title the rest.
        assert_eq!(split_row((20, 600), (50, 60), 400), (340, 60));
    }
}

#[cfg(test)]
mod gtk_layout_tests {
    use super::*;
    use std::time::{Duration, Instant};

    fn pump_until(done: impl Fn() -> bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            while gtk::glib::MainContext::default().iteration(false) {}
            if done() {
                return true;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        false
    }

    fn descendants(root: &gtk::Widget, out: &mut Vec<gtk::Widget>) {
        let mut child = root.first_child();
        while let Some(widget) = child {
            out.push(widget.clone());
            descendants(&widget, out);
            child = widget.next_sibling();
        }
    }

    /// The card's bounds, and each result row's title and chord bounds, on
    /// a `width`x`height` output at a text scale. X11 has no layer shell, so
    /// an undecorated window of the output's size stands in for the surface.
    /// Returns the height of the card's heading, which follows the text scale.
    fn check(
        ui: &ShortcutsOverlay,
        content: &gtk::Widget,
        (width, height): (i32, i32),
        scale: f64,
        failures: &mut Vec<String>,
    ) -> i32 {
        let context = format!("{width}x{height} text {scale}");
        gtk::Settings::default()
            .unwrap()
            .set_gtk_xft_dpi((96.0 * 1024.0 * scale) as i32);
        let card = content.first_child().unwrap();
        let output = gtk::Window::new();
        output.set_decorated(false);
        output.set_default_size(width, height);
        output.set_child(Some(content));
        output.present();
        for category in Category::ALL {
            ui.category.set(category);
            ui.render();
            // One turn for the new rows to be laid out.
            let settled = Instant::now() + Duration::from_millis(150);
            assert!(pump_until(|| Instant::now() > settled && card.width() > 0));
            // GTK clamps a window to its screen, which would check the card
            // at another size than the one named here.
            assert_eq!(
                (output.width(), output.height()),
                (width, height),
                "{context}: the X screen must be at least 1920x1080 (xvfb-run -s '-screen 0 1920x1080x24')"
            );
            let at = card.compute_bounds(&output).unwrap();
            eprintln!(
                "shortcuts layout {context} {category:?}: card {},{} {}x{} window {}x{}",
                at.x(),
                at.y(),
                at.width(),
                at.height(),
                output.width(),
                output.height()
            );
            if at.x() < 0.0
                || at.y() < 0.0
                || at.x() + at.width() > width as f32
                || at.y() + at.height() > height as f32
            {
                failures.push(format!(
                    "{context} {category:?}: the card leaves the output"
                ));
            }
            if width == 1920 {
                // The card's size from before it could shrink: 860x580, or
                // as wide as its widest row with the keys on one line.
                let rows = ui.row_keys.borrow();
                let spare = rows
                    .iter()
                    .map(|(row, keys)| {
                        let (min, nat, _, _) = keys.measure(gtk::Orientation::Horizontal, -1);
                        let unwrapped = row.measure(gtk::Orientation::Horizontal, -1).0 - min + nat;
                        // The list's content width, as `measure` counts the
                        // row's CSS margins and `width` does not.
                        row.parent().unwrap().width() - unwrapped
                    })
                    .min();
                // An empty category (Custom without shortcuts) needs 860.
                let full_width = if at.width() == 860.0 {
                    spare.is_none_or(|spare| spare >= 0)
                } else {
                    spare == Some(0)
                };
                if at.height() != 580.0 || !full_width {
                    failures.push(format!(
                        "{context} {category:?}: the card is {}x{}, its rows {spare:?} px wider than their unwrapped keys need",
                        at.width(),
                        at.height()
                    ));
                }
            }
            for (row, keys) in ui.row_keys.borrow().iter() {
                let header = keys.parent().and_then(|s| s.parent()).unwrap();
                let natural = header.measure(gtk::Orientation::Horizontal, -1).1;
                let one_line = keys.measure(gtk::Orientation::Horizontal, -1).1;
                if row.width() >= natural && keys.width() < one_line {
                    failures.push(format!(
                        "{context}: the keys of {:?} wrap although they fit",
                        row.title()
                    ));
                }
            }
            for (layout, tour) in &ui.take_tour {
                let button = tour.compute_bounds(&card).unwrap();
                if !tour.is_mapped() || button.y() + button.height() > at.height() {
                    failures.push(format!(
                        "{context} {category:?}: {layout:?}'s tour button is cut off at {button:?}"
                    ));
                }
            }
            let mut widgets = Vec::new();
            descendants(&card, &mut widgets);
            for widget in widgets.iter().filter(|w| w.is_mapped()) {
                let is_control = widget.is::<gtk::Button>() || widget.has_css_class("tuna-keycap");
                if !is_control {
                    continue;
                }
                let bounds = widget.compute_bounds(&card).unwrap();
                if bounds.x() < 0.0 || bounds.x() + bounds.width() > at.width() {
                    failures.push(format!(
                        "{context} {category:?}: a control is cut off at {bounds:?}"
                    ));
                }
            }
            for (row, entry) in ui.rows.borrow().iter() {
                let mut parts = Vec::new();
                descendants(row.upcast_ref(), &mut parts);
                let title = parts
                    .iter()
                    .filter_map(|w| w.downcast_ref::<gtk::Label>())
                    .find(|l| l.has_css_class("title"))
                    .expect("a row title");
                for cap in parts.iter().filter(|w| w.has_css_class("tuna-keycap")) {
                    let bounds = cap.compute_bounds(row).unwrap();
                    if bounds.y() < 0.0 || bounds.y() + bounds.height() > row.height() as f32 {
                        failures.push(format!(
                            "{context}: a key of {:?} leaves its row",
                            entry.title
                        ));
                    }
                }
                let lines = title.layout().line_count();
                if lines > 3 {
                    failures.push(format!(
                        "{context}: {:?} is squeezed into {lines} lines",
                        entry.title
                    ));
                }
            }
        }
        let heading = card.first_child().and_then(|h| h.first_child()).unwrap();
        let text_height = heading.measure(gtk::Orientation::Vertical, -1).1;
        output.set_child(None::<&gtk::Widget>);
        output.destroy();
        text_height
    }

    /// The card stays on screen on small outputs and with Large Text, its
    /// accelerators wrap before they squeeze a label (#2245), and a large
    /// output keeps its layout. The gtk-shell job runs this under a private
    /// 1920x1080 Xvfb with `TUNA_REQUIRE_SHORTCUTS_LAYOUT=1` and requires its
    /// pass marker; anywhere else it skips.
    #[test]
    fn actual_gtk_card_fits_small_outputs_and_large_text() {
        if std::env::var("TUNA_REQUIRE_SHORTCUTS_LAYOUT").as_deref() != Ok("1") {
            eprintln!("skipping actual_gtk_card_fits_small_outputs_and_large_text: needs TUNA_REQUIRE_SHORTCUTS_LAYOUT=1");
            return;
        }
        assert!(std::env::var_os("WAYLAND_DISPLAY").is_none());
        adw::init().expect("actual GTK display required");
        let app = gtk::Application::builder()
            .application_id("org.tuna.ShortcutsLayoutProof")
            .flags(gio::ApplicationFlags::NON_UNIQUE)
            .build();
        app.register(gio::Cancellable::NONE).unwrap();
        let ui = ShortcutsOverlay::new(&app);
        let started = Rc::new(Cell::new(None));
        ui.set_tour({
            let (started, ui) = (started.clone(), Rc::downgrade(&ui));
            // The overlay is gone by the time the tour starts.
            move |layout| {
                let closed = ui.upgrade().is_some_and(|ui| !ui.is_open());
                started.set(closed.then_some(layout));
            }
        });
        ui.reload();
        let content = ui.window.child().unwrap();
        ui.window.set_child(None::<&gtk::Widget>);
        let mut failures = Vec::new();
        check(&ui, &content, (1920, 1080), 1.0, &mut failures);
        check(&ui, &content, (1280, 800), 1.0, &mut failures);
        let default_text = check(&ui, &content, (1024, 768), 1.0, &mut failures);
        for size in [(1280, 800), (1024, 768)] {
            let large_text = check(&ui, &content, size, 1.5, &mut failures);
            assert!(
                large_text > default_text,
                "text scale 1.5 did not apply: heading {default_text} then {large_text} px"
            );
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
        ui.window.set_child(Some(&content));
        // Shift+Tab from the search entry goes to Scrolling's button, then
        // Mosaic's and the whole tour's: the proofs' keyboard route.
        ui.open();
        assert!(pump_until(|| ui.take_tour[0].1.is_mapped()));
        for (_, tour) in ui.take_tour.iter().rev() {
            ui.window.child_focus(gtk::DirectionType::TabBackward);
            let focused = gtk::prelude::GtkWindowExt::focus(&ui.window);
            assert_eq!(focused.as_ref(), Some(tour.upcast_ref()));
        }
        ui.close();
        for (layout, tour) in &ui.take_tour {
            ui.open();
            assert!(pump_until(|| tour.is_mapped()));
            started.set(None);
            tour.emit_clicked();
            assert!(
                pump_until(|| started.get() == Some(*layout)),
                "{layout:?}'s tour did not start"
            );
        }
        println!(
            "SHORTCUTS-LAYOUT pass the shortcuts card, its controls and chords fit 1024x768 and 1280x800 at text scale 1.5 without squeezing a label, and at 1920x1080 the card keeps its full width"
        );
    }
}
