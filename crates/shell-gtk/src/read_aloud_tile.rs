use gio::prelude::*;
use gtk::prelude::*;
use gtk4 as gtk;
use tuna_read_aloud::settings::{self, QUICK_SETTINGS_TOGGLE, RATE, READ_NOTIFICATIONS};

use crate::services::Tile;

pub const ICON: &str = "audio-speakers-symbolic";
pub const TITLE: &str = "Read Aloud";

fn rate_subtitle(rate: f64) -> String {
    format!("{rate:.2}\u{d7}")
}

pub fn wire(tile: Tile, slower: &gtk::Button, faster: &gtk::Button) {
    tile.present(false);
    let Some(speech) = settings::open() else {
        return;
    };
    let sync = {
        let (tile, speech) = (tile.clone(), speech.clone());
        move || {
            tile.present(speech.boolean(QUICK_SETTINGS_TOGGLE));
            tile.show_state(
                speech.boolean(READ_NOTIFICATIONS),
                Some(&rate_subtitle(speech.double(RATE))),
            );
        }
    };
    sync();
    speech.connect_changed(None, move |_, _| sync());
    let target = speech.clone();
    tile.on_user_toggle(move |on| {
        let _ = target.set_boolean(READ_NOTIFICATIONS, on);
    });
    for (button, faster_step) in [(slower, false), (faster, true)] {
        let speech = speech.clone();
        button.connect_clicked(move |_| {
            let stepped = settings::stepped_rate(speech.double(RATE), faster_step);
            let _ = speech.set_double(RATE, stepped);
        });
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn subtitle_shows_the_rate_as_a_multiplier() {
        assert_eq!(rate_subtitle(1.0), "1.00\u{d7}");
        assert_eq!(rate_subtitle(1.25), "1.25\u{d7}");
    }
}
