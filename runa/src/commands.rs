//! What Run a Command does with a line, and its history.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::words::tr;
use gio::prelude::*;
use tuna_shell_control::gsettings::settings;
use tuna_shell_host::{app_scope, apps};

/// As many as GNOME keeps.
const HISTORY: usize = 512;
const HISTORY_KEY: &str = "command-history";

/// Whether an administrator lets people run commands.
pub fn allowed() -> bool {
    settings("org.gnome.desktop.lockdown").is_none_or(|s| !s.boolean("disable-command-line"))
}

pub fn history() -> Vec<String> {
    let shell = settings("org.gnome.shell").filter(|s| super::core::has(s, HISTORY_KEY));
    shell.map_or_else(Vec::new, |s| {
        s.strv(HISTORY_KEY).iter().map(|l| l.to_string()).collect()
    })
}

/// Puts `line` at the end of the history, and nowhere else in it.
fn remembered(mut history: Vec<String>, line: &str) -> Vec<String> {
    history.retain(|l| l != line);
    history.push(line.to_owned());
    history.split_off(history.len().saturating_sub(HISTORY))
}

/// Runs a command, or opens the file of that name. The error is for the user. `internal`: the
/// shell's own words count.
pub fn run(line: &str, terminal: bool, internal: bool) -> Result<(), String> {
    if let Some(s) = settings("org.gnome.shell").filter(|s| super::core::has(s, HISTORY_KEY)) {
        let lines = remembered(history(), line);
        let _ = s.set_strv(HISTORY_KEY, lines.as_slice());
    }
    if internal && crate::restart::wanted(line) {
        crate::restart::now();
    }
    let command = match terminal {
        true => in_terminal(line)?,
        false => line.to_owned(),
    };
    let Err(error) = spawn(&command) else {
        return Ok(());
    };
    let Some(file) = named_file(line, &glib::home_dir()).filter(|f| f.exists()) else {
        return Err(error);
    };
    let uri = gio::File::for_path(file).uri();
    let context = apps::application_launch_context();
    gio::AppInfo::launch_default_for_uri(&uri, Some(&context)).map_err(|e| e.message().to_owned())
}

fn in_terminal(line: &str) -> Result<String, String> {
    let s = settings("org.gnome.desktop.default-applications.terminal");
    let get = |key| s.as_ref().map(|s| s.string(key).to_string());
    match get("exec").filter(|e| !e.is_empty()) {
        Some(exec) => {
            let arg = get("exec-arg").unwrap_or_default();
            Ok(format!(
                "{exec} {arg} {}",
                glib::shell_quote(line).to_string_lossy()
            ))
        }
        None => Err(tr("Command not found")),
    }
}

/// What Tab adds to a path. The names come from another thread, so a slow disk delays nothing.
pub async fn complete_path(word: &str) -> Option<String> {
    let completer = gio::FilenameCompleter::new();
    completer.set_dirs_only(false);
    let (there, wait) = async_channel::bounded(1);
    completer.connect_got_completion_data(move |_| {
        let _ = there.try_send(());
    });
    // The first question only starts the reading.
    let found = completer.completion_suffix(word);
    if found.is_none() {
        let limit = std::time::Duration::from_secs(2);
        glib::future_with_timeout(limit, wait.recv())
            .await
            .ok()?
            .ok()?;
    }
    let found = found.or_else(|| completer.completion_suffix(word))?;
    Some(found.into()).filter(|f: &String| !f.is_empty())
}

/// Opens a panel of Tuna Settings, or of GNOME Settings where that isn't installed. Both go by the
/// same names for the panels that the shell opens. An empty name opens the app itself.
pub fn settings_panel(panel: &str) {
    let args: Vec<_> = Some(panel)
        .filter(|p| !p.is_empty())
        .map(OsString::from)
        .into_iter()
        .collect();
    let open = |program: &str| start(apps::application_command(program), &args);
    let started = open("tuna-settings").or_else(|_| open("gnome-control-center"));
    if let Err(e) = started {
        eprintln!("runa-tuna: Settings did not start: {e}");
    }
}

/// Starts `line` as a program, without Run a Command's history.
pub fn spawn(line: &str) -> Result<(), String> {
    let argv = glib::shell_parse_argv(line).map_err(|e| e.message().to_owned())?;
    let (program, args) = argv.split_first().ok_or("Text was empty")?;
    let mut command = apps::application_command(program);
    // The folder of the workspace, if it has one.
    apps::apply_launch_directory(&mut command);
    start(command, args).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => tr("Command not found"),
        _ => e.to_string(),
    })
}

fn start(mut command: Command, args: &[OsString]) -> std::io::Result<()> {
    let child = command.args(args).spawn()?;
    let program = command.get_program();
    // Its own scope, so that it outlives this shell.
    app_scope::place(&program.to_string_lossy(), child.id());
    if let Ok(pid) = i32::try_from(child.id()) {
        glib::child_watch_add_local(glib::Pid(pid), |_, _| {});
    }
    Ok(())
}

/// `~` and names without a slash in front are in the home directory.
fn named_file(line: &str, home: &Path) -> Option<PathBuf> {
    match line.strip_prefix('~') {
        Some("") => Some(home.to_owned()),
        Some(rest) => Some(home.join(rest.strip_prefix('/')?)),
        None => Some(home.join(line)),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_has_each_line_once_newest_last() {
        let lines = |l: &[&str]| l.iter().map(|l| l.to_string()).collect::<Vec<_>>();
        assert_eq!(remembered(lines(&["a", "b"]), "a"), lines(&["b", "a"]));
        let full: Vec<_> = (0..HISTORY).map(|i| i.to_string()).collect();
        let next = remembered(full, "new");
        assert_eq!((next.len(), next[0].as_str()), (HISTORY, "1"));
    }

    #[test]
    fn files_are_looked_up_from_home() {
        let file = |line| named_file(line, Path::new("/home/u"));
        assert_eq!(file("/etc/fstab"), Some("/etc/fstab".into()));
        assert_eq!(file("~/a b"), Some("/home/u/a b".into()));
        assert_eq!(file("notes"), Some("/home/u/notes".into()));
        assert_eq!(file("~other/x"), None);
    }

    #[test]
    fn errors_read_as_gnomes() {
        assert_eq!(
            spawn("no-such-program-here"),
            Err("Command not found".into())
        );
        assert!(spawn("'open").is_err());
    }
}
