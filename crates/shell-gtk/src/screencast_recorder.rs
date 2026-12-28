//! GNOME 51's screen recorder (#61): `org.gnome.Shell.Screencast`, what
//! the screenshot UI's record switch starts (screenshot.js) and the
//! recording indicator's stop button ends. No GTK in here: Runa has this file
//! too, and each shell draws an indicator of its own.
//!
//! As GNOME's screencast service (screencastService.js) does, a
//! recording asks Mutter's ScreenCast for the area (`RecordArea`, which
//! Tuna Desktop's compositor serves), and GStreamer encodes the PipeWire stream
//! under `~/Videos/Screencasts`: H.264 in MP4 on the GPU where there is a
//! VA-API encoder, else VP8 in WebM in software. GNOME runs the pipeline
//! in-process; Tuna Desktop runs it through `gst-launch-1.0`, ending it with
//! an EOS (SIGINT under `-e`) so the file is finalized.
//!
//! The pointer is in the recording when the UI's Show Pointer is on
//! (GNOME's `draw-cursor` option), drawn into the frames by the compositor.
//!
//! A hardware pipeline that stops on its own is not used again until the
//! shell restarts, as GNOME's blocklist does. Not yet: the `framerate`
//! option.

use std::cell::{Cell, RefCell};
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use gio::prelude::*;

pub const NAME: &str = "org.gnome.Shell.Screencast";
pub const PATH: &str = "/org/gnome/Shell/Screencast";
const IFACE: &str = "org.gnome.Shell.Screencast";
const MUTTER: &str = "org.gnome.Mutter.ScreenCast";

/// GNOME's file template (screenshot.js): `Screencasts/Screencast From
/// %d %t`, relative to the videos directory.
pub const TEMPLATE: &str = "Screencasts/Screencast From %d %t";

/// How long Mutter has to hand over the PipeWire node.
const START_DEADLINE: Duration = Duration::from_secs(10);
/// How long GStreamer has to finish the file after EOS.
const STOP_DEADLINE: Duration = Duration::from_secs(10);

const XML: &str = r#"<node>
  <interface name="org.gnome.Shell.Screencast">
    <property name="ScreencastSupported" type="b" access="read"/>
    <method name="Screencast">
      <arg type="s" direction="in" name="file_template"/>
      <arg type="a{sv}" direction="in" name="options"/>
      <arg type="b" direction="out" name="success"/>
      <arg type="s" direction="out" name="filename_used"/>
    </method>
    <method name="ScreencastArea">
      <arg type="i" direction="in" name="x"/>
      <arg type="i" direction="in" name="y"/>
      <arg type="i" direction="in" name="width"/>
      <arg type="i" direction="in" name="height"/>
      <arg type="s" direction="in" name="file_template"/>
      <arg type="a{sv}" direction="in" name="options"/>
      <arg type="b" direction="out" name="success"/>
      <arg type="s" direction="out" name="filename_used"/>
    </method>
    <method name="StopScreencast">
      <arg type="b" direction="out" name="success"/>
    </method>
    <signal name="Error">
      <arg type="s" name="name"/>
      <arg type="s" name="message"/>
    </signal>
  </interface>
</node>"#;

/// Expand GNOME's file template (screencastService.js
/// `_generateFilePath`): `%d` the date, `%t` the time, `%%` a percent
/// sign; a trailing `.webm` dropped (the extension is added); relative
/// names go under `videos`. Returns the path with `.webm`.
pub fn file_path(template: &str, now: &jiff::civil::DateTime, videos: &Path) -> PathBuf {
    let template = template.strip_suffix(".webm").unwrap_or(template);
    let mut name = String::new();
    let mut escape = false;
    for c in template.chars() {
        if escape {
            match c {
                '%' => name.push('%'),
                'd' => name.push_str(&now.strftime("%Y-%m-%d").to_string()),
                't' => name.push_str(&now.strftime("%H-%M-%S").to_string()),
                _ => {}
            }
            escape = false;
        } else if c == '%' {
            escape = true;
        } else {
            name.push(c);
        }
    }
    if escape {
        name.push('%');
    }
    let path = Path::new(&name);
    let path = if path.is_absolute() {
        path.to_owned()
    } else {
        videos.join(path)
    };
    let mut os = path.into_os_string();
    os.push(".webm");
    PathBuf::from(os)
}

/// Where recordings go: `XDG_VIDEOS_DIR`, the user's Videos directory,
/// else home (GNOME's order, the variable first as for screenshots).
pub fn videos_dir() -> PathBuf {
    std::env::var_os("XDG_VIDEOS_DIR")
        .map(PathBuf::from)
        .or_else(|| glib::user_special_dir(glib::UserDirectory::Videos))
        .unwrap_or_else(glib::home_dir)
}

/// Set once the hardware pipeline has stopped on its own.
static HARDWARE_FAILED: AtomicBool = AtomicBool::new(false);

/// Whether recordings can be encoded on the GPU. Asked of GStreamer once.
fn hardware() -> bool {
    static PRESENT: OnceLock<bool> = OnceLock::new();
    let present = *PRESENT.get_or_init(|| {
        ["vah264enc", "h264parse", "mp4mux"].iter().all(|element| {
            std::process::Command::new("gst-inspect-1.0")
                .args(["--exists", element])
                .status()
                .is_ok_and(|status| status.success())
        })
    });
    present && !HARDWARE_FAILED.load(Ordering::Relaxed)
}

/// The pipeline as gst-launch arguments from the PipeWire node to the file:
/// the caller's own encoder, H.264 on the GPU if `hardware`, else GNOME's
/// software VP8 (`swenc-memfd-vp8-vp8enc`) with `threads` encoder threads.
///
/// The GPU pipeline converts colours on the CPU: uploading BGRx through
/// `vapostproc` costs more than encoding in software.
///
/// pipewiresrc's `keepalive-time` and `resend-last`, which GNOME sets,
/// are left out: with them the EOS that gst-launch forces on SIGINT
/// never reaches the end of the pipeline against Tuna Desktop's streams, so
/// the file is never finished.
pub fn pipeline(
    node: u32,
    encoder: Option<&str>,
    hardware: bool,
    microphone: Option<&str>,
    threads: u32,
    path: &Path,
) -> Vec<String> {
    let mut args: Vec<String> = vec![
        "pipewiresrc".into(),
        format!("path={node}"),
        "do-timestamp=true".into(),
        "!".into(),
    ];
    match encoder {
        Some(custom) => args.extend(custom.split_whitespace().map(str::to_owned)),
        None if hardware => {
            let t = threads.clamp(1, 4);
            args.extend(
                [
                    "videoconvert",
                    "chroma-mode=none",
                    "dither=none",
                    "matrix-mode=output-only",
                    &format!("n-threads={t}"),
                    "!",
                    "video/x-raw,format=NV12",
                    "!",
                    "queue",
                    "!",
                    "vah264enc",
                    "rate-control=cqp",
                    "qpi=26",
                    "qpp=28",
                    "!",
                    "h264parse",
                    "!",
                    // Playable up to the last second should the shell die.
                    "mp4mux",
                    "fragment-duration=1000",
                    "fragment-mode=first-moov-then-finalise",
                ]
                .iter()
                .map(|s| (*s).to_owned()),
            );
        }
        None => {
            let t = threads.clamp(1, 64);
            args.extend(
                [
                    "videoconvert",
                    "chroma-mode=none",
                    "dither=none",
                    "matrix-mode=output-only",
                    &format!("n-threads={t}"),
                    "!",
                    "queue",
                    "!",
                    "vp8enc",
                    "cpu-used=16",
                    "max-quantizer=17",
                    "deadline=1",
                    "keyframe-mode=disabled",
                    &format!("threads={t}"),
                    "static-threshold=1000",
                    "buffer-size=20000",
                    "!",
                    "queue",
                    "!",
                    "webmmux",
                ]
                .iter()
                .map(|s| (*s).to_owned()),
            );
        }
    }
    args.push("!".into());
    args.push("filesink".into());
    // gst-launch escapes each argument, so spaces in the name are fine.
    args.push(format!("location={}", path.display()));
    // Sound joins the muxer by name. A caller's own encoder stays as given.
    if let (Some(source), None) = (microphone, encoder) {
        if let Some(muxer) = args.iter().position(|a| a == "mp4mux" || a == "webmmux") {
            args.insert(muxer + 1, "name=mux".into());
            args.extend(["pulsesrc".into(), "do-timestamp=true".into()]);
            if !source.is_empty() {
                args.push(format!("device={source}"));
            }
            let audio_encoder = if hardware { "avenc_aac" } else { "opusenc" };
            args.extend(
                [
                    "!",
                    "queue",
                    "!",
                    "audioconvert",
                    "!",
                    audio_encoder,
                    "!",
                    "queue",
                    "!",
                    "mux.",
                ]
                .iter()
                .map(|s| (*s).to_owned()),
            );
        }
    }
    args
}

/// GNOME's privacy switch for microphones.
fn microphone_disabled() -> bool {
    const SCHEMA: &str = "org.gnome.desktop.privacy";
    const KEY: &str = "disable-microphone";
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(SCHEMA, true))
        .is_some_and(|schema| schema.has_key(KEY))
        && gio::Settings::new(SCHEMA).boolean(KEY)
}

/// Mutter's `cursor-mode` for GNOME's `draw-cursor` option
/// (screencastService.js): embedded (1) in the frames, or hidden (0).
fn cursor_mode(draw_cursor: bool) -> u32 {
    u32::from(draw_cursor)
}

/// What a recording is doing.
enum Phase {
    Idle,
    Starting,
    Recording {
        process: gio::Subprocess,
        conn: gio::DBusConnection,
        session: String,
        path: PathBuf,
        _closed: gio::SignalSubscription,
    },
    Stopping,
}

/// Says something happened: (summary, body).
pub type Notify = Rc<dyn Fn(&str, &str)>;

/// Told whether a recording is in progress.
pub type Watcher = Rc<dyn Fn(bool)>;

/// One recording at a time, for the screenshot UI and D-Bus callers.
pub struct Recorder {
    phase: RefCell<Phase>,
    /// Told when a recording starts (true) and ends (false).
    watchers: RefCell<Vec<Watcher>>,
    notify: Notify,
    /// The D-Bus connection holding the name, for the Error signal.
    bus: RefCell<Option<gio::DBusConnection>>,
    /// Bumped per recording, so a stale exit is not taken for a crash.
    generation: Cell<u64>,
    /// The microphone the next recording takes too, empty for the default.
    microphone: RefCell<Option<String>>,
}

/// Whether recordings can be made: GStreamer's launcher is installed.
pub fn supported() -> bool {
    glib::find_program_in_path("gst-launch-1.0").is_some()
}

impl Recorder {
    pub fn new(notify: Notify) -> Rc<Self> {
        Rc::new(Self {
            phase: RefCell::new(Phase::Idle),
            watchers: RefCell::new(Vec::new()),
            notify,
            bus: RefCell::new(None),
            generation: Cell::new(0),
            microphone: RefCell::new(None),
        })
    }

    /// Call `watcher` whenever a recording starts or ends.
    pub fn watch(&self, watcher: Watcher) {
        self.watchers.borrow_mut().push(watcher);
    }

    /// Record a microphone from the next recording on: a source's name,
    /// empty for the default one. None unless asked, and never while privacy
    /// settings disable it.
    // Runa has this file and no microphone toggle yet.
    #[allow(dead_code)]
    pub fn set_microphone(&self, source: Option<String>) {
        self.microphone.replace(source);
    }

    pub fn in_progress(&self) -> bool {
        !matches!(*self.phase.borrow(), Phase::Idle)
    }

    fn microphone(&self) -> Option<String> {
        let source = self.microphone.borrow().clone();
        source.filter(|_| !microphone_disabled())
    }

    fn changed(&self, recording: bool) {
        let watchers = self.watchers.borrow().clone();
        for watcher in watchers {
            watcher(recording);
        }
    }

    /// Record `area` (global logical pixels) into a file named after
    /// `template`, with the pointer in it if `draw_cursor`. `done` gets the
    /// path once GStreamer runs, or why it could not start.
    pub fn start(
        self: &Rc<Self>,
        area: (i32, i32, i32, i32),
        draw_cursor: bool,
        template: &str,
        encoder: Option<String>,
        done: impl FnOnce(Result<PathBuf, String>) + 'static,
    ) {
        // Administrative lockdown (#357): GNOME 51's screencast service
        // refuses `Screencast`/`ScreencastArea` first thing while
        // `disable-save-to-disk` denies (`SAVE_TO_DISK_DISABLED`), and the
        // screenshot UI reports "Screencast Failed to Start".
        if !crate::lockdown::read().entry_visibility().save_to_disk {
            (self.notify)("Screencast Failed to Start", "");
            done(Err("Saving to disk is disabled".into()));
            return;
        }
        if self.in_progress() {
            done(Err("a screencast is already running".into()));
            return;
        }
        if !supported() {
            done(Err("gst-launch-1.0 is not installed".into()));
            return;
        }
        if area.2 <= 0 || area.3 <= 0 {
            done(Err("no area to record".into()));
            return;
        }
        let mut path = file_path(
            template,
            &crate::wall_clock::now().datetime(),
            &videos_dir(),
        );
        let hardware = encoder.is_none() && hardware();
        if hardware {
            path.set_extension("mp4");
        }
        *self.phase.borrow_mut() = Phase::Starting;
        // As GNOME, the indicator shows from the start.
        self.changed(true);
        let generation = self.generation.get() + 1;
        self.generation.set(generation);
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            match this
                .begin(
                    area,
                    draw_cursor,
                    &path,
                    encoder.as_deref(),
                    hardware,
                    generation,
                )
                .await
            {
                Ok(()) => done(Ok(path)),
                Err(e) => {
                    eprintln!("tuna-shell-gtk: screencast failed to start: {e}");
                    *this.phase.borrow_mut() = Phase::Idle;
                    this.changed(false);
                    (this.notify)("Screencast Failed to Start", "");
                    done(Err(e));
                }
            }
        });
    }

    async fn begin(
        self: &Rc<Self>,
        (x, y, w, h): (i32, i32, i32, i32),
        draw_cursor: bool,
        path: &Path,
        encoder: Option<&str>,
        hardware: bool,
        generation: u64,
    ) -> Result<(), String> {
        let err = |e: glib::Error| e.to_string();
        let conn = gio::bus_get_future(gio::BusType::Session)
            .await
            .map_err(err)?;
        let call = |object: String,
                    iface: &'static str,
                    method: &'static str,
                    args: glib::Variant,
                    reply: &'static str| {
            conn.call_future(
                Some(MUTTER),
                &object,
                iface,
                method,
                Some(&args),
                glib::VariantTy::new(reply).ok(),
                gio::DBusCallFlags::NONE,
                10_000,
            )
        };
        let (session,) = call(
            "/org/gnome/Mutter/ScreenCast".into(),
            "org.gnome.Mutter.ScreenCast",
            "CreateSession",
            glib::Variant::tuple_from_iter([glib::VariantDict::new(None).end()]),
            "(o)",
        )
        .await
        .map_err(err)?
        .get::<(glib::variant::ObjectPath,)>()
        .ok_or("CreateSession answered oddly")?;
        let session = session.as_str().to_owned();
        let props = glib::VariantDict::new(None);
        props.insert("is-recording", true);
        props.insert("cursor-mode", cursor_mode(draw_cursor));
        let stream = match call(
            session.clone(),
            "org.gnome.Mutter.ScreenCast.Session",
            "RecordArea",
            glib::Variant::tuple_from_iter([
                x.to_variant(),
                y.to_variant(),
                w.to_variant(),
                h.to_variant(),
                props.end(),
            ]),
            "(o)",
        )
        .await
        .map_err(err)
        .and_then(|v| {
            v.get::<(glib::variant::ObjectPath,)>()
                .ok_or_else(|| "RecordArea answered oddly".to_owned())
        }) {
            Ok((stream,)) => stream.as_str().to_owned(),
            Err(e) => {
                stop_session(&conn, &session);
                return Err(e);
            }
        };
        let node: Rc<Cell<Option<u32>>> = Rc::new(Cell::new(None));
        let added = {
            let node = node.clone();
            conn.subscribe_to_signal(
                Some(MUTTER),
                Some("org.gnome.Mutter.ScreenCast.Stream"),
                Some("PipeWireStreamAdded"),
                Some(&stream),
                None,
                gio::DBusSignalFlags::NONE,
                move |signal| {
                    if let Some((id,)) = signal.parameters.get::<(u32,)>() {
                        node.set(Some(id));
                    }
                },
            )
        };
        if let Err(e) = call(
            session.clone(),
            "org.gnome.Mutter.ScreenCast.Session",
            "Start",
            ().to_variant(),
            "()",
        )
        .await
        {
            stop_session(&conn, &session);
            return Err(e.to_string());
        }
        let mut waited = Duration::ZERO;
        let step = Duration::from_millis(50);
        let node = loop {
            if let Some(node) = node.get() {
                break node;
            }
            if waited >= START_DEADLINE {
                stop_session(&conn, &session);
                return Err("Mutter never announced the PipeWire stream".into());
            }
            glib::timeout_future(step).await;
            waited += step;
        };
        drop(added);
        if let Some(dir) = path.parent() {
            if let Err(e) = std::fs::create_dir_all(dir) {
                stop_session(&conn, &session);
                return Err(format!("{}: {e}", dir.display()));
            }
        }
        let threads = std::thread::available_parallelism()
            .map(|n| n.get() as u32)
            .unwrap_or(1);
        let mut argv: Vec<std::ffi::OsString> = vec!["gst-launch-1.0".into(), "-e".into()];
        argv.extend(
            pipeline(
                node,
                encoder,
                hardware,
                self.microphone().as_deref(),
                threads,
                path,
            )
            .into_iter()
            .map(Into::into),
        );
        let argv: Vec<&std::ffi::OsStr> = argv.iter().map(|a| a.as_os_str()).collect();
        let process = match gio::Subprocess::newv(&argv, gio::SubprocessFlags::NONE) {
            Ok(p) => p,
            Err(e) => {
                stop_session(&conn, &session);
                return Err(e.to_string());
            }
        };
        // The compositor ending the session (its stream failed) ends
        // the recording, file finalized.
        let closed = {
            let weak = Rc::downgrade(self);
            conn.subscribe_to_signal(
                Some(MUTTER),
                Some("org.gnome.Mutter.ScreenCast.Session"),
                Some("Closed"),
                Some(&session),
                None,
                gio::DBusSignalFlags::NONE,
                move |_| {
                    // Not from inside this subscription's own callback:
                    // stopping drops it.
                    let weak = weak.clone();
                    glib::idle_add_local_once(move || {
                        if let Some(this) = weak.upgrade() {
                            this.stop(|_| {});
                        }
                    });
                },
            )
        };
        // GStreamer exiting on its own is a failed recording.
        {
            let weak = Rc::downgrade(self);
            let waiting = process.clone();
            glib::MainContext::default().spawn_local(async move {
                let _ = waiting.wait_future().await;
                let Some(this) = weak.upgrade() else { return };
                if this.generation.get() != generation {
                    return;
                }
                if !matches!(*this.phase.borrow(), Phase::Recording { .. }) {
                    return;
                }
                let phase = std::mem::replace(&mut *this.phase.borrow_mut(), Phase::Idle);
                if let Phase::Recording { conn, session, .. } = phase {
                    stop_session(&conn, &session);
                }
                eprintln!("tuna-shell-gtk: the screencast pipeline stopped on its own");
                if hardware {
                    HARDWARE_FAILED.store(true, Ordering::Relaxed);
                }
                this.emit_error(
                    "org.gnome.Shell.Screencast.Error.PipelineFailed",
                    "recording failed",
                );
                this.changed(false);
                (this.notify)("Screencast Failed", "");
            });
        }
        *self.phase.borrow_mut() = Phase::Recording {
            process,
            conn,
            session,
            path: path.to_owned(),
            _closed: closed,
        };
        eprintln!(
            "tuna-shell-gtk: recording {x},{y} {w}x{h} to {}",
            path.display()
        );
        Ok(())
    }

    /// End the recording: GStreamer finishes the file, then the session
    /// stops. `done` says whether a recording was saved.
    pub fn stop(self: &Rc<Self>, done: impl FnOnce(bool) + 'static) {
        let phase = std::mem::replace(&mut *self.phase.borrow_mut(), Phase::Stopping);
        let (process, conn, session, path) = match phase {
            Phase::Recording {
                process,
                conn,
                session,
                path,
                ..
            } => (process, conn, session, path),
            other => {
                // Starting or idle: nothing to finish yet.
                *self.phase.borrow_mut() = other;
                done(false);
                return;
            }
        };
        let this = self.clone();
        glib::MainContext::default().spawn_local(async move {
            // gst-launch -e turns SIGINT into EOS and exits once the
            // muxer has written the file out.
            process.send_signal(libc::SIGINT);
            let finished = glib::future_with_timeout(STOP_DEADLINE, process.wait_future())
                .await
                .is_ok();
            if !finished {
                process.force_exit();
            }
            stop_session(&conn, &session);
            *this.phase.borrow_mut() = Phase::Idle;
            this.changed(false);
            let saved = finished && path.exists();
            if saved {
                let name = path
                    .file_name()
                    .map(|n| n.to_string_lossy().into_owned())
                    .unwrap_or_default();
                eprintln!("tuna-shell-gtk: screencast saved to {}", path.display());
                (this.notify)("Screencast Recorded", &name);
            } else {
                (this.notify)("Screencast Failed", "");
            }
            done(saved);
        });
    }

    fn emit_error(&self, name: &str, message: &str) {
        if let Some(conn) = self.bus.borrow().as_ref() {
            let _ = conn.emit_signal(
                None,
                PATH,
                IFACE,
                "Error",
                Some(&(name, message).to_variant()),
            );
        }
    }
}

/// Stop a ScreenCast session, not waiting for the answer.
fn stop_session(conn: &gio::DBusConnection, session: &str) {
    conn.call(
        Some(MUTTER),
        session,
        "org.gnome.Mutter.ScreenCast.Session",
        "Stop",
        None,
        None,
        gio::DBusCallFlags::NONE,
        5_000,
        gio::Cancellable::NONE,
        |_| {},
    );
}

/// Own the recorder interface; external callers use the desktop portal.
pub fn serve(recorder: Rc<Recorder>) {
    let node = match gio::DBusNodeInfo::for_xml(XML) {
        Ok(node) => node,
        Err(e) => {
            eprintln!("tuna-shell-gtk: org.gnome.Shell.Screencast interface: {e}");
            return;
        }
    };
    let Some(info) = node.lookup_interface(IFACE) else {
        return;
    };
    let id = gio::bus_own_name(
        gio::BusType::Session,
        NAME,
        gio::BusNameOwnerFlags::NONE,
        move |conn, _| {
            *recorder.bus.borrow_mut() = Some(conn.clone());
            let registered = conn
                .register_object(PATH, &info)
                .method_call(move |_, _, _, _, _, _, invocation| {
                    // This recorder has a consent surface only through the
                    // screenshot UI. External callers use the desktop portal;
                    // proxying arbitrary D-Bus calls as the supervised shell
                    // would otherwise bypass the compositor's admission gate.
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.AccessDenied",
                        "screen recording requires the screenshot UI or desktop portal",
                    );
                })
                .property(|_, _, _, _, property| match property {
                    "ScreencastSupported" => supported().to_variant(),
                    _ => ().to_variant(),
                })
                .build();
            if let Err(e) = registered {
                eprintln!("tuna-shell-gtk: org.gnome.Shell.Screencast object: {e}");
            }
        },
        |_, _| {},
        |_, _| eprintln!("tuna-shell-gtk: org.gnome.Shell.Screencast is owned elsewhere"),
    );
    // Held for the session.
    let _ = id;
}

/// GNOME's elapsed-time label: `M:SS`.
pub fn elapsed(seconds: u64) -> String {
    format!("{}:{:02}", seconds / 60, seconds % 60)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn files_are_named_like_gnome() {
        let t = jiff::civil::date(2026, 10, 3).at(14, 5, 9, 0);
        let videos = Path::new("/home/u/Videos");
        assert_eq!(
            file_path(TEMPLATE, &t, videos),
            PathBuf::from("/home/u/Videos/Screencasts/Screencast From 2026-10-03 14-05-09.webm")
        );
        // The deprecated extension in the template, absolute names, %%.
        assert_eq!(
            file_path("/tmp/a %% b.webm", &t, videos),
            PathBuf::from("/tmp/a % b.webm")
        );
        assert_eq!(
            file_path("x%", &t, videos),
            PathBuf::from("/home/u/Videos/x%.webm")
        );
    }

    #[test]
    fn the_pipeline_is_gnomes_software_vp8() {
        let args = pipeline(
            42,
            None,
            false,
            None,
            2,
            Path::new("/v/Screencast From x.webm"),
        );
        let line = args.join(" ");
        assert!(
            line.starts_with("pipewiresrc path=42 do-timestamp=true"),
            "{line}"
        );
        assert!(
            line.contains("! vp8enc cpu-used=16 max-quantizer=17 deadline=1"),
            "{line}"
        );
        assert!(line.contains("threads=2"), "{line}");
        assert!(
            line.ends_with("! webmmux ! filesink location=/v/Screencast From x.webm"),
            "{line}"
        );
        // The file name stays one argument.
        assert_eq!(args.last().unwrap(), "location=/v/Screencast From x.webm");
        let custom = pipeline(
            1,
            Some("x264enc ! mp4mux"),
            true,
            Some(""),
            2,
            Path::new("/v/a.mp4"),
        )
        .join(" ");
        assert!(custom.contains("! x264enc ! mp4mux ! filesink"), "{custom}");
    }

    #[test]
    fn a_gpu_encoder_makes_mp4_without_vapostproc() {
        let line = pipeline(7, None, true, None, 16, Path::new("/v/a.mp4")).join(" ");
        assert!(
            line.contains("n-threads=4 ! video/x-raw,format=NV12"),
            "{line}"
        );
        assert!(line.contains("! vah264enc rate-control=cqp"), "{line}");
        assert!(line.contains("! h264parse ! mp4mux "), "{line}");
        assert!(!line.contains("vapostproc"), "{line}");
    }

    #[test]
    fn the_microphone_joins_the_muxer_only_when_asked() {
        let path = Path::new("/v/a.mp4");
        assert!(!pipeline(7, None, true, None, 4, path)
            .join(" ")
            .contains("pulsesrc"));
        let line = pipeline(7, None, true, Some(""), 4, path).join(" ");
        assert!(line.contains("! mp4mux name=mux "), "{line}");
        assert!(line.ends_with("! avenc_aac ! queue ! mux."), "{line}");
        let software = pipeline(7, None, false, Some("usb"), 4, path).join(" ");
        assert!(software.contains("! webmmux name=mux "), "{software}");
        assert!(
            software.contains("pulsesrc do-timestamp=true device=usb !"),
            "{software}"
        );
        assert!(software.ends_with("! opusenc ! queue ! mux."), "{software}");
    }

    #[test]
    fn show_pointer_decides_the_recordings_cursor_mode() {
        assert_eq!(cursor_mode(true), 1, "embedded in the frames");
        assert_eq!(cursor_mode(false), 0, "hidden");
    }

    #[test]
    fn the_indicator_counts_like_gnome() {
        assert_eq!(elapsed(0), "0:00");
        assert_eq!(elapsed(65), "1:05");
        assert_eq!(elapsed(600), "10:00");
    }
}
