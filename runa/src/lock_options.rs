//! The other ways to answer the question of the lock screen: the menu that chooses between them,
//! and the steps that aren't typed. Which there are, and what comes of each, is decided by
//! `tuna-auth-prompt`.

use adw::shell;
use rune::*;
use tuna_auth_prompt::web_address::{URL_LABEL_LONG_THRESHOLD, display_url, qr_pixels};
use tuna_auth_prompt::{Ask, PASSKEY_NAME, SMARTCARD_NAME, WEB_LOGIN_NAME};
use tuna_shell_control::AuthService;

use crate::lock::{EDGE, LockScreen, Menu};
use crate::session::{Cmd, LockView};
use crate::words::tr;

/// The key of what takes the keyboard in place of the field.
pub const FIRST: &str = "choice-0";

fn name(way: AuthService) -> String {
    match way {
        AuthService::Password => tr("Password"),
        AuthService::Fingerprint => tr("Fingerprint"),
        AuthService::Smartcard | AuthService::SssdSmartcard => SMARTCARD_NAME.into(),
        AuthService::WebLogin => WEB_LOGIN_NAME.into(),
        AuthService::Passkey => PASSKEY_NAME.into(),
    }
}

/// Whether there is anything to choose between. Nothing unlocks once the time a parent allows is up.
pub fn any(v: &LockView) -> bool {
    v.prompt && !v.limit && v.ways.len() > 1
}

/// The button in the corner.
pub fn button(l: &LockScreen) -> El {
    let on = l.menu == Some(Menu::Ways);
    let label = tr("Login Options");
    shell::lock_button("ways", &label, "emblem-system-symbolic", on)
        .expanded(on)
        .on_press(|l: &mut LockScreen, tx: &mut Tx| l.toggle(Menu::Ways, tx))
}

/// What the button opens over itself.
pub fn menu(l: &LockScreen, height: f32) -> El {
    let v = l.view();
    let rows = v.ways.iter().enumerate().map(|(i, way)| {
        let way = *way;
        shell::lock_menu_row(&format!("way-{i}"), &name(way), Some(way == v.way), true).on_press(
            move |l: &mut LockScreen, tx: &mut Tx| {
                l.close(tx);
                l.cmds.send(Cmd::UseWay(way));
            },
        )
    });
    let title = tr("Unlock Options");
    shell::lock_menu("ways-menu", &title)
        .min_w(200.0)
        .max_h(height - 2.0 * EDGE)
        .directional_focus()
        .child(shell::lock_menu_title(&title))
        .children(rows)
}

/// Says that a finger on the reader does it too.
pub fn beside(v: &LockView, height: f32) -> Option<El> {
    let icon = adw::icon::symbolic("auth-fingerprint-symbolic", 29.0, shell::tint(1.0));
    let words = shell::line(tr("Unlock with fingerprint"), shell::body());
    let group = row()
        .key("beside")
        .role("group")
        .label(tr("Background Authentication Methods"))
        .absolute(EDGE + 16.0, height - EDGE - shell::LOCK_BUTTON)
        .h(shell::LOCK_BUTTON)
        .gap(12.0)
        .items_center()
        .child(icon)
        .child(words);
    let there = v.fingerprint && !v.limit;
    there.then(|| shell::fading_for(group, 0.2))
}

/// What is in the place of the field.
pub fn step(l: &LockScreen, ask: &Ask) -> El {
    let v = l.view();
    let column = col().grow(1.0).min_w(0.0).mx(10.0).py(7.0);
    let action = |key: &str, label: &str, on, answer: &str| {
        let answer = answer.to_owned();
        shell::lock_action(key, label, on)
            .on_press(move |l: &mut LockScreen| l.cmds.send(Cmd::Choose(answer.clone())))
    };
    match ask {
        Ask::Choices { prompt, choices } => {
            let rows = choices.iter().enumerate().map(|(i, choice)| {
                let answer = choice.key.clone();
                let detail = choice.subtitle.as_deref();
                shell::lock_choice(&format!("choice-{i}"), &choice.title, detail, v.open)
                    .on_press(move |l: &mut LockScreen| l.cmds.send(Cmd::Choose(answer.clone())))
            });
            let list = col()
                .role("group")
                .label(prompt.clone())
                .directional_focus()
                .w_full()
                .gap(6.0)
                .max_h(320.0)
                .children(rows);
            let list = shell::scrolling(list, "choices", 0.0);
            let title = text(prompt.clone())
                .font(shell::bold())
                .color(shell::tint(1.0))
                .wrap()
                .w_full()
                .pb(6.0);
            let list = (!choices.is_empty()).then_some(list);
            column.child(title).children(list)
        }
        Ask::Button { label } => column
            .items_center()
            .child(action(FIRST, label, v.open, "")),
        Ask::WebLogin { message, url, code } => {
            let dim = if v.loading { 0.5 } else { 1.0 };
            let shown = display_url(url);
            let font = match shown.len() > URL_LABEL_LONG_THRESHOLD {
                true => shell::small(400.0),
                false => shell::body(),
            };
            let words = |content: &str, font| {
                text(content.to_owned())
                    .font(font)
                    .color(shell::tint(1.0))
                    .align(Align::Center)
                    .wrap()
                    .w_full()
            };
            let picture = l.qr().map(|(picture, side)| {
                el().size(side, side)
                    .role("img")
                    .label(url.clone())
                    .opacity(dim)
                    .pixels(picture)
            });
            // Its own words, to be read out alone.
            let code = code.as_ref().map(|code| {
                let part = |content: &str| shell::line(content.to_owned(), shell::bold());
                let code = part(code).dir(Direction::Ltr);
                row().gap(4.0).child(part("Login code:")).child(code)
            });
            let cancel = shell::lock_action("cancel", &tr("Cancel"), true)
                .on_press(|l: &mut LockScreen| l.cmds.send(Cmd::ClosePrompt));
            let buttons = row().gap(12.0).child(cancel).child(action(
                FIRST,
                &tr("Done"),
                v.open && !v.loading,
                "",
            ));
            let waits = v.loading.then(|| words("Waiting…", shell::body()));
            column
                .key("web-login")
                .items_center()
                .gap(12.0)
                .child(words(message, shell::bold()).opacity(dim))
                .children(picture)
                // An address starts at the left in any language.
                .child(words(&shown, font).dir(Direction::Ltr))
                .children(code)
                .child(buttons)
                .children(waits.map(|e| e.role("status")))
        }
    }
}

/// How much higher the step is than the field.
pub fn more(ask: Option<&Ask>) -> f32 {
    match ask {
        None | Some(Ask::Button { .. }) => 0.0,
        Some(Ask::Choices { choices, .. }) => {
            let each = 24.0 + 2.0 * shell::body().line_height + 6.0;
            (choices.len() as f32 * each).min(320.0)
        }
        Some(Ask::WebLogin { .. }) => 330.0,
    }
}

/// The address of web login as a picture for a phone, and how big it is.
pub fn picture(ask: Option<&Ask>) -> Option<(Pixels, f32)> {
    let Some(Ask::WebLogin { url, .. }) = ask else {
        return None;
    };
    let (rgb, side) = qr_pixels(url)?;
    let rgba = rgb
        .as_chunks()
        .0
        .iter()
        .flat_map(|&[r, g, b]| [r, g, b, 255]);
    let size = u32::try_from(side).ok()?;
    Some((
        Pixels::from_rgba(size, size, rgba.collect::<Vec<u8>>()),
        side as f32,
    ))
}
