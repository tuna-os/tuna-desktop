//! Publishes GNOME's background settings. The compositor draws the wallpaper,
//! and reads which from a file its shell keeps up to date.

use std::path::Path;
use std::rc::Rc;

use gio::prelude::*;
use tuna_background::{BackgroundMetadata, PictureSettings, Placement, Shading};
use tuna_shell_control::gsettings::settings;

use crate::workspace_names::WorkspaceNames;

/// Publishes now, and after every change. A workspace may have a picture of its own.
pub fn watch(names: Option<Rc<WorkspaceNames>>) {
    let all = Rc::new(
        [
            "org.gnome.desktop.background",
            "org.gnome.desktop.interface",
            "org.gnome.desktop.screensaver",
        ]
        .map(settings),
    );
    let publish = {
        let (all, names) = (all.clone(), names.clone());
        move || {
            let own = names.as_ref().and_then(|n| n.background());
            let Some(text) = describe(&all, own.as_deref()) else {
                return;
            };
            let dir =
                std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, Into::into);
            if let Err(e) = write(&dir, &text) {
                eprintln!("runa-tuna: the wallpaper was not published: {e}");
            }
        }
    };
    publish();
    if let Some(names) = names {
        names.connect_background_changed(publish.clone());
    }
    for s in all.iter().flatten() {
        let publish = publish.clone();
        s.connect_changed(None, move |_, _| publish());
    }
}

/// `None` without the settings, or with a placement this version doesn't know: the compositor
/// then keeps the wallpaper it has. `own` is the picture of the active workspace, which takes the
/// place of the desktop's unless there is to be none.
fn describe(
    [background, interface, screensaver]: &[Option<gio::Settings>; 3],
    own: Option<&str>,
) -> Option<String> {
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
    let mut lock = screensaver
        .as_ref()
        .map_or(Some(desktop), |s| picture(|key| text(s, key)))?;
    let dark = interface("color-scheme") == "prefer-dark";
    let desktop_uri = uri(|key| text(background, key).unwrap_or_default(), dark);
    let own = own.filter(|_| desktop.placement != Placement::None);
    let mut lock_uri = screensaver
        .as_ref()
        .and_then(|s| text(s, "picture-uri"))
        .map(|uri| local_picture_uri(&uri))
        .unwrap_or_default();
    // Without a picture of its own the lock screen has the desktop's, never a workspace's.
    if own.is_some() && lock_uri.is_empty() {
        lock_uri = local_picture_uri(&desktop_uri);
        if lock_uri.is_empty() {
            lock.placement = Placement::None;
        }
    }
    let uri = own.unwrap_or(&desktop_uri);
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

/// Only local files, in the escaped form the compositor decodes; else empty.
pub fn local_picture_uri(uri: &str) -> String {
    if !uri.starts_with("file://") {
        return String::new();
    }
    let path = gio::File::for_uri(uri).path().filter(|p| p.is_absolute());
    path.map_or(String::new(), |p| gio::File::for_path(p).uri().to_string())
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
    fn a_workspace_picture_takes_the_desktops_place_only() {
        const SCHEMAS: &str = r##"<schemalist><schema id="b" path="/b/">
            <key name="picture-options" type="s"><default>"zoom"</default></key>
            <key name="picture-uri" type="s"><default>"file:///desk.png"</default></key>
            <key name="picture-uri-dark" type="s"><default>""</default></key>
            <key name="color-shading-type" type="s"><default>"solid"</default></key>
            <key name="primary-color" type="s"><default>"#023c88"</default></key>
            <key name="secondary-color" type="s"><default>"#023c88"</default></key>
            </schema></schemalist>"##;
        let desktop = crate::test_settings::SettingsFixture::new(SCHEMAS).settings("b");
        let all = [Some(desktop.clone()), None, None];
        let lines = |own| -> Vec<String> {
            let text = describe(&all, own).unwrap();
            text.lines().map(str::to_owned).collect()
        };
        let own = Some("file:///own.png");
        assert_eq!(lines(None)[0], "file:///desk.png");
        let with = lines(own);
        assert_eq!(
            (&*with[0], &*with[3]),
            ("file:///own.png", "file:///desk.png")
        );
        desktop
            .set_string("picture-uri", "https://example.com/desk.png")
            .unwrap();
        let with = lines(own);
        assert_eq!((&*with[0], &*with[3]), ("file:///own.png", ""));
        let metadata: BackgroundMetadata = serde_json::from_str(&with[4]).unwrap();
        assert_eq!(metadata.lock.placement, Placement::None);
        assert_eq!(metadata.desktop.placement, Placement::Zoom);
        desktop.set_string("picture-options", "none").unwrap();
        assert_eq!(lines(own)[0], "");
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
