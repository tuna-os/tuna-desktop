//! The windows a tour opens to practise on: a title, a sentence, and nothing to lose. The session
//! thread says which there are to be, and the thread that draws opens and closes them.

use std::cell::RefCell;

use adw::prelude::*;
use adw::{ButtonLayout, Page, Preferences};
use gio::prelude::SettingsExt;
use rune::{AppSpec, Titlebar, WindowHandle, WindowSpec};
use tuna_shell_control::gsettings::settings;

use crate::layout_tour::PRACTICE_TEXT;

const SIZE: (f32, f32) = (480.0, 360.0);
/// libadwaita's default is higher than the window.
const MIN_SIZE: (f32, f32) = (360.0, 294.0);
/// Mosaic's, so that a screen is soon full and one does not fit.
const MOSAIC_MIN_SIZE: (f32, f32) = SIZE;
/// Of libadwaita's header bar.
const TITLE_BAR: f32 = 47.0;

/// Those that are to be open. One that the user closed stays in here until the tour ends.
#[derive(Default)]
pub struct Practice {
    last: u64,
    all: Vec<Sheet>,
}

/// One practice window.
#[derive(Clone, Debug, PartialEq)]
pub struct Sheet {
    pub id: u64,
    pub title: String,
    pub min_size: (f32, f32),
}

impl Practice {
    pub fn open(&mut self, title: String, mosaic: bool) {
        // Another one for each window: a later tour's must not be taken for one that is closing.
        self.last += 1;
        self.all.push(Sheet {
            id: self.last,
            title,
            min_size: if mosaic { MOSAIC_MIN_SIZE } else { MIN_SIZE },
        });
    }

    pub fn close(&mut self) {
        self.all.clear();
    }

    pub fn all(&self) -> &[Sheet] {
        &self.all
    }
}

struct Paper {
    title: String,
    buttons: ButtonLayout,
}

impl App for Paper {
    /// Dark in every style, as the shell is.
    fn preferences(&self, system: Preferences) -> Preferences {
        Preferences {
            dark: true,
            buttons: self.buttons,
            ..system
        }
    }

    fn view(&self, _: &ViewCx) -> Window<Self> {
        let text = Label::new(PRACTICE_TEXT).centered();
        let page = vbox(0.0).margin(12.0, 12.0).centered().expand().child(text);
        Window::new(Page::content(self.title.clone(), page))
    }
}

thread_local! {
    static OPEN: RefCell<Vec<(u64, WindowHandle)>> = const { RefCell::new(Vec::new()) };
}

/// Opens and closes windows until there are only these. On the thread that draws.
pub fn show(wanted: &[Sheet]) {
    OPEN.with_borrow_mut(|open| {
        open.retain(|(id, window)| {
            let stays = wanted.iter().any(|w| w.id == *id);
            if !stays {
                window.close();
            }
            stays
        });
        for sheet in wanted {
            if !open.iter().any(|(o, _)| *o == sheet.id) {
                open.push((sheet.id, window(sheet)));
            }
        }
    });
}

/// The window buttons that the user wants.
fn buttons() -> ButtonLayout {
    settings("org.gnome.desktop.wm.preferences").map_or_else(ButtonLayout::default, |s| {
        ButtonLayout::parse(&s.string("button-layout"))
    })
}

fn window(sheet: &Sheet) -> WindowHandle {
    let Sheet {
        id,
        title,
        min_size,
    } = sheet;
    let spec = AppSpec {
        families: adw::FONTS,
        min_size: Some(*min_size),
        ..AppSpec::without_init(title.clone(), SIZE, |s: &adw::Shell<Paper>, cx| s.view(cx))
    };
    let paper = Paper {
        title: title.clone(),
        buttons: buttons(),
    };
    let app = rune::App::new(spec).with_state(adw::Shell::new(paper));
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
        practice.open("Practice Window 1".into(), false);
        practice.close();
        practice.open("Practice Window 1".into(), false);
        let [only] = practice.all() else {
            panic!("{:?}", practice.all());
        };
        assert_eq!((only.id, &*only.title), (2, "Practice Window 1"));
    }

    fn paper(buttons: &str) -> Paper {
        Paper {
            title: "Practice Window 1".into(),
            buttons: ButtonLayout::parse(buttons),
        }
    }

    fn read(paper: Paper) -> String {
        let app = adw::Shell::new(paper);
        let mut ui = rune::Runtime::new(app, |s, cx| s.view(cx), SIZE, rune::Env::new(true, 1.0));
        ui.frame(0.0);
        ui.accessibility_json().to_string()
    }

    #[test]
    fn it_says_what_it_is_for() {
        let read = read(paper("appmenu:close"));
        for part in ["Practice Window 1", PRACTICE_TEXT, "Close"] {
            assert!(read.contains(part), "{part} is missing from {read}");
        }
        assert!(!read.contains("Minimize"), "{read}");
    }

    #[test]
    fn it_has_the_buttons_the_user_wants() {
        let read = read(paper(":minimize,maximize,close"));
        for part in ["Minimize", "Maximize", "Close"] {
            assert!(read.contains(part), "{part} is missing from {read}");
        }
    }

    #[test]
    fn it_is_dark_in_the_light_style() {
        let system = Preferences {
            dark: false,
            high_contrast: true,
            accent: adw::Accent::Blue.color(),
            text_scale: 1.0,
            reduced_motion: false,
            buttons: ButtonLayout::default(),
        };
        let own = paper("appmenu:close").preferences(system);
        assert!(own.dark && own.high_contrast);
    }
}
