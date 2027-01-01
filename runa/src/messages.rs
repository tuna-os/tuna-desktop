//! The session thread's side of the message list: notifications as the surfaces draw them, how
//! long a banner stays, and the media players.

use std::rc::Rc;
use std::sync::Mutex;
use std::time::Duration;

use gio::prelude::*;
use tuna_shell_host::intake::INLINE_REPLY;
use tuna_shell_host::notification_policy::SourcePolicy;
use tuna_shell_host::notifications::{Notification, NotificationCenter, Urgency};

use crate::mpris::{Mpris, media_visible};
use crate::notices::{Icon, Notice, Player, Styled};
use crate::notify;
use crate::pictures::Pictures;

/// `MessageTray.NOTIFICATION_TIMEOUT` of GNOME Shell 51, after the banner has come in.
pub const BANNER_TIME: Duration = Duration::from_millis(4200);
/// Its `HIDE_TIMEOUT`, once the pointer has left a banner.
pub const LEFT: Duration = Duration::from_millis(200);
/// Nobody has done anything for this long: a banner waits for them.
const AWAY: u64 = 1000;
/// How long it stays once they are back.
const BACK: Duration = Duration::from_secs(2);

/// The lengths a source icon and a message's own picture are drawn at.
const SOURCE: u32 = 16;
const PICTURE: u32 = 48;

/// The name and the icon of who sent it. Its app's own come before what the sender says.
pub fn source(n: &Notification) -> (String, String) {
    let entry = n.desktop_entry();
    let app = (!entry.is_empty())
        .then(|| notify::desktop_app(entry))
        .flatten();
    match &app {
        Some(app) => (app.name.clone(), app.icon.clone().unwrap_or_default()),
        None => (n.app().to_owned(), n.icon().to_owned()),
    }
}

/// A notification as it is drawn. `runs` says whether the shell still has something to do for an
/// action of this one, which is asked of the shell's own only.
pub fn notice(
    n: &Notification,
    center: &NotificationCenter,
    pictures: &Rc<Pictures>,
    runs: impl Fn(&str) -> bool,
) -> Notice {
    let entry = n.desktop_entry();
    let (app, icon) = source(n);
    let thread = match (n.thread(), n.gtk()) {
        (Some(thread), _) => Some(format!("{}\n{}", thread.category, thread.id)),
        (None, Some(gtk)) => gtk.thread_prefix().map(|id| format!("\n\n{id}")),
        (None, None) => None,
    };
    let actions = n.actions();
    let replies = |id: &str| match n.gtk() {
        Some(gtk) => gtk.takes_reply(id),
        None => id == INLINE_REPLY,
    };
    // One field is all a banner has: buttons for more replies are left out.
    let reply = actions.iter().find(|a| replies(&a.id));
    let others = actions
        .iter()
        .filter(|a| a.id != "default" && !replies(&a.id));
    // Of the shell's own, only what it can still do gets a button.
    let mut pending = n.pending_actions();
    pending.retain(|id| !n.shell_owned() || runs(id));
    let shown: Vec<_> = others.map(|a| (a.id.clone(), a.label.clone())).collect();
    let listed = shown.iter().filter(|(id, _)| pending.contains(&&**id));
    Notice {
        id: n.id,
        source: if entry.is_empty() { &app } else { entry }.to_owned(),
        app,
        icon: pictures.icon(&icon, SOURCE),
        thread,
        picture: pictures.icon(n.image(), PICTURE),
        title: n.summary().to_owned(),
        body: Styled::read(&n.body_pango()),
        received: n.received(),
        listed: listed.cloned().collect(),
        actions: shown,
        has_default: actions.iter().any(|a| a.id == "default"),
        reply: reply.map(|a| match a.label.as_str() {
            "" => (a.id.clone(), "Reply".to_owned()),
            label => (a.id.clone(), label.to_owned()),
        }),
        expanded: center.banner_opens_expanded(n.id),
    }
}

#[derive(Debug, PartialEq, Eq)]
pub struct Used {
    pub app: Option<String>,
    pub resident: bool,
    pub others: Vec<u64>,
}

/// What messageTray.js `activate()` does with `id`; nothing for one with a default action.
pub fn used(center: &NotificationCenter, id: u64) -> Option<Used> {
    let history = center.history();
    let n = history.iter().find(|n| n.id == id)?;
    if n.actions().iter().any(|a| a.id == "default") {
        return None;
    }
    let app = (!n.shell_owned() && !n.app_id().is_empty()).then(|| n.app_id().to_owned());
    let goes = |o: &&Notification| !o.resident() && !o.shell_owned() && o.gtk().is_none();
    let same = |o: &&Notification| match (app.as_deref(), n.sender_pid()) {
        _ if n.shell_owned() || n.gtk().is_some() => false,
        (Some(app), _) => o.app_id() == app,
        (None, Some(pid)) => {
            o.app_id().is_empty() && o.sender_pid() == Some(pid) && o.app() == n.app()
        }
        (None, None) => false,
    };
    let others = history
        .iter()
        .filter(|o| o.id != id)
        .filter(same)
        .filter(goes)
        .map(|o| o.id)
        .collect();
    Some(Used {
        app,
        resident: n.resident(),
        others,
    })
}

/// The banner to show: the one that is up, else the most urgent one, and of those the first.
pub fn next_banner(center: &NotificationCenter, up: Option<u64>) -> Option<&Notification> {
    let all = center.banners();
    if let Some(n) = all.iter().find(|n| Some(n.id) == up) {
        return Some(n);
    }
    let rank = |n: &&&Notification| match n.urgency {
        Urgency::Critical => 0,
        Urgency::High => 1,
        Urgency::Normal => 2,
        Urgency::Low => 3,
    };
    all.iter().min_by_key(rank).copied()
}

/// The media players that the message list shows.
pub fn players(mpris: &Rc<Mpris>, pictures: &Rc<Pictures>) -> Vec<Player> {
    players_where(mpris, pictures, |policy| media_visible(policy, false))
}

/// Those whose app's settings allow it.
pub fn players_where(
    mpris: &Rc<Mpris>,
    pictures: &Rc<Pictures>,
    may: impl Fn(&SourcePolicy) -> bool,
) -> Vec<Player> {
    let all = mpris.players().into_iter();
    let shown = all.filter(|p| may(&p.policy));
    shown
        .map(|p| {
            let p = p.entry;
            Player {
                icon: p
                    .source_icon
                    .map_or(Icon::Missing, |icon| pictures.icon(&icon, SOURCE)),
                cover: p
                    .cover_url
                    .map_or(Icon::Missing, |url| pictures.cover(&url, PICTURE)),
                id: p.bus_name,
                app: p.source,
                title: p.title,
                artists: p.body,
                playing: p.playing,
                previous: p.can_go_previous,
                next: p.can_go_next,
            }
        })
        .collect()
}

/// Waits until somebody is there to read a banner, and says how long it stays then. An error
/// counts as somebody. It sleeps until the compositor tells of them, as GNOME's message tray does:
/// nobody may come before the morning (#1542).
pub async fn someone_there(bus: &gio::DBusConnection) -> Duration {
    const NAME: &str = "org.gnome.Mutter.IdleMonitor";
    const CORE: &str = "/org/gnome/Mutter/IdleMonitor/Core";
    let ask = |method, reply| {
        bus.call_future(
            Some(NAME),
            CORE,
            NAME,
            method,
            None,
            glib::VariantTy::new(reply).ok(),
            gio::DBusCallFlags::NO_AUTO_START,
            1000,
        )
    };
    let away = async || {
        let idle = ask("GetIdletime", "(t)").await.ok();
        idle.and_then(|v| v.get::<(u64,)>())
            .is_some_and(|(ms,)| ms > AWAY)
    };
    if !away().await {
        return BANNER_TIME;
    }
    let (fired, watches) = async_channel::unbounded::<u32>();
    let _hears = bus.subscribe_to_signal(
        Some(NAME),
        Some(NAME),
        Some("WatchFired"),
        Some(CORE),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            if let Some((id,)) = signal.parameters.get() {
                let _ = fired.try_send(id);
            }
        },
    );
    let watch = ask("AddUserActiveWatch", "(u)").await.ok();
    if let Some((id,)) = watch.and_then(|v| v.get::<(u32,)>())
        // They may have come back before there was a watch.
        && away().await
    {
        while watches.recv().await.is_ok_and(|other| other != id) {}
    }
    BACK
}

/// Runs `changed` whenever a setting for the notifications of a listed app changes. The settings
/// it returns have to be kept.
pub fn watch_policy(
    center: &Mutex<NotificationCenter>,
    watched: &mut Vec<(String, gio::Settings)>,
    changed: impl Fn() + Clone + 'static,
) {
    use tuna_shell_host::notification_policy::GioPolicyStore;
    let center = center.lock().unwrap_or_else(|e| e.into_inner());
    let listed = center.history().iter().chain(center.hidden());
    for n in listed.filter(|n| !n.app_id().is_empty()) {
        if watched.iter().any(|(id, _)| id == n.app_id()) {
            continue;
        }
        if let Some(settings) = GioPolicyStore::app_settings(n.app_id()) {
            let changed = changed.clone();
            settings.connect_changed(None, move |_, _| changed());
            // GSettings only signals keys that have been read since.
            let keys = settings.settings_schema().map(|s| s.list_keys());
            keys.into_iter()
                .flatten()
                .for_each(|key| _ = settings.value(&key));
            watched.push((n.app_id().to_owned(), settings));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::{Cell, RefCell};
    use std::time::Instant;
    use tuna_shell_host::notifications::{GtkButton, GtkOrigin, Incoming, NotificationAction};

    fn arrive(center: &mut NotificationCenter, title: &str, urgency: Urgency) -> u64 {
        let action = |id: &str, label: &str| NotificationAction {
            id: id.into(),
            label: label.into(),
        };
        center.deliver(Incoming {
            app: "chat".into(),
            title: title.into(),
            body: "a <b>bold</b> word".into(),
            markup: true,
            actions: vec![
                action("default", ""),
                action(INLINE_REPLY, "Answer"),
                action("mute", "Mute"),
            ],
            urgency,
            ..Default::default()
        })
    }

    #[test]
    fn using_a_notice_without_an_app_takes_its_senders_others_away() {
        let mut center = NotificationCenter::new();
        let from = |title: &str, app: &str, pid, resident| Incoming {
            app: app.into(),
            title: title.into(),
            sender_pid: pid,
            resident,
            ..Default::default()
        };
        let [first, same, resident, other_pid, other_name, unknown] = [
            from("used", "Backup", Some(11), false),
            from("same", "Backup", Some(11), false),
            from("resident", "Backup", Some(11), true),
            from("other pid", "Backup", Some(22), false),
            from("other name", "Sync", Some(11), false),
            from("unknown", "Backup", None, false),
        ]
        .map(|n| center.deliver(n));
        let nothing = [other_pid, other_name, unknown, resident];
        let got = used_by(&center, first);
        assert_eq!(got.others, [same]);
        assert!(got.app.is_none() && !got.resident);
        assert!(used_by(&center, unknown).others.is_empty());
        assert!(nothing.iter().all(|id| !got.others.contains(id)));
        assert_eq!(used(&center, 999), None, "it is gone");
    }

    #[test]
    fn a_notice_with_a_default_action_is_invoked_not_used() {
        let mut center = NotificationCenter::new();
        let id = arrive(&mut center, "hi", Urgency::Normal);
        assert_eq!(used(&center, id), None);
    }

    fn used_by(center: &NotificationCenter, id: u64) -> Used {
        used(center, id).expect("it has no default action")
    }

    #[test]
    fn the_most_urgent_banner_comes_first_and_stays() {
        let mut center = NotificationCenter::new();
        let [low, normal, critical, later] = [
            ("low", Urgency::Low),
            ("normal", Urgency::Normal),
            ("critical", Urgency::Critical),
            ("later", Urgency::Critical),
        ]
        .map(|(title, urgency)| arrive(&mut center, title, urgency));
        let next = |up| next_banner(&center, up).map(|n| n.id);
        assert_eq!(next(None), Some(critical));
        // Some never have a banner.
        assert_eq!(next(Some(low)), Some(critical));
        assert_eq!(next(Some(normal)), Some(normal));
        center.dismiss(critical).unwrap();
        center.dismiss(later).unwrap();
        // One that is up and gone makes way.
        assert_eq!(
            next_banner(&center, Some(critical)).map(|n| n.id),
            Some(normal)
        );
    }

    #[test]
    fn a_notification_is_read_for_drawing() {
        let mut center = NotificationCenter::new();
        let id = arrive(&mut center, "Ada", Urgency::Critical);
        let n = center.history().iter().find(|n| n.id == id).unwrap();
        let n = notice(n, &center, &Rc::default(), |_| false);
        assert_eq!((n.app.as_str(), n.source.as_str()), ("chat", "chat"));
        assert_eq!(n.body.text, "a bold word");
        assert_eq!(n.actions, [("mute".to_owned(), "Mute".to_owned())]);
        assert_eq!(n.reply, Some((INLINE_REPLY.into(), "Answer".into())));
        assert!(n.has_default && n.expanded);
        // What it says stays out of logs.
        assert!(!format!("{n:?}").contains("Ada"));
    }

    #[test]
    fn a_gtk_button_for_a_reply_is_answered_in_place() {
        let sent = |buttons: &[(&str, bool)]| {
            let actions = buttons.iter().enumerate();
            let actions = actions.map(|(at, (label, _))| NotificationAction {
                id: format!("button-{at}"),
                label: (*label).into(),
            });
            let origins = buttons.iter().map(|(_, reply)| GtkButton {
                action: "app.reply".into(),
                reply: *reply,
                ..Default::default()
            });
            let mut center = NotificationCenter::new();
            center.deliver(Incoming {
                title: "Ada".into(),
                actions: actions.collect(),
                gtk: Some(GtkOrigin {
                    app_id: "org.example.Chat".into(),
                    id: "room-7:1".into(),
                    buttons: origins.collect(),
                    ..Default::default()
                }),
                ..Default::default()
            });
            notice(&center.history()[0], &center, &Rc::default(), |_| false)
        };
        let n = sent(&[("Mute", false), ("Answer", true), ("Again", true)]);
        assert_eq!(n.reply, Some(("button-1".into(), "Answer".into())));
        // Pressed as plain ones, they would tell the app of a reply without its text.
        let mute = [("button-0".to_owned(), "Mute".to_owned())];
        assert_eq!((&n.actions[..], &n.listed[..]), (&mute[..], &mute[..]));
        // It may come without a name.
        let n = sent(&[("", true)]);
        assert_eq!(n.reply, Some(("button-0".into(), "Reply".into())));
        assert_eq!(sent(&[("Reply", false)]).reply, None);
    }

    #[test]
    fn the_shells_own_notice_lists_the_actions_it_can_still_run() {
        let mut center = NotificationCenter::new();
        let actions = ["default", "take", "undo"].map(|id| NotificationAction {
            id: id.into(),
            label: id.into(),
        });
        let id = center.notify("Shell", "Own", "", actions.into(), Urgency::Normal, None);
        let listed = |center: &NotificationCenter, runs: &[&str]| {
            let n = center.history().iter().find(|n| n.id == id).unwrap();
            notice(n, center, &Rc::default(), |a| runs.contains(&a)).listed
        };
        let take = [("take".to_owned(), "take".to_owned())];
        // Its banner is gone, and Take is still to be done.
        center.dismiss(id).unwrap();
        assert_eq!(listed(&center, &["default", "take"]), take);
        // One that nothing is left to do for, as after a restart, gets no button.
        assert!(listed(&center, &[]).is_empty());
        // Nor does one that was used.
        center.invoke_action(id, "take").unwrap();
        assert!(listed(&center, &["take"]).is_empty());
    }

    const MONITOR: &str = r#"<node><interface name="org.gnome.Mutter.IdleMonitor">
        <method name="GetIdletime"><arg type="t" direction="out"/></method>
        <method name="AddUserActiveWatch"><arg type="u" direction="out"/></method>
        <signal name="WatchFired"><arg type="u"/></signal>
    </interface></node>"#;

    #[test]
    fn a_banner_waits_for_the_user_without_asking_again() {
        const NAME: &str = "org.gnome.Mutter.IdleMonitor";
        const CORE: &str = "/org/gnome/Mutter/IdleMonitor/Core";
        let bus = crate::programs::test_bus::Bus::new();
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let connect = || {
                    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
                    gio::DBusConnection::for_address_sync(
                        &bus.1,
                        flags,
                        None,
                        gio::Cancellable::NONE,
                    )
                    .unwrap()
                };
                let (compositor, shell) = (connect(), connect());
                let idle = Rc::new(Cell::new(0u64));
                let asked = Rc::new(RefCell::new(Vec::new()));
                let info = gio::DBusNodeInfo::for_xml(MONITOR).unwrap();
                let info = info.lookup_interface(NAME).unwrap();
                let (ms, calls) = (idle.clone(), asked.clone());
                let _object = compositor
                    .register_object(CORE, &info)
                    .method_call(move |_, _, _, _, method, _, call| {
                        calls.borrow_mut().push(method.to_owned());
                        call.return_value(Some(&match method {
                            "GetIdletime" => (ms.get(),).to_variant(),
                            _ => (7u32,).to_variant(),
                        }));
                    })
                    .build()
                    .unwrap();
                let owned = Rc::new(Cell::new(false));
                let has = owned.clone();
                let _name = gio::bus_own_name_on_connection(
                    &compositor,
                    NAME,
                    gio::BusNameOwnerFlags::NONE,
                    move |_, _| has.set(true),
                    |_, _| {},
                );
                let turn = |time: Duration, done: &dyn Fn() -> bool| {
                    let end = Instant::now() + time;
                    while !done() && Instant::now() < end {
                        context.iteration(false);
                        std::thread::sleep(Duration::from_millis(1));
                    }
                    done()
                };
                assert!(turn(Duration::from_secs(10), &|| owned.get()));
                let wait = || {
                    let stays = Rc::new(Cell::new(None));
                    let (says, shell) = (stays.clone(), shell.clone());
                    context.spawn_local(async move { says.set(Some(someone_there(&shell).await)) });
                    stays
                };

                let stays = wait();
                assert!(turn(Duration::from_secs(10), &|| stays.get().is_some()));
                assert_eq!(stays.get(), Some(BANNER_TIME), "they are there");

                asked.borrow_mut().clear();
                idle.set(60_000);
                let stays = wait();
                assert!(turn(Duration::from_secs(10), &|| asked.borrow().len() == 3));
                let fire = |id: u32| {
                    compositor
                        .emit_signal(None, CORE, NAME, "WatchFired", Some(&(id,).to_variant()))
                        .unwrap();
                };
                fire(6);
                assert!(!turn(Duration::from_millis(700), &|| stays.get().is_some()));
                let once = ["GetIdletime", "AddUserActiveWatch", "GetIdletime"];
                assert_eq!(*asked.borrow(), once, "it sleeps");
                fire(7);
                assert!(turn(Duration::from_secs(10), &|| stays.get().is_some()));
                assert_eq!(stays.get(), Some(BACK));
            })
            .unwrap();
    }
}
