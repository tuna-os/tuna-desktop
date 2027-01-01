//! A development session is a user registration plus the CLI's stderr socket.
//! The shell only connects out to the socket named by a private request.

use tuna_extension::dev_dir as transport;

use std::cell::Cell;
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io;
use std::net::Shutdown;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::{
    fs::{FileTypeExt, MetadataExt},
    net::UnixStream,
};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::rc::Rc;

use rustix::net::{self, AddressFamily, SendFlags, SocketAddrUnix, SocketFlags, SocketType};
use tuna_extension::discovery::{self, Installed, Origin};
use tuna_extension::manifest::Manifest;
use tuna_extension::protocol::Event;

use super::host::SHELL;

const BINARY_ID: &str = "org.tuna.extensions.Development";

pub(super) fn directory() -> io::Result<PathBuf> {
    transport::directory().map(|(path, _)| path)
}

fn open_request_dir(dir: &Path) -> io::Result<File> {
    match dir.parent() {
        Some(runtime) if dir.file_name() == Some(OsStr::new(transport::SUBDIR)) => {
            transport::open_directory(runtime, false)
        }
        _ => Err(invalid("not an extension development directory")),
    }
}

fn request_name(name: &OsStr) -> bool {
    let name = Path::new(name);
    name.extension() == Some(OsStr::new(transport::REQUEST_EXT))
        && name
            .file_stem()
            .and_then(OsStr::to_str)
            .is_some_and(|token| {
                token.len() == transport::TOKEN_HEX_LEN
                    && token
                        .bytes()
                        .all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
}

pub(super) fn pending(dir: &Path) -> impl Iterator<Item = PathBuf> + '_ {
    open_request_dir(dir)
        .and_then(|file| fs::read_dir(transport::pinned_path(&file)))
        .into_iter()
        .flatten()
        .filter_map(move |entry| {
            let entry = entry.ok()?;
            let name = entry.file_name();
            (request_name(&name) && entry.file_type().ok()?.is_symlink()).then(|| dir.join(name))
        })
}

pub(super) fn accept(path: &Path) -> io::Result<(Installed, Lease)> {
    let Some((dir, name)) = path.parent().zip(path.file_name()) else {
        return Err(invalid("not an extension development request"));
    };
    if !request_name(name) {
        return Err(invalid("not an extension development request"));
    }
    let dir = open_request_dir(dir)?;
    let request = transport::pinned_path(&dir).join(name);
    let target = fs::read_link(&request)?;
    let stream = connect(&request.with_extension(transport::SOCKET_EXT));
    // This is a one-shot request, even if its CLI has gone away. Do not
    // remove anything until read_link confirms it is a registration link.
    let removed = fs::remove_file(request).or_else(|err| match err.kind() {
        io::ErrorKind::NotFound => Ok(()), // the CLI may have cleaned up first
        _ => Err(err),
    });
    let mut lease = Lease::new(stream?);
    match removed.and_then(|()| installed(target)) {
        Ok(installed) => Ok((installed, lease)),
        Err(err) => {
            lease.reject(&err.to_string());
            Err(err)
        }
    }
}

fn connect(path: &Path) -> io::Result<UnixStream> {
    let meta = fs::symlink_metadata(path)?;
    if !meta.file_type().is_socket() || meta.uid() != rustix::process::geteuid().as_raw() {
        return Err(invalid(
            "development listener is not a socket owned by this user",
        ));
    }
    // A full or broken listener must not stall the shell's main loop.
    let socket = net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::NONBLOCK | SocketFlags::CLOEXEC,
        None,
    )?;
    net::connect(&socket, &SocketAddrUnix::new(path)?)?;
    let stream = UnixStream::from(socket);
    transport::check_peer(&stream)?;
    // Child stderr should be able to write normally. Handshakes below
    // still use a per-send nonblocking flag.
    stream.set_nonblocking(false)?;
    Ok(stream)
}

fn invalid(message: impl Into<Box<dyn std::error::Error + Send + Sync>>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

fn installed(path: PathBuf) -> io::Result<Installed> {
    if !path.is_absolute() {
        return Err(invalid("development extension path must be absolute"));
    }
    let origin = Origin::User;
    let manifest = if path.extension() == Some(OsStr::new("toml")) {
        discovery::read_manifest(&path, origin)
            .map_err(|err| invalid(format!("{}: {err}", path.display())))?
    } else {
        let meta = fs::metadata(&path)
            .map_err(|err| io::Error::new(err.kind(), format!("{}: {err}", path.display())))?;
        if !meta.is_file() || meta.mode() & 0o111 == 0 {
            return Err(invalid(format!(
                "{} is not an executable regular file",
                path.display()
            )));
        }
        Manifest {
            id: BINARY_ID.into(),
            name: "Development Extension".into(),
            description: String::new(),
            exec: path.clone(),
            api: tuna_extension::API_VERSION,
            capabilities: Default::default(),
            license: String::new(),
            url: String::new(),
            gnome_uuids: Vec::new(),
            supersedes_tray_items: Vec::new(),
            search_prefix: None,
            icon: None,
            settings: None,
            sandbox: None,
            screenshots: Vec::new(),
            overlay: Default::default(),
        }
    };
    Ok(Installed {
        manifest,
        path,
        origin,
    })
}

fn bounded_reason(reason: &str) -> &[u8] {
    let mut end = reason.len().min(transport::MAX_REFUSAL_BYTES);
    while !reason.is_char_boundary(end) {
        end -= 1;
    }
    &reason.as_bytes()[..end]
}

pub(super) struct Lease {
    stream: UnixStream,
    watch: Option<Rc<Cell<Option<glib::SourceId>>>>,
}

impl Lease {
    pub(super) fn new(stream: UnixStream) -> Self {
        Self {
            stream,
            watch: None,
        }
    }

    fn send(&self, bytes: &[u8]) -> io::Result<()> {
        let sent = net::send(
            &self.stream,
            bytes,
            SendFlags::DONTWAIT | SendFlags::NOSIGNAL,
        )?;
        if sent != bytes.len() {
            return Err(io::ErrorKind::WriteZero.into());
        }
        Ok(())
    }

    pub(super) fn accept(&mut self) -> io::Result<()> {
        self.send(&[transport::ACCEPTED])
    }

    pub(super) fn reject(&mut self, reason: &str) {
        let reason = bounded_reason(reason);
        let mut bytes = [0; 1 + transport::MAX_REFUSAL_BYTES];
        bytes[0] = transport::REFUSED;
        let end = 1 + reason.len();
        bytes[1..end].copy_from_slice(reason);
        let _ = self.send(&bytes[..end]);
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    /// Notify an accepted client of a spawn failure without ending the lease.
    pub(super) fn report_failure(&self, reason: &str) {
        const PREFIX: &[u8] = concat!(env!("CARGO_PKG_NAME"), ": ").as_bytes();
        let reason = bounded_reason(reason);
        let mut bytes = [0; PREFIX.len() + transport::MAX_REFUSAL_BYTES + 1];
        bytes[..PREFIX.len()].copy_from_slice(PREFIX);
        let end = PREFIX.len() + reason.len();
        bytes[PREFIX.len()..end].copy_from_slice(reason);
        bytes[end] = b'\n';
        let _ = self.send(&bytes[..=end]);
    }

    /// Tell the client what the shell answered hello with. Every line is
    /// the shell's own, so nothing here needs bounding or cleaning.
    pub(super) fn report_welcome(&self, id: &str, welcome: &Event) {
        let Event::Welcome {
            api,
            granted,
            features,
        } = welcome
        else {
            return;
        };
        let list = |names: Vec<&str>| match names.as_slice() {
            [] => "none".to_owned(),
            names => names.join(", "),
        };
        let granted = list(granted.iter().map(|c| c.as_str()).collect());
        let features = list(features.iter().map(String::as_str).collect());
        // One send, so the extension's own stderr cannot split the lines.
        let _ = self.send(
            format!(
                "{SHELL}: {id} started with extension API {api}\n\
                 {SHELL}: capabilities: {granted}\n\
                 {SHELL}: features: {features}\n"
            )
            .as_bytes(),
        );
    }

    pub(super) fn stderr(&self) -> io::Result<Stdio> {
        Ok(Stdio::from(OwnedFd::from(self.stream.try_clone()?)))
    }

    pub(super) fn on_disconnect(&mut self, f: impl FnOnce() + 'static) {
        self.remove_watch();
        let watch = Rc::new(Cell::new(None));
        let active = watch.clone();
        let mut f = Some(f);
        let id = crate::fd_watch::add_local(
            self.stream.as_raw_fd(),
            glib::IOCondition::IN | glib::IOCondition::HUP | glib::IOCondition::ERR,
            move |_, _| {
                // The CLI never writes. Data is as terminal as HUP. The
                // callback may drop the lease before the source returns Break.
                active.take();
                if let Some(f) = f.take() {
                    f();
                }
                glib::ControlFlow::Break
            },
        );
        watch.set(Some(id));
        self.watch = Some(watch);
    }

    fn remove_watch(&mut self) {
        if let Some(id) = self.watch.take().and_then(|watch| watch.take()) {
            id.remove();
        }
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.remove_watch();
        // A child can still have a copy of this socket as its stderr.
        let _ = self.stream.shutdown(Shutdown::Both);
    }
}

#[cfg(test)]
mod tests {
    use std::io::Read;
    use std::os::unix::{
        fs::{symlink, PermissionsExt},
        net::UnixListener,
    };
    use std::time::Duration;

    use super::*;

    fn private_runtime() -> tempfile::TempDir {
        let runtime = tempfile::tempdir().unwrap();
        fs::set_permissions(runtime.path(), fs::Permissions::from_mode(0o700)).unwrap();
        runtime
    }

    #[test]
    fn only_strictly_named_registration_links_are_discovered_and_consumed() {
        let runtime = private_runtime();
        transport::open_directory(runtime.path(), true).unwrap();
        let dir = runtime.path().join(transport::SUBDIR);
        let request = dir.join("0123456789abcdef.request");
        let unrelated = dir.join("bad.token.request");
        let regular = dir.join("fedcba9876543210.request");
        fs::write(&regular, "not a symlink").unwrap();
        symlink("/missing", &unrelated).unwrap();
        symlink("/missing", &request).unwrap();
        let mut requests = pending(&dir);
        assert_eq!(requests.next().as_ref(), Some(&request));
        assert_eq!(requests.next(), None);
        assert!(accept(&regular).is_err());
        assert!(accept(&unrelated).is_err());
        assert!(accept(&request).is_err()); // no listening peer
        assert!(fs::symlink_metadata(&request).is_err());
        assert!(fs::read_link(&unrelated).is_ok());
        assert_eq!(fs::read_to_string(&regular).unwrap(), "not a symlink");
    }

    #[test]
    fn dev_manifest_keeps_the_requested_path_and_resolves_exec_beside_it() {
        let project = tempfile::tempdir().unwrap();
        let target = tempfile::tempdir().unwrap();
        let source = target.path().join("source");
        fs::write(
            &source,
            "id = 'org.tuna.Test'\nname = 'Test'\nexec = 'rebuild'\napi = 1\n",
        )
        .unwrap();
        let path = project.path().join("org.tuna.Test.toml");
        symlink(source, &path).unwrap();
        let found = installed(path.clone()).unwrap();
        assert_eq!(found.path, path);
        assert_eq!(found.manifest.exec, project.path().join("rebuild"));
    }

    #[test]
    fn bare_executable_uses_fixed_id_and_keeps_the_rebuild_symlink() {
        let project = tempfile::tempdir().unwrap();
        let build = project.path().join("build");
        let path = project.path().join("run");
        fs::write(&build, "#!/bin/sh\n").unwrap();
        fs::set_permissions(&build, fs::Permissions::from_mode(0o700)).unwrap();
        symlink(build, &path).unwrap();
        let found = installed(path.clone()).unwrap();
        assert_eq!(found.manifest.exec, path);
        assert_eq!(found.manifest.id, "org.tuna.extensions.Development");
        assert!(found.manifest.capabilities.is_empty());
    }

    #[test]
    fn fifo_manifest_is_refused_and_registration_is_removed() {
        use std::ffi::CString;
        use std::os::unix::ffi::OsStrExt;

        let runtime = private_runtime();
        let pinned = transport::open_directory(runtime.path(), true).unwrap();
        let fifo = runtime.path().join("org.tuna.Fifo.toml");
        let fifo_c = CString::new(fifo.as_os_str().as_bytes()).unwrap();
        // SAFETY: fifo_c holds a valid C path for the call.
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        let request = runtime
            .path()
            .join(transport::SUBDIR)
            .join("0123456789abcdef.request");
        let listener =
            UnixListener::bind(transport::pinned_path(&pinned).join("0123456789abcdef.sock"))
                .unwrap();
        listener.set_nonblocking(true).unwrap();
        symlink(&fifo, &request).unwrap();
        assert!(accept(&request).is_err());
        assert!(fs::symlink_metadata(&request).is_err());
        assert!(fs::symlink_metadata(&fifo).is_ok());
        let (mut cli, _) = listener.accept().unwrap();
        cli.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut response = Vec::new();
        cli.read_to_end(&mut response).unwrap();
        assert_eq!(response[0], transport::REFUSED);
        assert!(std::str::from_utf8(&response[1..])
            .unwrap()
            .contains("org.tuna.Fifo.toml"));
    }

    #[test]
    fn dropping_lease_signals_eof_even_while_child_holds_stderr() {
        let (stream, mut cli) = UnixStream::pair().unwrap();
        cli.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let mut lease = Lease::new(stream);
        let stderr = lease.stderr().unwrap();
        lease.accept().unwrap();
        drop(lease);
        let mut response = Vec::new();
        cli.read_to_end(&mut response).unwrap();
        assert_eq!(response, [transport::ACCEPTED]);
        drop(stderr);
    }
}
