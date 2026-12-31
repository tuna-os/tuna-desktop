//! Camera discovery, GStreamer pipeline and bubble placement/drag math for
//! the recording webcam bubble, shared with Runa without GTK.

use std::ffi::OsString;
use std::path::{Path, PathBuf};

/// The bubble's side on screen, in logical pixels.
pub const SIZE: i32 = 240;
/// The side of the frames read, enough for a scale factor of 2.
pub const FRAME: usize = 480;
/// The gap to the recorded area's bottom and right edges.
pub const MARGIN: i32 = 24;

/// One `(device, name)` for each camera of `(device, name, index)` nodes,
/// plugged in ones first. A camera's other nodes have higher indexes, or
/// repeat its name, as an infrared sensor does.
pub fn distinct(mut nodes: Vec<(String, String, u32)>) -> Vec<(String, String)> {
    nodes.retain(|node| node.2 == 0);
    nodes.sort_by_key(|(path, name, _)| (name.contains("Integrated"), path.len(), path.clone()));
    let mut cameras: Vec<(String, String)> = Vec::new();
    for (path, name, _) in nodes {
        // Sysfs repeats the name, cut short, after a colon.
        let name = name.trim().split(':').next().unwrap_or_default().to_owned();
        if !cameras.iter().any(|camera| camera.1 == name) {
            cameras.push((path, name));
        }
    }
    cameras
}

/// The cameras plugged in under `sysfs` (normally `/sys/class/video4linux`), as `(device, name)`.
pub fn cameras_in(sysfs: &Path) -> Vec<(String, String)> {
    let Ok(entries) = std::fs::read_dir(sysfs) else {
        return Vec::new();
    };
    distinct(
        entries
            .filter_map(|entry| {
                let entry = entry.ok()?;
                let read = |file: &str| std::fs::read_to_string(entry.path().join(file)).ok();
                let index = read("index")?.trim().parse().ok()?;
                let path = format!("/dev/{}", entry.file_name().to_str()?);
                Some((path, read("name")?, index))
            })
            .collect(),
    )
}

/// Where cameras are looked for: `TUNA_VIDEO4LINUX` stands in for sysfs in
/// test sessions, which have no camera.
fn sysfs(instead: Option<OsString>) -> PathBuf {
    instead
        .filter(|dir| !dir.is_empty())
        .map_or_else(|| "/sys/class/video4linux".into(), PathBuf::from)
}

/// The cameras plugged in, as `(device, name)`.
pub fn cameras() -> Vec<(String, String)> {
    cameras_in(&sysfs(std::env::var_os("TUNA_VIDEO4LINUX")))
}

/// The device of the camera called `wanted`, else of the first.
pub fn device(cameras: &[(String, String)], wanted: &str) -> Option<String> {
    let named = cameras.iter().find(|camera| camera.1 == wanted);
    named
        .or_else(|| cameras.first())
        .map(|camera| camera.0.clone())
}

pub fn pipeline(device: &str) -> Vec<String> {
    let device = format!("device={device}");
    let frames =
        format!("video/x-raw,format=RGBA,width={FRAME},height={FRAME},pixel-aspect-ratio=1/1");
    [
        "-q",
        "v4l2src",
        &device,
        "!",
        "decodebin",
        "!",
        "videorate",
        "drop-only=true",
        "!",
        "video/x-raw,framerate=[1/1,30/1]",
        "!",
        "videoconvert",
        "!",
        "aspectratiocrop",
        "aspect-ratio=1/1",
        "!",
        "videoscale",
        "!",
        &frames,
        "!",
        "fdsink",
        "fd=1",
    ]
    .map(str::to_owned)
    .into()
}

/// The top left corner, within its monitor, of a bubble in the bottom right
/// of `area`, both in global logical pixels.
pub fn corner(area: (i32, i32, i32, i32), monitor: (i32, i32)) -> (i32, i32) {
    let (x, y, width, height) = area;
    (
        (x + width - SIZE - MARGIN - monitor.0).max(0),
        (y + height - SIZE - MARGIN - monitor.1).max(0),
    )
}

/// Where a bubble that started at `from` and was dragged by `by` now is,
/// kept within a monitor of size `within`.
pub fn dragged(from: (i32, i32), by: (f64, f64), within: (i32, i32)) -> (i32, i32) {
    let along = |from: i32, by: f64, within: i32| {
        (from + by.round() as i32).clamp(0, (within - SIZE).max(0))
    };
    (along(from.0, by.0, within.0), along(from.1, by.1, within.1))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plugged_in_cameras_come_first_once_each() {
        let node = |path: &str, name: &str, index| (path.to_owned(), name.to_owned(), index);
        let cameras = distinct(vec![
            node("/dev/video0", "Integrated RGB Camera: Integrat", 0),
            node("/dev/video2", "Integrated RGB Camera: Integrat", 0),
            node("/dev/video5", "Insta360 Link 2C: Insta360 Link", 1),
            node("/dev/video4", "Insta360 Link 2C: Insta360 Link", 0),
        ]);
        assert_eq!(
            cameras,
            [
                ("/dev/video4".to_owned(), "Insta360 Link 2C".to_owned()),
                ("/dev/video0".to_owned(), "Integrated RGB Camera".to_owned()),
            ]
        );
        assert_eq!(
            device(&cameras, "Integrated RGB Camera"),
            Some("/dev/video0".into())
        );
        assert_eq!(device(&cameras, "Unplugged"), Some("/dev/video4".into()));
        assert_eq!(device(&[], ""), None);
    }

    #[test]
    fn a_drag_moves_from_where_it_began_and_stays_on_the_monitor() {
        let screen = (1920, 1200);
        assert_eq!(dragged((100, 100), (50.4, -20.0), screen), (150, 80));
        assert_eq!(dragged((100, 100), (-500.0, 5000.0), screen), (0, 960));
    }

    #[test]
    fn the_bubble_sits_in_the_recorded_areas_corner() {
        assert_eq!(corner((0, 0, 1920, 1200), (0, 0)), (1656, 936));
        assert_eq!(corner((1920, 0, 800, 600), (1920, 0)), (536, 336));
        assert_eq!(corner((0, 0, 100, 100), (0, 0)), (0, 0));
    }

    #[test]
    fn a_test_session_can_name_another_camera_directory() {
        let real = PathBuf::from("/sys/class/video4linux");
        assert_eq!(sysfs(None), real);
        assert_eq!(sysfs(Some(OsString::new())), real);
        assert_eq!(sysfs(Some("/tmp/fake".into())), PathBuf::from("/tmp/fake"));
    }

    #[test]
    fn sysfs_cameras_read_index_zero_nodes() {
        let dir = tempfile::tempdir().unwrap();
        let cam0 = dir.path().join("video0");
        let cam1 = dir.path().join("video1");
        std::fs::create_dir_all(&cam0).unwrap();
        std::fs::create_dir_all(&cam1).unwrap();
        std::fs::write(cam0.join("index"), "0\n").unwrap();
        std::fs::write(cam0.join("name"), "USB Camera: USB Camera\n").unwrap();
        std::fs::write(cam1.join("index"), "1\n").unwrap();
        std::fs::write(cam1.join("name"), "USB Camera: USB Camera\n").unwrap();
        assert_eq!(
            cameras_in(dir.path()),
            [("/dev/video0".to_owned(), "USB Camera".to_owned())]
        );
    }
}
