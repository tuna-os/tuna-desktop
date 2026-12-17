//! gnome-session 51's weak logind inhibitor (`gsm-systemd.c`
//! `gsm_systemd_set_inhibitors`): while any `org.gnome.SessionManager`
//! inhibitor holds the logout or suspend flag, the session holds one
//! logind `block-weak` inhibitor on `shutdown`, `sleep` or both, who the
//! user, why "user session inhibited". A suspend or power-off requested
//! outside the session's own dialog (`systemctl suspend`, another
//! session, a lid policy) then sees the app's inhibit, as on GNOME; the
//! dialog's confirmed end and the power menu's suspend skip it, as
//! gnome-session's `SD_LOGIND_SKIP_INHIBITORS` calls do.
//!
//! Every change of the published `InhibitedActions` reaches the worker;
//! it coalesces a burst to the latest and only goes to logind when what
//! must be inhibited changes. The new inhibitor replaces the old one once
//! logind answers (`inhibit_weak_done` drops the previous before keeping
//! the new), and none is kept when the flags were cleared meanwhile. A
//! logind that refuses (no `block-weak` before systemd 257, a polkit
//! denial) leaves the session without one, as gnome-session is left.

use std::os::fd::OwnedFd;
use std::sync::mpsc;

use crate::session_manager::{FLAG_LOGOUT, FLAG_SUSPEND};

/// `Why` of the inhibitor, gnome-session's.
pub const WHY: &str = "user session inhibited";
/// Its mode: ignored by privileged callers and by the session's own
/// requests that skip inhibitors.
pub const MODE: &str = "block-weak";

/// What logind must hold for the published `actions`: `shutdown` for the
/// logout flag, `sleep` for the suspend flag, `None` for neither.
pub fn what_for(actions: u32) -> Option<&'static str> {
    match (actions & FLAG_LOGOUT != 0, actions & FLAG_SUSPEND != 0) {
        (true, true) => Some("shutdown:sleep"),
        (true, false) => Some("shutdown"),
        (false, true) => Some("sleep"),
        (false, false) => None,
    }
}

/// Takes a logind inhibitor on `what`; its descriptor holds it.
pub type Take = Box<dyn FnMut(&str) -> Option<OwnedFd> + Send>;

/// Follow `changes` (published `InhibitedActions`) until the sender goes,
/// holding the matching weak inhibitor. Each step's held `what` is handed
/// to `held` (tests watch it; production ignores it).
pub fn follow(changes: mpsc::Receiver<u32>, mut take: Take, mut held: impl FnMut(Option<&str>)) {
    let mut holding: Option<(&'static str, OwnedFd)> = None;
    while let Ok(mut actions) = changes.recv() {
        while let Ok(newer) = changes.try_recv() {
            actions = newer;
        }
        let wanted = what_for(actions);
        if wanted == holding.as_ref().map(|(what, _)| *what) {
            continue;
        }
        holding = match wanted {
            None => None,
            Some(what) => match take(what) {
                Some(fd) => {
                    // Cleared while logind answered: drop it at once.
                    let latest = changes.try_iter().last();
                    match latest.map(what_for) {
                        Some(None) => None,
                        Some(Some(newer)) if newer != what => {
                            // Changed again: release this one, take the newer.
                            drop(fd);
                            take(newer).map(|fd| (newer, fd))
                        }
                        _ => Some((what, fd)),
                    }
                }
                // Refused: hold none; a later change asks again.
                None => None,
            },
        };
        held(holding.as_ref().map(|(what, _)| *what));
    }
}

/// logind's `Inhibit(what, who, why, "block-weak")` on `system`, who the
/// session's user as gnome-session names it (`g_get_user_name`).
pub fn logind_take(system: zbus::Connection) -> Take {
    let who = crate::unlock::session_user().unwrap_or_else(|| "user".to_owned());
    Box::new(move |what| {
        // The nested preview's logind session is the host's: an app inside
        // must not hold off the host's shutdown.
        if !crate::session_manager::logind_session_is_ours() {
            return None;
        }
        let taken = zbus::block_on(async {
            let proxy = zbus::Proxy::new(
                &system,
                "org.freedesktop.login1",
                "/org/freedesktop/login1",
                "org.freedesktop.login1.Manager",
            )
            .await?;
            proxy
                .call::<_, _, zbus::OwnedFd>("Inhibit", &(what, who.as_str(), WHY, MODE))
                .await
        });
        match taken {
            Ok(fd) => {
                eprintln!("tuna-compositor: session manager: weak logind inhibitor on {what}");
                Some(fd.into())
            }
            Err(error) => {
                eprintln!(
                    "tuna-compositor: session manager: weak logind inhibitor on {what} refused: {error}"
                );
                None
            }
        }
    })
}

/// Start the worker for the session's logind; the returned sender takes
/// every published `InhibitedActions`. `None` without a system bus.
pub fn start() -> Option<mpsc::Sender<u32>> {
    let system = zbus::block_on(
        zbus::connection::Builder::system()
            .method_timeout(std::time::Duration::from_secs(5))
            .build(),
    )
    .ok()?;
    let (sender, changes) = mpsc::channel();
    std::thread::Builder::new()
        .name("tuna-session-system-inhibitor".into())
        .spawn(move || follow(changes, logind_take(system), |_| {}))
        .ok()?;
    Some(sender)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session_manager::FLAG_IDLE;
    use std::io::Read;
    use std::sync::{Arc, Mutex};

    #[test]
    fn logout_and_suspend_map_to_gnome_sessions_weak_inhibitors() {
        assert_eq!(what_for(0), None);
        assert_eq!(what_for(FLAG_IDLE), None);
        assert_eq!(what_for(FLAG_LOGOUT), Some("shutdown"));
        assert_eq!(what_for(FLAG_SUSPEND | FLAG_IDLE), Some("sleep"));
        assert_eq!(what_for(FLAG_LOGOUT | FLAG_SUSPEND), Some("shutdown:sleep"));
        // Switch-user and automount have no logind lock.
        assert_eq!(what_for(1 << 1 | 1 << 4), None);
    }

    /// A fake logind: every take hands out the write end of a pipe and
    /// records `what`; the read end sees EOF once the inhibitor is dropped.
    /// Each inhibitor logind handed out: `what`, and the read end of its pipe.
    type Taken = Arc<Mutex<Vec<(String, std::fs::File)>>>;

    fn fake() -> (Take, Taken) {
        let taken = Arc::new(Mutex::new(Vec::new()));
        let record = taken.clone();
        let take: Take = Box::new(move |what| {
            let (read, write) = std::io::pipe().unwrap();
            record
                .lock()
                .unwrap()
                .push((what.to_owned(), std::fs::File::from(OwnedFd::from(read))));
            Some(OwnedFd::from(write))
        });
        (take, taken)
    }

    fn released(file: &mut std::fs::File) -> bool {
        let mut buf = [0u8; 1];
        // Blocking read: returns 0 (EOF) only once every write end closed.
        file.read(&mut buf).unwrap() == 0
    }

    #[test]
    fn the_inhibitor_follows_the_flags_and_is_released_when_they_clear() {
        let (take, taken) = fake();
        let (send, changes) = mpsc::channel();
        let steps = Arc::new(Mutex::new(Vec::new()));
        let seen = steps.clone();
        let worker = std::thread::spawn(move || {
            follow(changes, take, move |what| {
                seen.lock().unwrap().push(what.map(str::to_owned))
            })
        });
        let wait_steps = |n: usize| {
            let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
            while steps.lock().unwrap().len() < n {
                assert!(std::time::Instant::now() < deadline, "worker stalled");
                std::thread::sleep(std::time::Duration::from_millis(5));
            }
        };
        // The portal's logout|suspend inhibit.
        send.send(FLAG_LOGOUT | FLAG_SUSPEND).unwrap();
        wait_steps(1);
        // An idle inhibitor joining changes nothing logind holds.
        send.send(FLAG_LOGOUT | FLAG_SUSPEND | FLAG_IDLE).unwrap();
        // Only suspend left: shutdown:sleep is replaced by sleep.
        send.send(FLAG_SUSPEND).unwrap();
        wait_steps(2);
        // Released: none held.
        send.send(0).unwrap();
        wait_steps(3);
        drop(send);
        worker.join().unwrap();
        assert_eq!(
            *steps.lock().unwrap(),
            [
                Some("shutdown:sleep".to_owned()),
                Some("sleep".to_owned()),
                None
            ]
        );
        let mut taken = taken.lock().unwrap();
        let whats: Vec<_> = taken.iter().map(|(what, _)| what.clone()).collect();
        assert_eq!(whats, ["shutdown:sleep", "sleep"]);
        for (what, file) in taken.iter_mut() {
            assert!(released(file), "{what} still held");
        }
    }

    #[test]
    fn a_refusal_holds_nothing_and_the_next_change_asks_again() {
        let calls = Arc::new(Mutex::new(0));
        let counted = calls.clone();
        let take: Take = Box::new(move |_| {
            *counted.lock().unwrap() += 1;
            None
        });
        let (send, changes) = mpsc::channel();
        let steps = Arc::new(Mutex::new(Vec::new()));
        let seen = steps.clone();
        send.send(FLAG_SUSPEND).unwrap();
        send.send(FLAG_SUSPEND | FLAG_IDLE).unwrap();
        drop(send);
        // Both changes coalesce into one ask.
        follow(changes, take, move |what| {
            seen.lock().unwrap().push(what.map(str::to_owned))
        });
        assert_eq!(*calls.lock().unwrap(), 1);
        assert_eq!(*steps.lock().unwrap(), [None]);
    }
}
