//! Runs PipeWire filters: a `pipewire -c` of its own for each, for as long as it is wanted.
//!
//! [`Filters::keep`] says which filter there should be under a name, as often as anyone likes: only
//! a change does something. A filter that stops by itself starts again, later each time. All of
//! them end with the shell, and sound then goes straight to the device.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use serde_json::{Value, json};

use crate::audio_state::{AudioState, number};

const RESTART_FIRST: Duration = Duration::from_secs(2);
const RESTART_LAST: Duration = Duration::from_secs(300);

/// The configuration of a PipeWire that runs one filter-chain. PipeWire reads JSON.
pub fn config(filter: &Value) -> String {
    let config = json!({
        // Errors, in the log of the session.
        "context.properties": { "log.level": 1 },
        "context.spa-libs": {
            "audio.convert.*": "audioconvert/libspa-audioconvert",
            "support.*": "support/libspa-support",
        },
        "context.modules": [
            { "name": "libpipewire-module-rt", "flags": ["ifexists", "nofail"] },
            { "name": "libpipewire-module-protocol-native" },
            { "name": "libpipewire-module-client-node" },
            { "name": "libpipewire-module-adapter" },
            { "name": "libpipewire-module-filter-chain", "args": filter },
        ],
    });
    config.to_string()
}

/// Where a plugin of ours is: beside the program, for a build that isn't installed, or where
/// packages put it.
pub fn library(name: &str) -> Option<PathBuf> {
    let program = std::env::current_exe().ok()?;
    let beside = program.parent()?;
    [
        beside.join(name),
        beside.join("../libexec/tuna-audio").join(name),
        Path::new("/usr/libexec/tuna-audio").join(name),
    ]
    .into_iter()
    .find_map(|path| path.canonicalize().ok())
}

/// What filters need to know of the graph. The GTK shell shares the rest.
impl AudioState {
    pub fn objects(&self) -> impl Iterator<Item = &Value> {
        self.objects.values()
    }

    /// The id of the node with this name.
    pub fn node_named(&self, name: &str) -> Option<u64> {
        let mut all = self.objects.iter();
        all.find(|(_, o)| o["info"]["props"]["node.name"] == name)
            .map(|(id, _)| *id)
    }

    /// The node that sound goes to unless an app says otherwise.
    pub fn default_sink(&self) -> Option<&Value> {
        let name = self.default_name("default.audio.sink")?;
        self.objects().find(|o| {
            let props = &o["info"]["props"];
            props["media.class"] == "Audio/Sink" && props["node.name"] == name
        })
    }

    /// The device of an output node, and the port of it that is in use.
    pub fn route_in_use(&self, node: &Value) -> Option<(&Value, &Value)> {
        let (device, index, profile_device) = self.active_route(node)?;
        let device = self.objects.get(&device)?;
        let routes = device["info"]["params"]["Route"].as_array()?;
        let route = routes.iter().find(|r| {
            number(&r["index"]) == Some(index) && number(&r["device"]) == Some(profile_device)
        })?;
        Some((device, route))
    }
}

struct Filter {
    config: String,
    /// Stops the program when dropped.
    _task: Task,
    /// The last change, and the node it went to.
    sent: RefCell<Option<(u64, String)>>,
}

struct Task {
    wanted: Rc<Cell<bool>>,
    process: Rc<RefCell<Option<gio::Subprocess>>>,
}

impl Drop for Task {
    fn drop(&mut self) {
        self.wanted.set(false);
        if let Some(process) = self.process.borrow_mut().take() {
            process.send_signal(libc::SIGTERM);
        }
    }
}

#[derive(Default)]
pub struct Filters(RefCell<HashMap<String, Filter>>);

impl Filters {
    /// Runs the filter with this configuration, in place of another of the same name, or none.
    /// Names are file names.
    pub fn keep(&self, name: &str, config: Option<String>) {
        let mut all = self.0.borrow_mut();
        if all.get(name).map(|f| &f.config) == config.as_ref() {
            return;
        }
        // The old one is told to go before the new one starts.
        all.remove(name);
        if let Some(config) = config {
            let filter = Filter {
                _task: start(name.to_owned(), config.clone()),
                config,
                sent: RefCell::default(),
            };
            all.insert(name.to_owned(), filter);
        }
    }

    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    /// The parameters to give a running filter's node, if it doesn't have them: for `pw-cli
    /// set-param NODE Props`. `first` is what its configuration says.
    pub fn change(&self, name: &str, node: u64, params: String, first: &str) -> Option<String> {
        let all = self.0.borrow();
        let mut sent = all.get(name)?.sent.borrow_mut();
        // A filter that started again has another node.
        let has = match &*sent {
            Some((old, params)) if *old == node => params,
            _ => first,
        };
        if has == params {
            return None;
        }
        *sent = Some((node, params.clone()));
        Some(params)
    }
}

fn start(name: String, config: String) -> Task {
    let task = Task {
        wanted: Rc::new(Cell::new(true)),
        process: Rc::default(),
    };
    let (wanted, process) = (task.wanted.clone(), task.process.clone());
    glib::spawn_future_local(async move {
        let mut delay = RESTART_FIRST;
        while wanted.get() {
            let started = Instant::now();
            let child = match write(&name, &config).and_then(|path| spawn(&path)) {
                Ok(child) => child,
                // Without PipeWire or a folder to write to it won't work later either.
                Err(e) => return eprintln!("runa-tuna: sound filter {name}: {e}"),
            };
            process.replace(Some(child.clone()));
            let _ = child.wait_future().await;
            if !wanted.get() {
                return;
            }
            process.take();
            if started.elapsed() > RESTART_LAST {
                delay = RESTART_FIRST;
            }
            eprintln!("runa-tuna: sound filter {name} stopped, starts again in {delay:?}");
            glib::timeout_future(delay).await;
            delay = (delay * 2).min(RESTART_LAST);
        }
    });
    task
}

fn write(name: &str, config: &str) -> Result<PathBuf, String> {
    let dir = glib::user_runtime_dir().join("runa-tuna-filters");
    let path = dir.join(format!("{name}.conf"));
    let write = || {
        std::fs::create_dir_all(&dir)?;
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(0o600)
            .open(&path)?;
        file.write_all(config.as_bytes())
    };
    write().map_err(|e| format!("{}: {e}", path.display()))?;
    Ok(path)
}

fn spawn(config: &Path) -> Result<gio::Subprocess, String> {
    let launcher = gio::SubprocessLauncher::new(gio::SubprocessFlags::STDOUT_SILENCE);
    let shell = std::process::id() as libc::pid_t;
    // Runs between fork and exec, with system calls only. A filter doesn't outlive the shell.
    launcher.set_child_setup(move || unsafe {
        if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM, 0, 0, 0) != 0
            || libc::getppid() != shell
        {
            libc::_exit(127);
        }
    });
    let args = ["pipewire".as_ref(), "-c".as_ref(), config.as_os_str()];
    launcher.spawn(&args).map_err(|e| e.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_change_is_sent_once_to_each_node() {
        let filters = Filters::default();
        let change = |node, params: &str| filters.change("a", node, params.into(), "0.9");
        assert_eq!(change(5, "0.5"), None, "nothing runs");
        let filter = Filter {
            config: String::new(),
            _task: Task {
                wanted: Rc::default(),
                process: Rc::default(),
            },
            sent: RefCell::default(),
        };
        filters.0.borrow_mut().insert("a".into(), filter);
        assert_eq!(change(5, "0.9"), None, "it starts with that");
        assert_eq!(change(5, "0.5").as_deref(), Some("0.5"));
        assert_eq!(change(5, "0.5"), None);
        assert_eq!(change(5, "0.9").as_deref(), Some("0.9"));
        assert_eq!(change(5, "0.5").as_deref(), Some("0.5"));
        // Started again: back to what its configuration says.
        assert_eq!(change(6, "0.5").as_deref(), Some("0.5"));
        assert_eq!(change(7, "0.9"), None);
    }
}
