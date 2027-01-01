//! Inside a Flatpak, on a computer that may be any GNOME one: the app only
//! saves a list there. It runs no program of the computer's; it reads what it
//! needs from the folders the sandbox is given, read-only
//! (`packaging/flatpak`).

use std::path::{Path, PathBuf};

use tuna_transfer_list::App;

/// Where the computer's own `/usr` appears in the sandbox.
const HOST_USR: &str = "/run/host/usr";

pub fn sandboxed() -> bool {
    Path::new("/.flatpak-info").exists()
}

/// `path` below `/usr`, on the computer itself.
pub fn host_usr(path: &str) -> PathBuf {
    let root = if sandboxed() { HOST_USR } else { "/usr" };
    Path::new(root).join(path)
}

fn names(dir: &Path) -> Vec<String> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    let mut found: Vec<String> = entries
        .filter_map(|entry| entry.ok()?.file_name().into_string().ok())
        .collect();
    found.sort();
    found
}

/// The apps of the Flatpak installation at `root`, and how many of them
/// could not be read.
pub fn apps(root: &Path) -> (Vec<App>, usize) {
    let (mut apps, mut left_out) = (Vec::new(), 0);
    let remotes = root.join("repo/refs/remotes");
    for id in names(&root.join("app")) {
        // `current` is the version that runs: `<arch>/<branch>`.
        let Ok(current) = std::fs::read_link(root.join("app").join(&id).join("current")) else {
            continue;
        };
        let mut parts = current.iter().filter_map(|part| part.to_str());
        let (Some(arch), Some(branch)) = (parts.next(), parts.next()) else {
            left_out += 1;
            continue;
        };
        let ref_name = Path::new("app").join(&id).join(arch).join(branch);
        // The commit that is deployed tells two remotes with the same app apart.
        let deployed = std::fs::read_link(root.join(&ref_name).join("active")).ok();
        let having: Vec<String> = names(&remotes)
            .into_iter()
            .filter(|remote| remotes.join(remote).join(&ref_name).is_file())
            .collect();
        let origin = having
            .iter()
            .find(|remote| {
                let commit = std::fs::read_to_string(remotes.join(remote).join(&ref_name));
                commit.is_ok_and(|commit| {
                    deployed.as_deref().and_then(Path::to_str) == Some(commit.trim())
                })
            })
            .or(having.first());
        match origin.and_then(|origin| App::new(&id, origin, branch).ok()) {
            Some(app) => apps.push(app),
            None => left_out += 1,
        }
    }
    (apps, left_out)
}

/// The names of the input methods installed for IBus, from their components.
pub fn ibus_engines(components: &Path) -> Vec<String> {
    let mut found = Vec::new();
    for name in names(components) {
        let Ok(xml) = std::fs::read_to_string(components.join(name)) else {
            continue;
        };
        let Ok(document) = roxmltree::Document::parse(&xml) else {
            continue;
        };
        let engines = document.descendants().filter(|n| n.has_tag_name("engine"));
        found.extend(engines.filter_map(|engine| {
            let name = engine.children().find(|n| n.has_tag_name("name"))?;
            Some(name.text()?.trim().to_owned())
        }));
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    fn put(path: &Path, text: &str) {
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    fn install(root: &Path, id: &str, remotes: &[(&str, &str)], commit: &str) {
        let deploy = root.join("app").join(id).join("x86_64/stable");
        std::fs::create_dir_all(deploy.join(commit)).unwrap();
        symlink(commit, deploy.join("active")).unwrap();
        symlink("x86_64/stable", root.join("app").join(id).join("current")).unwrap();
        for (remote, at) in remotes {
            let name = format!("repo/refs/remotes/{remote}/app/{id}/x86_64/stable");
            put(&root.join(name), &format!("{at}\n"));
        }
    }

    #[test]
    fn apps_are_read_from_an_installation() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        install(root, "org.example.One", &[("flathub", "aa")], "aa");
        // Two remotes have it: the one whose commit is deployed.
        install(
            root,
            "org.example.Two",
            &[("alpha", "11"), ("beta", "22")],
            "22",
        );
        // No remote has it, as after a bundle file: it can't be carried.
        install(root, "org.example.Loose", &[], "bb");
        let (apps, left_out) = apps(root);
        let found: Vec<(&str, &str)> = apps.iter().map(|a| (a.id(), a.remote())).collect();
        assert_eq!(
            found,
            [("org.example.One", "flathub"), ("org.example.Two", "beta")]
        );
        assert_eq!(left_out, 1);
    }

    #[test]
    fn engines_are_read_from_ibus_components() {
        let folder = tempfile::tempdir().unwrap();
        put(
            &folder.path().join("anthy.xml"),
            "<component><name>org.x</name><engines><engine><name>anthy</name></engine></engines></component>",
        );
        put(&folder.path().join("bad.xml"), "<nonsense");
        assert_eq!(ibus_engines(folder.path()), ["anthy"]);
    }
}
