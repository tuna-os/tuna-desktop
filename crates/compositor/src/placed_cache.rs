use std::hash::{Hash, Hasher};
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use tuna_background::Placement;
use tuna_wallpaper::background::{Geometry, PlacedImage};

const FORMAT_VERSION: u32 = 1;
const BUDGET_BYTES: u64 = 192 * 1024 * 1024;
const PREFIX: &str = "placed-";

pub(crate) fn root() -> Option<PathBuf> {
    if cfg!(test) {
        return None;
    }
    let base = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|home| PathBuf::from(home).join(".cache")))?;
    Some(base.join("tuna/wallpaper"))
}

pub(crate) fn path(
    root: &Path,
    source: &impl Hash,
    placement: Placement,
    geometry: Geometry,
) -> PathBuf {
    let mut hash = std::collections::hash_map::DefaultHasher::new();
    FORMAT_VERSION.hash(&mut hash);
    source.hash(&mut hash);
    placement.hash(&mut hash);
    geometry.hash(&mut hash);
    root.join(format!("{PREFIX}{:016x}.rgba", hash.finish()))
}

pub(crate) fn load(path: &Path, geometry: Geometry) -> Option<PlacedImage> {
    let mut file = std::fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let expected = u64::from(geometry.physical[0]) * u64::from(geometry.physical[1]) * 4;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() != expected {
        return None;
    }
    let mut bytes = Vec::with_capacity(expected as usize);
    file.by_ref()
        .take(expected + 1)
        .read_to_end(&mut bytes)
        .ok()?;
    let placed = PlacedImage::from_rgba8(geometry.physical, &bytes)?;
    let _ = file.set_modified(std::time::SystemTime::now());
    Some(placed)
}

pub(crate) fn store(path: &Path, placed: &PlacedImage) {
    let Some(directory) = path.parent() else {
        return;
    };
    let temporary = path.with_extension("tmp");
    if std::fs::create_dir_all(directory).is_ok()
        && std::fs::write(&temporary, placed.to_rgba8()).is_ok()
        && std::fs::rename(&temporary, path).is_ok()
    {
        prune(directory, BUDGET_BYTES);
    } else {
        let _ = std::fs::remove_file(&temporary);
    }
}

fn prune(directory: &Path, budget: u64) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut files: Vec<_> = entries
        .flatten()
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(PREFIX))
        .filter_map(|entry| {
            let metadata = entry.metadata().ok()?;
            Some((metadata.modified().ok()?, metadata.len(), entry.path()))
        })
        .collect();
    files.sort_by_key(|file| std::cmp::Reverse(file.0));
    let mut kept = 0;
    for (index, (_, length, path)) in files.into_iter().enumerate() {
        kept += length;
        if index > 0 && kept > budget {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn geometry(width: u32, height: u32) -> Geometry {
        Geometry {
            physical: [width, height],
            origin: [0, 0],
            desktop: [0, 0, width as i32, height as i32],
            scale_bits: 1.0f64.to_bits(),
        }
    }

    fn placed(width: u32, height: u32, shade: u8) -> PlacedImage {
        let alpha = 1.0;
        PlacedImage {
            physical: [width, height],
            pixels: (0..width * height)
                .map(|i| [f64::from(shade) + f64::from(i % 7), 40.0, 90.0, alpha])
                .collect(),
        }
    }

    #[test]
    fn key_changes_with_source_placement_and_geometry() {
        let root = Path::new("/c");
        let base = path(root, &"a", Placement::Zoom, geometry(4, 4));
        assert_eq!(base, path(root, &"a", Placement::Zoom, geometry(4, 4)));
        assert_ne!(base, path(root, &"b", Placement::Zoom, geometry(4, 4)));
        assert_ne!(base, path(root, &"a", Placement::Spanned, geometry(4, 4)));
        assert_ne!(base, path(root, &"a", Placement::Zoom, geometry(4, 5)));
    }

    #[test]
    fn stored_image_loads_back_within_one_level() {
        let directory = tempfile::tempdir().unwrap();
        let file = path(directory.path(), &"a", Placement::Zoom, geometry(8, 6));
        let original = placed(8, 6, 100);
        store(&file, &original);
        let loaded = load(&file, geometry(8, 6)).unwrap();
        for (a, b) in original.pixels.iter().zip(&loaded.pixels) {
            for channel in 0..4 {
                assert!((a[channel] - b[channel]).abs() <= 0.51);
            }
        }
    }

    #[test]
    fn wrong_size_file_is_a_miss() {
        let directory = tempfile::tempdir().unwrap();
        let file = path(directory.path(), &"a", Placement::Zoom, geometry(8, 6));
        store(&file, &placed(8, 6, 1));
        assert!(load(&file, geometry(8, 7)).is_none());
        std::fs::write(&file, b"short").unwrap();
        assert!(load(&file, geometry(8, 6)).is_none());
    }

    #[test]
    fn prune_keeps_the_newest_within_budget_and_ignores_other_files() {
        let directory = tempfile::tempdir().unwrap();
        for (name, age) in [("placed-old", 30), ("placed-mid", 20), ("placed-new", 10)] {
            let file = directory.path().join(name);
            std::fs::write(&file, vec![0u8; 100]).unwrap();
            let time = std::time::SystemTime::now() - std::time::Duration::from_secs(age);
            std::fs::File::options()
                .write(true)
                .open(&file)
                .unwrap()
                .set_modified(time)
                .unwrap();
        }
        std::fs::write(directory.path().join("static-1.argb"), vec![0u8; 500]).unwrap();
        prune(directory.path(), 250);
        assert!(directory.path().join("placed-new").exists());
        assert!(directory.path().join("placed-mid").exists());
        assert!(!directory.path().join("placed-old").exists());
        assert!(directory.path().join("static-1.argb").exists());
    }

    #[test]
    fn newest_entry_survives_a_budget_smaller_than_itself() {
        let directory = tempfile::tempdir().unwrap();
        std::fs::write(directory.path().join("placed-only"), vec![0u8; 100]).unwrap();
        prune(directory.path(), 10);
        assert!(directory.path().join("placed-only").exists());
    }
}
