//! The lock screen's notifications: GNOME 51's `NotificationsBox`
//! (js/ui/unlockDialog.js), under the clock and the prompt.
//!
//! One box per source with unseen notifications, newest source on top:
//! its icon, its name and, past one, how many are unseen. A source whose
//! policy allows details (`details-in-lock-screen`, or only system-scoped
//! notifications) lists each unseen one instead, its title in bold before
//! its body. Which sources show and what they may reveal is decided by
//! the store (`tuna_shell_host::notification_policy::lock_screen`),
//! which also passes on the hidden sources so their fill is remembered; a
//! redacted [`LockEntry`] carries no title or body, so nothing here can
//! draw or expose one. Above the sources sit the media players
//! (`MediaMessage`s, [`MediaEntry`]), as GNOME's box lists them first.

use std::cell::RefCell;
use std::rc::Rc;

use gtk4 as gtk;
use gtk4::gio;
use gtk4::glib;
use gtk4::prelude::*;

/// What the lock screen shows of one source.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LockEntry {
    /// Which source this is (`LockSource::key`): two may share a name and
    /// icon, and one's icon may change. Never drawn or made accessible.
    pub key: String,
    /// Whether its box is drawn. A hidden one only keeps its fill.
    pub visible: bool,
    /// The source's name (`source.title`).
    pub title: String,
    /// Its icon, serialized (`g_icon_to_string`); `None` for GNOME's
    /// `application-x-executable` fallback.
    pub icon: Option<String>,
    /// Its unseen notifications (`unseenCount`).
    pub count: usize,
    /// Any of its notifications is critical (the `critical` style).
    pub critical: bool,
    /// Titles and bodies, oldest first, only when details may show.
    pub details: Option<Vec<(String, String)>>,
}

/// What one media player's `MediaMessage` (messageList.js) shows, on the
/// lock screen and in the calendar's message list.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MediaEntry {
    /// The player's bus name, which the controls act on.
    pub bus_name: String,
    /// Its app's name, else its MPRIS `Identity` (the message's source).
    pub source: String,
    /// Its app's icon, serialized.
    pub source_icon: Option<String>,
    /// The track title.
    pub title: String,
    /// The track's artists, comma-separated.
    pub body: String,
    /// The cover's URI, if the track has one.
    pub cover_url: Option<String>,
    /// `PlaybackStatus` is `Playing`: the middle control pauses.
    pub playing: bool,
    pub can_go_previous: bool,
    pub can_go_next: bool,
}

/// A `MediaMessage` control.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MediaAction {
    Previous,
    PlayPause,
    Next,
}

/// Drives a player, by its bus name, from its `MediaMessage`'s controls.
pub type MediaActions = Rc<dyn Fn(&str, MediaAction)>;

/// The container's width with its margins (style.css): GNOME 51's source
/// boxes are 433px in the paired capture (docs/parity/P-NT-03.md). The
/// right margin is 13px so the width is even: centred on an even-width
/// monitor, the boxes then land on whole pixels, 1px left of where an
/// odd width rounds them, as GNOME's do.
const WIDTH: i32 = 12 + 433 + 13;

/// One monitor's `NotificationsBox`.
pub struct NotificationsBox {
    scroller: gtk::ScrolledWindow,
    list: gtk::Box,
    /// The players' `MediaMessage`s, above the sources.
    media: gtk::Box,
    sources: gtk::Box,
    shown: Rc<RefCell<Vec<LockEntry>>>,
    /// The live players' rows, newest first. A departing row is not here:
    /// it only stays in `media` until it has zoomed out.
    media_rows: RefCell<Vec<MediaRow>>,
}

/// One player's row on the lock screen, as the calendar's list keeps them
/// (`notify::MediaRow`).
struct MediaRow {
    /// What it shows now.
    entry: MediaEntry,
    /// The list item, zoomed in and out as GNOME's items are.
    item: crate::transient::MotionBin,
    message: MediaMessage,
}

impl NotificationsBox {
    pub fn new() -> Self {
        let list = gtk::Box::new(gtk::Orientation::Vertical, 6);
        list.add_css_class("unlock-dialog-notifications-container");
        list.set_size_request(WIDTH, -1);
        let media = gtk::Box::new(gtk::Orientation::Vertical, 6);
        media.set_visible(false);
        list.append(&media);
        let sources = gtk::Box::new(gtk::Orientation::Vertical, 6);
        list.append(&sources);
        let scroller = gtk::ScrolledWindow::builder()
            .child(&list)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .halign(gtk::Align::Center)
            .valign(gtk::Align::End)
            .visible(false)
            .build();
        scroller.set_widget_name("unlockDialogNotifications");
        Self {
            scroller,
            list,
            media,
            sources,
            shown: Rc::default(),
            media_rows: RefCell::default(),
        }
    }

    pub fn widget(&self) -> &gtk::ScrolledWindow {
        &self.scroller
    }

    /// Reads how tall the box would draw with nothing scrolled away (its
    /// preferred height at the width it draws), 0 while hidden.
    pub fn natural_height(&self) -> impl Fn() -> i32 + 'static {
        let (scroller, list) = (self.scroller.clone(), self.list.clone());
        move || {
            if !scroller.is_visible() {
                return 0;
            }
            let width = scroller.width().max(WIDTH);
            let (_, natural, _, _) = list.measure(gtk::Orientation::Vertical, width);
            natural
        }
    }

    /// Show the visible `entries`, rebuilding only when they changed.
    /// With neither sources nor players the box hides
    /// (`_updateVisibility`).
    pub fn show(&self, entries: &[LockEntry]) {
        let entries: Vec<_> = entries.iter().filter(|e| e.visible).cloned().collect();
        if *self.shown.borrow() == entries {
            return;
        }
        while let Some(child) = self.sources.first_child() {
            self.sources.remove(&child);
        }
        for entry in &entries {
            self.sources.append(&source_box(entry));
        }
        *self.shown.borrow_mut() = entries;
        self.update_visibility();
    }

    /// Show the media players above the sources (`_addPlayer` inserts each
    /// at index 0), live as the calendar's list does (`_addPlayer`,
    /// `_removePlayer`, `_update`): a new player's message zooms in, one
    /// that left zooms out, and the others update in place, so a pressed
    /// control keeps its focus; `act` drives the named player.
    pub fn show_media(&self, players: &[MediaEntry], act: &MediaActions) {
        {
            let rows = self.media_rows.borrow();
            if rows.len() == players.len() && rows.iter().zip(players).all(|(r, p)| r.entry == *p) {
                return;
            }
        }
        let mut rows = std::mem::take(&mut *self.media_rows.borrow_mut());
        let mut gone = Vec::new();
        rows.retain(|row| {
            let stays = players.iter().any(|p| p.bus_name == row.entry.bus_name);
            if !stays {
                gone.push(row.item.clone());
            }
            stays
        });
        let mut added = Vec::new();
        let mut next = Vec::with_capacity(players.len());
        for player in players {
            let row = match rows
                .iter()
                .position(|r| r.entry.bus_name == player.bus_name)
            {
                Some(i) => {
                    let mut row = rows.swap_remove(i);
                    if row.entry != *player {
                        row.message.update(player);
                        row.entry = player.clone();
                    }
                    row
                }
                None => {
                    let message = MediaMessage::new(player, act, gtk::AccessibleRole::Group);
                    let item = crate::transient::MotionBin::new(&message.widget);
                    self.media.append(&item);
                    added.push(item.clone());
                    MediaRow {
                        entry: player.clone(),
                        item,
                        message,
                    }
                }
            };
            next.push(row);
        }
        // Newest first; a departing row stays below until it is gone.
        let mut previous: Option<gtk::Widget> = None;
        for row in &next {
            self.media.reorder_child_after(&row.item, previous.as_ref());
            previous = Some(row.item.clone().upcast());
        }
        *self.media_rows.borrow_mut() = next;
        for item in &gone {
            self.remove_media_item(item);
        }
        self.update_visibility();
        if self.media.is_mapped() {
            for item in &added {
                item.animate(
                    &crate::transient::Player::new("message"),
                    crate::transient::MESSAGE_MS,
                    |_, t| crate::transient::message(t, true),
                    || {},
                );
            }
        }
    }

    /// `_removePlayer`: the message zooms out, then leaves the list.
    fn remove_media_item(&self, item: &crate::transient::MotionBin) {
        let detach = {
            let (scroller, media, shown, item) = (
                self.scroller.clone(),
                self.media.clone(),
                self.shown.clone(),
                item.clone(),
            );
            move || {
                if item.parent().as_ref() == Some(media.upcast_ref::<gtk::Widget>()) {
                    media.remove(&item);
                }
                sync_visibility(&scroller, &media, &shown);
            }
        };
        if !item.is_mapped() {
            detach();
            return;
        }
        item.set_can_target(false);
        item.animate(
            &crate::transient::Player::new("message"),
            crate::transient::MESSAGE_MS,
            |_, t| crate::transient::message(t, false),
            detach,
        );
    }

    fn update_visibility(&self) {
        sync_visibility(&self.scroller, &self.media, &self.shown);
    }
}

/// The media box shows while it has a row, a departing one included; the
/// whole box while it has that or a source (`_updateVisibility`).
fn sync_visibility(
    scroller: &gtk::ScrolledWindow,
    media: &gtk::Box,
    shown: &RefCell<Vec<LockEntry>>,
) {
    // Not `is_visible`, which also asks the (maybe hidden) scroller.
    let has_media = media.first_child().is_some();
    media.set_visible(has_media);
    scroller.set_visible(has_media || !shown.borrow().is_empty());
}

/// The middle control's icon and accessible name (`MediaMessage._update`):
/// pause while the player plays, else play.
pub fn play_pause(playing: bool) -> (&'static str, &'static str) {
    if playing {
        ("media-playback-pause-symbolic", "Pause")
    } else {
        ("media-playback-start-symbolic", "Play")
    }
}

/// One player's `MediaMessage`, on the lock screen and in the calendar's
/// message list alike: the header names its app, the cover (or
/// `audio-x-generic-symbolic`) beside the track title and artists, and
/// GNOME's three media controls, previous and next insensitive while the
/// player cannot go there. [`MediaMessage::update`] follows the player in
/// place, as `_update` does on `changed`. Clicking the message itself is
/// its owner's: nothing while locked (`vfunc_clicked`), raising the
/// player in the calendar.
pub struct MediaMessage {
    pub widget: gtk::Box,
    source_icon: gtk::Image,
    source: gtk::Label,
    cover: gtk::Image,
    title: gtk::Label,
    body: gtk::Label,
    previous: gtk::Button,
    play_pause: gtk::Button,
    next: gtk::Button,
}

impl MediaMessage {
    /// The message for `player`, its controls driving it through `act`,
    /// with the accessible `role` its list gives messages.
    pub fn new(player: &MediaEntry, act: &MediaActions, role: gtk::AccessibleRole) -> Self {
        let widget = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .accessible_role(role)
            .build();
        widget.add_css_class("message");
        widget.add_css_class("media-message");
        let header = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        header.add_css_class("message-header");
        let source_icon = gtk::Image::new();
        source_icon.add_css_class("message-source-icon");
        source_icon.set_pixel_size(16);
        header.append(&source_icon);
        let source = gtk::Label::new(None);
        source.add_css_class("message-source-title");
        source.set_xalign(0.0);
        source.set_ellipsize(gtk::pango::EllipsizeMode::End);
        header.append(&source);
        widget.append(&header);
        let content = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        content.add_css_class("message-box");
        let cover = gtk::Image::new();
        cover.add_css_class("message-icon");
        cover.set_valign(gtk::Align::Start);
        content.append(&cover);
        let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
        text.add_css_class("message-content");
        text.set_hexpand(true);
        let line = |class: &str| {
            let label = gtk::Label::new(None);
            label.add_css_class(class);
            label.set_xalign(0.0);
            label.set_ellipsize(gtk::pango::EllipsizeMode::End);
            text.append(&label);
            label
        };
        let title = line("message-title");
        let body = line("message-body");
        content.append(&text);
        let controls = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        controls.set_valign(gtk::Align::Center);
        let control = |icon: &str, name: &str, action: MediaAction| {
            let button = gtk::Button::from_icon_name(icon);
            button.add_css_class("message-media-control");
            button.add_css_class("flat");
            button.update_property(&[gtk::accessible::Property::Label(name)]);
            let (act, bus_name) = (act.clone(), player.bus_name.clone());
            button.connect_clicked(move |_| act(&bus_name, action));
            controls.append(&button);
            button
        };
        let previous = control(
            "media-skip-backward-symbolic",
            "Previous",
            MediaAction::Previous,
        );
        let (icon, name) = play_pause(player.playing);
        let play_pause = control(icon, name, MediaAction::PlayPause);
        let next = control("media-skip-forward-symbolic", "Next", MediaAction::Next);
        content.append(&controls);
        widget.append(&content);
        let message = Self {
            widget,
            source_icon,
            source,
            cover,
            title,
            body,
            previous,
            play_pause,
            next,
        };
        message.update(player);
        message
    }

    /// Show `player` now (`_update`): its app, cover, track, the middle
    /// control's play or pause, and which way it can skip.
    pub fn update(&self, player: &MediaEntry) {
        match player
            .source_icon
            .as_deref()
            .and_then(|icon| gio::Icon::for_string(icon).ok())
        {
            Some(icon) => {
                self.source_icon.set_from_gicon(&icon);
                self.source_icon.set_visible(true);
            }
            None => self.source_icon.set_visible(false),
        }
        self.source.set_label(&player.source);
        match &player.cover_url {
            Some(url) => {
                self.cover
                    .set_from_gicon(&gio::FileIcon::new(&gio::File::for_uri(url)));
                self.cover.set_pixel_size(48);
                self.cover.remove_css_class("message-themed-icon");
            }
            None => {
                self.cover.set_icon_name(Some("audio-x-generic-symbolic"));
                self.cover.set_pixel_size(32);
                self.cover.add_css_class("message-themed-icon");
            }
        }
        self.title.set_label(&one_line(&player.title));
        self.body.set_label(&one_line(&player.body));
        let (icon, name) = play_pause(player.playing);
        self.play_pause.set_icon_name(icon);
        self.play_pause
            .update_property(&[gtk::accessible::Property::Label(name)]);
        self.previous.set_sensitive(player.can_go_previous);
        self.next.set_sensitive(player.can_go_next);
        self.widget.update_property(&[
            gtk::accessible::Property::Label(player.title.as_str()),
            gtk::accessible::Property::Description(player.body.as_str()),
        ]);
    }
}

/// One source's box (`_makeNotificationSource` /
/// `_makeNotificationDetailedSource`).
fn source_box(entry: &LockEntry) -> gtk::Box {
    let row = gtk::Box::new(gtk::Orientation::Horizontal, 0);
    row.add_css_class("unlock-dialog-notification-source");
    if entry.critical {
        row.add_css_class("critical");
    }
    let icon = match entry
        .icon
        .as_deref()
        .and_then(|icon| gio::Icon::for_string(icon).ok())
    {
        Some(gicon) => gtk::Image::from_gicon(&gicon),
        None => gtk::Image::from_icon_name("application-x-executable"),
    };
    icon.add_css_class("unlock-dialog-notification-icon");
    icon.set_pixel_size(32);
    icon.set_valign(gtk::Align::Center);
    row.append(&icon);
    let label = |text: &str, class: &str| {
        let label = gtk::Label::new(Some(text));
        label.add_css_class(class);
        label.set_xalign(0.0);
        label.set_ellipsize(gtk::pango::EllipsizeMode::End);
        label
    };
    match &entry.details {
        None => {
            let text = gtk::Box::new(gtk::Orientation::Horizontal, 0);
            text.set_hexpand(true);
            text.set_valign(gtk::Align::Center);
            let title = label(&entry.title, "unlock-dialog-notification-label");
            title.set_hexpand(true);
            text.append(&title);
            let count = gtk::Label::new(Some(&entry.count.to_string()));
            count.add_css_class("unlock-dialog-notification-count-text");
            count.set_visible(entry.count > 1);
            text.append(&count);
            row.append(&text);
        }
        Some(details) => {
            let text = gtk::Box::new(gtk::Orientation::Vertical, 0);
            text.set_hexpand(true);
            text.append(&label(
                &one_line(&entry.title),
                "unlock-dialog-notification-label",
            ));
            for (title, body) in details {
                let line = label("", "unlock-dialog-notification-count-text");
                line.set_markup(&detail_markup(title, body));
                text.append(&line);
            }
            row.append(&text);
        }
    }
    row
}

/// `entries` with the `critical` fill GNOME would draw over the boxes it
/// `built` before, hidden ones included. `_updateSourceBoxStyle` runs only
/// when `_showSource` builds a box (a new source, details turned on or
/// off, or any change while they show), so a redacted box keeps its fill
/// as its count or visibility changes (`_countChanged`,
/// `_visibleChanged`). GNOME has one set of boxes per lock, so the caller
/// keeps `built` across monitors.
pub fn keep_fill(built: &[LockEntry], entries: &[LockEntry]) -> Vec<LockEntry> {
    let mut entries = entries.to_vec();
    for entry in entries.iter_mut().filter(|entry| entry.details.is_none()) {
        if let Some(old) = built
            .iter()
            .find(|old| old.details.is_none() && old.key == entry.key)
        {
            entry.critical = old.critical;
        }
    }
    entries
}

/// Newlines read as spaces (`replace(/\n/g, ' ')`).
fn one_line(text: &str) -> String {
    text.replace('\n', " ")
}

/// One detailed notification: `<b>title</b> body`, on one line. Unlike
/// the banners, which draw a body's markup, the lock screen gets its text
/// without the tags (`Notification::body_text`), so both are escaped.
fn detail_markup(title: &str, body: &str) -> String {
    let title = glib::markup_escape_text(title);
    if body.is_empty() {
        format!("<b>{title}</b> ")
    } else {
        format!(
            "<b>{title}</b> {}",
            glib::markup_escape_text(&one_line(body))
        )
    }
}

/// Whether going from `before` to `after` wakes a blanked lock screen
/// (unlockDialog.js `_wakeUpScreenForSource`): a source box that newly
/// shows (`_addSource`, `_visibleChanged`) or whose unseen count changed
/// while it shows (`_countChanged`). A source is its key, not what its
/// box draws. The caller checks `show-banners`.
pub fn wakes_screen(before: &[LockEntry], after: &[LockEntry]) -> bool {
    after.iter().filter(|entry| entry.visible).any(|entry| {
        !before
            .iter()
            .any(|old| old.visible && old.key == entry.key && old.count == entry.count)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_container_is_even_so_the_boxes_centre_on_gnomes_pixel() {
        assert_eq!(WIDTH % 2, 0);
        let left = (1280 - WIDTH) / 2 + 12;
        assert_eq!(left, 423);
        let css = include_str!("style.css");
        assert!(css.contains(
            "window.tuna-lock .unlock-dialog-notifications-container {\n  margin: 12px 13px 12px 12px;"
        ));
    }

    #[test]
    fn banner_action_buttons_use_gnomes_notification_fill() {
        let css = include_str!("style.css");
        let rule = css
            .split(".message.banner .message-actions button {")
            .nth(1)
            .and_then(|r| r.split('}').next())
            .unwrap();
        assert!(rule.contains("background-color: rgba(255, 255, 255, 0.15);"));
        assert!(css.contains(".message.banner .message-actions button:hover {\n  background-color: rgba(255, 255, 255, 0.3);"));
    }

    #[test]
    fn detail_lines_escape_and_flatten_like_gnome() {
        assert_eq!(
            detail_markup("A <b>", "line one\nline & two"),
            "<b>A &lt;b&gt;</b> line one line &amp; two"
        );
        assert_eq!(detail_markup("Only", ""), "<b>Only</b> ");
    }

    #[test]
    fn a_new_or_recounted_source_wakes_the_screen_like_gnome() {
        let entry = |title: &str, count| LockEntry {
            key: title.into(),
            visible: true,
            title: title.into(),
            icon: None,
            count,
            critical: false,
            details: None,
        };
        let mail = [entry("Mail", 1)];
        // `_addSource` (not initial): a source box appears.
        assert!(wakes_screen(&[], &mail));
        // `_countChanged`: its count moves, up or down, while it shows.
        assert!(wakes_screen(&mail, &[entry("Mail", 2)]));
        assert!(wakes_screen(&[entry("Mail", 2)], &mail));
        // Nothing that shows changed, or a source left: no wake.
        assert!(!wakes_screen(&mail, &mail));
        assert!(!wakes_screen(&[entry("Chat", 1), entry("Mail", 1)], &mail));
        assert!(!wakes_screen(&mail, &[]));
        // Details or the critical style alone are no new notification.
        let detailed = LockEntry {
            details: Some(vec![("Hi".into(), String::new())]),
            critical: true,
            ..entry("Mail", 1)
        };
        assert!(!wakes_screen(&mail, &[detailed]));
        // Sources are told apart by key: of two named alike, one reaching
        // the other's count wakes; a new icon alone does not.
        let other = |count| LockEntry {
            key: "other".into(),
            ..entry("Mail", count)
        };
        assert!(wakes_screen(
            &[entry("Mail", 1), other(2)],
            &[entry("Mail", 2), other(2)]
        ));
        let new_icon = LockEntry {
            icon: Some("dialog-error".into()),
            ..entry("Mail", 1)
        };
        assert!(!wakes_screen(&mail, &[new_icon]));
        // A hidden box wakes nothing; one that shows again does.
        let hidden = LockEntry {
            visible: false,
            ..entry("Mail", 1)
        };
        assert!(!wakes_screen(&[], std::slice::from_ref(&hidden)));
        assert!(!wakes_screen(&mail, std::slice::from_ref(&hidden)));
        assert!(wakes_screen(&[hidden], &mail));
    }

    #[test]
    fn a_redacted_box_keeps_the_fill_it_was_built_with_like_gnome() {
        let entry = |count, critical, details: bool| LockEntry {
            key: "mail".into(),
            visible: true,
            title: "Mail".into(),
            icon: None,
            count,
            critical,
            details: details.then(Vec::new),
        };
        let critical = |shown, next| keep_fill(&[shown], &[next])[0].critical;
        // `_countChanged` without details leaves the box's style alone.
        assert!(!critical(entry(1, false, false), entry(2, true, false)));
        assert!(critical(entry(2, true, false), entry(1, false, false)));
        // `_showSource` styles it anew: a new box, or details on or off.
        assert!(keep_fill(&[], &[entry(1, true, false)])[0].critical);
        assert!(critical(entry(1, false, true), entry(2, true, true)));
        assert!(critical(entry(2, false, false), entry(2, true, true)));
        assert!(critical(entry(2, false, true), entry(2, true, false)));
        // Two sources named alike each keep their own box's fill.
        let other = LockEntry {
            key: "other".into(),
            ..entry(1, true, false)
        };
        for two in [
            [entry(1, false, false), other.clone()],
            [other.clone(), entry(1, false, false)],
        ] {
            assert_eq!(keep_fill(&two, &two), two);
        }
        // A source keeps its box, and so its fill, when its icon changes.
        let new_icon = LockEntry {
            icon: Some("dialog-error".into()),
            ..entry(2, true, false)
        };
        assert!(!critical(entry(1, false, false), new_icon));
    }

    #[test]
    fn a_hidden_box_keeps_its_fill_until_it_shows_again_like_gnome() {
        let entry = |count, critical| LockEntry {
            key: "mail".into(),
            visible: count > 0,
            title: "Mail".into(),
            icon: None,
            count,
            critical,
            details: None,
        };
        // Everything seen at lock: the box is built hidden, unfilled, and
        // a critical arrival only shows and recounts it.
        let locked = keep_fill(&[], &[entry(0, false)]);
        assert!(!keep_fill(&locked, &[entry(1, true)])[0].critical);
        // A seen critical one at lock: the box is built filled and stays
        // so once that one is dismissed or replaced.
        let locked = keep_fill(&[], &[entry(0, true)]);
        assert!(keep_fill(&locked, &[entry(1, false)])[0].critical);
        // `show-in-lock-screen` off and on again only changes visibility.
        let shown = keep_fill(&[], &[entry(1, false)]);
        let off = LockEntry {
            visible: false,
            ..entry(2, true)
        };
        let hidden = keep_fill(&shown, &[off]);
        assert!(!keep_fill(&hidden, &[entry(2, true)])[0].critical);
    }

    #[test]
    fn play_pause_icon_follows_playback_status() {
        // `status === 'Playing'` pauses; Paused, Stopped and anything
        // else plays.
        assert_eq!(play_pause(true), ("media-playback-pause-symbolic", "Pause"));
        assert_eq!(play_pause(false), ("media-playback-start-symbolic", "Play"));
    }
}
