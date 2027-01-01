//! The dialog that welcomes the user once, with the tour where it can run. The tour takes the dialog
//! away and it comes back as an ordinary window. When it is due and what it offers is the GTK
//! shell's ([`rules`], [`offers`]). Online accounts and AI agent setup are GNOME Initial Setup's.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::icon::symbolic;
use adw::shell;
use rune::*;

use crate::dialogs;
use crate::popups::Popup;
use crate::session::{Cmd, Cmds, Same};
use crate::shell_dbus::SHELL_VERSION;
use crate::welcome_offers::{self as offers, DESCRIPTION, Offer};
use crate::welcome_rules::{self as rules, IMAGE_SIZE};
use crate::words::{later, tr};

pub const NAMESPACE: &str = "tuna-welcome";
/// The card is 400 pixels wide, with its padding.
const WIDTH: f32 = 352.0;
/// The title of the window that it becomes, its title bar and its colour.
const WINDOW: &str = "Welcome";
const BAR: f32 = 47.0;
const CARD: u32 = 0x36363a;

/// The dialog there is now.
#[derive(Clone, Debug, PartialEq)]
pub struct Welcome {
    /// Another one each time it is shown.
    pub id: u64,
    pub title: String,
    /// Of the system, where its icon theme has one.
    pub logo: Option<Same<Pixels>>,
    pub offers: Vec<Offer>,
    /// It is over everything, and not a window yet.
    pub modal: bool,
}

impl Welcome {
    /// The button that Enter presses.
    pub fn first(&self) -> &'static str {
        self.offers.first().map_or("skip", |o| key(*o))
    }
}

fn key(offer: Offer) -> &'static str {
    match offer {
        Offer::Tour => "tour",
    }
}

struct Shown {
    id: u64,
    modal: bool,
    offers: Vec<Offer>,
}

/// Decides what is shown, on the session thread.
pub struct Greeter {
    title: String,
    logo: Option<Same<Pixels>>,
    /// The tour can run.
    tour: bool,
    shown: RefCell<Option<Shown>>,
    last: Cell<u64>,
    /// The tour has the screen.
    touring: Cell<bool>,
}

impl Greeter {
    /// Calls `ready` later if there is, or may still be, something to show.
    /// A setup assistant goes first, with `close_overview` to show it.
    /// `setup_window` says whether Tuna Setup has a window.
    pub fn start(
        settings: &gio::Settings,
        tour: bool,
        setup_window: impl FnMut() -> bool + 'static,
        close_overview: impl FnMut() -> bool + 'static,
        ready: impl FnOnce(Rc<Self>) + 'static,
    ) {
        if !rules::allowed(settings) {
            return;
        }
        if !rules::wanted(settings) {
            return;
        }
        let settings = settings.clone();
        glib::spawn_future_local(async move {
            rules::after_initial_setup(setup_window, close_overview).await;
            rules::shown(&settings, SHELL_VERSION);
            let release = rules::os_release();
            let picture = |name: String| async move {
                let load =
                    move || adw::icon::picture(&name, IMAGE_SIZE as u32, 2, shell::tint(1.0));
                gio::spawn_blocking(load).await.ok()?
            };
            let logo = match rules::logo(&release) {
                Some(name) => picture(name).await,
                None => None,
            };
            let title = rules::title(&rules::os_name(&release, SHELL_VERSION));
            let greeter = Self::new(title, logo, tour);
            greeter.present(true);
            ready(greeter);
        });
    }

    fn new(title: String, logo: Option<Pixels>, tour: bool) -> Rc<Self> {
        Rc::new(Self {
            title,
            logo: logo.map(Same::new),
            tour,
            shown: RefCell::default(),
            last: Cell::default(),
            touring: Cell::default(),
        })
    }

    /// What there is to offer is looked up each time.
    fn present(&self, modal: bool) {
        self.show(modal, offers::session_offers(self.tour));
    }

    fn show(&self, modal: bool, offers: Vec<Offer>) {
        // The first has to have something to offer. The next stays until the user closes it.
        if modal && offers.is_empty() {
            return;
        }
        self.last.set(self.last.get() + 1);
        let id = self.last.get();
        self.shown.replace(Some(Shown { id, modal, offers }));
    }

    pub fn view(&self) -> Option<Welcome> {
        let shown = self.shown.borrow();
        let shown = shown.as_ref()?;
        Some(Welcome {
            id: shown.id,
            title: self.title.clone(),
            logo: self.logo.clone().filter(|_| shown.modal),
            offers: shown.offers.clone(),
            modal: shown.modal,
        })
    }

    /// The user chose something in the dialog `id`, or closed it. Says what is to be opened.
    pub fn choose(&self, id: u64, offer: Option<Offer>) -> Option<Offer> {
        if let Some(offer) = offer
            && !self.view().is_some_and(|w| w.offers.contains(&offer))
        {
            return None;
        }
        self.shown.borrow_mut().take_if(|s| s.id == id)?;
        if offer == Some(Offer::Tour) {
            // It practises on an empty workspace, which the window must not take.
            self.touring.set(true);
        }
        offer
    }

    /// No tour runs. The dialog comes back if it began one.
    pub fn tour_over(&self) {
        if self.touring.replace(false) {
            self.present(false);
        }
    }
}

/// Where the dialog is shown.
trait Greets: 'static {
    fn choose(&self, id: u64, offer: Option<Offer>);
}

impl Greets for Popup {
    fn choose(&self, id: u64, offer: Option<Offer>) {
        self.cmds.send(Cmd::Welcomed(id, offer));
    }
}

impl Greets for Aside {
    fn choose(&self, id: u64, offer: Option<Offer>) {
        self.cmds.send(Cmd::Welcomed(id, offer));
    }
}

/// The card, with a button for each offer and one that closes it.
fn card<S: Greets>(welcome: &Welcome) -> El {
    let id = welcome.id;
    let body = tr(DESCRIPTION);
    let logo = welcome.logo.as_deref().map(|logo| {
        let size = IMAGE_SIZE as f32;
        let logo = el().size(size, size).pixels(logo).a11y_hidden();
        row().w_full().justify_center().mb(18.0).child(logo)
    });
    let button = |key, label: &str, offer| {
        shell::modal_button(key, &tr(label))
            .w_full()
            .focus_ring_always()
            .on_press(move |s: &mut S| s.choose(id, offer))
    };
    let offers = welcome.offers.iter();
    let offers = offers.map(|o| button(key(*o), o.label(), Some(*o)));
    let skip = button("skip", later("Skip"), None);
    let buttons = col().w_full().mt(24.0).gap(12.0);
    crate::direction::read(shell::modal_card(&welcome.title, WIDTH))
        .description(body.clone())
        .children(logo)
        .child(shell::modal_title(&welcome.title))
        .child(shell::modal_text(&body, shell::body()))
        .child(buttons.children(offers).child(skip))
}

pub fn view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let welcome = p.session.welcome.as_ref();
    let Some(welcome) = welcome.filter(|w| w.modal && p.shown) else {
        return el();
    };
    let ((w, h), id) = (p.session.screen, welcome.id);
    let card = card::<Popup>(welcome).modal(false, move |p: &mut Popup| p.choose(id, None));
    dialogs::over((w, h), shell::modal_shade(w, h), card)
}

/// The dialog once it is set aside, in a window.
struct Aside {
    welcome: Welcome,
    cmds: Cmds,
}

fn aside(a: &Aside, cx: &mut Cx<Aside>) -> El {
    shell::focus_ring(cx);
    let id = a.welcome.id;
    let icon = symbolic("window-close-symbolic", 16.0, shell::tint(1.0));
    let circle = row().size(24.0, 24.0).radius(12.0).center();
    let close = row()
        .key("close")
        .size(34.0, 34.0)
        .center()
        .role("button")
        .label(tr("Close"))
        .child(circle.fill(shell::tint(0.1)).child(icon))
        .on_press(move |a: &mut Aside| a.choose(id, None));
    let title = shell::line(WINDOW, shell::bold());
    let title = row()
        .absolute(0.0, 0.0)
        .w_full()
        .h_full()
        .center()
        .child(title);
    let bar = row().w_full().h(BAR).px(6.0).items_center().window_drag();
    let bar = bar.child(title).child(el().grow(1.0)).child(close);
    let card = card::<Aside>(&a.welcome).fill(Color::TRANSPARENT);
    let page = col().w_full().grow(1.0).center().child(card);
    col()
        .w_full()
        .h_full()
        .fill(Color::srgb(CARD))
        .child(bar)
        .child(page)
}

/// Escape closes the window.
fn closes(a: &mut Aside, key: &KeyEvent, _: &mut Tx) -> bool {
    let escape = key.key == Key::Escape;
    if escape {
        a.choose(a.welcome.id, None);
    }
    escape
}

/// As wide as the card.
fn card_width() -> f32 {
    WIDTH * shell::look().text_scale.max(1.0) + 48.0
}

/// How high the window is: this follows the text's size, as the card does.
fn height(welcome: &Welcome) -> f32 {
    let buttons = welcome.offers.len() as f32 + 1.0;
    let scale = shell::look().text_scale.max(1.0);
    BAR + 150.0 * scale + buttons * (43.0 * scale + 12.0)
}

thread_local! {
    static OPEN: RefCell<Option<(u64, WindowHandle, AppHandle<Aside>)>> =
        const { RefCell::new(None) };
}

/// Opens, changes or closes the window. On the thread that draws.
pub fn set_aside(welcome: Option<&Welcome>, cmds: &Cmds) {
    let welcome = welcome.filter(|w| !w.modal);
    OPEN.with_borrow_mut(|open| {
        let same = |o: &(u64, _, _)| welcome.is_some_and(|w| w.id == o.0);
        if let Some((_, window, _)) = open.take_if(|o| !same(o)) {
            window.close();
        }
        let Some(welcome) = welcome.cloned() else {
            return;
        };
        match open {
            Some((_, _, handle)) => handle.update(move |a, _| a.welcome = welcome),
            None => *open = Some(window(welcome, cmds.clone())),
        }
    });
}

fn window(welcome: Welcome, cmds: Cmds) -> (u64, WindowHandle, AppHandle<Aside>) {
    let (id, first) = (welcome.id, welcome.first());
    let size = (card_width(), height(&welcome));
    let spec = AppSpec {
        families: adw::FONTS,
        min_size: Some(size),
        on_key: Some(closes),
        ..AppSpec::without_init(WINDOW, size, aside)
    };
    let app = App::new(spec)
        .with_state(Aside { welcome, cmds })
        // The compositor can close it too.
        .on_close(|a, _| a.choose(a.welcome.id, None));
    let handle = app.handle();
    handle.update(move |_, tx| tx.focus_when_shown(first, true));
    let window = WindowSpec::from_app(format!("welcome-{id}"), app)
        .app_id("org.tuna.Shell")
        .titlebar(Titlebar::new(BAR).controls(false).own_frame(true));
    (id, rune::open_window(window), handle)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use crate::tests::Surface;

    fn welcome(modal: bool, offers: &[Offer]) -> Welcome {
        Welcome {
            id: 3,
            title: rules::title("Tuna OS"),
            logo: None,
            offers: offers.to_vec(),
            modal,
        }
    }

    const ALL: [Offer; 1] = [Offer::Tour];

    fn dialog(offers: &[Offer]) -> Surface<Popup> {
        let welcome = welcome(true, offers);
        let first = welcome.first();
        let session = Session {
            screen: (1280.0, 800.0),
            welcome: Some(welcome),
            ..Default::default()
        };
        let make = |session, cmds| Popup {
            session,
            cmds,
            shown: true,
            alt: false,
        };
        let mut ui = Surface::new(make, view, (1280.0, 800.0), session);
        let focus = move |_: &mut Popup, tx: &mut Tx| tx.focus_when_shown(first, true);
        ui.runtime.update(focus);
        ui.settle();
        ui
    }

    fn chosen(offer: Option<Offer>) -> [Cmd; 1] {
        [Cmd::Welcomed(3, offer)]
    }

    #[test]
    fn it_reads_as_a_dialog_with_the_tour_and_nothing_else() {
        let read = dialog(&ALL).read();
        for part in ["Welcome to Tuna OS", DESCRIPTION, "Skip", "Take Tour"] {
            assert!(read.contains(part), "{part} is missing from {read}");
        }
        assert!(!read.contains("Accounts") && !read.contains("AI Agent"));
    }

    #[test]
    fn enter_takes_the_tour_and_escape_skips() {
        assert_eq!(dialog(&ALL).press(Key::Enter), chosen(Some(Offer::Tour)));
        assert_eq!(dialog(&ALL).press(Key::Escape), chosen(None));
        assert_eq!(dialog(&ALL).click("skip"), chosen(None));
        assert_eq!(dialog(&[]).press(Key::Enter), chosen(None));
    }

    #[test]
    fn set_aside_it_is_a_window_with_the_same_buttons() {
        let session = Session::default();
        let make = |_, cmds| Aside {
            welcome: welcome(false, &ALL),
            cmds,
        };
        let shown = welcome(false, &ALL);
        let size = (card_width(), height(&shown));
        let mut ui = Surface::new(make, aside, size, session);
        let [_, y, _, tall] = ui.drawn("skip").expect("a button");
        assert!(y + tall + 24.0 <= size.1, "the window is too small");
        ui.runtime.update(|a: &mut Aside, tx| {
            let key = |key| KeyEvent {
                key,
                mods: Default::default(),
            };
            assert!(closes(a, &key(Key::Escape), tx) && !closes(a, &key(Key::Enter), tx));
        });
        assert_eq!(ui.commands(), chosen(None));
        assert_eq!(ui.click("tour"), chosen(Some(Offer::Tour)));
        assert_eq!(ui.click("close"), chosen(None));
    }

    #[test]
    fn the_welcome_window_fits_with_large_text() {
        use crate::tests::large_text::{SCREEN, check_card, grows_checked, within};
        // The window has the size that it asks for, which has to be on the screen.
        let window = || {
            let shown = welcome(false, &ALL);
            (card_width(), height(&shown))
        };
        let check = |what: &str, all: &[ElementInfo]| {
            let size = window();
            assert!(size.0 <= SCREEN.0 && size.1 <= SCREEN.1, "{what}: {size:?}");
            let bounds = [0.0, 0.0, size.0, size.1];
            let card = |e: &ElementInfo| within(all, e, "dialog");
            check_card(what, all, "dialog", bounds, card, &["tour", "skip"]);
            // The title bar is not on the card.
            for e in all.iter().filter(|e| !within(all, e, "dialog")) {
                assert!(!e.text_cut, "{what}: cut: {e:?}");
                let [x, y, w, h] = e.rect;
                let inside = x >= 0.0 && y >= 0.0 && x + w <= size.0 && y + h <= size.1;
                assert!(inside, "{what}: outside the window: {e:?}");
            }
        };
        grows_checked("welcome window", check, || {
            let make = |_, cmds| Aside {
                welcome: welcome(false, &ALL),
                cmds,
            };
            let ui = Surface::new(make, aside, window(), Session::default());
            ui.runtime.elements()
        });
    }

    fn greeter() -> Rc<Greeter> {
        Greeter::new("Welcome".into(), None, true)
    }

    fn now(g: &Greeter) -> Option<(u64, bool, Vec<Offer>)> {
        g.view().map(|w| (w.id, w.modal, w.offers))
    }

    #[test]
    fn the_tour_takes_the_dialog_away_and_it_comes_back_as_a_window() {
        let _one = crate::test_dispatch_guard();
        let g = greeter();
        g.show(true, ALL.to_vec());
        assert_eq!(now(&g), Some((1, true, ALL.to_vec())));
        assert_eq!(g.choose(1, Some(Offer::Tour)), Some(Offer::Tour));
        assert_eq!(now(&g), None);
        // A second press on the dialog that is going away.
        assert_eq!(g.choose(1, Some(Offer::Tour)), None);
        g.tour_over();
        let (id, modal, _) = now(&g).expect("a window");
        assert_eq!((id, modal), (2, false));
        assert_eq!(g.choose(2, None), None);
        g.tour_over();
        assert_eq!(now(&g), None);
    }
}
