//! The shell's live copy of GNOME's motion policy
//! ([`tuna_shell_control::MotionPolicy`]), shared with the compositor
//! through `InputSettings` and read by the shell's own animations.
use std::cell::Cell;

use gtk4 as gtk;
use tuna_shell_control::MotionPolicy;

/// How long the quick-settings panel takes to dim under a toggle menu
/// (style.css's transitions, `quickSettings.js` `_setDimmed`).
const QS_DIM_MS: f64 = 400.0;

thread_local! {
    static CURRENT: Cell<Option<MotionPolicy>> = const { Cell::new(None) };
    static TIMING: std::cell::OnceCell<gtk::CssProvider> = const { std::cell::OnceCell::new() };
}

/// GTK knows nothing of GNOME's slow-down factor: the durations of the
/// CSS transitions that follow it, stretched.
fn timing_css(policy: MotionPolicy) -> String {
    format!(
        ".tuna-qs .qs-dimmable, popover.tuna-qs > contents {{ transition-duration: {:.0}ms; }}",
        policy.adjust_ms(QS_DIM_MS)
    )
}

/// The policy most recently derived from GNOME's settings.
pub fn current() -> MotionPolicy {
    CURRENT.with(Cell::get).unwrap_or_default()
}

/// Install a freshly derived policy; GTK's own transitions follow it.
/// GTK has no fade-only mode, so its transitions run only at full motion
/// (they slide as often as they fade).
pub fn set(policy: MotionPolicy) {
    let previous = CURRENT.with(|c| c.replace(Some(policy)));
    // Read by D-ANIMATIONS-SOFTWARE: what the shell itself animates by.
    if previous.map(|p| p.level) != Some(policy.level) {
        eprintln!("tuna-shell-gtk: motion={}", policy.level.as_str());
    }
    if let Some(gtk_settings) = gtk::Settings::default() {
        if gtk_settings.is_gtk_enable_animations() != policy.allows_motion() {
            gtk_settings.set_gtk_enable_animations(policy.allows_motion());
        }
    }
    if let Some(display) = gtk::gdk::Display::default() {
        TIMING.with(|timing| {
            timing
                .get_or_init(|| {
                    let provider = gtk::CssProvider::new();
                    // Over style.css, which holds the unslowed duration.
                    gtk::style_context_add_provider_for_display(
                        &display,
                        &provider,
                        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
                    );
                    provider
                })
                .load_from_string(&timing_css(policy));
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tuna_shell_control::gsettings::derive_motion;

    #[test]
    fn css_transitions_follow_the_slow_down_factor() {
        let css = |factor| timing_css(derive_motion(Some(true), None, factor));
        assert!(css(None).contains("transition-duration: 400ms;"));
        assert!(css(Some("2.5")).contains("transition-duration: 1000ms;"));
        // style.css's unslowed transitions are the ones overridden.
        let style = include_str!("style.css");
        for rule in ["popover.tuna-qs > contents {", ".tuna-qs .qs-dimmable {"] {
            let body = style.split_once(&format!("\n{rule}")).unwrap().1;
            let body = body.split_once('}').unwrap().0;
            assert!(body.contains("400ms cubic-bezier"), "{rule}");
        }
    }

    #[test]
    fn the_current_policy_updates_live() {
        assert_eq!(current(), MotionPolicy::default());
        let reduced = derive_motion(Some(true), Some("reduce"), Some("3"));
        CURRENT.with(|c| c.set(Some(reduced)));
        assert_eq!(current(), reduced);
        assert!(!current().allows_motion() && current().allows_fades());
        CURRENT.with(|c| c.set(None));
        assert!(current().allows_motion());
    }
}
