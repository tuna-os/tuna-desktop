//! Supervised renderer-only proof peer. No production wellbeing policy claims.
use std::{
    io::{Read, Write},
    os::unix::net::UnixStream,
    path::PathBuf,
    sync::mpsc,
    time::{Duration, Instant},
};
use tuna_shell_control::{
    decode_frame, encode_frame, framing, CommandKind, CommandStatus, InputSettings, Message,
    MotionLevel, MotionPolicy, CURRENT_VERSION,
};

fn receive(stream: &mut UnixStream) -> std::io::Result<Message> {
    let mut prefix = [0; framing::PREFIX_LEN];
    stream.read_exact(&mut prefix)?;
    let n = framing::body_len(&prefix)
        .map_err(std::io::Error::other)?
        .expect("a whole prefix declares a length");
    let mut frame = vec![0; framing::PREFIX_LEN + n];
    frame[..framing::PREFIX_LEN].copy_from_slice(&prefix);
    stream.read_exact(&mut frame[framing::PREFIX_LEN..])?;
    decode_frame(&frame).map_err(std::io::Error::other)
}
fn command(stream: &mut UnixStream, replies: &mpsc::Receiver<Message>, id: u64, kind: CommandKind) {
    stream
        .write_all(&encode_frame(&Message::Command { id, kind }))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let message = replies
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("control command timed out");
        if let Message::CommandResult { id: seen, status } = message {
            if seen == id {
                assert_eq!(status, CommandStatus::Applied);
                break;
            }
        }
    }
}
fn observe(stream: &mut UnixStream, replies: &mpsc::Receiver<Message>) {
    stream
        .write_all(&encode_frame(&Message::Hello {
            version: CURRENT_VERSION,
        }))
        .unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut hello = false;
    loop {
        let message = replies
            .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            .expect("observation timed out");
        match message {
            Message::Hello { version } => {
                assert_eq!(version, CURRENT_VERSION);
                hello = true;
            }
            Message::Snapshot { locked: false, .. } if hello => break,
            _ => {}
        }
    }
}
fn main() {
    let parent = unsafe { libc::getppid() };
    let path = PathBuf::from(std::env::var_os("TUNA_WELLBEING_COMMAND").unwrap());
    let reply = PathBuf::from(std::env::var_os("TUNA_WELLBEING_REPLY").unwrap());
    let socket = PathBuf::from(std::env::var_os("XDG_RUNTIME_DIR").unwrap())
        .join("tuna-wellbeing-proof.control");
    let mut stream = UnixStream::connect(socket).unwrap();
    stream
        .write_all(&encode_frame(&Message::Hello {
            version: CURRENT_VERSION,
        }))
        .unwrap();
    match receive(&mut stream).unwrap() {
        Message::Hello { version } => assert_eq!(version, CURRENT_VERSION),
        _ => panic!("missing hello"),
    }
    match receive(&mut stream).unwrap() {
        Message::Features { .. } => {}
        _ => panic!("missing feature list"),
    }
    match receive(&mut stream).unwrap() {
        Message::Snapshot { locked: false, .. } => {}
        _ => panic!("missing unlocked snapshot"),
    }
    let mut reader = stream.try_clone().unwrap();
    let (sender, replies) = mpsc::channel();
    std::thread::spawn(move || {
        while let Ok(message) = receive(&mut reader) {
            if sender.send(message).is_err() {
                break;
            }
        }
    });
    let mut settings = InputSettings::default();
    command(
        &mut stream,
        &replies,
        1,
        CommandKind::SetInputSettings(settings.clone().into()),
    );
    command(
        &mut stream,
        &replies,
        2,
        CommandKind::SetWellbeingEffects {
            grayscale: false,
            fade: false,
        },
    );
    println!(
        "{{\"ready\":true,\"pid\":{},\"parent\":{},\"protocol\":35}}",
        std::process::id(),
        parent
    );
    let bus = zbus::block_on(zbus::Connection::session()).unwrap();
    // The compositor admits this peer's Screenshot call as the shell only
    // once the shell declares its session-bus unique name (as shell-gtk does).
    let unique_name = bus
        .unique_name()
        .expect("session bus unique name")
        .to_string();
    command(
        &mut stream,
        &replies,
        3,
        CommandKind::DeclareBusName { unique_name },
    );
    let mut generation = 0;
    loop {
        if unsafe { libc::getppid() } != parent {
            break;
        }
        // Drain unsolicited snapshots/deltas so they cannot accumulate indefinitely.
        while replies.try_recv().is_ok() {}
        if let Ok(bytes) = std::fs::read(&path) {
            assert!(bytes.len() <= 4096, "proof command too large");
            let value: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
            let next = value["generation"].as_u64().unwrap();
            if next > generation {
                assert_eq!(next, generation + 1, "proof generation skipped");
                match value["action"].as_str().unwrap() {
                    "observe" => observe(&mut stream, &replies),
                    "effects" => command(
                        &mut stream,
                        &replies,
                        next + 100,
                        CommandKind::SetWellbeingEffects {
                            grayscale: value["grayscale"].as_bool().unwrap(),
                            fade: value["fade"].as_bool().unwrap(),
                        },
                    ),
                    "motion" => {
                        let level = match value["level"].as_str().unwrap() {
                            "full" => MotionLevel::Full,
                            "fade-only" => MotionLevel::FadeOnly,
                            "off" => MotionLevel::Off,
                            _ => panic!("unknown motion"),
                        };
                        settings.motion = MotionPolicy::new(level, 1.0);
                        command(
                            &mut stream,
                            &replies,
                            next + 100,
                            CommandKind::SetInputSettings(settings.clone().into()),
                        );
                    }
                    "workspace" => command(
                        &mut stream,
                        &replies,
                        next + 100,
                        CommandKind::FocusWorkspace {
                            workspace: value["workspace"].as_u64().unwrap(),
                        },
                    ),
                    "overview" => command(
                        &mut stream,
                        &replies,
                        next + 100,
                        CommandKind::ToggleOverview,
                    ),
                    "capture" => {
                        let filename = value["filename"].as_str().unwrap();
                        assert!(PathBuf::from(filename).is_absolute());
                        let result = zbus::block_on(bus.call_method(
                            Some("org.gnome.Shell.Screenshot"),
                            "/org/gnome/Shell/Screenshot",
                            Some("org.gnome.Shell.Screenshot"),
                            "Screenshot",
                            &(false, false, filename),
                        ))
                        .unwrap();
                        let (success, used): (bool, String) = result.body().deserialize().unwrap();
                        assert!(success);
                        assert_eq!(used, filename);
                    }
                    "quit" => break,
                    _ => panic!("unknown proof action"),
                }
                generation = next;
                let temp = reply.with_extension("tmp");
                std::fs::write(
                    &temp,
                    serde_json::to_vec(
                        &serde_json::json!({"generation":generation,"pid":std::process::id()}),
                    )
                    .unwrap(),
                )
                .unwrap();
                std::fs::rename(temp, &reply).unwrap();
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}
