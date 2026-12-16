//! The opt-in default coding agent (`docs/default-agent.md`): which agents
//! Tuna knows, which terminal runs a CLI one, and how each is launched.
//!
//! Everything here is off until `org.tuna.shell default-agent` names an
//! agent: an empty (or unknown) value selects nothing, and no caller runs
//! anything. The registry's ids are shared with Compass and the other
//! TunaOS repos, which read the same key on Tuna.
//!
//! Two kinds of agent: desktop apps (Flatpaks, launched by their desktop
//! file; only Agents takes a prompt) and CLIs (run in a terminal, the
//! prompt as their first positional argument).
//!
//! The crate reads no settings and spawns nothing. Callers pass the
//! GSettings values they read, a PATH lookup ([`find_on_path`] in
//! production) and whether a desktop app is installed, so planning a
//! launch is a pure function of its inputs.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};

/// Tuna's shell schema, which owns the setting.
pub const SCHEMA: &str = "org.tuna.shell";
/// The agent id, one of [`AGENTS`], or "" for none (the default).
pub const KEY: &str = "default-agent";
/// GNOME's preferred terminal (gsettings-desktop-schemas): keys `exec`
/// and `exec-arg`.
pub const TERMINAL_SCHEMA: &str = "org.gnome.desktop.default-applications.terminal";

/// How an agent runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    /// A desktop app, launched by its desktop file `<app_id>.desktop`.
    /// `prompt_flag` is the option that passes a prompt through
    /// `flatpak run <app_id> <flag> <prompt>`; `None` for an app that
    /// takes none (the prompt is copied to the clipboard instead).
    App {
        app_id: &'static str,
        prompt_flag: Option<&'static str>,
    },
    /// A CLI on PATH, run in a terminal; it takes a prompt as its first
    /// positional argument.
    Cli { command: &'static str },
}

/// A coding agent Tuna can launch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Agent {
    /// The id stored in `default-agent`.
    pub id: &'static str,
    /// The name shown to people.
    pub name: &'static str,
    pub kind: Kind,
}

const fn app(id: &'static str, name: &'static str, app_id: &'static str) -> Agent {
    Agent {
        id,
        name,
        kind: Kind::App {
            app_id,
            prompt_flag: None,
        },
    }
}

const fn cli(id: &'static str, name: &'static str, command: &'static str) -> Agent {
    Agent {
        id,
        name,
        kind: Kind::Cli { command },
    }
}

/// Every agent, in the order a chooser lists them: Agents (the
/// recommended choice) and the other desktop apps, then the CLIs. The ids
/// are shared across the TunaOS repos; never rename one.
pub const AGENTS: &[Agent] = &[
    Agent {
        id: "agents",
        name: "Agents",
        kind: Kind::App {
            app_id: "org.tunaos.Agents",
            prompt_flag: Some("--prompt"),
        },
    },
    app("claude-desktop", "Claude", "com.anthropic.ClaudeDesktop"),
    app("codex-desktop", "ChatGPT", "com.openai.ChatGPT"),
    app("antigravity", "Antigravity", "com.google.Antigravity"),
    cli("omp", "Oh My Pi", "omp"),
    cli("claude", "Claude Code", "claude"),
    cli("codex", "Codex", "codex"),
    cli("gemini", "Gemini CLI", "gemini"),
    cli("opencode", "OpenCode", "opencode"),
    cli("copilot", "GitHub Copilot CLI", "copilot"),
    cli("agy", "Antigravity CLI", "agy"),
    cli("crush", "Crush", "crush"),
    cli("grok", "Grok", "grok"),
    cli("pi", "Pi", "pi"),
];

/// The agent with `id`, if Tuna knows it.
pub fn by_id(id: &str) -> Option<&'static Agent> {
    AGENTS.iter().find(|a| a.id == id)
}

/// What a `default-agent` value selects.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Selection {
    /// "" (the default): every agent feature is off.
    Off,
    /// A value no agent has: treated as off, reported by the caller.
    Unknown(String),
    /// A known agent.
    Agent(&'static Agent),
}

impl Selection {
    /// Read a `default-agent` value. Surrounding whitespace is ignored.
    pub fn from_setting(value: &str) -> Self {
        let value = value.trim();
        if value.is_empty() {
            return Selection::Off;
        }
        match by_id(value) {
            Some(agent) => Selection::Agent(agent),
            None => Selection::Unknown(value.to_owned()),
        }
    }

    /// The agent, when one is selected.
    pub fn agent(&self) -> Option<&'static Agent> {
        match self {
            Selection::Agent(agent) => Some(agent),
            _ => None,
        }
    }
}

/// GNOME's preferred terminal, as [`TERMINAL_SCHEMA`] stores it.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct TerminalSetting {
    /// `exec`: the terminal's executable.
    pub exec: String,
    /// `exec-arg`: the argument that introduces the command ("" for none).
    pub exec_arg: String,
}

/// Terminals tried after `xdg-terminal-exec` and GNOME's setting, in
/// order, each with the arguments that introduce the command.
pub const FALLBACK_TERMINALS: &[(&str, &[&str])] = &[
    ("ptyxis", &["--"]),
    ("kgx", &["--"]),
    ("gnome-terminal", &["--"]),
    ("ghostty", &["-e"]),
    ("foot", &[]),
];

/// A terminal and the arguments that go before the command it runs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Terminal {
    pub program: PathBuf,
    pub args: Vec<OsString>,
}

/// The terminal to run a CLI agent in: `xdg-terminal-exec` when
/// installed, else GNOME's `exec`/`exec-arg` when that program is
/// installed, else the first of [`FALLBACK_TERMINALS`] installed. `lookup`
/// finds an executable (by name or path) and returns its path.
pub fn resolve_terminal(
    gnome: Option<&TerminalSetting>,
    lookup: &dyn Fn(&str) -> Option<PathBuf>,
) -> Option<Terminal> {
    if let Some(program) = lookup("xdg-terminal-exec") {
        return Some(Terminal {
            program,
            args: Vec::new(),
        });
    }
    if let Some(setting) = gnome {
        let exec = setting.exec.trim();
        if !exec.is_empty() {
            if let Some(program) = lookup(exec) {
                let arg = setting.exec_arg.trim();
                let args = if arg.is_empty() {
                    Vec::new()
                } else {
                    vec![arg.into()]
                };
                return Some(Terminal { program, args });
            }
        }
    }
    FALLBACK_TERMINALS.iter().find_map(|(name, args)| {
        lookup(name).map(|program| Terminal {
            program,
            args: args.iter().map(OsString::from).collect(),
        })
    })
}

/// What the caller's system looks like, for [`plan`].
pub struct Environment<'a> {
    /// GNOME's preferred terminal, when its schema is installed.
    pub terminal: Option<&'a TerminalSetting>,
    /// An executable on PATH (or at a path), by name.
    pub lookup: &'a dyn Fn(&str) -> Option<PathBuf>,
    /// Whether a desktop app's `<app_id>.desktop` is installed.
    pub app_installed: &'a dyn Fn(&str) -> bool,
}

/// How to open the agent.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Launch {
    /// Spawn this argv.
    Command(Vec<OsString>),
    /// Launch the desktop app `<app_id>.desktop`. With `copy`, the app
    /// cannot take the prompt: the caller copies it to the clipboard and
    /// shows [`Launch::notice`].
    App {
        app_id: &'static str,
        copy: Option<String>,
    },
}

impl Launch {
    /// What to tell the person once launched, when the prompt had to go
    /// through the clipboard.
    pub fn notice(&self, agent: &Agent) -> Option<String> {
        match self {
            Launch::App { copy: Some(_), .. } => {
                Some(format!("Prompt copied — paste it into {}.", agent.name))
            }
            _ => None,
        }
    }
}

/// Why an agent could not be launched; its `Display` is the message
/// shown to the person.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchError {
    /// The agent (its CLI on PATH, or its app) is not installed.
    NotInstalled(&'static Agent),
    /// No terminal was found to run a CLI agent in.
    NoTerminal,
}

impl fmt::Display for LaunchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            LaunchError::NotInstalled(agent) => match agent.kind {
                Kind::Cli { command } => write!(
                    f,
                    "{} is not installed: `{command}` was not found on PATH.",
                    agent.name
                ),
                Kind::App { app_id, .. } => write!(
                    f,
                    "{} is not installed: install the {app_id} Flatpak.",
                    agent.name
                ),
            },
            LaunchError::NoTerminal => write!(
                f,
                "No terminal found: install xdg-terminal-exec, Ptyxis, Console, GNOME Terminal, Ghostty or foot."
            ),
        }
    }
}

impl std::error::Error for LaunchError {}

/// How to open `agent`, with `prompt` when given.
///
/// - A CLI runs by its full path in a terminal ([`resolve_terminal`]),
///   the prompt as its first positional argument.
/// - An app that takes a prompt runs as `flatpak run <app_id> <flag>
///   <prompt>`; without a prompt (or without `flatpak`) it is launched
///   by its desktop file.
/// - An app that takes none is launched by its desktop file and the
///   prompt is handed back for the clipboard.
pub fn plan(
    agent: &'static Agent,
    prompt: Option<&str>,
    env: &Environment<'_>,
) -> Result<Launch, LaunchError> {
    match agent.kind {
        Kind::Cli { command } => {
            let cli = (env.lookup)(command).ok_or(LaunchError::NotInstalled(agent))?;
            let terminal =
                resolve_terminal(env.terminal, env.lookup).ok_or(LaunchError::NoTerminal)?;
            let mut argv = Vec::with_capacity(terminal.args.len() + 3);
            argv.push(terminal.program.into_os_string());
            argv.extend(terminal.args);
            argv.push(cli.into_os_string());
            argv.extend(prompt.map(OsString::from));
            Ok(Launch::Command(argv))
        }
        Kind::App {
            app_id,
            prompt_flag,
        } => {
            if !(env.app_installed)(app_id) {
                return Err(LaunchError::NotInstalled(agent));
            }
            let Some(prompt) = prompt else {
                return Ok(Launch::App { app_id, copy: None });
            };
            match (prompt_flag, (env.lookup)("flatpak")) {
                (Some(flag), Some(flatpak)) => Ok(Launch::Command(vec![
                    flatpak.into_os_string(),
                    "run".into(),
                    app_id.into(),
                    flag.into(),
                    prompt.into(),
                ])),
                _ => Ok(Launch::App {
                    app_id,
                    copy: Some(prompt.to_owned()),
                }),
            }
        }
    }
}

/// An executable named `program` on `path` (a PATH value), or `program`
/// itself when it is a path to an executable.
pub fn find_on_path(program: &str, path: Option<&OsStr>) -> Option<PathBuf> {
    fn executable(candidate: &Path) -> bool {
        use std::os::unix::fs::PermissionsExt;
        candidate
            .metadata()
            .is_ok_and(|m| m.is_file() && m.permissions().mode() & 0o111 != 0)
    }
    if program.is_empty() {
        return None;
    }
    if program.contains('/') {
        let candidate = PathBuf::from(program);
        return executable(&candidate).then_some(candidate);
    }
    std::env::split_paths(path?)
        .filter(|dir| dir.is_absolute())
        .map(|dir| dir.join(program))
        .find(|candidate| executable(candidate))
}

/// The prompt a crash diagnosis starts with: the agent reads the brief
/// and asks before filing anything.
pub fn crash_prompt(brief: &Path) -> String {
    format!(
        "Diagnose this crash. The brief is at {}. Explain the likely cause, check for an \
         existing upstream bug report, and draft one, but ask me before filing anything.",
        brief.display()
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn lookup_in(installed: &[&str]) -> impl Fn(&str) -> Option<PathBuf> {
        let map: HashMap<String, PathBuf> = installed
            .iter()
            .map(|name| {
                (
                    (*name).to_owned(),
                    PathBuf::from(format!("/usr/bin/{name}")),
                )
            })
            .collect();
        move |name| map.get(name).cloned()
    }

    fn strs(argv: &[OsString]) -> Vec<&str> {
        argv.iter().map(|a| a.to_str().unwrap()).collect()
    }

    fn run(
        id: &str,
        prompt: Option<&str>,
        installed: &[&str],
        apps: &[&str],
    ) -> Result<Launch, LaunchError> {
        let lookup = lookup_in(installed);
        let apps: Vec<String> = apps.iter().map(|a| (*a).to_owned()).collect();
        let app_installed = move |id: &str| apps.iter().any(|a| a == id);
        plan(
            by_id(id).unwrap(),
            prompt,
            &Environment {
                terminal: None,
                lookup: &lookup,
                app_installed: &app_installed,
            },
        )
    }

    fn argv(launch: Launch) -> Vec<String> {
        match launch {
            Launch::Command(argv) => strs(&argv).into_iter().map(str::to_owned).collect(),
            other => panic!("not a command: {other:?}"),
        }
    }

    #[test]
    fn the_registry_holds_the_shared_ids() {
        let ids: Vec<_> = AGENTS.iter().map(|a| (a.id, a.kind)).collect();
        let app = |app_id, prompt_flag| Kind::App {
            app_id,
            prompt_flag,
        };
        let cli = |command| Kind::Cli { command };
        assert_eq!(
            ids,
            [
                ("agents", app("org.tunaos.Agents", Some("--prompt"))),
                ("claude-desktop", app("com.anthropic.ClaudeDesktop", None)),
                ("codex-desktop", app("com.openai.ChatGPT", None)),
                ("antigravity", app("com.google.Antigravity", None)),
                ("omp", cli("omp")),
                ("claude", cli("claude")),
                ("codex", cli("codex")),
                ("gemini", cli("gemini")),
                ("opencode", cli("opencode")),
                ("copilot", cli("copilot")),
                ("agy", cli("agy")),
                ("crush", cli("crush")),
                ("grok", cli("grok")),
                ("pi", cli("pi")),
            ]
        );
        // Only Agents takes a prompt among the desktop apps.
        let prompting = AGENTS
            .iter()
            .filter(|a| {
                matches!(
                    a.kind,
                    Kind::App {
                        prompt_flag: Some(_),
                        ..
                    }
                )
            })
            .count();
        assert_eq!(prompting, 1);
    }

    #[test]
    fn an_empty_or_unknown_setting_selects_no_agent() {
        assert_eq!(Selection::from_setting(""), Selection::Off);
        assert_eq!(Selection::from_setting("  "), Selection::Off);
        assert_eq!(
            Selection::from_setting("chatgpt"),
            Selection::Unknown("chatgpt".into())
        );
        assert_eq!(Selection::from_setting("chatgpt").agent(), None);
        assert_eq!(
            Selection::from_setting(" codex ").agent().unwrap().name,
            "Codex"
        );
    }

    #[test]
    fn the_shipped_schema_defaults_to_no_agent_and_no_key() {
        let xml = include_str!("../../../share/glib-2.0/schemas/org.tuna.shell.gschema.xml");
        assert!(xml.contains(r#"<schema id="org.tuna.shell" path="/org/tuna/shell/">"#));
        let key = xml
            .split(r#"<key name="default-agent" type="s">"#)
            .nth(1)
            .unwrap();
        assert!(key.trim_start().starts_with("<default>''</default>"));
        let key = xml
            .split(r#"<key name="open-agent" type="as">"#)
            .nth(1)
            .unwrap();
        assert!(key.trim_start().starts_with("<default>[]</default>"));
    }

    #[test]
    fn xdg_terminal_exec_wins_over_everything() {
        let lookup = lookup_in(&["xdg-terminal-exec", "ptyxis", "gnome-terminal"]);
        let gnome = TerminalSetting {
            exec: "gnome-terminal".into(),
            exec_arg: "-x".into(),
        };
        let t = resolve_terminal(Some(&gnome), &lookup).unwrap();
        assert_eq!(t.program, PathBuf::from("/usr/bin/xdg-terminal-exec"));
        assert!(t.args.is_empty());
    }

    #[test]
    fn gnomes_terminal_setting_comes_next_when_installed() {
        let lookup = lookup_in(&["ptyxis", "wezterm"]);
        let gnome = TerminalSetting {
            exec: "wezterm".into(),
            exec_arg: "start".into(),
        };
        let t = resolve_terminal(Some(&gnome), &lookup).unwrap();
        assert_eq!(t.program, PathBuf::from("/usr/bin/wezterm"));
        assert_eq!(t.args, [OsString::from("start")]);
        // An empty exec-arg adds no argument.
        let gnome = TerminalSetting {
            exec: "wezterm".into(),
            exec_arg: " ".into(),
        };
        assert!(resolve_terminal(Some(&gnome), &lookup)
            .unwrap()
            .args
            .is_empty());
        // GNOME's default (gnome-terminal) not installed: the fallbacks.
        let gnome = TerminalSetting {
            exec: "gnome-terminal".into(),
            exec_arg: "-x".into(),
        };
        let t = resolve_terminal(Some(&gnome), &lookup).unwrap();
        assert_eq!(t.program, PathBuf::from("/usr/bin/ptyxis"));
        assert_eq!(t.args, [OsString::from("--")]);
    }

    #[test]
    fn fallbacks_go_in_order() {
        for (installed, program, args) in [
            (&["foot", "ghostty", "kgx"][..], "kgx", &["--"][..]),
            (
                &["foot", "gnome-terminal"][..],
                "gnome-terminal",
                &["--"][..],
            ),
            (&["foot", "ghostty"][..], "ghostty", &["-e"][..]),
            (&["foot"][..], "foot", &[][..]),
        ] {
            let t = resolve_terminal(None, &lookup_in(installed)).unwrap();
            assert_eq!(t.program, PathBuf::from(format!("/usr/bin/{program}")));
            assert_eq!(t.args, args.iter().map(OsString::from).collect::<Vec<_>>());
        }
        assert_eq!(resolve_terminal(None, &lookup_in(&["xterm"])), None);
    }

    #[test]
    fn the_argv_runs_the_agent_by_path_with_the_prompt_first() {
        let argv_of =
            |id, prompt, installed: &[&str]| argv(run(id, prompt, installed, &[]).unwrap());
        assert_eq!(
            argv_of("claude", None, &["ptyxis", "claude"]),
            ["/usr/bin/ptyxis", "--", "/usr/bin/claude"]
        );
        let prompt = crash_prompt(Path::new("/run/user/1000/tuna-crash/1-2.md"));
        let with = argv_of("claude", Some(&prompt), &["ptyxis", "claude"]);
        assert_eq!(with.len(), 4);
        assert_eq!(with[3], prompt);
        assert!(prompt.contains("/run/user/1000/tuna-crash/1-2.md"));
        assert!(prompt.contains("ask me before filing anything"));
        assert_eq!(
            argv_of("omp", Some("hi"), &["xdg-terminal-exec", "omp"]),
            ["/usr/bin/xdg-terminal-exec", "/usr/bin/omp", "hi"]
        );
    }

    #[test]
    fn agents_takes_the_prompt_through_flatpak() {
        let apps = &["org.tunaos.Agents"];
        assert_eq!(
            argv(run("agents", Some("hi"), &["flatpak"], apps).unwrap()),
            [
                "/usr/bin/flatpak",
                "run",
                "org.tunaos.Agents",
                "--prompt",
                "hi"
            ]
        );
        // No prompt: its desktop file, no terminal needed.
        assert_eq!(
            run("agents", None, &[], apps).unwrap(),
            Launch::App {
                app_id: "org.tunaos.Agents",
                copy: None
            }
        );
        // No flatpak command: open it and copy the prompt instead.
        let launch = run("agents", Some("hi"), &[], apps).unwrap();
        assert_eq!(
            launch,
            Launch::App {
                app_id: "org.tunaos.Agents",
                copy: Some("hi".into())
            }
        );
    }

    #[test]
    fn apps_without_a_prompt_option_get_it_through_the_clipboard() {
        let agent = by_id("claude-desktop").unwrap();
        let launch = run(
            "claude-desktop",
            Some("hi"),
            &["flatpak"],
            &["com.anthropic.ClaudeDesktop"],
        )
        .unwrap();
        assert_eq!(
            launch,
            Launch::App {
                app_id: "com.anthropic.ClaudeDesktop",
                copy: Some("hi".into())
            }
        );
        assert_eq!(
            launch.notice(agent).unwrap(),
            "Prompt copied — paste it into Claude."
        );
        let plain = run(
            "claude-desktop",
            None,
            &[],
            &["com.anthropic.ClaudeDesktop"],
        )
        .unwrap();
        assert_eq!(plain.notice(agent), None);
    }

    #[test]
    fn a_missing_cli_app_or_terminal_is_reported_not_run() {
        let codex = by_id("codex").unwrap();
        let err = run("codex", None, &["ptyxis"], &[]).unwrap_err();
        assert_eq!(err, LaunchError::NotInstalled(codex));
        assert_eq!(
            err.to_string(),
            "Codex is not installed: `codex` was not found on PATH."
        );
        assert_eq!(
            run("codex", None, &["codex"], &[]).unwrap_err(),
            LaunchError::NoTerminal
        );
        let err = run("antigravity", Some("hi"), &["flatpak"], &[]).unwrap_err();
        assert_eq!(
            err,
            LaunchError::NotInstalled(by_id("antigravity").unwrap())
        );
        assert_eq!(
            err.to_string(),
            "Antigravity is not installed: install the com.google.Antigravity Flatpak."
        );
    }

    #[test]
    fn path_lookup_finds_executables_only() {
        use std::os::unix::fs::PermissionsExt;
        let dir = std::env::temp_dir().join(format!("tuna-agent-test-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let exe = dir.join("claude");
        std::fs::write(&exe, "#!/bin/sh\n").unwrap();
        std::fs::set_permissions(&exe, std::fs::Permissions::from_mode(0o755)).unwrap();
        let plain = dir.join("codex");
        std::fs::write(&plain, "").unwrap();
        std::fs::set_permissions(&plain, std::fs::Permissions::from_mode(0o644)).unwrap();
        let path = std::env::join_paths([Path::new("relative"), &dir]).unwrap();
        assert_eq!(find_on_path("claude", Some(&path)), Some(exe.clone()));
        assert_eq!(find_on_path("codex", Some(&path)), None);
        assert_eq!(find_on_path("claude", None), None);
        assert_eq!(find_on_path("", Some(&path)), None);
        assert_eq!(find_on_path(exe.to_str().unwrap(), None), Some(exe.clone()));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
