//! GNOME 51's window attention notification
//! (`js/ui/windowAttentionHandler.js`): when a window starts demanding
//! attention or is marked urgent (mutter's `window-demands-attention` and
//! `window-marked-urgent`), the shell posts a notification titled with the
//! app's name, "“%s” is ready" with the window's title as its body, under
//! the app's source and policy (`NotificationPolicy.newForApp`). A window
//! that already has focus gets nothing. Activating the notification
//! activates the window (`Main.activateWindow`); the notification goes when
//! the window takes focus or goes away, or once neither flag is left
//! (`WindowAttentionSource._sync`). Its text follows the window's title in
//! place (`notification.set`); a banner already on screen keeps the text it
//! showed.
//!
//! The compositor owns the flags (wire 0.64 `WindowAttention`, see
//! `tuna-compositor`'s `windows/attention.rs`); this module is the shell's
//! half.

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;

use crate::notify::NotifyUi;

/// Signals for windows the shell has not heard of yet are kept this many.
const MAX_PENDING: usize = 32;

/// `_getTitleAndBanner`'s banner for a window titled `title`:
/// `_('“%s” is ready').format(window.get_title())`.
pub fn banner(title: &str) -> String {
    crate::i18n::tr("“%s” is ready").replacen("%s", title, 1)
}

/// What the shell knows of one window.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowView {
    pub id: u64,
    pub title: String,
    pub app_id: Option<String>,
    pub focused: bool,
}

/// What to do to the notification list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Effect {
    /// Post a notification for the window.
    Post {
        window: u64,
        app_id: Option<String>,
        body: String,
    },
    /// The window's title changed: update its notification in place.
    Retitle {
        notice: u64,
        app_id: Option<String>,
        body: String,
    },
    /// Its source is destroyed: remove the notification.
    Withdraw { notice: u64 },
}

/// One window's notifications (one per signal, as in GNOME).
#[derive(Debug, Default)]
struct Shown {
    notices: Vec<u64>,
    body: String,
}

/// The windows that demand attention and their notifications.
#[derive(Debug, Default)]
pub struct Tracker {
    /// The compositor's last word per flagged window:
    /// `(demands_attention, urgent)`.
    flags: HashMap<u64, (bool, bool)>,
    /// Signals not yet acted on, in order: a window the shell's model
    /// does not hold yet is announced once it does.
    pending: Vec<u64>,
    shown: HashMap<u64, Shown>,
}

impl Tracker {
    /// The compositor's `WindowAttention`. Each flag turning on is one of
    /// mutter's signals (`window-demands-attention`,
    /// `window-marked-urgent`).
    pub fn update(&mut self, window: u64, demands_attention: bool, urgent: bool) {
        let (demanded, was_urgent) = self.flags.get(&window).copied().unwrap_or_default();
        let signals =
            usize::from(demands_attention && !demanded) + usize::from(urgent && !was_urgent);
        if demands_attention || urgent {
            self.flags.insert(window, (demands_attention, urgent));
        } else {
            self.flags.remove(&window);
        }
        for _ in 0..signals {
            if self.pending.len() == MAX_PENDING {
                self.pending.remove(0);
            }
            self.pending.push(window);
        }
    }

    /// The notification posted for `window`.
    pub fn posted(&mut self, window: u64, notice: u64) {
        self.shown.entry(window).or_default().notices.push(notice);
    }

    /// The window list changed or a signal came: post what is due and
    /// withdraw what is no longer wanted.
    pub fn sync(&mut self, windows: &[WindowView]) -> Vec<Effect> {
        let find = |id: u64| windows.iter().find(|window| window.id == id);
        let mut effects = Vec::new();

        for id in std::mem::take(&mut self.pending) {
            match find(id) {
                // Not in the model yet: ask again with the next list,
                // unless the flags went meanwhile.
                None if self.flags.contains_key(&id) => self.pending.push(id),
                None => {}
                // `window.has_focus()`: "rather pointless".
                Some(window) if window.focused => {}
                Some(window) => {
                    let body = banner(&window.title);
                    self.shown.entry(id).or_default().body = body.clone();
                    effects.push(Effect::Post {
                        window: id,
                        app_id: window.app_id.clone(),
                        body,
                    });
                }
            }
        }

        let mut gone = Vec::new();
        for (id, shown) in &mut self.shown {
            match find(*id) {
                // `'focus'`, `'unmanaged'`, and `_sync` once neither flag
                // is left, destroy the source.
                Some(window) if !window.focused && self.flags.contains_key(id) => {
                    let body = banner(&window.title);
                    if body != shown.body {
                        shown.body = body.clone();
                        effects.extend(shown.notices.iter().map(|notice| Effect::Retitle {
                            notice: *notice,
                            app_id: window.app_id.clone(),
                            body: body.clone(),
                        }));
                    }
                }
                _ => gone.push(*id),
            }
        }
        for id in gone {
            if let Some(shown) = self.shown.remove(&id) {
                effects.extend(
                    shown
                        .notices
                        .into_iter()
                        .map(|notice| Effect::Withdraw { notice }),
                );
            }
        }
        self.flags
            .retain(|id, _| find(*id).is_some() || self.pending.contains(id));
        effects
    }
}

/// An app's source as `Shell.WindowTracker` finds it: its name (the
/// notification's title), icon, and desktop id (its policy; empty for a
/// window-backed app).
pub struct Source {
    pub name: String,
    pub icon: String,
    pub desktop_id: String,
}

/// The notifications on screen.
pub struct WindowAttention {
    tracker: RefCell<Tracker>,
    notify: Rc<NotifyUi>,
    /// `Main.activateWindow`.
    activate: Rc<dyn Fn(u64)>,
}

impl WindowAttention {
    pub fn new(notify: Rc<NotifyUi>, activate: Rc<dyn Fn(u64)>) -> Rc<Self> {
        Rc::new(Self {
            tracker: RefCell::default(),
            notify,
            activate,
        })
    }

    /// The compositor's `WindowAttention`.
    pub fn update(&self, window: u64, demands_attention: bool, urgent: bool) {
        self.tracker
            .borrow_mut()
            .update(window, demands_attention, urgent);
    }

    /// Follow the window list. `source` finds a window's app from its app
    /// id.
    pub fn sync(self: &Rc<Self>, windows: &[WindowView], source: &dyn Fn(Option<&str>) -> Source) {
        let effects = self.tracker.borrow_mut().sync(windows);
        for effect in effects {
            match effect {
                Effect::Post {
                    window,
                    app_id,
                    body,
                } => {
                    let app = source(app_id.as_deref());
                    let Some(notice) = self.notify.post_for_app(
                        &app.desktop_id,
                        &app.name,
                        &app.icon,
                        &app.name,
                        &body,
                    ) else {
                        continue;
                    };
                    self.tracker.borrow_mut().posted(window, notice);
                    let weak = Rc::downgrade(self);
                    // Runs inside the notification store's dispatch, so it
                    // only asks for the window (`source.open()`); the
                    // notification goes once the window has focus.
                    self.notify.on_notification_action(
                        notice,
                        "default",
                        Rc::new(move || {
                            if let Some(me) = weak.upgrade() {
                                (me.activate)(window);
                            }
                        }),
                    );
                }
                Effect::Retitle {
                    notice,
                    app_id,
                    body,
                } => {
                    let app = source(app_id.as_deref());
                    self.notify.retext(notice, &app.name, &body);
                }
                Effect::Withdraw { notice } => {
                    self.notify.drop_notification_actions(notice);
                    self.notify.remove_notification(notice);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn view(id: u64, title: &str, focused: bool) -> WindowView {
        WindowView {
            id,
            title: title.to_owned(),
            app_id: Some("org.gnome.Calendar".to_owned()),
            focused,
        }
    }

    fn post(window: u64, body: &str) -> Effect {
        Effect::Post {
            window,
            app_id: Some("org.gnome.Calendar".to_owned()),
            body: body.to_owned(),
        }
    }

    #[test]
    fn the_banner_quotes_the_window_title_with_gnomes_msgid() {
        assert_eq!(banner("Calendar"), "“Calendar” is ready");
        assert_eq!(banner("100%s"), "“100%s” is ready");
    }

    #[test]
    fn a_demanding_window_gets_one_notification_until_it_takes_focus() {
        let mut tracker = Tracker::default();
        let windows = [view(1, "Files", true), view(2, "Calendar", false)];
        tracker.update(2, true, false);
        assert_eq!(tracker.sync(&windows), [post(2, "“Calendar” is ready")]);
        tracker.posted(2, 40);
        // The same state again, or another list, posts nothing more.
        tracker.update(2, true, false);
        assert_eq!(tracker.sync(&windows), []);
        // `'focus'`: withdrawn.
        let focused = [view(1, "Files", false), view(2, "Calendar", true)];
        assert_eq!(tracker.sync(&focused), [Effect::Withdraw { notice: 40 }]);
        assert_eq!(tracker.sync(&focused), []);
        // The compositor cleared the flag on focus; a later demand is new.
        tracker.update(2, false, false);
        tracker.update(1, true, false);
        assert_eq!(tracker.sync(&focused), [post(1, "“Files” is ready")]);
    }

    #[test]
    fn a_focused_window_is_not_announced() {
        let mut tracker = Tracker::default();
        tracker.update(1, false, true);
        assert_eq!(tracker.sync(&[view(1, "Terminal", true)]), []);
    }

    #[test]
    fn each_flag_turning_on_is_a_signal_and_both_off_withdraws() {
        let mut tracker = Tracker::default();
        let windows = [view(1, "Files", true), view(2, "xterm", false)];
        tracker.update(2, false, true);
        assert_eq!(tracker.sync(&windows), [post(2, "“xterm” is ready")]);
        tracker.posted(2, 7);
        // `window-demands-attention` too: a second notification.
        tracker.update(2, true, true);
        assert_eq!(tracker.sync(&windows), [post(2, "“xterm” is ready")]);
        tracker.posted(2, 8);
        // One flag left: `_sync` keeps the source.
        tracker.update(2, true, false);
        assert_eq!(tracker.sync(&windows), []);
        tracker.update(2, false, false);
        let mut withdrawn = tracker.sync(&windows);
        withdrawn.sort_by_key(|effect| match effect {
            Effect::Withdraw { notice } => *notice,
            _ => 0,
        });
        assert_eq!(
            withdrawn,
            [
                Effect::Withdraw { notice: 7 },
                Effect::Withdraw { notice: 8 }
            ]
        );
    }

    #[test]
    fn a_window_the_shell_learns_of_later_is_announced_then() {
        let mut tracker = Tracker::default();
        tracker.update(5, true, false);
        assert_eq!(tracker.sync(&[view(1, "Files", true)]), []);
        assert_eq!(
            tracker.sync(&[view(1, "Files", true), view(5, "Calendar", false)]),
            [post(5, "“Calendar” is ready")]
        );
    }

    #[test]
    fn the_notification_follows_the_title_and_goes_with_the_window() {
        let mut tracker = Tracker::default();
        tracker.update(2, true, false);
        assert_eq!(
            tracker.sync(&[view(1, "Files", true), view(2, "Untitled", false)]),
            [post(2, "“Untitled” is ready")]
        );
        tracker.posted(2, 7);
        assert_eq!(
            tracker.sync(&[view(1, "Files", true), view(2, "report.ics", false)]),
            [Effect::Retitle {
                notice: 7,
                app_id: Some("org.gnome.Calendar".to_owned()),
                body: "“report.ics” is ready".to_owned(),
            }]
        );
        // `unmanaged`: the window closed.
        assert_eq!(
            tracker.sync(&[view(1, "Files", true)]),
            [Effect::Withdraw { notice: 7 }]
        );
        assert!(tracker.flags.is_empty(), "nothing kept for a closed window");
    }

    #[test]
    fn signals_for_unknown_windows_are_bounded() {
        let mut tracker = Tracker::default();
        for id in 0..100 {
            tracker.update(id, true, false);
        }
        let known: Vec<WindowView> = (0..100).map(|id| view(id, "w", false)).collect();
        assert_eq!(tracker.sync(&known).len(), MAX_PENDING);
    }
}
