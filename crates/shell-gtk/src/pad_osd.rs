//! gnome-shell 51's pad OSD (`js/ui/padOsd.js`): the full-monitor overlay
//! that draws a drawing tablet pad's libwacom layout with every button,
//! ring and strip labelled with its action, and in edition mode lets the
//! user assign an action to the one they press (`PadOsd`, `PadDiagram`,
//! `ActionEditor`, `ActionComboBox`, `KeybindingEntry`, `PadChooser`).
//!
//! The compositor opens it (`windowManager.js` `_showPadOsd`), forwards
//! the pad events it captures (`vfunc_captured_event`) and refreshes its
//! labels; the shell answers `PadOsdClosed` whenever it closes and asks
//! for another pad's OSD through `RequestPadOsd`.
//!
//! The layout, its labels and its settings are in `pad_diagram.rs`.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4::{gdk, gio, glib};
use gtk4_layer_shell::{KeyboardMode, Layer, LayerShell};
use resvg::usvg;
use tuna_shell_control::{PadOsd as PadOsdInfo, PadOsdEvent, PadOsdLabels};

use crate::pad_diagram::{
    action_text, active_color, diagram_css, edition_available, edition_settings_path,
    is_mode_switch, place, render, Diagram, Item, Spot, ACTIONS, ACTION_HELP, ACTION_KEYBINDING,
    ACTION_NONE, ACTION_SWITCH_MONITOR, PAD_BUTTON_SCHEMA,
};

/// `-st-accent-color` from `org.gnome.desktop.interface accent-color`.
pub(crate) fn current_accent() -> &'static str {
    let name = gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup("org.gnome.desktop.interface", true))
        .filter(|schema| schema.has_key("accent-color"))
        .map(|_| {
            gio::Settings::new("org.gnome.desktop.interface")
                .string("accent-color")
                .to_string()
        })
        .unwrap_or_default();
    crate::logic::accent_hex(&name)
}

/// The monitor with `connector`, if any.
pub fn monitor_for_connector(connector: &str) -> Option<gdk::Monitor> {
    let monitors = gdk::Display::default()?.monitors();
    (0..monitors.n_items())
        .filter_map(|i| monitors.item(i)?.downcast::<gdk::Monitor>().ok())
        .find(|m| m.connector().as_deref() == Some(connector))
}

/// `PadDiagram`: the styled layout with its labels and the action editor
/// laid over it.
struct DiagramView {
    diagram: Diagram,
    left_handed: bool,
    active_color: String,
    active: RefCell<Vec<u32>>,
    styled: RefCell<Option<usvg::Tree>>,
    /// The last paint: its pixel size and surface.
    cache: RefCell<Option<((i32, i32), gtk::cairo::ImageSurface)>>,
    area: gtk::DrawingArea,
    overlay: gtk::Overlay,
    labels: Vec<(gtk::Label, Spot)>,
    editor: gtk::Widget,
    /// Index into `labels` of the label being edited (`_curEdited`).
    edited: Cell<Option<usize>>,
}

impl DiagramView {
    fn new(diagram: Diagram, left_handed: bool, editor: gtk::Widget) -> Rc<Self> {
        let area = gtk::DrawingArea::new();
        area.set_hexpand(true);
        area.set_vexpand(true);
        let overlay = gtk::Overlay::new();
        overlay.set_child(Some(&area));
        overlay.set_hexpand(true);
        overlay.set_vexpand(true);
        let labels: Vec<_> = diagram
            .spots
            .iter()
            .map(|spot| {
                let label = gtk::Label::new(None);
                label.add_css_class("pad-osd-label");
                overlay.add_overlay(&label);
                (label, *spot)
            })
            .collect();
        editor.set_visible(false);
        overlay.add_overlay(&editor);
        let view = Rc::new(Self {
            diagram,
            left_handed,
            active_color: active_color(current_accent()),
            active: RefCell::default(),
            styled: RefCell::new(None),
            cache: RefCell::new(None),
            area,
            overlay,
            labels,
            editor,
            edited: Cell::new(None),
        });
        view.restyle();
        let weak = Rc::downgrade(&view);
        view.area.set_draw_func(move |area, cr, w, h| {
            if let Some(view) = weak.upgrade() {
                view.draw(area, cr, w, h);
            }
        });
        let weak = Rc::downgrade(&view);
        view.overlay
            .connect_get_child_position(move |overlay, child| {
                let view = weak.upgrade()?;
                let spot = if *child == view.editor {
                    view.labels.get(view.edited.get()?)?.1
                } else {
                    view.labels
                        .iter()
                        .find(|(l, _)| l.upcast_ref::<gtk::Widget>() == child)?
                        .1
                };
                let (_, natural) = child.preferred_size();
                let (x, y, w, h) = place(
                    (spot.x, spot.y, spot.arrangement),
                    (natural.width(), natural.height()),
                    (f64::from(overlay.width()), f64::from(overlay.height())),
                    (view.diagram.width, view.diagram.height),
                );
                Some(gdk::Rectangle::new(x, y, w, h))
            });
        view
    }

    fn draw(&self, area: &gtk::DrawingArea, cr: &gtk::cairo::Context, w: i32, h: i32) {
        let factor = area.scale_factor().max(1);
        let (pw, ph) = (w * factor, h * factor);
        if pw <= 0 || ph <= 0 {
            return;
        }
        let mut cache = self.cache.borrow_mut();
        if cache.as_ref().is_none_or(|(size, _)| *size != (pw, ph)) {
            *cache = None;
            let styled = self.styled.borrow();
            let Some(tree) = styled.as_ref() else {
                return;
            };
            let Some(pixmap) = render(tree, (pw as u32, ph as u32), self.left_handed) else {
                return;
            };
            // tiny-skia's premultiplied RGBA into cairo's premultiplied
            // native-endian ARGB32 (B, G, R, A in memory).
            let mut data = pixmap.take();
            for px in data.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            let Ok(surface) = gtk::cairo::ImageSurface::create_for_data(
                data,
                gtk::cairo::Format::ARgb32,
                pw,
                ph,
                pw * 4,
            ) else {
                return;
            };
            *cache = Some(((pw, ph), surface));
        }
        if let Some((_, surface)) = cache.as_ref() {
            cr.save().ok();
            cr.scale(1.0 / f64::from(factor), 1.0 / f64::from(factor));
            if cr.set_source_surface(surface, 0.0, 0.0).is_ok() {
                cr.paint().ok();
            }
            cr.restore().ok();
        }
    }

    /// `_invalidateSvg`.
    fn restyle(&self) {
        let css = diagram_css(&self.active.borrow(), &self.active_color);
        *self.styled.borrow_mut() = self.diagram.styled_tree(&css);
        self.cache.borrow_mut().take();
        self.area.queue_draw();
    }

    fn activate_button(&self, button: u32) {
        self.active.borrow_mut().push(button);
        self.restyle();
    }

    fn deactivate_button(&self, button: u32) {
        self.active.borrow_mut().retain(|b| *b != button);
        self.restyle();
    }

    /// `updateLabels`.
    fn update_labels(&self, text: impl Fn(Item) -> String) {
        for (label, spot) in &self.labels {
            label.set_label(&text(spot.item));
        }
        self.overlay.queue_allocate();
    }

    /// `startEdition`: the editor takes the label's place.
    fn start_edition(&self, item: Item) {
        if self.edited.get().is_some() {
            return;
        }
        let Some(index) = self.labels.iter().position(|(_, s)| s.item == item) else {
            return;
        };
        self.edited.set(Some(index));
        self.editor.set_visible(true);
        self.labels[index].0.set_visible(false);
        self.overlay.queue_allocate();
    }

    /// `stopEdition`.
    fn stop_edition(&self, text: &str) {
        self.editor.set_visible(false);
        if let Some(index) = self.edited.take() {
            let label = &self.labels[index].0;
            label.set_label(text);
            label.set_visible(true);
        }
        self.overlay.queue_allocate();
    }
}

/// `ActionEditor` with its `ActionComboBox` and `KeybindingEntry`.
struct ActionEditor {
    root: gtk::Box,
    combo: gtk::MenuButton,
    combo_label: gtk::Label,
    items: Vec<(i32, gtk::Button)>,
    entry: gtk::Entry,
    settings: RefCell<Option<gio::Settings>>,
    action: Cell<i32>,
    keybinding: RefCell<String>,
    on_done: RefCell<Option<Rc<dyn Fn()>>>,
}

impl ActionEditor {
    fn new() -> Rc<Self> {
        let root = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        root.add_css_class("pad-osd-action-editor");
        let combo = gtk::MenuButton::new();
        let combo_box = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        let combo_label = gtk::Label::new(None);
        combo_label.add_css_class("combo-box-label");
        combo_label.set_xalign(0.0);
        combo_box.append(&combo_label);
        let arrow = gtk::Image::from_icon_name("pan-down-symbolic");
        combo_box.append(&arrow);
        combo.set_child(Some(&combo_box));
        let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
        let items: Vec<_> = ACTIONS
            .iter()
            .map(|(action, label)| {
                let item = gtk::Button::with_label(label);
                item.add_css_class("flat");
                if let Some(child) = item.child().and_downcast::<gtk::Label>() {
                    child.set_xalign(0.0);
                }
                menu.append(&item);
                (*action, item)
            })
            .collect();
        let popover = gtk::Popover::new();
        popover.set_child(Some(&menu));
        popover.set_has_arrow(false);
        combo.set_popover(Some(&popover));
        root.append(&combo);
        let entry = gtk::Entry::new();
        entry.set_placeholder_text(Some("New shortcut…"));
        entry.set_width_chars(10);
        root.append(&entry);
        let done = gtk::Button::with_label("Done");
        done.set_hexpand(false);
        root.append(&done);
        let editor = Rc::new(Self {
            root,
            combo,
            combo_label,
            items,
            entry,
            settings: RefCell::new(None),
            action: Cell::new(ACTION_NONE),
            keybinding: RefCell::new(String::new()),
            on_done: RefCell::new(None),
        });
        editor.set_action_label(ACTION_NONE);
        for (action, item) in &editor.items {
            let (weak, action) = (Rc::downgrade(&editor), *action);
            item.connect_clicked(move |_| {
                if let Some(editor) = weak.upgrade() {
                    // `_onActionSelected`.
                    editor.set_action_label(action);
                    editor.combo.popdown();
                    editor.action.set(action);
                    editor.update_entry();
                }
            });
        }
        // `KeybindingEntry.vfunc_captured_event`: a key press names the
        // shortcut (`Meta.accelerator_name`).
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&editor);
        keys.connect_key_pressed(move |_, key, _, state| {
            let Some(editor) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let name = gtk::accelerator_name(key, state & gtk::accelerator_get_default_mod_mask());
            editor.entry.set_text(&name);
            *editor.keybinding.borrow_mut() = name.to_string();
            glib::Propagation::Stop
        });
        editor.entry.add_controller(keys);
        let weak = Rc::downgrade(&editor);
        done.connect_clicked(move |_| {
            let Some(editor) = weak.upgrade() else {
                return;
            };
            // `_onEditingDone`.
            editor.store_settings();
            editor.close();
            let done = editor.on_done.borrow().clone();
            if let Some(done) = done {
                done();
            }
        });
        editor
    }

    fn set_action_label(&self, action: i32) {
        let label = ACTIONS
            .iter()
            .find(|(a, _)| *a == action)
            .map_or(ACTIONS[0].1, |(_, l)| *l);
        self.combo_label.set_label(label);
    }

    /// `_updateKeybindingEntryState`.
    fn update_entry(&self) {
        if self.action.get() == ACTION_KEYBINDING {
            self.entry.set_text(&self.keybinding.borrow());
            self.entry.set_visible(true);
            self.entry.grab_focus();
        } else {
            self.entry.set_visible(false);
        }
    }

    /// `setSettings`: help and switch-monitor apply to buttons only.
    fn set_settings(&self, settings: gio::Settings, is_button: bool) {
        self.action.set(settings.enum_("action"));
        *self.keybinding.borrow_mut() = settings.string("keybinding").to_string();
        *self.settings.borrow_mut() = Some(settings);
        self.set_action_label(self.action.get());
        self.update_entry();
        for (action, item) in &self.items {
            if matches!(*action, ACTION_HELP | ACTION_SWITCH_MONITOR) {
                item.set_sensitive(is_button);
            }
        }
    }

    /// `_storeSettings`.
    fn store_settings(&self) {
        let Some(settings) = self.settings.borrow().clone() else {
            return;
        };
        let action = self.action.get();
        if let Err(e) = settings.set_enum("action", action) {
            eprintln!("tuna-shell-gtk: pad OSD: action: {e}");
        }
        let keybinding = self.keybinding.borrow().clone();
        if action == ACTION_KEYBINDING && !keybinding.is_empty() {
            if let Err(e) = settings.set_string("keybinding", &keybinding) {
                eprintln!("tuna-shell-gtk: pad OSD: keybinding: {e}");
            }
        } else {
            settings.reset("keybinding");
        }
    }

    /// `close`.
    fn close(&self) {
        self.combo.popdown();
        self.root.set_visible(false);
    }
}

/// What the OSD tells the compositor.
#[derive(Clone)]
pub struct Callbacks {
    /// `PadOsdClosed { pad }`.
    pub closed: Rc<dyn Fn(u32)>,
    /// `RequestPadOsd { target: Pad(pad), edition_mode }`.
    pub request: Rc<dyn Fn(u32, bool)>,
}

/// Runs once a shown OSD closed.
type OnClosed = Rc<dyn Fn(&Rc<Shown>)>;

/// One shown OSD (`PadOsd`).
struct Shown {
    info: PadOsdInfo,
    labels: RefCell<PadOsdLabels>,
    window: gtk::Window,
    title: gtk::Label,
    tip: gtk::Label,
    edit: gtk::Button,
    edition_mode: Cell<bool>,
    edition_available: bool,
    diagram: Option<Rc<DiagramView>>,
    editor: Rc<ActionEditor>,
    /// `_editedAction`: the item and its mode.
    edited: Cell<Option<(Item, u32)>>,
    closed: Cell<bool>,
    on_closed: OnClosed,
    request: Rc<dyn Fn(u32, bool)>,
}

impl Shown {
    /// `_syncEditionMode`.
    fn sync_edition_mode(&self) {
        let edition = self.edition_mode.get();
        self.edit.set_sensitive(!edition && self.edition_available);
        self.edit
            .set_opacity(if edition { 128.0 / 255.0 } else { 1.0 });
        if edition {
            self.title.set_label("Press a button to configure");
            self.tip.set_label("Press Esc to exit");
        } else {
            self.title.set_label(&self.info.name);
            self.tip.set_label("Press any key to exit");
        }
    }

    fn set_edition_mode(&self, edition: bool) {
        if self.edition_mode.replace(edition) != edition {
            self.sync_edition_mode();
        }
    }

    /// `_updateActionLabels`.
    fn update_action_labels(&self) {
        if let Some(diagram) = &self.diagram {
            let labels = self.labels.borrow();
            diagram.update_labels(|item| action_text(&labels, item));
        }
    }

    /// `_endActionEdition`.
    fn end_action_edition(&self) {
        self.editor.close();
        if let Some((item, mode)) = self.edited.take() {
            let text = action_text(&self.labels.borrow(), item);
            if let Some(diagram) = &self.diagram {
                diagram.stop_edition(&text);
            }
            if let Some(next) = item.next_direction() {
                self.start_action_edition(next, mode);
            }
        }
    }

    /// `_startActionEdition`.
    fn start_action_edition(&self, item: Item, mode: u32) {
        if !self.edition_available {
            return;
        }
        if self.edited.get().is_some_and(|(edited, _)| edited == item) {
            return;
        }
        self.end_action_edition();
        self.edited.set(Some((item, mode)));
        let path = edition_settings_path(&self.info.settings_path, item, mode);
        let settings = gio::Settings::with_path(PAD_BUTTON_SCHEMA, &path);
        self.editor
            .set_settings(settings, matches!(item, Item::Button(_)));
        if let Some(diagram) = &self.diagram {
            diagram.start_edition(item);
        }
    }

    /// `vfunc_captured_event` for pad events.
    fn input(self: &Rc<Self>, pad: u32, event: PadOsdEvent) {
        let own = pad == self.info.pad;
        let edition = self.edition_mode.get();
        match event {
            PadOsdEvent::Button {
                button,
                pressed: true,
            } if own => {
                if let Some(diagram) = &self.diagram {
                    diagram.activate_button(button);
                }
                // Buttons that switch between modes cannot be edited.
                if edition && !is_mode_switch(&self.labels.borrow(), button) {
                    self.start_action_edition(Item::Button(button), 0);
                }
                return;
            }
            PadOsdEvent::Button {
                button,
                pressed: false,
            } if own => {
                if let Some(diagram) = &self.diagram {
                    diagram.deactivate_button(button);
                }
                if is_mode_switch(&self.labels.borrow(), button) {
                    self.end_action_edition();
                    self.update_action_labels();
                }
                return;
            }
            PadOsdEvent::Strip { strip, mode } if own && edition => {
                self.start_action_edition(Item::Strip { strip, down: false }, mode);
            }
            PadOsdEvent::Ring { ring, mode } if own && edition => {
                self.start_action_edition(Item::Ring { ring, ccw: true }, mode);
            }
            _ => {}
        }
        // An event from another pad of the group shows that pad's OSD.
        if self.info.group_pads.iter().any(|p| p.pad == pad) {
            self.request_for_other_pad(pad);
        }
    }

    /// `_requestForOtherPad`.
    fn request_for_other_pad(self: &Rc<Self>, pad: u32) {
        if pad == self.info.pad || !self.info.group_pads.iter().any(|p| p.pad == pad) {
            return;
        }
        let edition = self.edition_mode.get();
        self.close();
        (self.request)(pad, edition);
    }

    /// A key press (`vfunc_captured_event`): any key closes, in edition
    /// mode only Escape, which first ends an edition under way.
    fn key(self: &Rc<Self>, key: gdk::Key) -> glib::Propagation {
        if self.edition_mode.get() && key != gdk::Key::Escape {
            return glib::Propagation::Proceed;
        }
        if self.edited.get().is_some() {
            self.end_action_edition();
        } else {
            self.close();
        }
        glib::Propagation::Stop
    }

    /// `destroy` → `_onDestroy` → `closed`.
    fn close(self: &Rc<Self>) {
        if self.closed.replace(true) {
            return;
        }
        self.editor.close();
        self.window.destroy();
        (self.on_closed)(self);
    }

    /// Replaced by a fresh OSD for the same pad: no `closed` answer.
    fn dismiss(&self) {
        if !self.closed.replace(true) {
            self.editor.close();
            self.window.destroy();
        }
    }
}

/// The pad OSD service: one OSD at a time.
pub struct PadOsdUi {
    app: gtk::Application,
    callbacks: Callbacks,
    current: RefCell<Option<Rc<Shown>>>,
}

impl PadOsdUi {
    pub fn new(app: &gtk::Application, callbacks: Callbacks) -> Rc<Self> {
        Rc::new(Self {
            app: app.clone(),
            callbacks,
            current: RefCell::new(None),
        })
    }

    fn current(&self) -> Option<Rc<Shown>> {
        self.current.borrow().clone()
    }

    /// Show the OSD the compositor opened (`_showPadOsd`).
    pub fn show(self: &Rc<Self>, info: PadOsdInfo) {
        let old = self.current.borrow_mut().take();
        if let Some(old) = old {
            if old.info.pad == info.pad {
                old.dismiss();
            } else {
                old.close();
            }
        }
        let shown = self.build(info);
        *self.current.borrow_mut() = Some(shown.clone());
        shown.window.present();
    }

    /// `PadOsdLabels`: the shown pad's labels changed.
    pub fn labels(&self, pad: u32, labels: PadOsdLabels) {
        if let Some(shown) = self.current().filter(|s| s.info.pad == pad) {
            *shown.labels.borrow_mut() = labels;
            shown.update_action_labels();
        }
    }

    /// `PadOsdInput`: a captured pad event.
    pub fn input(&self, pad: u32, event: PadOsdEvent) {
        if let Some(shown) = self.current() {
            shown.input(pad, event);
        }
    }

    /// `ClosePadOsd`: the shown pad went away.
    pub fn close_pad(&self, pad: u32) {
        if let Some(shown) = self.current().filter(|s| s.info.pad == pad) {
            shown.close();
        }
    }

    /// Decline an OSD the compositor opened: it closed at once.
    pub fn refuse(&self, pad: u32) {
        (self.callbacks.closed)(pad);
    }

    /// Close whatever is shown (the session locked).
    pub fn close(&self) {
        if let Some(shown) = self.current() {
            shown.close();
        }
    }

    fn build(self: &Rc<Self>, info: PadOsdInfo) -> Rc<Shown> {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some("Pad OSD"));
        window.add_css_class("tuna-pad-osd");
        window.init_layer_shell();
        window.set_layer(Layer::Overlay);
        window.set_namespace(Some(tuna_shell_control::PAD_OSD_NAMESPACE));
        for edge in [
            gtk4_layer_shell::Edge::Top,
            gtk4_layer_shell::Edge::Bottom,
            gtk4_layer_shell::Edge::Left,
            gtk4_layer_shell::Edge::Right,
        ] {
            window.set_anchor(edge, true);
        }
        window.set_exclusive_zone(-1);
        // `Main.pushModal`.
        window.set_keyboard_mode(KeyboardMode::Exclusive);
        let monitor = info.connector.as_deref().and_then(monitor_for_connector);
        window.set_monitor(monitor.as_ref());

        let root = gtk::Box::new(gtk::Orientation::Vertical, 0);
        root.add_css_class("pad-osd-window");
        let title_box = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        title_box.add_css_class("pad-osd-title-box");
        title_box.set_halign(gtk::Align::Center);
        let label_box = gtk::Box::new(gtk::Orientation::Vertical, 6);
        label_box.add_css_class("pad-osd-title-menu-box");
        let title = gtk::Label::new(Some(&info.name));
        title.add_css_class("pad-osd-title");
        let tip = gtk::Label::new(None);
        label_box.append(&title);
        label_box.append(&tip);
        title_box.append(&label_box);
        root.append(&title_box);

        let editor = ActionEditor::new();
        let diagram = std::fs::read_to_string(&info.layout_path)
            .ok()
            .and_then(|source| Diagram::parse(source, info.left_handed))
            .map(|d| DiagramView::new(d, info.left_handed, editor.root.clone().upcast()));
        match &diagram {
            Some(view) => root.append(&view.overlay),
            None => {
                eprintln!(
                    "tuna-shell-gtk: pad OSD: cannot load layout {}",
                    info.layout_path
                );
                let filler = gtk::Box::new(gtk::Orientation::Vertical, 0);
                filler.set_vexpand(true);
                root.append(&filler);
            }
        }

        let edit = gtk::Button::with_label("Edit…");
        edit.set_halign(gtk::Align::Center);
        edit.set_valign(gtk::Align::Center);
        root.append(&edit);
        window.set_child(Some(&root));

        let pad_chooser = (info.group_pads.len() > 1).then(|| pad_chooser(&info));
        let weak_ui = Rc::downgrade(self);
        let closed = self.callbacks.closed.clone();
        let on_closed: OnClosed = Rc::new(move |shown: &Rc<Shown>| {
            if let Some(ui) = weak_ui.upgrade() {
                let mut current = ui.current.borrow_mut();
                if current.as_ref().is_some_and(|c| Rc::ptr_eq(c, shown)) {
                    current.take();
                }
            }
            closed(shown.info.pad);
        });
        let shown = Rc::new(Shown {
            labels: RefCell::new(info.labels.clone()),
            edition_mode: Cell::new(info.edition_mode),
            info,
            window,
            title,
            tip,
            edit,
            edition_available: edition_available(),
            diagram,
            editor: editor.clone(),
            edited: Cell::new(None),
            closed: Cell::new(false),
            on_closed,
            request: self.callbacks.request.clone(),
        });
        if let Some((button, entries)) = pad_chooser {
            title_box.append(&button);
            for (pad, item) in entries {
                let (weak, button) = (Rc::downgrade(&shown), button.clone());
                item.connect_clicked(move |_| {
                    button.popdown();
                    if let Some(shown) = weak.upgrade() {
                        shown.request_for_other_pad(pad);
                    }
                });
            }
        }
        let weak = Rc::downgrade(&shown);
        *editor.on_done.borrow_mut() = Some(Rc::new(move || {
            if let Some(shown) = weak.upgrade() {
                shown.end_action_edition();
            }
        }));
        let weak = Rc::downgrade(&shown);
        shown.edit.connect_clicked(move |_| {
            if let Some(shown) = weak.upgrade() {
                shown.set_edition_mode(true);
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(&shown);
        keys.connect_key_pressed(move |_, key, _, _| match weak.upgrade() {
            Some(shown) => shown.key(key),
            None => glib::Propagation::Proceed,
        });
        shown.window.add_controller(keys);
        let weak = Rc::downgrade(&shown);
        shown.window.connect_close_request(move |_| {
            if let Some(shown) = weak.upgrade() {
                shown.close();
            }
            glib::Propagation::Stop
        });
        shown.update_action_labels();
        shown.sync_edition_mode();
        shown
    }
}

/// `PadChooser`: a toggle with a menu of the group's other pads.
fn pad_chooser(info: &PadOsdInfo) -> (gtk::MenuButton, Vec<(u32, gtk::Button)>) {
    let button = gtk::MenuButton::new();
    button.add_css_class("pad-chooser-button");
    button.set_icon_name("pan-down-symbolic");
    let menu = gtk::Box::new(gtk::Orientation::Vertical, 0);
    let entries: Vec<_> = info
        .group_pads
        .iter()
        .filter(|p| p.pad != info.pad)
        .map(|p| {
            let item = gtk::Button::with_label(&p.name);
            item.add_css_class("flat");
            menu.append(&item);
            (p.pad, item)
        })
        .collect();
    let popover = gtk::Popover::new();
    popover.set_child(Some(&menu));
    popover.set_has_arrow(false);
    button.set_popover(Some(&popover));
    (button, entries)
}
