use adw::shell::{self, Look};
use tuna_auth_prompt::{Ask, Choice};
use tuna_shell_control::ClipKind;

use super::*;
use crate::clipboard::{self, Clipboard};
use crate::{a11y, clipboard_menu};

/// The lists with a bar on a screen this high, with GNOME's overlay scrolling and without it.
fn bars<T: 'static>(high: f32, surface: impl Fn() -> Surface<T>) -> [Vec<String>; 2] {
    [false, true].map(|scroll_bars| {
        shell::set_look(Look {
            scroll_bars,
            ..Look::default()
        });
        let mut surface = surface();
        surface.runtime.set_viewport((1280.0, high), 1.0);
        surface.settle();
        shell::set_look(Look::default());
        let all = surface.runtime.elements().into_iter();
        let thumbs = all.filter(|e| e.key.as_deref() == Some("thumb") && e.rect[3] > 0.0);
        let list = |path: &str| {
            let area = path
                .rsplit('/')
                .find_map(|k| k.strip_suffix("-scroll-area"));
            area.expect("a list").to_owned()
        };
        thumbs.map(|e| list(&e.path)).collect()
    })
}

fn only_without<T: 'static>(high: f32, lists: &[&str], surface: impl Fn() -> Surface<T>) {
    let [with, without] = bars(high, surface);
    assert_eq!(with, [""; 0], "with overlay scrolling");
    assert_eq!(without, lists);
}

fn people(n: usize) -> Session {
    let people = (0..n).map(|i| (format!("Ada {i}"), Icon::Missing));
    Session {
        dialog: Some(log_out()),
        ending: Some(Ending {
            people: people.collect(),
            ..Ending::default()
        }),
        ..session()
    }
}

#[test]
fn menus_have_lasting_bars_without_overlay_scrolling() {
    let notices = |n| {
        let notice = |id| Notice {
            id,
            app: format!("App {id}"),
            source: format!("app-{id}"),
            ..notice()
        };
        let s = Session {
            notices: (0..n).map(notice).collect(),
            ..session()
        };
        move || menu(panel::date_menu, s.clone())
    };
    only_without(489.0, &["notices"], notices(12));
    only_without(489.0, &[], notices(1));

    let quick = || menu(panel::system_menu, with_services());
    only_without(200.0, &["quick"], quick);
    only_without(800.0, &[], quick);

    let copies = || {
        let mut c = Clipboard::default();
        c.view.enabled = true;
        let all: Vec<_> = (0..40)
            .map(|i| clipboard::tests::item(i, ClipKind::Text, "words"))
            .collect();
        c.update(Some(all[0].clone()), all, true);
        let s = Session {
            clipboard: c.view.clone(),
            ..session()
        };
        menu(clipboard_menu::view, s)
    };
    only_without(489.0, &["clipboard-history"], copies);

    let access = || {
        let access = vec![crate::session::Access::Switch(false); 11];
        menu(
            a11y::menu,
            Session {
                access,
                ..session()
            },
        )
    };
    only_without(200.0, &["rows"], access);
    only_without(800.0, &[], access);
}

#[test]
fn windows_and_dialogs_have_lasting_bars_without_overlay_scrolling() {
    only_without(800.0, &["found"], programs::shortcuts);
    only_without(800.0, &["people"], || {
        over_the_screen(dialogs::dialog, people(8))
    });
    only_without(800.0, &[], || over_the_screen(dialogs::dialog, people(1)));
    only_without(800.0, &["busy"], || {
        let mut s = people(0);
        let dialog = s.dialog.as_mut().expect("a dialog");
        dialog.busy = vec![dialog.busy[0].clone(); 8];
        over_the_screen(dialogs::dialog, s)
    });
    only_without(800.0, &["files-list"], || {
        let (dialog, mut files) = crate::cloud_drives::tests::question();
        files.names = Same::new((0..40).map(|i| format!("file {i}.txt")).collect());
        let s = Session {
            dialog: Some(dialog),
            files: Some(files),
            ..session()
        };
        over_the_screen(dialogs::dialog, s)
    });
    only_without(800.0, &["apps"], || {
        let apps = (0..24).map(|i| (format!("app-{i}"), format!("App {i}")));
        prompt_dialog(asks(Prompt {
            fields: vec![],
            apps: apps.collect(),
            ..authentication(3)
        }))
    });
}

#[test]
fn the_lock_screen_has_lasting_bars_without_overlay_scrolling() {
    let choices = |n: usize| {
        let choice = |i: usize| Choice {
            key: i.to_string(),
            title: format!("Ada {i}"),
            subtitle: None,
        };
        let ask = Ask::Choices {
            prompt: "Select Identity".into(),
            choices: (0..n).map(choice).collect(),
        };
        move || {
            lock_screen(LockView {
                ask: Some(ask.clone()),
                ..asked()
            })
        }
    };
    // The step is too long for its place too.
    only_without(800.0, &["choices", "question"], choices(20));
    only_without(800.0, &[], choices(2));
}
