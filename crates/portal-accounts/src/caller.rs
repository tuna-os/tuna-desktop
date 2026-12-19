//! Who is calling: the way xdg-desktop-portal does it, from the
//! `.flatpak-info` at the root of the caller's mount namespace.

use std::fs::File;
use std::io::Read;
use std::path::Path;

const MAX_INFO: u64 = 1024 * 1024;

/// A caller the portal has identified.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Caller {
    /// A Flatpak app, by its application id.
    Flatpak(String),
    /// A process outside any sandbox. It has the host's own authority, so
    /// no consent is asked, but nothing is stored for it either.
    Host,
}

/// The `[Application] name=` of a `.flatpak-info` file.
pub fn parse_flatpak_info(text: &str) -> Option<String> {
    let mut in_application = false;
    for line in text.lines() {
        let line = line.trim();
        if let Some(group) = line.strip_prefix('[').and_then(|l| l.strip_suffix(']')) {
            in_application = group == "Application";
        } else if in_application {
            if let Some(("name", value)) = line.split_once('=') {
                let id = value.trim();
                return is_app_id(id).then(|| id.to_owned());
            }
        }
    }
    None
}

fn is_app_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= 255
        && id.contains('.')
        && id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '.' || c == '_' || c == '-')
}

/// Identify the process `pid`. A sandbox whose `.flatpak-info` exists but
/// is unreadable or malformed is an error, never `Host`.
pub fn identify(proc_root: &Path, pid: u32) -> Result<Caller, String> {
    let path = proc_root.join(pid.to_string()).join("root/.flatpak-info");
    let file = match File::open(&path) {
        Ok(file) => file,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(Caller::Host),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let mut text = String::new();
    file.take(MAX_INFO)
        .read_to_string(&mut text)
        .map_err(|e| format!("cannot read {}: {e}", path.display()))?;
    parse_flatpak_info(&text)
        .map(Caller::Flatpak)
        .ok_or_else(|| format!("{} names no application", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_the_application_name() {
        let info = "[Context]\nname=not.this\n[Application]\nname=org.example.Letters\nruntime=x\n";
        assert_eq!(
            parse_flatpak_info(info).as_deref(),
            Some("org.example.Letters")
        );
    }

    #[test]
    fn rejects_a_malformed_name() {
        assert_eq!(parse_flatpak_info("[Application]\nname=a/b\n"), None);
        assert_eq!(parse_flatpak_info("[Application]\nname=\n"), None);
        assert_eq!(parse_flatpak_info("[Instance]\nname=a.b\n"), None);
    }

    #[test]
    fn identifies_sandbox_and_host() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir =
            std::env::temp_dir().join(format!("tuna-portal-caller-{}-{nanos}", std::process::id()));
        let root = dir.join("7/root");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::create_dir_all(dir.join("8/root")).unwrap();
        std::fs::write(
            root.join(".flatpak-info"),
            "[Application]\nname=org.example.A\n",
        )
        .unwrap();
        assert_eq!(
            identify(&dir, 7),
            Ok(Caller::Flatpak("org.example.A".into()))
        );
        assert_eq!(identify(&dir, 8), Ok(Caller::Host));
        std::fs::write(root.join(".flatpak-info"), "garbage").unwrap();
        assert!(identify(&dir, 7).is_err());
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
