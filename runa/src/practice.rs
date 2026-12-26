//! The windows a tour opens to practise on: a title, a sentence, and nothing to lose. The session
//! thread says which there are to be, and the thread that draws opens and closes them.

use std::cell::RefCell;

use adw::Page;
use adw::prelude::*;
use rune::{AppSpec, Titlebar, WindowHandle, WindowSpec};

use crate::layout_tour::PRACTICE_TEXT;

const SIZE: (f32, f32) = (480.0, 360.0);
/// Of libadwaita's header bar.
const TITLE_BAR: f32 = 47.0;

/// Those that are to be open. One that the user closed stays in here until the tour ends.
#[derive(Default)]
pub struct Practice {
    last: u64,
    all: Vec<(u64, String)>,
}

impl Practice {
    pub fn open(&mut self, title: String) {
        // Another one for each window: a later tour's must not be taken for one that is closing.
        self.last += 1;
        self.all.push((self.last, title));
    }

    pub fn close(&mut self) {
        self.all.clear();
    }

    pub fn all(&self) -> &[(u64, String)] {
        &self.all
    }
}

struct Paper(String);

impl App for Paper {
    fn view(&self, _: &ViewCx) -> Window<Self> {
        let text = Label::new(PRACTICE_TEXT).centered();
        let page = vbox(0.0).margin(12.0, 12.0).centered().expand().child(text);
        Window::new(Page::content(self.0.clone(), page))
    }
}

thread_local! {
    static OPEN: RefCell<Vec<(u64, WindowHandle)>> = const { RefCell::new(Vec::new()) };
}

/// Opens and closes windows until there are only these. On the thread that draws.
pub fn show(wanted: &[(u64, String)]) {
    OPEN.with_borrow_mut(|open| {
        open.retain(|(id, window)| {
            let stays = wanted.iter().any(|(w, _)| w == id);
            if !stays {
                window.close();
            }
            stays
        });
        for (id, title) in wanted {
            if !open.iter().any(|(o, _)| o == id) {
                open.push((*id, window(*id, title)));
            }
        }
    });
}

fn window(id: u64, title: &str) -> WindowHandle {
    let spec = AppSpec {
        families: adw::FONTS,
        // Its default is higher than the window.
        min_size: Some((360.0, 294.0)),
        ..AppSpec::without_init(title.to_owned(), SIZE, |s: &adw::Shell<Paper>, cx| {
            s.view(cx)
        })
    };
    let app = rune::App::new(spec).with_state(adw::Shell::new(Paper(title.to_owned())));
    let window = WindowSpec::from_app(format!("practice-{id}"), app)
        .app_id("org.tuna.Shell")
        .titlebar(Titlebar::new(TITLE_BAR).controls(false).own_frame(true));
    rune::open_window(window)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_two_windows_are_taken_for_one() {
        let mut practice = Practice::default();
        practice.open("Practice Window 1".into());
        practice.close();
        practice.open("Practice Window 1".into());
        assert_eq!(practice.all(), [(2, "Practice Window 1".to_owned())]);
    }

    #[test]
    fn it_says_what_it_is_for() {
        let paper = adw::Shell::new(Paper("Practice Window 1".into()));
        let mut ui = rune::Runtime::new(paper, |s, cx| s.view(cx), SIZE, rune::Env::new(true, 1.0));
        ui.frame(0.0);
        let read = ui.accessibility_json().to_string();
        for part in ["Practice Window 1", PRACTICE_TEXT, "Close"] {
            assert!(read.contains(part), "{part} is missing from {read}");
        }
    }
}
