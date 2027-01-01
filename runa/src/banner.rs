//! A notification's banner: its first line until the pointer is on it, then all of it with its
//! buttons, and a field to answer in.

use std::sync::Arc;
use std::time::Duration;

use adw::shell;
use rune::edit::{Key, KeyEvent};
use rune::*;
use tuna_shell_control::Secret;

use crate::a11y;
use crate::messages::{BANNER_TIME, LEFT};
use crate::notices::{self, Sends};
use crate::session::{Cmd, Cmds, Session};
use crate::words::tr;

/// Wide enough for GNOME's banner, which is 34 em wide, and as high as the longest one.
pub fn size() -> (f32, f32) {
    let (above, below) = shell::BANNER_ENDS;
    let scale = shell::look().text_scale.max(1.0);
    let high = (292.0 * scale).ceil();
    let wide = (513.0 * scale).ceil();
    (wide + 2.0 * shell::BANNER_SIDES, above + high + below)
}

pub struct Banner {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    /// False before it comes in and once it goes away.
    pub shown: bool,
    /// Its own surface, to ask for the keyboard. `None` in tests.
    pub surface: Option<OverlayHandle<Banner>>,
    /// All of it shows.
    pub open: bool,
    /// How high all of its text is.
    high: f32,
    hovered: bool,
    /// The keyboard was sent to it with Super+N.
    focused: bool,
    /// The core has been told to keep it.
    held: bool,
    reply: TextEdit,
    replying: bool,
}

impl Sends for Banner {
    fn send(&self, cmd: Cmd) {
        self.cmds.send(cmd);
    }
}

impl Banner {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            shown: false,
            surface: None,
            open: false,
            high: 0.0,
            hovered: false,
            focused: false,
            held: false,
            reply: TextEdit::default(),
            replying: false,
        }
    }

    fn id(&self) -> Option<u64> {
        self.session.banner.as_ref().map(|n| n.id)
    }

    /// Takes a new state. The last banner stays in it while the surface goes away.
    /// Whether the keyboard was on that one, and has to be sent to this one.
    pub fn set(&mut self, session: Arc<Session>) -> bool {
        let banner = session.banner.as_ref();
        let other = self.id() != banner.map(|n| n.id);
        if other {
            self.stop_replying();
            self.reply = TextEdit::default();
            self.open = banner.is_some_and(|n| n.expanded);
            self.high = 0.0;
            self.held = false;
        }
        self.session = session;
        if self.session.on_banner {
            // The keyboard shows as much of it as the pointer does.
            self.open |= !self.focused || other;
        }
        let was_focused = std::mem::replace(&mut self.focused, self.session.on_banner);
        self.hold(BANNER_TIME);
        other && was_focused && self.focused
    }

    /// It is going away, for good or for the lock screen: nothing typed may stay.
    pub fn gone(&mut self) {
        self.stop_replying();
        self.reply = TextEdit::default();
        self.hovered = false;
        self.focused = false;
        self.held = false;
    }

    fn stop_replying(&mut self) {
        if std::mem::take(&mut self.replying)
            && !self.focused
            && let Some(surface) = &self.surface
        {
            surface.release_keys();
        }
    }

    /// Keeps the banner while the pointer or the keyboard is on it, and `then` for that long.
    fn hold(&mut self, then: Duration) {
        let hold = self.hovered || self.replying || self.focused;
        if hold != self.held {
            self.held = hold;
            self.cmds.send(Cmd::KeepBanner((!hold).then_some(then)));
        }
    }

    fn hover(&mut self, on: bool, tx: &mut Tx) {
        self.hovered = on;
        if on && !self.open {
            self.open = true;
            tx.animated();
        }
        self.hold(LEFT);
    }

    fn start_replying(&mut self, tx: &mut Tx) {
        if self.session.locked {
            return;
        }
        self.replying = true;
        if let Some(surface) = &self.surface {
            surface.request_keys();
        }
        tx.focus_when_shown("reply", false);
        self.hold(LEFT);
    }

    fn answer(&mut self) {
        let Some(id) = self.id() else { return };
        if self.session.locked || self.reply.text.trim().is_empty() {
            return;
        }
        let banner = self.session.banner.as_ref();
        let key = banner.and_then(|n| Some(n.reply.as_ref()?.0.clone()));
        let text = std::mem::take(&mut self.reply.text);
        // An update may have taken the button away.
        if let Some(key) = key {
            self.cmds.send(Cmd::ReplyTo(id, key, Secret(text)));
        }
        self.stop_replying();
    }
}

/// Escape gives the keyboard back to where it was, and Delete closes the notification.
pub fn key(b: &mut Banner, key: &KeyEvent, _: &mut Tx) -> bool {
    match key.key {
        // The field has what it needs of these already.
        Key::Delete | Key::Backspace if b.replying => {}
        Key::Escape => {
            b.stop_replying();
            b.cmds.send(Cmd::LeaveBanner);
        }
        Key::Delete | Key::Backspace => {
            if let Some(id) = b.id() {
                b.cmds.send(Cmd::Dismiss(id));
            }
        }
        _ => return false,
    }
    true
}

pub fn view(b: &Banner, cx: &mut Cx<Banner>) -> El {
    shell::focus_ring(cx);
    let Some(n) = b.session.banner.as_ref().filter(|_| b.shown) else {
        return el();
    };
    let id = n.id;
    let some_actions = !n.actions.is_empty() || n.reply.is_some();
    let more = some_actions || notices::long(b.high);
    let expand = notices::expander("expand", b.open, more, b.hovered, |e| {
        e.on_press(|b: &mut Banner, tx: &mut Tx| {
            b.open = !b.open;
            tx.animated();
            if !b.open {
                b.stop_replying();
                b.hold(BANNER_TIME);
            }
        })
    });
    let close = shell::message_button("close-banner", &tr("Close"), "window-close-symbolic")
        .on_press(move |b: &mut Banner| b.cmds.send(Cmd::HideBanner(id)));
    let time = notices::age(n);
    let mut message = notices::message(n, &time);
    message.buttons = vec![expand, close];
    if !n.body.text.is_empty() {
        let told = |b: &mut Banner, _, high| b.high = high;
        message.body = Some(notices::text(n, b.open, b.high, told));
    }
    let mut card = shell::message(message)
        .key("banner")
        .role("alert")
        // Or it would be said twice.
        .live_region(LiveRegion::Off)
        .label(a11y::banner_words(n))
        .focusable(true)
        .hit()
        .on_hover_change(|b: &mut Banner, on, tx| b.hover(on, tx))
        .on_press(move |b: &mut Banner| {
            // A click beside the field must not lose what is in it.
            if b.replying {
                return;
            }
            let default = b.session.banner.as_ref().is_some_and(|n| n.has_default);
            b.cmds.send(match default {
                true => Cmd::Invoke(id, "default".into()),
                false => Cmd::Activate(id),
            });
        });
    if some_actions {
        let rows = match b.replying {
            true => field(b, n.reply.as_ref().map_or("", |(_, name)| name)),
            false => buttons(n),
        };
        card = card.child(shell::expanding_rows(shell::banner_actions(rows), b.open));
    }
    shell::dropping(crate::direction::read(shell::banner(card)).key(format!("banner-{id}")))
}

fn buttons(n: &notices::Notice) -> El {
    let id = n.id;
    let button = |key: &str, name: &str| shell::banner_action(key, name);
    let reply = n.reply.as_ref().map(|(_, name)| {
        button("answer", name).on_press(|b: &mut Banner, tx: &mut Tx| b.start_replying(tx))
    });
    let others = n.actions.iter().take(3).map(|(key, name)| {
        let action = key.clone();
        button(&format!("action-{key}"), name)
            .on_press(move |b: &mut Banner| b.cmds.send(Cmd::Invoke(id, action.clone())))
    });
    let row = row().w_full().gap(6.0);
    row.children(reply).children(others)
}

fn field(b: &Banner, label: &str) -> El {
    let input = text_input(&b.reply, shell::body())
        .key("reply")
        .label(label.to_owned())
        .placeholder(label.to_owned(), shell::tint(0.55))
        .single_line()
        .grow(1.0)
        .color(shell::tint(1.0))
        .on_edit(|b: &mut Banner| &mut b.reply)
        .on_input_key(|b: &mut Banner, key, tx| {
            let close = key.key == Key::Escape;
            if close {
                b.stop_replying();
                b.hold(BANNER_TIME);
                if b.focused {
                    tx.focus("banner", true);
                }
            }
            close
        })
        .on_submit(|b: &mut Banner, _| b.answer());
    let ready = !b.reply.text.trim().is_empty();
    let send = shell::message_action("send", "Send", ready).on_press(|b: &mut Banner| b.answer());
    let row = row().w_full().gap(6.0).items_center();
    row.child(shell::message_entry().child(input)).child(send)
}
