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

/// Wide enough for GNOME's banner, and as high as the longest one.
pub fn size() -> (f32, f32) {
    (521.0, (300.0 * shell::look().text_scale.max(1.0)).ceil())
}
/// How many lines of its text an open banner shows.
const LINES: usize = 6;

pub struct Banner {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    /// False before it comes in and once it goes away.
    pub shown: bool,
    /// Its own surface, to ask for the keyboard. `None` in tests.
    pub surface: Option<OverlayHandle<Banner>>,
    open: bool,
    /// The text has more than one line.
    long: bool,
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
            long: false,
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

    fn hover(&mut self, on: bool) {
        self.hovered = on;
        self.open |= on;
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
        let text = std::mem::take(&mut self.reply.text);
        self.cmds.send(Cmd::ReplyTo(id, Secret(text)));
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
    let label = if b.open { "Collapse" } else { "Expand" };
    let arrow = "notification-expand-symbolic";
    let expand = shell::message_button("expand", &tr(label), arrow)
        .expanded(b.open)
        .on_press(|b: &mut Banner| {
            b.open = !b.open;
            if !b.open {
                b.stop_replying();
                b.hold(BANNER_TIME);
            }
        });
    // It keeps its place when there is nothing more to see.
    let expand = match some_actions || b.long || b.open {
        true => expand.rotate(if b.open { std::f32::consts::PI } else { 0.0 }),
        false => el().size(28.0, 28.0),
    };
    let close = shell::message_button("close-banner", &tr("Close"), "window-close-symbolic")
        .on_press(move |b: &mut Banner| b.cmds.send(Cmd::HideBanner(id)));
    let time = notices::age(n);
    let mut message = notices::message(n, &time);
    message.buttons = vec![expand, close];
    if !n.body.text.is_empty() {
        let lines = if b.open { LINES } else { 1 };
        // Out of sight, only to know how high all of it is.
        let all = n.body.draw::<Banner>(LINES, false);
        let line = shell::body().line_height;
        let all = all
            .key("measured")
            .a11y_hidden()
            .on_layout(move |b: &mut Banner, [_, _, _, h]| b.long = h > line * 1.5);
        let measure = col()
            .w_full()
            .h(0.0)
            .clip_x()
            .clip_y()
            .opacity(0.0)
            .child(all);
        let text = n.body.draw::<Banner>(lines, true);
        message.body = Some(col().w_full().child(text).child(measure));
    }
    let mut card = shell::message(message)
        .key("banner")
        .role("alert")
        // Or it would be said twice.
        .live_region(LiveRegion::Off)
        .label(a11y::banner_words(n))
        .focusable(true)
        .hit()
        .on_hover_change(|b: &mut Banner, on, _| b.hover(on))
        .on_press(move |b: &mut Banner| {
            // A click beside the field must not lose what is in it.
            if b.replying {
                return;
            }
            let default = b.session.banner.as_ref().is_some_and(|n| n.has_default);
            b.cmds.send(match default {
                true => Cmd::Invoke(id, "default".into()),
                false => Cmd::HideBanner(id),
            });
        });
    if some_actions && b.open {
        card = card.child(match b.replying {
            true => field(b, n.reply.as_deref().unwrap_or_default()),
            false => buttons(n),
        });
    }
    shell::dropping(crate::direction::read(shell::banner(card)).key(format!("banner-{id}")))
}

fn buttons(n: &notices::Notice) -> El {
    let id = n.id;
    let button = |key: &str, name: &str| shell::message_action(key, name, true).shrink();
    let reply = n.reply.as_ref().map(|name| {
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
    let send =
        shell::message_action("send", &tr("Send"), ready).on_press(|b: &mut Banner| b.answer());
    let row = row().w_full().gap(6.0).items_center();
    row.child(shell::message_entry().child(input)).child(send)
}
