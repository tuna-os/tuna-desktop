//! An app's icon, with something to show when its own comes out empty.

use std::cmp::Reverse;
use std::path::PathBuf;
use std::sync::Arc;

use rune::{ImageCache, Pixels};

/// What stands for an app that has no icon to show.
const GENERIC: &str = "application-x-executable";

/// The icon `name` of an app, a name in the icon theme or a file. Rune leaves text out of SVG
/// icons, so that one like mini.xterm's comes out transparent: it counts as missing. Then come
/// the hicolor PNG of the name, the icon without `mini.`, and the generic one. `load` reads a name
/// or a file, and the PNGs are looked for in `data_dirs`.
pub fn find(
    name: &str,
    load: impl Fn(&str) -> Option<Pixels>,
    sizes: &HicolorSizes,
) -> Option<Pixels> {
    let seen = |name: &str| load(name).filter(|p| p.rgba().chunks(4).any(|pixel| pixel[3] > 0));
    let themed = |name: &str| {
        seen(name).or_else(|| {
            let pngs = sizes.pngs(name);
            pngs.iter().find_map(|file| seen(file.to_str()?))
        })
    };
    let own = match name.starts_with('/') {
        true => seen(name),
        false => themed(name).or_else(|| themed(name.strip_prefix("mini.")?)),
    };
    own.or_else(|| themed(GENERIC))
}

/// The same picture with its smaller sizes made. An icon is loaded far bigger than the dock draws
/// it, and Rune shrinks bare pixels by sampling four of them: thin lines and corners break up.
pub fn with_mips(icon: Pixels) -> Pixels {
    let (width, height) = icon.size();
    let image = ImageCache::new(Arc::new(|| {})).rgba(width, height, icon.rgba());
    match image.wait() {
        Ok(_) => image.pixels().clone(),
        Err(_) => icon,
    }
}

/// The size folders of the hicolor theme in each data directory, listed once.
pub struct HicolorSizes(Vec<(u32, PathBuf)>);

impl HicolorSizes {
    pub fn scan(data_dirs: &[PathBuf]) -> Self {
        let mut folders = Vec::new();
        for data in data_dirs {
            let Ok(sizes) = std::fs::read_dir(data.join("icons/hicolor")) else {
                continue;
            };
            for size in sizes.flatten() {
                let folder = size.file_name();
                let Some((side, rest)) = folder.to_str().and_then(|f| f.split_once('x')) else {
                    continue;
                };
                let scale = rest.split_once('@').map_or("1", |(_, scale)| scale);
                let (Ok(side), Ok(scale)) = (side.parse::<u32>(), scale.parse::<u32>()) else {
                    continue;
                };
                folders.push((side.saturating_mul(scale), size.path()));
            }
        }
        Self(folders)
    }

    fn pngs(&self, name: &str) -> Vec<PathBuf> {
        let plain = [".png", ".svg", ".xpm"]
            .iter()
            .find_map(|e| name.strip_suffix(e));
        let file = format!("apps/{}.png", plain.unwrap_or(name));
        let mut found: Vec<_> = self
            .0
            .iter()
            .map(|(pixels, folder)| (*pixels, folder.join(&file)))
            .filter(|(_, png)| png.is_file())
            .collect();
        found.sort_by_key(|(pixels, _)| Reverse(*pixels));
        found.into_iter().map(|(_, png)| png).collect()
    }
}
