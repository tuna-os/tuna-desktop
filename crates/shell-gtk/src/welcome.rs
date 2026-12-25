//! GNOME Shell's welcome dialog ("Welcome to <OS>"):
//! gnome-shell `js/ui/welcomeDialog.js`, opened at startup by
//! `main.js` `_handleShowWelcomeScreen` (#1196).
//!
//! The session shows it once: when `org.gnome.shell
//! welcome-dialog-last-shown-version` predates `40.beta`, the key is set to
//! the shell's version and the dialog opens. A live medium is left alone:
//! the installer is what belongs on screen there.
//!
//! GNOME offers only its tour, and nothing without `org.gnome.Tour.desktop`.
//! Tuna offers what is present (#3057): a tour (GNOME's, else the Scrolling
//! layout's), online accounts, and AI agent setup. Opening one sets the
//! dialog aside as an ordinary window, so what opens is usable over it and
//! the others stay reachable until it is closed (Skip, Escape). The
//! Scrolling tour takes the dialog off screen and it returns afterwards. It
//! handles no credentials and chooses no agent, and drops the agent offer
//! once one is chosen.
//!
//! Ohio's first boot installs Agents over the network, maybe after the first
//! login (#3101). While Flatpak's preinstall lists it and it is absent, the
//! offer is pending, and made once when the app appears: in the dialog if it
//! is still open, else in an ordinary window. One the person removed never
//! appears, so is never offered.

use std::cell::{Cell, RefCell};
use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::PathBuf;
use std::rc::Rc;

use gio::prelude::*;
use gtk4 as gtk;
use gtk4::prelude::*;
use gtk4_layer_shell::{Edge, KeyboardMode, Layer, LayerShell};
use tuna_shell_host::apps::AppEntry;

/// `org.gnome.shell`'s key for the last version the dialog was shown for.
pub const KEY: &str = "welcome-dialog-last-shown-version";
/// `WELCOME_DIALOG_LAST_TOUR_CHANGE`: shown again for any version of the
/// tour older than this.
pub const LAST_TOUR_CHANGE: &str = "40.beta";
/// gnome-tour's desktop entry, as `WelcomeDialog._init` looks it up.
pub const TOUR_DESKTOP_ID: &str = "org.gnome.Tour.desktop";
/// Dialog description.
pub const DESCRIPTION: &str = "Start with any of these, or skip them all";
/// The AI agent app, which `--setup` opens on choosing an agent.
const AGENTS_APP_ID: &str = "org.tunaos.Agents";
/// `org.tuna.shell`'s key: the agent offer awaits Agents' preinstall.
const PENDING_KEY: &str = "agent-offer-pending";
/// How often a pending offer looks for Agents.
const PENDING_POLL_SECONDS: u32 = 5;
/// The dialog's image is 300 px square (`.welcome-dialog-image`).
const IMAGE_SIZE: i32 = 300;

/// `_GNOMEversionToNumber`: numbers as `Number()` reads them, the
/// pre-release words ordered before every release, anything else NaN.
fn version_number(part: &str) -> Option<f64> {
    let part = if part.is_empty() { "0" } else { part };
    match part {
        "alpha" => return Some(-3.0),
        "beta" => return Some(-2.0),
        "rc" => return Some(-1.0),
        _ => {}
    }
    let part = part.trim();
    if part.is_empty() {
        return Some(0.0);
    }
    // `Number()` takes decimal and exponent forms, not Rust's `inf`/`nan`.
    if !part
        .chars()
        .all(|c| c.is_ascii_digit() || matches!(c, '+' | '-' | '.' | 'e' | 'E'))
    {
        return None;
    }
    part.parse().ok()
}

/// `Util.GNOMEversionCompare`: older, equal or newer, element by element
/// on dotted parts; a missing part reads 0 and an unreadable one (NaN)
/// compares equal to everything.
pub fn version_compare(version1: &str, version2: &str) -> Ordering {
    let (v1, v2): (Vec<&str>, Vec<&str>) =
        (version1.split('.').collect(), version2.split('.').collect());
    for i in 0..v1.len().max(v2.len()) {
        let a = version_number(v1.get(i).copied().unwrap_or("0"));
        let b = version_number(v2.get(i).copied().unwrap_or("0"));
        if let (Some(a), Some(b)) = (a, b) {
            if a < b {
                return Ordering::Less;
            }
            if a > b {
                return Ordering::Greater;
            }
        }
    }
    Ordering::Equal
}

/// `_handleShowWelcomeScreen`'s test: the dialog is due when the last
/// version it was shown for predates [`LAST_TOUR_CHANGE`].
pub fn due(last_shown: &str) -> bool {
    version_compare(LAST_TOUR_CHANGE, last_shown) == Ordering::Greater
}

/// One `KEY=value` of an os-release file, unquoted as the spec's shell
/// syntax allows.
fn os_release_value(contents: &str, key: &str) -> Option<String> {
    contents.lines().find_map(|line| {
        let value = line.trim().strip_prefix(key)?.strip_prefix('=')?;
        let value = value.trim();
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .or_else(|| value.strip_prefix('\'').and_then(|v| v.strip_suffix('\'')))
            .unwrap_or(value);
        Some(value.replace("\\\"", "\"").replace("\\\\", "\\"))
    })
}

/// `_getOSName`: `PRETTY_NAME`, else `NAME` and `VERSION`, else GNOME
/// plus the major version.
pub fn os_name(os_release: &str, shell_version: &str) -> String {
    if let Some(pretty) = os_release_value(os_release, "PRETTY_NAME").filter(|v| !v.is_empty()) {
        return pretty;
    }
    if let Some(name) = os_release_value(os_release, "NAME").filter(|v| !v.is_empty()) {
        return match os_release_value(os_release, "VERSION").filter(|v| !v.is_empty()) {
            Some(version) => format!("{name} {version}"),
            None => name,
        };
    }
    let major = shell_version.split('.').next().unwrap_or(shell_version);
    format!("GNOME {major}")
}

/// One thing the welcome offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// GNOME Tour.
    Tour,
    /// The Scrolling layout's tour (#2015), where GNOME Tour is absent.
    ScrollingTour,
    /// Settings > Online Accounts.
    Accounts,
    /// `agents --setup`.
    Agent,
}

/// What this session has of the things the welcome can open.
#[derive(Clone, Copy, Debug, Default)]
pub struct Presence<'a> {
    pub gnome_tour: bool,
    pub scrolling_tour: bool,
    pub settings: bool,
    pub agents: bool,
    pub omp: bool,
    pub flatpak: bool,
    /// `org.tuna.shell default-agent`; `None` without the key.
    pub default_agent: Option<&'a str>,
}

/// The offers to show, in order (#3057).
pub fn offers(present: Presence) -> Vec<Offer> {
    let tour = if present.gnome_tour {
        Some(Offer::Tour)
    } else {
        present.scrolling_tour.then_some(Offer::ScrollingTour)
    };
    // Never over a choice already made (Initial Setup's, on Ohio).
    let agent =
        present.agents && present.omp && present.flatpak && present.default_agent == Some("");
    tour.into_iter()
        .chain(present.settings.then_some(Offer::Accounts))
        .chain(agent.then_some(Offer::Agent))
        .collect()
}

impl Offer {
    fn label(self) -> &'static str {
        match self {
            Self::Tour | Self::ScrollingTour => "Take Tour",
            Self::Accounts => "Connect Your Accounts",
            Self::Agent => "Set Up an AI Agent",
        }
    }

    /// The program and arguments of an offer that runs one.
    fn command(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Tour | Self::ScrollingTour => None,
            Self::Accounts => Some(&["gnome-control-center", "online-accounts"]),
            Self::Agent => Some(&["flatpak", "run", AGENTS_APP_ID, "--setup"]),
        }
    }
}

/// The layer surface the dialog is, or `None` for an ordinary window.
fn placement(modal: bool) -> Option<(Layer, KeyboardMode)> {
    modal.then_some((Layer::Overlay, KeyboardMode::Exclusive))
}

/// Whether the kernel command line says this is a live medium.
pub fn live_medium(cmdline: &str) -> bool {
    cmdline.split_whitespace().any(|arg| {
        let (key, value) = arg.split_once('=').unwrap_or((arg, ""));
        // tunaOS's media, and dracut's live boot.
        matches!(key, "tunaos.live" | "rd.live.image")
            || (key == "root" && value.starts_with("live:"))
    })
}

/// The dialog's title.
pub fn title(os_name: &str) -> String {
    format!("Welcome to {os_name}")
}

fn os_release() -> String {
    ["/etc/os-release", "/usr/lib/os-release"]
        .iter()
        .find_map(|path| std::fs::read_to_string(path).ok())
        .unwrap_or_default()
}

/// `<id>` from any application directory.
fn installed_desktop_file(id: &str) -> Option<PathBuf> {
    tuna_shell_host::apps::default_app_dirs()
        .into_iter()
        .map(|dir| dir.join(id))
        .find(|path| path.is_file())
}

/// `appSystem.lookup_app('org.gnome.Tour.desktop')`: the tour's entry,
/// NoDisplay included.
pub fn tour_entry() -> Option<AppEntry> {
    installed_desktop_file(TOUR_DESKTOP_ID)
        .and_then(|path| tuna_shell_host::apps::handler_entry_from_file(&path))
}

/// `org.tuna.shell`'s settings, when the schema has `default-agent`.
fn agent_settings() -> Option<gio::Settings> {
    gio::SettingsSchemaSource::default()?
        .lookup(tuna_agent::SCHEMA, true)
        .filter(|schema| schema.has_key(tuna_agent::KEY))?;
    Some(gio::Settings::new(tuna_agent::SCHEMA))
}

/// Call `show` with whether the agent offer still applies (`default-agent`
/// empty): now, and on each change of the key while `settings` lives.
fn follow_default_agent(settings: &gio::Settings, show: impl Fn(bool) + 'static) {
    let empty = |settings: &gio::Settings| settings.string(tuna_agent::KEY).is_empty();
    let show = Rc::new(show);
    let changed = show.clone();
    settings.connect_changed(Some(tuna_agent::KEY), move |settings, _| {
        changed(empty(settings));
    });
    // Read after connecting: GSettings only reports keys read since.
    show(empty(settings));
}

/// Whether Flatpak's preinstall lists `app`: `*.preinstall` files of `dirs`,
/// a later directory's file replacing an earlier one of the same name, read
/// in name order with the last `Install=` deciding.
fn preinstall_lists(dirs: &[PathBuf], app: &str) -> bool {
    let mut files = BTreeMap::new();
    for entry in dirs.iter().filter_map(|dir| dir.read_dir().ok()).flatten() {
        let path = entry.ok().map(|entry| entry.path());
        if let Some(path) = path.filter(|p| p.extension().is_some_and(|e| e == "preinstall")) {
            files.insert(path.file_name().map(OsString::from), path);
        }
    }
    let group = format!("Flatpak Preinstall {app}");
    let mut listed = false;
    for path in files.values() {
        let file = glib::KeyFile::new();
        if file.load_from_file(path, glib::KeyFileFlags::NONE).is_ok() && file.has_group(&group) {
            listed = file.boolean(&group, "Install").unwrap_or(true);
        }
    }
    listed
}

/// Flatpak's `preinstall.d` directories, the administrator's last.
fn preinstall_dirs() -> [PathBuf; 2] {
    [
        ("FLATPAK_DATA_DIR", "/usr/share/flatpak"),
        ("FLATPAK_CONFIG_DIR", "/etc/flatpak"),
    ]
    .map(|(var, default)| {
        std::env::var_os(var)
            .map_or_else(|| PathBuf::from(default), PathBuf::from)
            .join("preinstall.d")
    })
}

/// `org.tuna.shell`'s settings, when the schema can hold a pending offer.
fn pending_settings() -> Option<gio::Settings> {
    agent_settings().filter(|settings| {
        settings
            .settings_schema()
            .is_some_and(|schema| schema.has_key(PENDING_KEY))
    })
}

fn set_pending(settings: &gio::Settings, pending: bool) {
    if let Err(error) = settings.set_boolean(PENDING_KEY, pending) {
        eprintln!("tuna-shell-gtk: {PENDING_KEY} not saved: {error}");
    }
}

/// At the welcome: await Agents when it alone keeps the agent offer away and
/// it is `listed` for preinstall.
fn await_agent(settings: &gio::Settings, present: Presence, listed: bool) {
    let installed = Presence {
        agents: true,
        ..present
    };
    if listed && !present.agents && offers(installed).contains(&Offer::Agent) {
        set_pending(settings, true);
    }
}

/// What to do about a pending offer.
#[derive(Debug, PartialEq, Eq)]
enum Late {
    /// Nothing is pending.
    Done,
    /// Agents is not here yet.
    Wait,
    /// Make the offer: it is no longer pending.
    Offer,
}

fn settle(settings: &gio::Settings, present: Presence) -> Late {
    if !settings.boolean(PENDING_KEY) {
        return Late::Done;
    }
    let chosen = present.default_agent != Some("");
    let offered = offers(present).contains(&Offer::Agent);
    if !chosen && !offered {
        return Late::Wait;
    }
    set_pending(settings, false);
    if chosen {
        Late::Done
    } else {
        Late::Offer
    }
}

/// Call `f` with what this session has.
fn with_presence<T>(scrolling_tour: bool, f: impl FnOnce(Presence) -> T) -> T {
    let path = crate::default_agent::launch_path();
    let on_path = |program| tuna_agent::find_on_path(program, path.as_deref()).is_some();
    let default_agent =
        agent_settings().map(|settings| settings.string(tuna_agent::KEY).to_string());
    f(Presence {
        gnome_tour: tour_entry().is_some(),
        scrolling_tour,
        settings: on_path("gnome-control-center"),
        agents: installed_desktop_file(&format!("{AGENTS_APP_ID}.desktop")).is_some(),
        omp: on_path("omp"),
        flatpak: on_path("flatpak"),
        default_agent: default_agent.as_deref(),
    })
}

/// The offers this session can make.
fn session_offers(scrolling_tour: bool) -> Vec<Offer> {
    with_presence(scrolling_tour, offers)
}

/// Show `button` while no agent is chosen, for as long as `window` is.
fn offer_while_unchosen(window: &gtk::Window, button: &gtk::Button) {
    let Some(settings) = agent_settings() else {
        return;
    };
    let button = button.clone();
    follow_default_agent(&settings, move |show| button.set_visible(show));
    window.connect_destroy(move |_| {
        let _watched = &settings;
    });
}

/// Starts the Scrolling tour, and calls its argument once the tour is over.
pub type ScrollingTour = Rc<dyn Fn(Box<dyn FnOnce()>)>;

/// What the dialog's buttons need from the shell.
struct Actions {
    /// `Main.overview.hide()`, before an offer opens.
    hide_overview: Rc<dyn Fn()>,
    /// The Scrolling tour, where it can run.
    scrolling_tour: Option<ScrollingTour>,
}

impl Actions {
    /// Open what an offer runs or launches ([`Offer::ScrollingTour`] is the
    /// dialog's to start).
    fn open(&self, offer: Offer) {
        let result = if let Some(command) = offer.command() {
            let argv: Vec<OsString> = command.iter().map(OsString::from).collect();
            crate::default_agent::spawn(&argv)
        } else {
            tour_entry().map_or(Ok(()), |tour| {
                tuna_shell_host::apps::launch(&tour).map(drop)
            })
        };
        if let Err(error) = result {
            eprintln!("tuna-shell-gtk: welcome: {}: {error}", offer.label());
        }
    }
}

/// `main.js` `_handleShowWelcomeScreen`: on a due session, record the
/// shell's version and open the dialog with what there is to offer.
/// `hide_overview` is an offer button's `Main.overview.hide()`.
pub fn handle_startup(
    app: &gtk::Application,
    settings: Option<&gio::Settings>,
    shell_version: &str,
    hide_overview: Rc<dyn Fn()>,
    scrolling_tour: Option<ScrollingTour>,
) {
    let Some(settings) = settings else { return };
    // GNOME shows a privileged-user warning instead of the welcome.
    if rustix::process::geteuid().as_raw() == 0 {
        return;
    }
    // Nothing over the installer, and nothing recorded for the medium's user.
    if std::fs::read_to_string("/proc/cmdline").is_ok_and(|cmdline| live_medium(&cmdline)) {
        return;
    }
    if settings
        .settings_schema()
        .is_none_or(|schema| !schema.has_key(KEY))
    {
        return;
    }
    let dialog = Rc::new(WelcomeDialog {
        app: app.clone(),
        title: title(&os_name(&os_release(), shell_version)),
        actions: Actions {
            hide_overview,
            scrolling_tour,
        },
        late: Cell::new(false),
        touring: Cell::new(false),
        awaiting: RefCell::default(),
    });
    if due(settings.string(KEY).as_str()) {
        let scrolling_tour = dialog.actions.scrolling_tour.is_some();
        if let Some(agent) = pending_settings() {
            let listed = preinstall_lists(&preinstall_dirs(), AGENTS_APP_ID);
            with_presence(scrolling_tour, |present| {
                await_agent(&agent, present, listed)
            });
        }
        // Open first, as GNOME does: the key is written whether or not the
        // dialog could open.
        if !session_offers(scrolling_tour).is_empty() {
            dialog.clone().present(true);
        }
        if let Err(error) = settings.set_string(KEY, shell_version) {
            eprintln!("tuna-shell-gtk: {KEY} not saved: {error}");
        }
    }
    follow_pending(dialog);
}

/// Look for Agents for as long as its offer is pending, across logins.
fn follow_pending(dialog: Rc<WelcomeDialog>) {
    let Some(settings) = pending_settings().filter(|s| s.boolean(PENDING_KEY)) else {
        return;
    };
    glib::timeout_add_seconds_local(PENDING_POLL_SECONDS, move || {
        // The Scrolling tour has the screen; the dialog returns after it.
        if dialog.touring.get() {
            return glib::ControlFlow::Continue;
        }
        let tour = dialog.actions.scrolling_tour.is_some();
        match with_presence(tour, |present| settle(&settings, present)) {
            Late::Wait => return glib::ControlFlow::Continue,
            Late::Done => {}
            Late::Offer => dialog.clone().offer_late(),
        }
        glib::ControlFlow::Break
    });
}

/// The dialog's widget name, by which [`is_up`] finds it.
const WINDOW_NAME: &str = "tuna-welcome-dialog";

/// Whether the modal dialog is on screen.
pub fn is_up(app: &gtk::Application) -> bool {
    app.windows()
        .iter()
        .any(|window| window.widget_name() == WINDOW_NAME)
}

/// The dialog: GNOME's ModalDialog with the OS logo, a title and
/// description, a button for each offer and Skip (Escape).
struct WelcomeDialog {
    app: gtk::Application,
    title: String,
    actions: Actions,
    /// Only the late agent offer is left to make.
    late: Cell<bool>,
    /// The Scrolling tour is running.
    touring: Cell<bool>,
    /// The open window and its hidden button for a pending agent offer.
    awaiting: RefCell<Option<(glib::WeakRef<gtk::Window>, gtk::Button)>>,
}

impl WelcomeDialog {
    /// Agents has arrived: reveal the offer in the open window, else open
    /// one for it alone.
    fn offer_late(self: Rc<Self>) {
        let awaiting = self.awaiting.take();
        let open = awaiting.and_then(|(window, button)| Some((window.upgrade()?, button)));
        match open.filter(|(window, _)| window.is_visible()) {
            Some((window, button)) => offer_while_unchosen(&window, &button),
            None => {
                self.late.set(true);
                self.present(false);
            }
        }
    }

    /// Show the dialog: `modal` over everything, else set aside as an
    /// ordinary window. A layer surface cannot become one, so setting the
    /// dialog aside is a new window.
    fn present(self: Rc<Self>, modal: bool) {
        let window = gtk::Window::new();
        window.set_application(Some(&self.app));
        window.set_title(Some("Welcome"));
        if modal {
            window.set_widget_name(WINDOW_NAME);
        }
        window.add_css_class("tuna-end-session");
        if let Some((layer, keyboard)) = placement(modal) {
            window.init_layer_shell();
            window.set_layer(layer);
            window.set_namespace(Some(tuna_shell_control::WELCOME_NAMESPACE));
            for edge in [Edge::Top, Edge::Bottom, Edge::Left, Edge::Right] {
                window.set_anchor(edge, true);
            }
            window.set_exclusive_zone(-1);
            window.set_keyboard_mode(keyboard);
        } else {
            // No vignette: it covers its own window only.
            window.add_css_class("tuna-welcome-aside");
        }
        let card = gtk::Box::new(gtk::Orientation::Vertical, 18);
        card.add_css_class("modal-dialog");
        card.set_halign(gtk::Align::Center);
        card.set_valign(gtk::Align::Center);
        card.set_size_request(400, -1);
        let content = gtk::Box::new(gtk::Orientation::Vertical, 18);
        content.add_css_class("modal-dialog-content-box");
        // `.welcome-dialog-image` leads the content; left out of the window,
        // which has to fit beside what was opened.
        if let Some(icon) = logo_icon().filter(|_| modal) {
            let image = gtk::Image::from_icon_name(&icon);
            image.add_css_class("welcome-dialog-image");
            image.set_pixel_size(IMAGE_SIZE);
            image.set_accessible_role(gtk::AccessibleRole::Presentation);
            content.append(&image);
        }
        let heading = gtk::Label::new(Some(&self.title));
        heading.add_css_class("message-dialog-title");
        heading.set_wrap(true);
        let body = gtk::Label::new(Some(DESCRIPTION));
        body.add_css_class("message-dialog-description");
        body.set_wrap(true);
        body.set_max_width_chars(1);
        body.set_hexpand(true);
        body.set_justify(gtk::Justification::Center);
        content.append(&heading);
        content.append(&body);
        let buttons = gtk::Box::new(gtk::Orientation::Vertical, 12);
        buttons.add_css_class("modal-dialog-button-box");
        let button = |label: &str| {
            let button = gtk::Button::with_label(label);
            button.add_css_class("modal-dialog-button");
            buttons.append(&button);
            button
        };
        let mut first = None;
        // Read on each presentation: what is present, and whether an agent
        // is still to be chosen, can change while the dialog is away.
        let mut offers = session_offers(self.actions.scrolling_tour.is_some());
        offers.retain(|offer| !self.late.get() || *offer == Offer::Agent);
        // A pending offer has its button from the start, hidden until then.
        let pending = pending_settings().filter(|s| s.boolean(PENDING_KEY));
        if let Some(settings) = &pending {
            if offers.contains(&Offer::Agent) {
                set_pending(settings, false);
            } else {
                offers.push(Offer::Agent);
            }
        }
        for offer in offers {
            let offered = button(offer.label());
            if offer == Offer::Agent {
                if pending.as_ref().is_some_and(|s| s.boolean(PENDING_KEY)) {
                    offered.set_visible(false);
                    self.awaiting
                        .replace(Some((window.downgrade(), offered.clone())));
                } else {
                    offer_while_unchosen(&window, &offered);
                }
            }
            let (dialog, window) = (self.clone(), window.clone());
            offered.connect_clicked(move |_| {
                (dialog.actions.hide_overview)();
                if offer == Offer::ScrollingTour {
                    // The tour practises on an empty workspace: the dialog
                    // leaves it free and comes back after.
                    window.destroy();
                    if let Some(start) = &dialog.actions.scrolling_tour {
                        let dialog = dialog.clone();
                        dialog.touring.set(true);
                        start(Box::new(move || {
                            dialog.touring.set(false);
                            dialog.present(false);
                        }));
                    }
                    return;
                }
                // Aside first, so that what opens comes up over it.
                if modal {
                    dialog.clone().present(false);
                    window.destroy();
                }
                dialog.actions.open(offer);
            });
            if offered.is_visible() {
                first.get_or_insert(offered);
            }
        }
        let skip = button("Skip");
        card.append(&content);
        card.append(&buttons);
        window.set_child(Some(&card));
        {
            let window = window.clone();
            skip.connect_clicked(move |_| window.destroy());
        }
        let keys = gtk::EventControllerKey::new();
        {
            let window = window.clone();
            keys.connect_key_pressed(move |_, key, _, _| {
                if key != gtk::gdk::Key::Escape {
                    return glib::Propagation::Proceed;
                }
                window.destroy();
                glib::Propagation::Stop
            });
        }
        window.add_controller(keys);
        window.present();
        // The first offer holds the focus, as GNOME's Take Tour does.
        if let Some(first) = first {
            first.grab_focus();
        }
    }
}

/// The OS logo `os-release` names, when the icon theme has it.
fn logo_icon() -> Option<String> {
    let icon = os_release_value(&os_release(), "LOGO").filter(|logo| !logo.is_empty())?;
    let display = gtk::gdk::Display::default()?;
    gtk::IconTheme::for_display(&display)
        .has_icon(&icon)
        .then_some(icon)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_compare_like_gnome_shell() {
        // Util.GNOMEversionCompare: pre-release words sort before releases.
        assert_eq!(version_compare("40.beta", "40.0"), Ordering::Less);
        assert_eq!(version_compare("40.beta", "40.beta"), Ordering::Equal);
        assert_eq!(version_compare("40.rc", "40.beta"), Ordering::Greater);
        assert_eq!(version_compare("40.alpha", "40.beta"), Ordering::Less);
        assert_eq!(version_compare("51.1", "51"), Ordering::Greater);
        assert_eq!(version_compare("51.0", "51"), Ordering::Equal);
        assert_eq!(version_compare("9", "40"), Ordering::Less);
        // The empty string is the oldest possible version.
        assert_eq!(version_compare("40.beta", ""), Ordering::Greater);
        // NaN parts never order.
        assert_eq!(version_compare("40.beta", "40.x"), Ordering::Equal);
    }

    #[test]
    fn dialog_is_due_until_the_shell_has_shown_it() {
        // The key's schema default (oldest version) and GNOME 3 era values.
        assert!(due(""));
        assert!(due("3.38"));
        assert!(due("39.0"));
        // Written after showing: the shell's version, never due again.
        assert!(!due("51.0"));
        assert!(!due("40.beta"));
        assert!(!due("40.0"));
        // "A huge number disables the dialog" (the key's description).
        assert!(!due("99999"));
    }

    fn everything() -> Presence<'static> {
        Presence {
            gnome_tour: true,
            scrolling_tour: true,
            settings: true,
            agents: true,
            omp: true,
            flatpak: true,
            default_agent: Some(""),
        }
    }

    #[test]
    fn welcome_offers_only_what_is_present() {
        use Offer::*;
        assert_eq!(offers(everything()), [Tour, Accounts, Agent]);
        // Without gnome-tour, the Scrolling tour takes its place.
        let no_gnome_tour = Presence {
            gnome_tour: false,
            ..everything()
        };
        assert_eq!(offers(no_gnome_tour), [ScrollingTour, Accounts, Agent]);
        assert_eq!(offers(Presence::default()), []);
        let no_settings = Presence {
            settings: false,
            ..everything()
        };
        assert_eq!(offers(no_settings), [Tour, Agent]);
    }

    #[test]
    fn welcome_offers_an_agent_only_when_none_is_chosen() {
        for present in [
            Presence {
                agents: false,
                ..everything()
            },
            Presence {
                omp: false,
                ..everything()
            },
            Presence {
                flatpak: false,
                ..everything()
            },
            Presence {
                default_agent: Some("omp"),
                ..everything()
            },
            Presence {
                default_agent: None,
                ..everything()
            },
        ] {
            assert_eq!(
                offers(present),
                [Offer::Tour, Offer::Accounts],
                "{present:?}"
            );
        }
    }

    #[test]
    fn a_welcome_dialog_set_aside_is_an_ordinary_window() {
        // tuna-compositor draws every layer surface, `Bottom` included,
        // above windows and gives it the pointer first.
        assert_eq!(placement(false), None);
        assert_eq!(
            placement(true),
            Some((Layer::Overlay, KeyboardMode::Exclusive))
        );
    }

    #[test]
    fn agents_listed_for_preinstall_is_read_as_flatpak_reads_it() {
        let dir = tempfile::tempdir().unwrap();
        let (data, config) = (dir.path().join("data"), dir.path().join("config"));
        std::fs::create_dir_all(&data).unwrap();
        std::fs::create_dir_all(&config).unwrap();
        let dirs = [data.clone(), config.clone()];
        let listed = || preinstall_lists(&dirs, AGENTS_APP_ID);
        assert!(!listed());
        let group = "[Flatpak Preinstall org.tunaos.Agents]\nBranch=stable\n";
        std::fs::write(data.join("ignored.conf"), group).unwrap();
        assert!(!listed());
        std::fs::write(data.join("apps.preinstall"), group).unwrap();
        assert!(listed());
        // A later file, then the administrator's of the same name, decide.
        std::fs::write(
            config.join("zz.preinstall"),
            "[Flatpak Preinstall org.tunaos.Agents]\nInstall=false\n",
        )
        .unwrap();
        assert!(!listed());
        std::fs::remove_file(config.join("zz.preinstall")).unwrap();
        std::fs::write(config.join("apps.preinstall"), "").unwrap();
        assert!(!listed());
    }

    #[test]
    fn a_late_agents_install_is_offered_exactly_once() {
        let dir = tempfile::tempdir().unwrap();
        let Some(source) = compiled_schema(dir.path()) else {
            return;
        };
        let schema = source.lookup(tuna_agent::SCHEMA, false).unwrap();
        let backend = gio::memory_settings_backend_new();
        let settings = gio::Settings::new_full(&schema, Some(&backend), None);
        let pending = Presence {
            agents: false,
            ..everything()
        };

        // Not listed for preinstall (the person removed it, or the image
        // never had it): nothing is waited for.
        await_agent(&settings, pending, false);
        assert_eq!(settle(&settings, everything()), Late::Done);
        // Installed at first login: the dialog's own offer is the one.
        await_agent(&settings, everything(), true);
        assert_eq!(settle(&settings, everything()), Late::Done);
        // A chosen agent is never second-guessed.
        let chosen = Presence {
            default_agent: Some("omp"),
            ..pending
        };
        await_agent(&settings, chosen, true);
        assert_eq!(settle(&settings, everything()), Late::Done);

        await_agent(&settings, pending, true);
        assert_eq!(settle(&settings, pending), Late::Wait);
        assert_eq!(settle(&settings, everything()), Late::Offer);
        assert_eq!(settle(&settings, everything()), Late::Done);
        assert_eq!(settings.string(tuna_agent::KEY), "");

        // Chosen elsewhere while waiting: dropped for good.
        await_agent(&settings, pending, true);
        let chosen = Presence {
            default_agent: Some("omp"),
            ..everything()
        };
        assert_eq!(settle(&settings, chosen), Late::Done);
        assert_eq!(settle(&settings, everything()), Late::Done);
    }

    /// The shipped `org.tuna.shell` schema, compiled into `dir`.
    fn compiled_schema(dir: &std::path::Path) -> Option<gio::SettingsSchemaSource> {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        std::fs::write(dir.join("org.tuna.shell.gschema.xml"), xml).unwrap();
        let status = std::process::Command::new("glib-compile-schemas")
            .arg(dir)
            .status();
        if !status.is_ok_and(|s| s.success()) {
            eprintln!("skipped: no glib-compile-schemas");
            return None;
        }
        Some(gio::SettingsSchemaSource::from_directory(dir, None, false).unwrap())
    }

    #[test]
    fn welcome_drops_the_agent_offer_once_one_is_chosen() {
        let dir = tempfile::tempdir().unwrap();
        let Some(source) = compiled_schema(dir.path()) else {
            return;
        };
        let schema = source.lookup(tuna_agent::SCHEMA, false).unwrap();
        // A context of the test's own, to deliver the change signals on.
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let backend = gio::memory_settings_backend_new();
                let settings = gio::Settings::new_full(&schema, Some(&backend), None);
                let shown = Rc::new(std::cell::Cell::new(None));
                let seen = shown.clone();
                follow_default_agent(&settings, move |show| seen.set(Some(show)));
                let after = |agent: &str| {
                    settings.set_string(tuna_agent::KEY, agent).unwrap();
                    while context.iteration(false) {}
                    shown.get()
                };
                assert_eq!(shown.get(), Some(true));
                assert_eq!(after("omp"), Some(false));
                assert_eq!(after(""), Some(true));
                // Chosen between the offers being read and the dialog opening.
                after("omp");
                let late = Rc::new(std::cell::Cell::new(None));
                let seen = late.clone();
                follow_default_agent(&settings, move |show| seen.set(Some(show)));
                assert_eq!(late.get(), Some(false));
            })
            .unwrap();
    }

    #[test]
    fn welcome_stays_off_a_live_medium() {
        assert!(live_medium("BOOT_IMAGE=/vmlinuz quiet tunaos.live\n"));
        assert!(live_medium("tunaos.live=1 quiet"));
        assert!(live_medium("root=live:CDLABEL=Tuna rd.live.image quiet"));
        assert!(live_medium("root=live:CDLABEL=Tuna"));
        assert!(!live_medium("root=UUID=abc ro quiet tunaos.liveness"));
        assert!(!live_medium(""));
    }

    #[test]
    fn os_name_follows_os_info() {
        let pretty = "NAME=\"Tuna\"\nVERSION=\"1\"\nPRETTY_NAME=\"Tuna OS Marlin\"\n";
        assert_eq!(os_name(pretty, "51.0"), "Tuna OS Marlin");
        assert_eq!(
            os_name("NAME=Fedora\nVERSION=\"43 (Workstation)\"\n", "51.0"),
            "Fedora 43 (Workstation)"
        );
        assert_eq!(os_name("NAME='Arch Linux'\n", "51.0"), "Arch Linux");
        assert_eq!(os_name("", "51.1"), "GNOME 51");
        assert_eq!(title("Tuna OS Marlin"), "Welcome to Tuna OS Marlin");
    }
}
