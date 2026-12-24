//! The rules of GNOME 51's remote access indicators ([`crate::remote_access`]
//! draws them): which grants each stands for, and how long the sharing
//! button stays. No GTK in here.

use std::time::{Duration, Instant};

use tuna_shell_control::{RemoteAccessHandle, RemoteAccessKind, RemoteAccessOwner};

/// The sharing button's accessible name and role (GNOME's
/// `accessible_name`, `Atk.Role.PUSH_BUTTON`).
pub const STOP_SHARING: &str = "Stop Screen Sharing";

/// `MIN_SHARED_INDICATOR_VISIBLE_TIME_US`.
pub const MIN_SHARED_VISIBLE: Duration = Duration::from_secs(5);

/// The grants `ScreenSharingIndicator` holds: every one that is not a
/// recording (`if (handle.isRecording) return;`).
pub fn sharing(handles: &[RemoteAccessHandle]) -> Vec<(RemoteAccessKind, u64)> {
    handles
        .iter()
        .filter(|handle| !handle.recording)
        .map(|handle| (handle.kind, handle.id))
        .collect()
}

/// Whether `RemoteAccessApplet` shows: a recording grant other than the
/// shell's own recorder, which has its own indicator.
pub fn recording(handles: &[RemoteAccessHandle]) -> bool {
    handles
        .iter()
        .any(|handle| handle.recording && handle.owner != RemoteAccessOwner::Shell)
}

/// What `ScreenSharingIndicator._sync` does to the button.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Sync {
    /// Show it (or keep it shown).
    Show,
    /// Hide it now.
    Hide,
    /// Hide it once it has been shown for the minimum time.
    HideIn(Duration),
    /// Hidden and nothing to share: leave it.
    Stay,
}

/// `_sync` for `sharing` grants, given since when the button shows.
pub fn sync(sharing: bool, shown_since: Option<Instant>, now: Instant) -> Sync {
    match (sharing, shown_since) {
        (true, _) => Sync::Show,
        (false, None) => Sync::Stay,
        (false, Some(since)) => {
            let shown = now.saturating_duration_since(since);
            if shown >= MIN_SHARED_VISIBLE {
                Sync::Hide
            } else {
                Sync::HideIn(MIN_SHARED_VISIBLE - shown)
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::RemoteAccessTarget;

    fn handle(
        kind: RemoteAccessKind,
        id: u64,
        owner: RemoteAccessOwner,
        recording: bool,
    ) -> RemoteAccessHandle {
        RemoteAccessHandle {
            kind,
            id,
            owner,
            owner_name: ":1.7".into(),
            recording,
            targets: vec![RemoteAccessTarget::Input],
        }
    }

    #[test]
    fn sharing_holds_every_grant_but_recordings() {
        let handles = [
            handle(
                RemoteAccessKind::ScreenCast,
                3,
                RemoteAccessOwner::Portal,
                false,
            ),
            handle(
                RemoteAccessKind::ScreenCast,
                4,
                RemoteAccessOwner::Shell,
                true,
            ),
            handle(
                RemoteAccessKind::RemoteDesktop,
                5,
                RemoteAccessOwner::RemoteDesktopDaemon,
                false,
            ),
            handle(
                RemoteAccessKind::InputCapture,
                1,
                RemoteAccessOwner::Portal,
                false,
            ),
        ];
        assert_eq!(
            sharing(&handles),
            vec![
                (RemoteAccessKind::ScreenCast, 3),
                (RemoteAccessKind::RemoteDesktop, 5),
                (RemoteAccessKind::InputCapture, 1),
            ]
        );
        assert!(sharing(&[]).is_empty());
    }

    #[test]
    fn the_record_icon_leaves_out_the_shells_own_recorder() {
        let own = handle(
            RemoteAccessKind::ScreenCast,
            4,
            RemoteAccessOwner::Shell,
            true,
        );
        let other = handle(
            RemoteAccessKind::ScreenCast,
            6,
            RemoteAccessOwner::Portal,
            true,
        );
        let share = handle(
            RemoteAccessKind::ScreenCast,
            3,
            RemoteAccessOwner::Portal,
            false,
        );
        assert!(
            !recording(std::slice::from_ref(&own)),
            "the red button shows it"
        );
        assert!(recording(&[own, other.clone()]));
        assert!(recording(&[other]));
        assert!(!recording(&[share]), "a share is the sharing button's");
        assert!(!recording(&[]));
    }

    #[test]
    fn the_sharing_button_stays_shown_five_seconds() {
        let now = Instant::now();
        assert_eq!(sync(true, None, now), Sync::Show);
        assert_eq!(
            sync(true, Some(now), now + Duration::from_secs(9)),
            Sync::Show
        );
        assert_eq!(sync(false, None, now), Sync::Stay);
        assert_eq!(
            sync(false, Some(now), now + Duration::from_secs(2)),
            Sync::HideIn(Duration::from_secs(3))
        );
        assert_eq!(sync(false, Some(now), now + MIN_SHARED_VISIBLE), Sync::Hide);
    }
}
