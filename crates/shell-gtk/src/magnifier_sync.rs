//! Screen magnifier Settings sync (#349).
//!
//! Mirrors `screen-magnifier-enabled` plus every
//! `org.gnome.desktop.a11y.magnifier` key gnome-shell 51.0's
//! `magnifier.js` reads into the session snapshot the compositor polls
//! (`tuna_magnifier::gsettings`, shared with the login screen), now and
//! on every change — the same publish pattern as `tuna-wallpaper`, and no
//! control-channel change. The magnifier key bindings (`gsd-media-keys`'
//! `magnifier`, `magnifier-zoom-in` and `magnifier-zoom-out`) write the
//! same keys through [`toggle`] and [`zoom`].

use gio::prelude::*;
use tuna_magnifier::gsettings::{
    has_key, APPLICATIONS_SCHEMA, MAGNIFIER_SCHEMA, TUNA_MAGNIFIER_SCHEMA,
};

/// Publish the magnifier snapshot now and on every key change, for the
/// shell process lifetime.
pub fn start_sync() {
    tuna_magnifier::gsettings::start_sync("tuna-shell-gtk");
}

/// `gsd-media-keys`' `magnifier` binding (`do_magnifier_action`):
/// flip `screen-magnifier-enabled`. The change handler above then
/// publishes the snapshot.
pub fn toggle() {
    let Some(apps) =
        crate::settings(APPLICATIONS_SCHEMA).filter(|s| has_key(s, "screen-magnifier-enabled"))
    else {
        return;
    };
    let enabled = apps.boolean("screen-magnifier-enabled");
    if let Err(error) = apps.set_boolean("screen-magnifier-enabled", !enabled) {
        eprintln!("tuna-shell-gtk: magnifier toggle: {error}");
    }
}

/// `gsd-media-keys`' `magnifier-zoom-in` / `-out` bindings
/// (`do_magnifier_zoom_action`): one step, rounded; a step past the
/// schema range is refused, as GSettings refuses it in GNOME.
pub fn zoom(zoom_in: bool) {
    let Some(mag) = crate::settings(MAGNIFIER_SCHEMA).filter(|s| has_key(s, "mag-factor")) else {
        return;
    };
    let Some(next) = tuna_magnifier::zoom_step(mag.double("mag-factor"), zoom_in) else {
        return;
    };
    if let Err(error) = mag.set_double("mag-factor", next) {
        eprintln!("tuna-shell-gtk: magnifier zoom: {error}");
    }
}

/// Ahead of GNOME (#1727, gnome-shell!4353): the compositor zooms on
/// Super+Shift+scroll and asks, through
/// [`tuna_magnifier::save_zoom_request`]'s file, for the new factor to be
/// stored in `mag-factor`, so GNOME Settings and the snapshot follow
/// (the reverse of the snapshot file; no control-channel change). Only
/// while `org.tuna.shell.magnifier scroll-zoom` is on; a request left
/// over from before the shell started is not replayed.
pub fn start_zoom_requests() {
    let Some(path) = tuna_magnifier::zoom_request_path() else {
        return;
    };
    let Some(mag) = crate::settings(MAGNIFIER_SCHEMA).filter(|s| has_key(s, "mag-factor")) else {
        return;
    };
    let Some(tuna) = crate::settings(TUNA_MAGNIFIER_SCHEMA).filter(|s| has_key(s, "scroll-zoom"))
    else {
        return;
    };
    let file = gio::File::for_path(&path);
    let monitor = match file.monitor_file(
        gio::FileMonitorFlags::WATCH_MOVES,
        None::<&gio::Cancellable>,
    ) {
        Ok(monitor) => monitor,
        Err(error) => {
            eprintln!("tuna-shell-gtk: magnifier zoom requests: {error}");
            return;
        }
    };
    let stale = std::cell::Cell::new(tuna_magnifier::load_zoom_request());
    monitor.connect_changed(move |_, _, _, _| {
        let Some(request) = tuna_magnifier::load_zoom_request() else {
            return;
        };
        if stale.get() == Some(request) || !tuna.boolean("scroll-zoom") {
            return;
        }
        stale.set(None);
        if let Some(factor) = stored_factor(mag.double("mag-factor"), request.mag_factor) {
            if let Err(error) = mag.set_double("mag-factor", factor) {
                eprintln!("tuna-shell-gtk: magnifier zoom request: {error}");
            }
        }
    });
    // The monitor (and the settings its handler holds) live for the
    // shell process.
    std::mem::forget(monitor);
}

/// The factor to store for a request, rounded and in the schema range,
/// or `None` when `mag-factor` already holds it.
pub fn stored_factor(current: f64, requested: f64) -> Option<f64> {
    if !requested.is_finite() {
        return None;
    }
    let factor = ((requested * 100.0).round() / 100.0).clamp(
        tuna_magnifier::MIN_MAG_FACTOR,
        tuna_magnifier::MAX_MAG_FACTOR,
    );
    ((factor - current).abs() >= 0.005).then_some(factor)
}

#[cfg(test)]
mod tests {
    use super::stored_factor;

    #[test]
    fn requests_are_rounded_clamped_and_not_repeated() {
        assert_eq!(stored_factor(2.0, 2.8477), Some(2.85));
        assert_eq!(stored_factor(2.85, 2.8477), None);
        assert_eq!(stored_factor(2.0, 99.0), Some(32.0));
        assert_eq!(stored_factor(2.0, f64::NAN), None);
    }
}
