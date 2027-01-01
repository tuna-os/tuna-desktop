//! The open-agent shortcut (#1912, docs/default-agent.md): opens
//! `org.tuna.shell default-agent`, a desktop app by its desktop file or a
//! CLI in a terminal. Off while the key is empty, its default;
//! [`tuna_agent`] decides what runs, lookups run off the main loop, and a
//! missing agent or terminal is said in a notification instead of
//! running anything.

use std::ffi::OsString;
use std::rc::Rc;

use gio::prelude::*;
use tuna_agent::{Selection, TerminalSetting};

use crate::notify::NotifyUi;

/// The source name the shell's agent notifications show.
const SOURCE: &str = "Tuna Desktop";
const ICON: &str = "utilities-terminal-symbolic";

fn settings(id: &str) -> Option<gio::Settings> {
    let source = gio::SettingsSchemaSource::default()?;
    source.lookup(id, true)?;
    Some(gio::Settings::new(id))
}

/// The selected agent, from GSettings (off when the schema is missing).
pub fn selection() -> Selection {
    let value = settings(tuna_agent::SCHEMA)
        .filter(|s| {
            s.settings_schema()
                .is_some_and(|schema| schema.has_key(tuna_agent::KEY))
        })
        .map(|s| s.string(tuna_agent::KEY).to_string())
        .unwrap_or_default();
    Selection::from_setting(&value)
}

/// GNOME's preferred terminal, when its schema is installed.
pub fn terminal_setting() -> Option<TerminalSetting> {
    let s = settings(tuna_agent::TERMINAL_SCHEMA)?;
    let schema = s.settings_schema()?;
    let read = |key: &str| {
        if schema.has_key(key) {
            s.string(key).to_string()
        } else {
            String::new()
        }
    };
    Some(TerminalSetting {
        exec: read("exec"),
        exec_arg: read("exec-arg"),
    })
}

/// The PATH apps launch with: the session's (launch environment) when it
/// set one, else the shell's.
pub(crate) fn launch_path() -> Option<OsString> {
    tuna_shell_host::apps::launch_environment()
        .into_iter()
        .rev()
        .find(|(k, _)| k == "PATH")
        .map(|(_, v)| OsString::from(v))
        .or_else(|| std::env::var_os("PATH"))
}

/// Open the default agent with no prompt. Does nothing while none is
/// selected.
pub fn open(notify: &Rc<NotifyUi>) {
    let agent = match selection() {
        Selection::Off => {
            eprintln!(
                "{}: open-agent: no default agent (org.tuna.shell default-agent is empty)",
                crate::NAME
            );
            return;
        }
        Selection::Unknown(id) => {
            eprintln!("{}: open-agent: unknown default-agent {id:?}", crate::NAME);
            return;
        }
        Selection::Agent(agent) => agent,
    };
    let gnome = terminal_setting();
    let path = launch_path();
    let notify = notify.clone();
    glib::spawn_future_local(async move {
        let launch = gio::spawn_blocking(move || {
            let cli_path = tuna_agent::user_path(path.as_deref(), Some(glib::home_dir().as_path()));
            let path = cli_path.as_deref().or(path.as_deref());
            let lookup = |program: &str| tuna_agent::find_on_path(program, path);
            let app_installed = |id: &str| app_info(id).is_some();
            tuna_agent::plan(
                agent,
                None,
                &tuna_agent::Environment {
                    terminal: gnome.as_ref(),
                    lookup: &lookup,
                    app_installed: &app_installed,
                    cli_path: cli_path.as_deref(),
                    home: Some(glib::home_dir().as_path()),
                },
            )
        })
        .await;
        let failure = match launch {
            Ok(Ok(launch)) => match run(&launch) {
                Ok(()) => return,
                Err(e) => e,
            },
            Ok(Err(e)) => e.to_string(),
            Err(_) => return,
        };
        eprintln!("{}: open-agent: {failure}", crate::NAME);
        notify.post(
            SOURCE,
            ICON,
            &format!("Could not open {}", agent.name),
            &failure,
        );
    });
}

/// A desktop app's entry, `<app_id>.desktop`, when installed (gio 0.22
/// has no `DesktopAppInfo`, so scan the installed apps).
fn app_info(app_id: &str) -> Option<gio::AppInfo> {
    let id = format!("{app_id}.desktop");
    gio::AppInfo::all()
        .into_iter()
        .find(|app| app.id().as_deref() == Some(id.as_str()))
}

/// Carry out a [`tuna_agent::Launch`] without a prompt: spawn its argv, or
/// launch its app on its link.
fn run(launch: &tuna_agent::Launch) -> Result<(), String> {
    match launch {
        tuna_agent::Launch::Command { argv, .. } => spawn(argv).map_err(|e| e.to_string()),
        tuna_agent::Launch::App { app_id, uri, .. } => {
            let info = app_info(app_id).ok_or_else(|| format!("{app_id} is not installed"))?;
            open_app(
                &info,
                uri.as_deref(),
                Some(&tuna_shell_host::apps::application_launch_context()),
            )
        }
    }
}

/// Launch a desktop app, on its deep link when there is one.
fn open_app(
    info: &gio::AppInfo,
    uri: Option<&str>,
    context: Option<&gio::AppLaunchContext>,
) -> Result<(), String> {
    let uris: Vec<&str> = uri.into_iter().collect();
    info.launch_uris(&uris, context).map_err(|e| e.to_string())
}

pub(crate) fn spawn(argv: &[OsString]) -> std::io::Result<()> {
    let (program, args) = argv
        .split_first()
        .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "empty argv"))?;
    let mut command = tuna_shell_host::apps::application_command(program);
    command
        .args(args)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null());
    if let Some(home) = glib::home_dir().to_str().filter(|h| !h.is_empty()) {
        command.current_dir(home);
    }
    let child = command.spawn()?;
    // Reaped by the main loop, as app launches are.
    if let Ok(pid) = i32::try_from(child.id()) {
        glib::child_watch_add(glib::Pid(pid), |_, _| {});
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_desktop_app_is_launched_on_its_deep_link() {
        let out = std::env::temp_dir().join(format!("tuna-open-app-{}", std::process::id()));
        let info = gio::AppInfo::create_from_commandline(
            format!("sh -c 'printf %%s \"$1\" > {}' sh", out.display()),
            None,
            gio::AppInfoCreateFlags::SUPPORTS_URIS,
        )
        .unwrap();
        let uri = "opencode://new-session?prompt=a%20b&directory=%2Fhome%2Fme";
        open_app(&info, Some(uri), None).unwrap();
        let mut got = String::new();
        for _ in 0..500 {
            got = std::fs::read_to_string(&out).unwrap_or_default();
            if !got.is_empty() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = std::fs::remove_file(&out);
        assert_eq!(got, uri);
    }
}
