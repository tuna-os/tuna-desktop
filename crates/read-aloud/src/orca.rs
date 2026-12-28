use std::fs;
use std::path::Path;

pub fn should_defer(screen_reader_enabled: bool, orca_running: bool) -> bool {
    screen_reader_enabled || orca_running
}

pub fn orca_running_in(proc_dir: &Path) -> bool {
    let Ok(entries) = fs::read_dir(proc_dir) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        name.to_string_lossy().bytes().all(|b| b.is_ascii_digit())
            && fs::read_to_string(entry.path().join("comm"))
                .is_ok_and(|comm| comm.trim() == "orca")
    })
}

pub fn orca_running() -> bool {
    orca_running_in(Path::new("/proc"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn either_the_setting_or_a_running_orca_defers() {
        assert!(should_defer(true, false));
        assert!(should_defer(false, true));
        assert!(!should_defer(false, false));
    }

    #[test]
    fn a_process_called_orca_is_found_and_others_are_not() {
        let dir = std::env::temp_dir().join(format!("tuna-orca-{}", std::process::id()));
        for (pid, comm) in [("101", "bash"), ("102", "orca")] {
            fs::create_dir_all(dir.join(pid)).unwrap();
            fs::write(dir.join(pid).join("comm"), format!("{comm}\n")).unwrap();
        }
        assert!(orca_running_in(&dir));
        fs::write(dir.join("102").join("comm"), "orcad\n").unwrap();
        assert!(!orca_running_in(&dir));
        fs::remove_dir_all(&dir).unwrap();
    }
}
