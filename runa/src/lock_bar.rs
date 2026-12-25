//! The top bar of the lock screen: what the computer is doing, the accessibility menu, the
//! keyboard layout, and what the power button may do while the session is locked. The session
//! thread decides that and checks it again when something is chosen: see `may_while_locked` in
//! `core.rs`.

use adw::icon::symbolic;
use adw::shell;
use rune::*;

use crate::a11y;
use crate::indicators::Place;
use crate::lock::{LockScreen, Menu};
use crate::session::{Cmd, Dialog, PowerAction};
use crate::words::tr;

const HEIGHT: f32 = 32.0;
const EDGE: f32 = 8.0;
/// How wide the question before the computer goes off is.
const CARD: f32 = 352.0;

/// The button of the bar whose menu this is.
fn button(l: &LockScreen, menu: Menu, key: &str, label: &str) -> El {
    let on = l.menu == Some(menu);
    shell::lock_panel_button(key, label, on)
        .expanded(on)
        .on_press(move |l: &mut LockScreen, tx: &mut Tx| l.toggle(menu, tx))
}

pub fn view(l: &LockScreen, width: f32) -> El {
    let s = l.session();
    let white = shell::tint(1.0);
    let access = s.access_shown.then(|| {
        button(l, Menu::Access, "lock-access", &tr("Accessibility")).child(symbolic(
            "accessibility-menu-symbolic",
            16.0,
            white,
        ))
    });
    let input = s.input.current().map(|short| {
        let words = shell::line(short, shell::bold()).a11y_hidden();
        button(l, Menu::Input, "lock-input", &tr("Keyboard")).child(words)
    });
    let icons = s.status.iter().filter(|i| shows(i.place)).map(|i| {
        let icon = match i.alert {
            true => shell::panel_alert(&i.icon),
            false => symbolic(&i.icon, 16.0, white),
        };
        row().child(icon).role("img").label(i.label.clone())
    });
    let battery = s.battery.iter().map(|b| {
        let level = b
            .in_bar
            .then(|| shell::line(&*b.title, shell::bold()).a11y_hidden());
        row()
            .role("img")
            .label(b.summary.clone())
            .gap(4.0)
            .items_center()
            .child(symbolic(&b.icon, 16.0, white))
            .children(level)
    });
    let power = symbolic("system-shutdown-symbolic", 16.0, white);
    let power = match l.view().power.is_empty() {
        true => row().px(8.0).child(power),
        false => button(l, Menu::Power, "lock-power", "Power").child(power),
    };
    row()
        .key("lock-bar")
        .absolute(0.0, 0.0)
        .size(width, HEIGHT)
        .px(EDGE)
        .gap(6.0)
        .items_center()
        .justify_end()
        .children(access)
        .children(input)
        .children(icons)
        .children(battery)
        .child(power)
}

/// What says nothing of the user's settings, and what somebody at the computer has to know: that it
/// listens or records.
fn shows(place: Place) -> bool {
    use Place::*;
    matches!(
        place,
        Recording | Microphone | Camera | Network | Airplane | Volume
    )
}

/// What is called this on the lock screen: with dots, for the session manager may ask first.
fn name(action: PowerAction) -> String {
    match action {
        PowerAction::Suspend => tr("Suspend"),
        PowerAction::Restart => format!("{}…", action.title()),
        PowerAction::PowerOff => format!("{}…", action.title()),
        PowerAction::LogOut => action.title().to_owned(),
    }
}

/// The menu that is open under the bar.
pub fn menu(l: &LockScreen, menu: Menu, width: f32, height: f32) -> Option<El> {
    let s = l.session();
    let row = |key: String, label: &str, on, enabled, cmd: Cmd| {
        shell::lock_menu_row(&key, label, on, enabled).on_press(
            move |l: &mut LockScreen, tx: &mut Tx| {
                // Switches stay in sight.
                if !matches!(cmd, Cmd::FlipAccess(_)) {
                    l.close(tx);
                }
                l.cmds.send(cmd.clone());
            },
        )
    };
    let (key, label, rows): (_, _, Vec<El>) = match menu {
        Menu::Ways => return None,
        Menu::Power => {
            let rows = l.view().power.iter().enumerate();
            let rows = rows.map(|(i, action)| {
                let key = format!("power-{i}");
                row(key, &name(*action), None, true, Cmd::Power(*action))
            });
            ("power-menu", "Power".to_owned(), rows.collect())
        }
        Menu::Access => {
            let rows = a11y::switches(s).map(|(i, label, a)| {
                let key = format!("lock-access-{i}");
                row(
                    key,
                    &label,
                    Some(a.on()),
                    a.can_change(),
                    Cmd::FlipAccess(i),
                )
                .role("menuitemcheckbox")
            });
            ("access-menu", tr("Accessibility"), rows.collect())
        }
        Menu::Input => {
            let rows = s.input.sources.iter().enumerate().map(|(i, source)| {
                let choose = Cmd::Input(crate::input::Request::Choose(i));
                let key = format!("lock-input-{i}");
                row(key, &source.name, Some(source.current), true, choose)
            });
            ("input-menu", tr("Keyboard"), rows.collect())
        }
    };
    let rows = col()
        .w_full()
        .directional_focus()
        .scroll(ScrollSpec::default())
        .children(rows);
    let card = shell::lock_menu(key, &label)
        .min_w(220.0)
        .max_h(height - HEIGHT - 2.0 * EDGE)
        .child(rows);
    let place = at_the_end(width, HEIGHT + EDGE).child(card);
    Some(place)
}

/// A line from `top` on whose things are at its end. It takes no clicks beside them.
fn at_the_end(width: f32, top: f32) -> El {
    row().absolute(0.0, top).w(width).px(EDGE).justify_end()
}

/// The question before the computer goes off, over all of the lock screen. It says nothing of the
/// apps that are open.
pub fn ending(dialog: &Dialog, width: f32, height: f32) -> El {
    let buttons = dialog.buttons.iter().enumerate().map(|(i, (label, cmd))| {
        let cmd = cmd.clone();
        shell::modal_button(&format!("answer-{i}"), label)
            .focus_ring_always()
            .on_press(move |l: &mut LockScreen| l.cmds.send(cmd.clone()))
    });
    let cancel = dialog.cancel.clone();
    let card = shell::modal_card(&dialog.title, CARD)
        .description(dialog.body.clone())
        .child(shell::modal_title(&dialog.title))
        .child(shell::modal_text(&dialog.body, shell::body()))
        .child(shell::modal_buttons(buttons))
        .modal(false, move |l: &mut LockScreen| l.cmds.send(cancel.clone()));
    let page = col()
        .key("lock-ending")
        .absolute(0.0, 0.0)
        .size(width, height)
        .items_center()
        .justify_center()
        .child(shell::modal_shade(width, height))
        .child(card);
    shell::fading(page).hit()
}
