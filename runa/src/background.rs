//! Publishes GNOME's background settings. The compositor draws the wallpaper,
//! and reads which from a file its shell keeps up to date.

use std::path::Path;
use std::rc::Rc;

use gio::prelude::*;
use tuna_background::{BackgroundMetadata, PictureSettings, Placement, Shading};
use tuna_shell_control::gsettings::settings;

/// Publishes now, and after every change.
pub fn watch() {
    let all = Rc::new(
        [
            "org.gnome.desktop.background",
            "org.gnome.desktop.interface",
            "org.gnome.desktop.screensaver",
        ]
        .map(settings),
    );
    let publish = {
        let all = all.clone();
        move || {
            let Some(text) = describe(&all) else { return };
            let dir =
                std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, Into::into);
            if let Err(e) = write(&dir, &text) {
                eprintln!("runa-tuna: the wallpaper was not published: {e}");
            }
        }
    };
    publish();
    for s in all.iter().flatten() {
        let publish = publish.clone();
        s.connect_changed(None, move |_, _| publish());
    }
}

/// `None` without the settings, or with a placement this version doesn't know: the compositor
/// then keeps the wallpaper it has.
fn describe([background, interface, screensaver]: &[Option<gio::Settings>; 3]) -> Option<String> {
    let background = background.as_ref()?;
    let text = |s: &gio::Settings, key: &str| {
        let known = s
            .settings_schema()
            .is_some_and(|schema| schema.has_key(key));
        known.then(|| s.string(key).to_string())
    };
    let interface = |key| {
        interface
            .as_ref()
            .and_then(|s| text(s, key))
            .unwrap_or_default()
    };
    let desktop = picture(|key| text(background, key))?;
    let lock = screensaver
        .as_ref()
        .map_or(Some(desktop), |s| picture(|key| text(s, key)))?;
    let dark = interface("color-scheme") == "prefer-dark";
    let uri = uri(|key| text(background, key).unwrap_or_default(), dark);
    let lock_uri = screensaver
        .as_ref()
        .and_then(|s| text(s, "picture-uri"))
        .unwrap_or_default();
    // Only local files, in the escaped form the compositor decodes.
    let lock_uri = gio::File::for_uri(&lock_uri)
        .path()
        .map_or(String::new(), |p| gio::File::for_path(p).uri().to_string());
    let primary = text(background, "primary-color")?;
    let accent = accent(&interface("accent-color"));
    let metadata = BackgroundMetadata {
        version: 1,
        desktop,
        lock,
    };
    let metadata = serde_json::to_string(&metadata).ok()?;
    Some(format!(
        "{uri}\n{primary}\n{accent}\n{lock_uri}\n{metadata}\n"
    ))
}

/// The picture for the style in use, if there is to be one.
fn uri(get: impl Fn(&str) -> String, dark: bool) -> String {
    if get("picture-options") == "none" {
        return String::new();
    }
    let for_dark = if dark {
        get("picture-uri-dark")
    } else {
        String::new()
    };
    if for_dark.is_empty() {
        get("picture-uri")
    } else {
        for_dark
    }
}

fn picture(get: impl Fn(&str) -> Option<String>) -> Option<PictureSettings> {
    // A colour that can't be read is black, and the picture still shows.
    let color = |key| {
        let color = get(key).and_then(|c| u32::from_str_radix(c.strip_prefix('#')?, 16).ok());
        let [_, rgb @ ..] = color.unwrap_or(0).to_be_bytes();
        rgb
    };
    Some(PictureSettings {
        placement: Placement::from_key(&get("picture-options")?)?,
        shading: Shading::from_key(&get("color-shading-type")?)?,
        primary: color("primary-color"),
        secondary: color("secondary-color"),
    })
}

/// libadwaita's accent colours by their names in GNOME's settings.
pub fn accent(name: &str) -> &'static str {
    match name {
        "teal" => "#2190a4",
        "green" => "#3a944a",
        "yellow" => "#c88800",
        "orange" => "#ed5b00",
        "red" => "#e62d42",
        "pink" => "#d56199",
        "purple" => "#9141ac",
        "slate" => "#6f8396",
        _ => "#3584e4",
    }
}

/// The compositor never sees half a file.
fn write(dir: &Path, text: &str) -> std::io::Result<()> {
    let new = dir.join(".tuna-wallpaper.tmp");
    std::fs::write(&new, text)?;
    std::fs::rename(new, dir.join("tuna-wallpaper"))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn keys(options: &'static str) -> impl Fn(&str) -> String {
        move |key| match key {
            "picture-options" => options.into(),
            "picture-uri" => "file:///light.png".into(),
            "picture-uri-dark" => "file:///dark.png".into(),
            "color-shading-type" => "solid".into(),
            "primary-color" => "#023c88".into(),
            _ => "nonsense".into(),
        }
    }

    #[test]
    fn the_picture_follows_the_style() {
        assert_eq!(uri(keys("zoom"), false), "file:///light.png");
        assert_eq!(uri(keys("zoom"), true), "file:///dark.png");
        assert_eq!(uri(keys("none"), true), "");
    }

    #[test]
    fn a_bad_colour_is_black_and_a_bad_placement_nothing() {
        let found = picture(|key| Some(keys("zoom")(key))).unwrap();
        assert_eq!(
            (found.primary, found.secondary),
            ([0x02, 0x3c, 0x88], [0, 0, 0])
        );
        assert!(picture(|key| Some(keys("sideways")(key))).is_none());
    }
}
