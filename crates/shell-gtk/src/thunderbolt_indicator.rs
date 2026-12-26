//! The GTK shell's side of the Thunderbolt client (`thunderbolt.rs`): the
//! panel's status icon and the notices.

use std::rc::Rc;

use gtk4::prelude::*;
use tuna_shell_host::notifications::Urgency;

use crate::notify::NotifyUi;
use crate::thunderbolt::{open_panel, Show, Thunderbolt, ICON};

/// GNOME's system notification source (`messageTray.js` `getSystemSource`).
const SYSTEM_SOURCE: &str = "System";

/// Start the client; `indicator` is the panel's status icon.
pub fn start(notify: Rc<NotifyUi>, indicator: gtk4::Image) -> Rc<Thunderbolt> {
    Thunderbolt::start(Show {
        indicator: Box::new(move |icon| {
            if icon.is_some() && indicator.icon_name().as_deref() != icon {
                indicator.set_icon_name(icon);
            }
            indicator.set_visible(icon.is_some());
        }),
        // `Indicator._notify`: replaces the previous notice.
        notice: Box::new(move |previous, notice| {
            if let Some(previous) = previous {
                notify.remove_notification(previous);
            }
            // Activating the notification opens the Thunderbolt panel.
            let actions = [("default".to_owned(), String::new())];
            let id = notify.post_with_actions(
                SYSTEM_SOURCE,
                ICON,
                notice.title(),
                &notice.body(),
                &actions,
                Urgency::High,
                None,
            )?;
            notify.on_notification_action(id, "default", Rc::new(open_panel));
            Some(id)
        }),
    })
}
