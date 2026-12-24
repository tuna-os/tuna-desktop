//! High Contrast in the session shell (P-A11Y-05, #351).
//!
//! gnome-shell 51 loads another stylesheet while
//! `org.gnome.desktop.a11y.interface high-contrast` is on (`js/ui/main.js`
//! `notify::high-contrast`, `_loadDefaultStylesheet`). Here the changes
//! sit in a provider of their own above style.css, empty while the key is
//! off, so the shell then looks exactly as without it.
use gtk4 as gtk;
use gtk4::prelude::*;

const KEY: &str = "high-contrast";
/// What High Contrast changes over style.css.
const RULES: &str = include_str!("high-contrast.css");
/// Above style.css (`APPLICATION`) and the shell's other providers
/// (`APPLICATION + 1`: the blur, the shortcuts overlay, the keyboard).
const PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 2;

/// Style `display` for High Contrast whenever `a11y`, the settings of
/// org.gnome.desktop.a11y.interface where installed, asks for it: now and
/// on every change.
pub fn install(display: &gtk::gdk::Display, a11y: Option<gio::Settings>) {
    let provider = gtk::CssProvider::new();
    gtk::style_context_add_provider_for_display(display, &provider, PRIORITY);
    follow(a11y, move |rules| provider.load_from_string(rules));
}

/// Hand `load` the rules `a11y` asks for, now and on every change: none
/// without the schema or its key.
fn follow(a11y: Option<gio::Settings>, load: impl Fn(&str) + 'static) {
    let Some(a11y) = a11y.filter(|a11y| {
        a11y.settings_schema()
            .is_some_and(|schema| schema.has_key(KEY))
    }) else {
        return load("");
    };
    let apply = move |a11y: &gio::Settings| load(if a11y.boolean(KEY) { RULES } else { "" });
    apply(&a11y);
    a11y.connect_changed(Some(KEY), move |a11y, _| apply(a11y));
    // Keep the live subscription for the shell process lifetime.
    std::mem::forget(a11y);
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_settings::{dispatch_until, SettingsFixture};
    use std::cell::RefCell;
    use std::rc::Rc;

    const SCHEMA: &str = "org.gnome.desktop.a11y.interface";

    fn gnome51() -> SettingsFixture {
        SettingsFixture::new(include_str!(
            "../../../tests/settings/gnome51-a11y-interface.gschema.xml"
        ))
    }

    /// Every stylesheet loaded so far.
    fn loads(a11y: Option<gio::Settings>) -> Rc<RefCell<Vec<String>>> {
        let loads = Rc::new(RefCell::new(Vec::new()));
        let seen = loads.clone();
        follow(a11y, move |rules| seen.borrow_mut().push(rules.to_owned()));
        loads
    }

    #[test]
    fn high_contrast_rules_follow_the_key_live() {
        let context = glib::MainContext::new();
        context
            .with_thread_default(|| {
                let settings = gnome51().settings(SCHEMA);
                let loads = loads(Some(settings.clone()));
                assert_eq!(*loads.borrow(), [""], "off by default");
                settings.set_boolean(KEY, true).unwrap();
                dispatch_until(&context, || loads.borrow().len() == 2);
                settings.set_boolean(KEY, false).unwrap();
                dispatch_until(&context, || loads.borrow().len() == 3);
                assert_eq!(*loads.borrow(), ["", RULES, ""]);
            })
            .unwrap();
    }

    #[test]
    fn high_contrast_rules_load_at_start_up() {
        let settings = gnome51().settings(SCHEMA);
        settings.set_boolean(KEY, true).unwrap();
        assert_eq!(*loads(Some(settings)).borrow(), [RULES]);
    }

    #[test]
    fn high_contrast_stays_off_without_the_schema_or_its_key() {
        assert_eq!(*loads(None).borrow(), [""]);
        let older = SettingsFixture::new(
            r#"<schemalist><schema id="org.gnome.desktop.a11y.interface" path="/org/gnome/desktop/a11y/interface/">
            <key name="show-status-shapes" type="b"><default>false</default></key>
            </schema></schemalist>"#,
        );
        assert_eq!(*loads(Some(older.settings(SCHEMA))).borrow(), [""]);
    }
}
