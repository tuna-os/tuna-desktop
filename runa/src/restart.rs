//! `r` and `restart` in Run a Command, which are GNOME's own words for starting the shell again.
//! The compositor does so at once and keeps the windows, as Runa ends with the status it knows.

use tuna_shell_control::SHELL_RESTART_EXIT_CODE;

/// Whether a line of Run a Command asks for it.
pub fn wanted(line: &str) -> bool {
    matches!(line.trim(), "r" | "restart")
}

/// Ends this shell so that a new one starts.
pub fn now() -> ! {
    // The history of commands may still be on its way to the disk.
    gio::Settings::sync();
    eprintln!("runa-tuna: restarting in place (Alt+F2 r)");
    std::process::exit(SHELL_RESTART_EXIT_CODE)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_gnomes_two_words_restart_the_shell() {
        assert!(wanted("r") && wanted("restart") && wanted(" r "));
        for other in ["", "rr", "R", "restart now", "rm", "./restart"] {
            assert!(!wanted(other), "{other:?} is a command");
        }
    }
}
