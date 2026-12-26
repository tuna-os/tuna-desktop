//! The dialog that welcomes the user once, with the tour, online accounts and an AI agent, as far as
//! they are there. Choosing one sets the dialog aside: it comes back as an ordinary window, so that
//! what opens can be over it. When it is due and what it offers is the GTK shell's ([`rules`],
//! [`offers`]).

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::icon::symbolic;
use adw::shell;
use gio::prelude::*;
use rune::*;

use crate::dialogs;
use crate::popups::Popup;
use crate::session::{Cmd, Cmds, Same};
use crate::shell_dbus::SHELL_VERSION;
use crate::welcome_offers::{self as offers, DESCRIPTION, Late, Offer, PENDING_KEY};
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
        Offer::Accounts => "accounts",
        Offer::Agent => "agent",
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
    changed: Rc<dyn Fn()>,
    shown: RefCell<Option<Shown>>,
    last: Cell<u64>,
    /// Only the agent, which came late, is left to offer.
    late: Cell<bool>,
    /// The tour has the screen.
    touring: Cell<bool>,
    /// No agent is chosen.
    unchosen: Rc<Cell<bool>>,
    /// Told of that for as long as they are kept.
    _agent: Option<gio::Settings>,
}

impl Greeter {
    /// Calls `ready` later if there is, or may still be, something to show. `changed` runs when
    /// that is something else.
    pub fn start(
        settings: &gio::Settings,
        tour: bool,
        changed: Rc<dyn Fn()>,
        ready: impl FnOnce(Rc<Self>) + 'static,
    ) {
        if !rules::allowed(settings) {
            return;
        }
        let due = rules::wanted(settings);
        if due {
            offers::await_listed_agent(tour);
            rules::shown(settings, SHELL_VERSION);
        }
        if !due && !pending() {
            return;
        }
        glib::spawn_future_local(async move {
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
            let greeter = Self::new(title, logo, tour, offers::agent_settings(), changed);
            if due {
                greeter.present(true);
            }
            greeter.follow_pending();
            ready(greeter);
        });
    }

    fn new(
        title: String,
        logo: Option<Pixels>,
        tour: bool,
        agent: Option<gio::Settings>,
        changed: Rc<dyn Fn()>,
    ) -> Rc<Self> {
        let unchosen = Rc::new(Cell::new(false));
        if let Some(settings) = &agent {
            let (unchosen, changed) = (unchosen.clone(), changed.clone());
            offers::follow_default_agent(settings, move |none| {
                unchosen.set(none);
                changed();
            });
        }
        Rc::new(Self {
            title,
            logo: logo.map(Same::new),
            tour,
            changed,
            shown: RefCell::default(),
            last: Cell::default(),
            late: Cell::default(),
            touring: Cell::default(),
            unchosen,
            _agent: agent,
        })
    }

    /// Looks for the agents' app for as long as its offer waits, also in later sessions.
    fn follow_pending(self: &Rc<Self>) {
        if !pending() {
            return;
        }
        let this = self.clone();
        glib::timeout_add_seconds_local(offers::PENDING_POLL_SECONDS, move || {
            // The dialog comes back after the tour.
            if this.touring.get() {
                return glib::ControlFlow::Continue;
            }
            let Some(settings) = offers::pending_settings() else {
                return glib::ControlFlow::Break;
            };
            match offers::with_presence(this.tour, |p| offers::settle(&settings, p)) {
                Late::Wait => return glib::ControlFlow::Continue,
                Late::Done => {}
                Late::Offer => this.offer_late(),
            }
            glib::ControlFlow::Break
        });
    }

    /// The agents' app is there: offers it in the dialog, or in a window of its own.
    fn offer_late(&self) {
        let open = match &mut *self.shown.borrow_mut() {
            Some(shown) => {
                shown.offers.retain(|o| *o != Offer::Agent);
                shown.offers.push(Offer::Agent);
                true
            }
            None => false,
        };
        if !open {
            self.late.set(true);
            self.present(false);
        }
        (self.changed)();
    }

    /// What there is to offer is looked up each time.
    fn present(&self, modal: bool) {
        let offers = offers::session_offers(self.tour);
        // This is the one time that it is offered.
        if let Some(settings) = offers::pending_settings().filter(|_| pending())
            && offers.contains(&Offer::Agent)
        {
            offers::set_pending(&settings, false);
        }
        self.show(modal, offers);
    }

    fn show(&self, modal: bool, mut offers: Vec<Offer>) {
        offers.retain(|o| !self.late.get() || *o == Offer::Agent);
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
        let may = |o: &Offer| *o != Offer::Agent || self.unchosen.get();
        Some(Welcome {
            id: shown.id,
            title: self.title.clone(),
            logo: self.logo.clone().filter(|_| shown.modal),
            offers: shown.offers.iter().copied().filter(may).collect(),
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
        let shown = self.shown.borrow_mut().take_if(|s| s.id == id)?;
        match offer {
            // It practises on an empty workspace, which the window must not take.
            Some(Offer::Tour) => self.touring.set(true),
            Some(_) if shown.modal => self.present(false),
            Some(_) => {
                self.shown.replace(Some(shown));
            }
            None => {}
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

fn pending() -> bool {
    offers::pending_settings().is_some_and(|s| s.boolean(PENDING_KEY))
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
    use crate::test_settings::SettingsFixture;
    use crate::tests::Surface;

    const SCHEMA: &str = include_str!("../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");

    fn welcome(modal: bool, offers: &[Offer]) -> Welcome {
        Welcome {
            id: 3,
            title: rules::title("Tuna OS"),
            logo: None,
            offers: offers.to_vec(),
            modal,
        }
    }

    const ALL: [Offer; 3] = [Offer::Tour, Offer::Accounts, Offer::Agent];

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
    fn it_reads_as_a_dialog_with_what_there_is_to_offer() {
        let read = dialog(&ALL).read();
        for part in ["Welcome to Tuna OS", DESCRIPTION, "Skip", "Take Tour"] {
            assert!(read.contains(part), "{part} is missing from {read}");
        }
        assert!(read.contains("Connect Your Accounts") && read.contains("Set Up an AI Agent"));
        let read = dialog(&[Offer::Accounts]).read();
        assert!(!read.contains("Take Tour") && !read.contains("AI Agent"));
    }

    #[test]
    fn enter_takes_the_first_offer_and_escape_skips() {
        let tour = chosen(Some(Offer::Tour));
        assert_eq!(dialog(&ALL).press(Key::Enter), tour);
        let accounts = chosen(Some(Offer::Accounts));
        assert_eq!(dialog(&ALL[1..]).press(Key::Enter), accounts);
        assert_eq!(dialog(&ALL).press(Key::Escape), chosen(None));
        assert_eq!(dialog(&ALL).click("skip"), chosen(None));
        assert_eq!(dialog(&ALL).click("agent"), chosen(Some(Offer::Agent)));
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
        assert_eq!(ui.click("accounts"), chosen(Some(Offer::Accounts)));
        assert_eq!(ui.click("close"), chosen(None));
    }

    fn greeter(fixture: &SettingsFixture) -> Rc<Greeter> {
        let agent = fixture.settings("org.tuna.shell");
        Greeter::new("Welcome".into(), None, true, Some(agent), Rc::new(|| {}))
    }

    fn now(g: &Greeter) -> Option<(u64, bool, Vec<Offer>)> {
        g.view().map(|w| (w.id, w.modal, w.offers))
    }

    #[test]
    fn choosing_sets_it_aside_and_an_old_answer_does_nothing() {
        let _one = crate::test_dispatch_guard();
        let g = greeter(&SettingsFixture::new(SCHEMA));
        g.show(true, ALL.to_vec());
        assert_eq!(now(&g), Some((1, true, ALL.to_vec())));
        assert_eq!(g.choose(1, Some(Offer::Accounts)), Some(Offer::Accounts));
        let (id, modal, _) = now(&g).expect("a window");
        assert_eq!((id, modal), (2, false));
        // A second press on the dialog that is going away.
        assert_eq!(g.choose(1, Some(Offer::Accounts)), None);
        assert_eq!(g.choose(1, None), None);
        assert!(g.view().is_some());
        // The tour needs the screen, and gives it back.
        g.show(false, ALL.to_vec());
        assert_eq!(g.choose(3, Some(Offer::Tour)), Some(Offer::Tour));
        assert_eq!(now(&g), None);
        g.tour_over();
        let (id, modal, _) = now(&g).expect("a window");
        assert_eq!((id, modal), (4, false));
        // Closed for good.
        assert_eq!(g.choose(4, None), None);
        g.tour_over();
        assert_eq!(now(&g), None);
    }

    #[test]
    fn the_agent_is_offered_while_none_is_chosen_also_when_it_comes_late() {
        let _one = crate::test_dispatch_guard();
        let context = glib::MainContext::default();
        let _owner = context.acquire().unwrap();
        let g = greeter(&SettingsFixture::new(SCHEMA));
        let choose = |agent: &str| {
            let settings = g._agent.as_ref().unwrap();
            settings.set_string(tuna_agent::KEY, agent).unwrap();
            while context.iteration(false) {}
        };
        // It comes into the dialog that is still open.
        g.show(true, vec![Offer::Tour]);
        g.offer_late();
        assert_eq!(now(&g), Some((1, true, vec![Offer::Tour, Offer::Agent])));
        choose("claude");
        assert_eq!(now(&g), Some((1, true, vec![Offer::Tour])));
        // A press from before that chooses nothing any more.
        assert_eq!(g.choose(1, Some(Offer::Agent)), None);
        choose("");
        // Without a dialog, a window has it alone.
        assert_eq!(g.choose(1, None), None);
        assert_eq!(now(&g), None);
        g.late.set(true);
        g.show(false, ALL.to_vec());
        assert_eq!(now(&g), Some((2, false, vec![Offer::Agent])));
    }
}
