use std::rc::Rc;

use tuna_read_aloud::client;
use tuna_read_aloud::command::Command;
use tuna_read_aloud::controller::Controller;
use tuna_read_aloud::daemon::{orca_is_speaking, Daemon};
use tuna_read_aloud::settings;
use tuna_read_aloud::speaker::{RecordingSpeaker, Speaker};
use tuna_read_aloud::spiel::SpielSpeaker;

fn usage() -> ! {
    eprintln!("usage: tuna-read-aloud [daemon | speak-selection | read-window | toggle-pause | stop | faster | slower | skip-sentence]");
    std::process::exit(2)
}

fn send_and_exit(command: Command) {
    let main_loop = glib::MainLoop::new(None, false);
    client::send(command);
    let quit = main_loop.clone();
    glib::timeout_add_local_once(std::time::Duration::from_millis(300), move || quit.quit());
    main_loop.run();
}

fn run_daemon() {
    let main_loop = glib::MainLoop::new(None, false);
    let daemon_loop = main_loop.clone();
    glib::spawn_future_local(async move {
        let speaker: Rc<dyn Speaker> = match RecordingSpeaker::from_env() {
            Some(recorder) => Rc::new(recorder),
            None => match SpielSpeaker::connect().await {
                Ok(spiel) => Rc::new(spiel),
                Err(error) => {
                    eprintln!("tuna-read-aloud: Spiel is not available: {error}");
                    daemon_loop.quit();
                    return;
                }
            },
        };
        let daemon = Daemon::new(settings::open(), speaker, Box::new(orca_is_speaking));
        let handle = daemon.clone();
        let send: Rc<dyn Fn(Command)> = Rc::new(move |command| handle.handle(command));
        daemon.set_controller(Controller::new(send));
        let quit = daemon_loop.clone();
        match daemon.serve(move || quit.quit()) {
            Ok(owner) => std::mem::forget(owner),
            Err(error) => {
                eprintln!("tuna-read-aloud: {error}");
                daemon_loop.quit();
            }
        }
        std::mem::forget(daemon);
    });
    main_loop.run();
}

fn release_version() -> &'static str {
    match option_env!("TUNA_VERSION") {
        Some(v) if !v.is_empty() => v.strip_prefix('v').unwrap_or(v),
        _ => env!("CARGO_PKG_VERSION"),
    }
}

fn main() {
    let argument = std::env::args().nth(1);
    match argument.as_deref() {
        Some("--version") => println!("tuna-read-aloud {}", release_version()),
        None | Some("daemon") => run_daemon(),
        Some(name) => match Command::parse(name) {
            Some(command) => send_and_exit(command),
            None => usage(),
        },
    }
}
