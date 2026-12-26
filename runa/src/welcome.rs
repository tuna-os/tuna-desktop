//! The dialog that welcomes the user once and offers the tour.

use adw::shell;
use rune::*;
use tuna_shell_host::apps::{self, AppEntry};

use crate::dialogs;
use crate::popups::Popup;
use crate::session::{Cmd, Same};
use crate::shell_dbus::SHELL_VERSION;
use crate::welcome_rules::{self as rules, IMAGE_SIZE};
use crate::words::{later, tr};

pub const NAMESPACE: &str = "tuna-welcome";
/// gnome-tour's desktop entry, as `WelcomeDialog._init` looks it up.
const TOUR_DESKTOP_ID: &str = "org.gnome.Tour.desktop";
/// `_buildLayout`'s, GNOME's msgid.
const DESCRIPTION: &str = later("If you want to learn your way around, check out the tour");
/// The button that Enter presses.
pub const TOUR: &str = "tour";
/// The card is 400 pixels wide, with its padding.
const WIDTH: f32 = 352.0;

#[derive(Clone, Debug, PartialEq)]
pub struct Welcome {
    pub title: String,
    /// Of the system, where its icon theme has one.
    pub logo: Option<Same<Pixels>>,
}

/// Calls `open` later if this user hasn't been welcomed and there is a tour.
pub fn start(settings: &gio::Settings, open: impl FnOnce(Welcome) + 'static) {
    if !rules::wanted(settings) {
        return;
    }
    if tour_entry().is_some() {
        let release = rules::os_release();
        let title = rules::title(&rules::os_name(&release, SHELL_VERSION));
        glib::spawn_future_local(async move {
            let picture = |name: String| async move {
                let load =
                    move || adw::icon::picture(&name, IMAGE_SIZE as u32, 2, shell::tint(1.0));
                gio::spawn_blocking(load).await.ok()?
            };
            let logo = match rules::logo(&release) {
                Some(name) => picture(name).await,
                None => None,
            };
            let logo = logo.map(Same::new);
            open(Welcome { title, logo });
        });
    }
    rules::shown(settings, SHELL_VERSION);
}

/// `appSystem.lookup_app('org.gnome.Tour.desktop')`: the tour's entry from any application
/// directory, NoDisplay included.
fn tour_entry() -> Option<AppEntry> {
    apps::default_app_dirs()
        .into_iter()
        .map(|dir| dir.join(TOUR_DESKTOP_ID))
        .find(|path| path.is_file())
        .and_then(|path| apps::handler_entry_from_file(&path))
}

pub fn take_tour() {
    if let Some(tour) = tour_entry()
        && let Err(e) = apps::launch(&tour)
    {
        eprintln!("runa-tuna: the tour did not start: {e}");
    }
}

pub fn view(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let Some(welcome) = p.session.welcome.as_ref().filter(|_| p.shown) else {
        return el();
    };
    let body = tr(DESCRIPTION);
    let logo = welcome.logo.as_deref().map(|logo| {
        let size = IMAGE_SIZE as f32;
        let logo = el().size(size, size).pixels(logo).a11y_hidden();
        row().w_full().justify_center().mb(18.0).child(logo)
    });
    let button = |key, label, tour| {
        shell::modal_button(key, &tr(label))
            .focus_ring_always()
            .on_press(move |p: &mut Popup| p.cmds.send(Cmd::Welcomed(tour)))
    };
    let buttons = [
        button("skip", later("Skip"), false),
        button(TOUR, later("Take Tour"), true),
    ];
    let card = shell::modal_card(&welcome.title, WIDTH)
        .description(body.clone())
        .children(logo)
        .child(shell::modal_title(&welcome.title))
        .child(shell::modal_text(&body, shell::body()))
        .child(shell::modal_buttons(buttons))
        .modal(false, |p: &mut Popup| p.cmds.send(Cmd::Welcomed(false)));
    let (w, h) = p.session.screen;
    dialogs::over((w, h), shell::modal_shade(w, h), card)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::Session;
    use crate::tests::Surface;

    fn dialog() -> Surface<Popup> {
        let session = Session {
            screen: (1280.0, 800.0),
            welcome: Some(Welcome {
                title: rules::title("Tuna OS"),
                logo: None,
            }),
            ..Default::default()
        };
        let make = |session, cmds| Popup {
            session,
            cmds,
            shown: true,
            alt: false,
        };
        let mut ui = Surface::new(make, view, (1280.0, 800.0), session);
        let focus = |_: &mut Popup, tx: &mut Tx| tx.focus_when_shown(TOUR, true);
        ui.runtime.update(focus);
        ui.settle();
        ui
    }

    #[test]
    fn it_reads_as_a_dialog() {
        let read = dialog().read();
        for part in ["Welcome to Tuna OS", DESCRIPTION, "Skip", "Take Tour"] {
            assert!(read.contains(part), "{part} is missing from {read}");
        }
    }

    #[test]
    fn enter_takes_the_tour_and_escape_skips_it() {
        assert_eq!(dialog().press(Key::Enter), [Cmd::Welcomed(true)]);
        assert_eq!(dialog().press(Key::Escape), [Cmd::Welcomed(false)]);
        assert_eq!(dialog().click("skip"), [Cmd::Welcomed(false)]);
    }
}
