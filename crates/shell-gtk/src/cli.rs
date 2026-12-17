//! The shell's command line, read before GTK starts (#1622).
//!
//! The compositor starts the shell with no arguments. `--help` and
//! `--version` print and exit without touching GTK, so they work over SSH
//! with no display. An unknown option is refused rather than silently
//! starting a second shell.

/// What the command line asks for.
#[derive(Debug, PartialEq, Eq)]
pub enum Invocation {
    /// Run the shell.
    Run,
    /// `--help`/`-h`: print [`usage`] and exit successfully.
    Help,
    /// `--version`/`-V`: print the version and exit successfully.
    Version,
    /// `--status-notifier-watcher`: D-Bus activated early StatusNotifierWatcher.
    StatusNotifierWatcher,
    /// An argument the shell does not take: report it and fail.
    Unknown(String),
}

/// Read `args` (without the program name). `--help` anywhere wins, then
/// `--version`, then `--status-notifier-watcher`; otherwise the first
/// argument is one the shell does not take.
pub fn parse<I, S>(args: I) -> Invocation
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<S> = args.into_iter().collect();
    let has = |flags: &[&str]| args.iter().any(|a| flags.contains(&a.as_ref()));
    if has(&["--help", "-h", "-?"]) {
        Invocation::Help
    } else if has(&["--version", "-V"]) {
        Invocation::Version
    } else if has(&["--status-notifier-watcher"]) {
        Invocation::StatusNotifierWatcher
    } else if let Some(other) = args.first() {
        Invocation::Unknown(other.as_ref().to_owned())
    } else {
        Invocation::Run
    }
}

/// `--help` output.
pub fn usage() -> String {
    format!(
        "Usage: {PROGRAM} [OPTION]\n\
         \n\
         The Tuna Desktop shell: top bar, overview, notifications, quick\n\
         settings and lock screen. tuna-compositor starts it inside a Tuna\n\
         session; it needs that session's Wayland display.\n\
         \n\
         Options:\n\
         \x20 -h, --help                    Show this help and exit\n\
         \x20 -V, --version                 Show the version and exit\n\
         \x20 --status-notifier-watcher     Hold org.kde.StatusNotifierWatcher until replaced\n"
    )
}

/// Why the shell cannot start: GTK opened no display.
pub fn no_display_message(wayland: Option<&str>, x11: Option<&str>) -> String {
    let (wayland, x11) = (
        wayland.filter(|v| !v.is_empty()),
        x11.filter(|v| !v.is_empty()),
    );
    let tried = match (wayland, x11) {
        (None, None) => "WAYLAND_DISPLAY and DISPLAY are not set".to_owned(),
        (Some(w), None) => format!("WAYLAND_DISPLAY={w}"),
        (None, Some(x)) => format!("DISPLAY={x}"),
        (Some(w), Some(x)) => format!("WAYLAND_DISPLAY={w}, DISPLAY={x}"),
    };
    format!(
        "{PROGRAM}: cannot open a display ({tried}).\n\
         {PROGRAM} runs inside a Tuna session, started by tuna-compositor; \
         see {PROGRAM} --help."
    )
}

const PROGRAM: &str = "tuna-shell-gtk";

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn no_arguments_run_the_shell() {
        assert_eq!(parse(Vec::<String>::new()), Invocation::Run);
    }

    #[test]
    fn help_and_version_flags_are_recognised() {
        for flag in ["--help", "-h", "-?"] {
            assert_eq!(parse([flag]), Invocation::Help, "{flag}");
        }
        for flag in ["--version", "-V"] {
            assert_eq!(parse([flag]), Invocation::Version, "{flag}");
        }
        // Help wins, then version, wherever they are.
        assert_eq!(parse(["--version", "--help"]), Invocation::Help);
        assert_eq!(parse(["--bogus", "-V"]), Invocation::Version);
        assert_eq!(
            parse(["--status-notifier-watcher"]),
            Invocation::StatusNotifierWatcher
        );
    }

    #[test]
    fn anything_else_is_refused() {
        assert_eq!(
            parse(["--replace"]),
            Invocation::Unknown("--replace".into())
        );
        assert_eq!(parse(["stray"]), Invocation::Unknown("stray".into()));
    }

    #[test]
    fn usage_lists_both_options() {
        let text = usage();
        assert!(text.starts_with("Usage: tuna-shell-gtk"));
        assert!(text.contains("--help") && text.contains("--version"));
    }

    #[test]
    fn the_no_display_message_names_what_was_tried() {
        let none = no_display_message(None, Some(""));
        assert!(
            none.contains("WAYLAND_DISPLAY and DISPLAY are not set"),
            "{none}"
        );
        assert!(no_display_message(Some("wayland-9"), None).contains("WAYLAND_DISPLAY=wayland-9"));
        assert!(no_display_message(None, Some(":3")).contains("DISPLAY=:3"));
    }
}
