//! Authenticated GNOME RemoteDesktop sessions. The installed portal owns consent.
use super::remote_keymap::{CurrentKeymap, KeymapChange};
use super::*;
use std::os::unix::net::UnixStream;
use std::sync::atomic::AtomicU32;

/// The seat's lock keys, as `CapsLockState` and `NumLockState` report them.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub(crate) struct LockKeys {
    pub caps: bool,
    pub num: bool,
}

/// A keymap with its Caps Lock and Num Lock modifier masks.
type LockMasks = (Arc<str>, u32, u32);

/// The seat state the event loop publishes (the one EIS connections
/// report), read for the lock keys.
#[derive(Clone, Default)]
pub(crate) struct Keyboard {
    pub keymap: super::Keymap,
    pub modifiers: super::Modifiers,
    /// Published by the loop for `CurrentKeymap`.
    pub current: Arc<Mutex<CurrentKeymap>>,
    /// Compiled once per published keymap.
    masks: Arc<Mutex<Option<LockMasks>>>,
}

impl Keyboard {
    pub(crate) fn locks(&self) -> LockKeys {
        let Ok(keymap) = self.keymap.lock().map(|keymap| keymap.clone()) else {
            return LockKeys::default();
        };
        let Ok(mut masks) = self.masks.lock() else {
            return LockKeys::default();
        };
        if !matches!(&*masks, Some((text, ..)) if Arc::ptr_eq(text, &keymap)) {
            let (caps, num) = lock_masks(&keymap);
            *masks = Some((keymap, caps, num));
        }
        let locked = self.modifiers.lock().map_or(0, |mods| mods.locked);
        masks
            .as_ref()
            .map_or_else(LockKeys::default, |&(_, caps, num)| LockKeys {
                caps: locked & caps != 0,
                num: locked & num != 0,
            })
    }
}

/// `CurrentKeymap` as session `id` sees it: the layout's name and the
/// source, 1 for a keymap this session set.
fn current_keymap(keyboard: &Keyboard, id: u64) -> (String, u32) {
    keyboard.current.lock().map_or_else(
        |_| Default::default(),
        |current| (current.name.clone(), u32::from(current.session == Some(id))),
    )
}

fn current_keymap_dict((name, source): (String, u32)) -> HashMap<String, Variant<'static>> {
    let mut dict = HashMap::from([("source".to_owned(), Variant::from(source))]);
    if !name.is_empty() {
        dict.insert("name".to_owned(), Variant::from(name));
    }
    dict
}

fn owned_dict(
    dict: HashMap<String, Variant<'static>>,
) -> fdo::Result<HashMap<String, OwnedVariant>> {
    dict.into_iter()
        .map(|(name, value)| {
            OwnedVariant::try_from(value)
                .map(|value| (name, value))
                .map_err(|e| fdo::Error::Failed(e.to_string()))
        })
        .collect()
}

/// The keymap's Caps Lock and Num Lock modifier masks; zero for one it
/// lacks.
fn lock_masks(keymap: &str) -> (u32, u32) {
    use smithay::input::keyboard::xkb;
    let context = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
    let Some(keymap) = (!keymap.is_empty())
        .then(|| {
            xkb::Keymap::new_from_string(
                &context,
                keymap.to_owned(),
                xkb::KEYMAP_FORMAT_TEXT_V1,
                xkb::COMPILE_NO_FLAGS,
            )
        })
        .flatten()
    else {
        return (0, 0);
    };
    let mask = |name| 1u32.checked_shl(keymap.mod_get_index(name)).unwrap_or(0);
    (mask(xkb::MOD_NAME_CAPS), mask(xkb::MOD_NAME_NUM))
}

/// Tell each live grant's owner, and nobody else, which lock keys and
/// whether `CurrentKeymap` changed since the grant last heard. Called from the revocation scan; sending is
/// queued, so nothing waits on the bus.
pub(crate) fn publish_keyboard_changes<'a>(
    conn: &zbus::Connection,
    grants: impl IntoIterator<Item = &'a RemoteGrant>,
    keyboard: &Keyboard,
    authority: &crate::capture_security::Authority,
    signals: &crate::dbus_signals::SignalQueue,
) {
    if authority.unlocked().is_err() {
        return;
    }
    let locks = keyboard.locks();
    for grant in grants {
        if grant.stopped.load(Ordering::SeqCst) {
            continue;
        }
        let Ok(mut announced) = grant.locks.lock() else {
            continue;
        };
        let mut changed = HashMap::new();
        if announced.caps != locks.caps {
            changed.insert("CapsLockState", Variant::from(locks.caps));
        }
        if announced.num != locks.num {
            changed.insert("NumLockState", Variant::from(locks.num));
        }
        *announced = locks;
        let keymap = current_keymap(keyboard, grant.id);
        if let Ok(mut announced) = grant.keymap.lock() {
            if *announced != keymap {
                changed.insert(
                    "CurrentKeymap",
                    Variant::from(current_keymap_dict(keymap.clone())),
                );
                *announced = keymap;
            }
        }
        if changed.is_empty() {
            continue;
        }
        let path = format!("/org/gnome/Mutter/RemoteDesktop/Session/u{}", grant.id);
        let Ok(emitter) = SignalEmitter::new(conn, path) else {
            continue;
        };
        let Ok(owner) = zbus::names::BusName::try_from(grant.owner.clone()) else {
            continue;
        };
        let emitter = emitter.set_destination(owner);
        let (stopped, authority) = (grant.stopped.clone(), authority.clone());
        signals.emit(async move {
            // Revoked or locked while queued: say nothing.
            if stopped.load(Ordering::SeqCst) || authority.unlocked().is_err() {
                return Ok(());
            }
            fdo::Properties::properties_changed(
                &emitter,
                zbus::names::InterfaceName::from_static_str_unchecked(
                    "org.gnome.Mutter.RemoteDesktop.Session",
                ),
                changed,
                std::borrow::Cow::Borrowed(&[]),
            )
            .await
        });
    }
}

pub(crate) type RemoteSessions = Arc<Mutex<HashMap<String, RemoteGrant>>>;
#[derive(Clone)]
pub(crate) struct RemoteGrant {
    pub id: u64,
    pub owner: String,
    /// The desktop service `owner` passed admission as.
    pub caller: crate::capture_security::CaptureCaller,
    pub stopped: Arc<AtomicBool>,
    pub started: Arc<AtomicBool>,
    pub pending: Arc<AtomicU32>,
    eis_opened: Arc<AtomicBool>,
    pub clipboard: Arc<super::remote_clipboard::Shared>,
    /// The lock keys the owner was last told (`publish_keyboard_changes`).
    pub locks: Arc<Mutex<LockKeys>>,
    /// The `CurrentKeymap` the owner was last told.
    pub keymap: Arc<Mutex<(String, u32)>>,
    /// One of this session's keymap descriptors is being read.
    loading: Arc<AtomicBool>,
}

/// Input is queued with its revocable grant, never with caller-provided identity.
#[derive(Debug)]
pub enum Input {
    Key {
        evdev: u32,
        pressed: bool,
    },
    /// mutter's `notify_keyval`: resolved against the current layout on
    /// the loop, with Shift/AltGr around it for its level.
    Keysym {
        keysym: u32,
        pressed: bool,
    },
    Relative {
        dx: f64,
        dy: f64,
    },
    Absolute {
        x: f64,
        y: f64,
    },
    Button {
        button: u32,
        pressed: bool,
    },
    /// Smooth scrolling in pixels, or with `wheel` value120 steps.
    Axis {
        dx: f64,
        dy: f64,
        wheel: bool,
    },
    /// `NotifyTouchDown`/`Motion` in logical coordinates; `slot` is the
    /// caller's own slot, namespaced per session by the runtime.
    TouchDown {
        slot: u32,
        x: f64,
        y: f64,
    },
    TouchMotion {
        slot: u32,
        x: f64,
        y: f64,
    },
    TouchUp {
        slot: u32,
    },
}

/// Largest slot a caller may name (the runtime packs it under a
/// per-session prefix so it cannot collide with a physical contact).
pub(crate) const MAX_TOUCH_SLOT: u32 = 0xffff;
/// EIS contacts take the slots above the ones `NotifyTouch*` may name, so
/// one session's two paths never share a contact (mutter gives each its own
/// virtual touchscreen).
pub(crate) const EIS_TOUCH_SLOTS: u32 = MAX_TOUCH_SLOT + 1;

/// mutter's `MetaRemoteDesktopDeviceTypes`.
pub(crate) const DEVICE_KEYBOARD: u32 = 1;
pub(crate) const DEVICE_POINTER: u32 = 2;
pub(crate) const DEVICE_TOUCHSCREEN: u32 = 4;
const DEVICE_TYPES: u32 = DEVICE_KEYBOARD | DEVICE_POINTER | DEVICE_TOUCHSCREEN;

fn valid_slot(slot: u32) -> fdo::Result<u32> {
    if slot > MAX_TOUCH_SLOT {
        return Err(fdo::Error::InvalidArgs("touch slot out of range".into()));
    }
    Ok(slot)
}

pub(crate) struct RemoteDesktop {
    pub authority: crate::capture_security::Authority,
    pub remote: RemoteSessions,
    pub(super) captures: Sessions,
    pub outputs: Outputs,
    pub keyboard: Keyboard,
    pub to_loop: calloop::channel::Sender<ToLoop>,
    pub next_id: Arc<AtomicU64>,
    /// Wakes the revocation scan for the new grant.
    pub(crate) scan: Arc<super::ScanWake>,
}
#[derive(Clone)]
pub(crate) struct RemoteSession {
    pub grant: RemoteGrant,
    pub authority: crate::capture_security::Authority,
    pub(super) captures: Sessions,
    pub outputs: Outputs,
    pub keyboard: Keyboard,
    pub to_loop: calloop::channel::Sender<ToLoop>,
}
impl RemoteSession {
    fn admitted(&self, header: &zbus::message::Header<'_>, active: bool) -> fdo::Result<()> {
        if !crate::capture_security::owns_session(
            &self.grant.owner,
            header.sender().map(|s| s.as_str()),
            self.grant.stopped.load(Ordering::SeqCst),
        ) {
            return Err(crate::capture_security::denied(
                "remote session is not owned by caller",
            ));
        }
        self.authority.unlocked()?;
        if active && !self.grant.started.load(Ordering::SeqCst) {
            return Err(crate::capture_security::denied(
                "remote session has not started",
            ));
        }
        Ok(())
    }
    fn lock_keys(&self, header: Option<zbus::message::Header<'_>>) -> fdo::Result<LockKeys> {
        let header = header.ok_or_else(|| crate::capture_security::denied("unknown caller"))?;
        self.admitted(&header, false)?;
        Ok(self.keyboard.locks())
    }
    /// Have the loop change the seat's keymap, which checks the lock and
    /// revocation again.
    async fn change_keymap(&self, change: KeymapChange) -> fdo::Result<()> {
        let (reply, answer) = std::sync::mpsc::channel();
        self.to_loop
            .send(ToLoop::SetRemoteKeymap {
                session_id: self.grant.id,
                grant: self.grant.stopped.clone(),
                change,
                reply,
            })
            .map_err(|_| fdo::Error::Failed("compositor gone".into()))?;
        Ok(super::remote_keymap::off_executor(answer).await??)
    }
    fn send(&self, input: Input) -> fdo::Result<()> {
        queue_input(&self.grant, &self.to_loop, input)
    }
    /// Clipboard calls: the owner, unlocked and unrevoked (as mutter's
    /// `check_permission`), on an enabled clipboard.
    fn clipboard_admitted(&self, header: &zbus::message::Header<'_>) -> fdo::Result<()> {
        self.admitted(header, false)?;
        if !self.grant.clipboard.enabled() {
            return Err(fdo::Error::Failed("Clipboard not enabled".into()));
        }
        Ok(())
    }
    fn clipboard_request(&self, request: super::remote_clipboard::Request) -> fdo::Result<()> {
        self.to_loop
            .send(ToLoop::RemoteClipboard(request))
            .map_err(|_| fdo::Error::Failed("compositor gone".into()))
    }
    fn absolute(&self, stream_path: &str, x: f64, y: f64) -> fdo::Result<Input> {
        finite_pair(x, y)?;
        let captures = self
            .captures
            .lock()
            .map_err(|_| fdo::Error::Failed("capture registry unavailable".into()))?;
        for (capture, _) in captures.iter() {
            if !Arc::ptr_eq(&capture.stopped, &self.grant.stopped) {
                continue;
            }
            let streams = capture
                .streams
                .lock()
                .map_err(|_| fdo::Error::Failed("stream registry unavailable".into()))?;
            for (stream, iface) in streams.iter() {
                if iface.signal_emitter().path().as_str() != stream_path {
                    continue;
                }
                let parameters = stream.geometry();
                if x < 0.0
                    || y < 0.0
                    || x >= f64::from(parameters.size.0)
                    || y >= f64::from(parameters.size.1)
                {
                    return Err(fdo::Error::InvalidArgs(
                        "position outside granted stream".into(),
                    ));
                }
                return Ok(Input::Absolute {
                    x: x + f64::from(parameters.position.0),
                    y: y + f64::from(parameters.position.1),
                });
            }
        }
        Err(crate::capture_security::denied(
            "stream is not associated with this remote grant",
        ))
    }
}

pub(crate) fn queue_input(
    grant: &RemoteGrant,
    to_loop: &calloop::channel::Sender<ToLoop>,
    input: Input,
) -> fdo::Result<()> {
    if grant.stopped.load(Ordering::SeqCst) || !grant.started.load(Ordering::SeqCst) {
        return Err(crate::capture_security::denied("remote grant is inactive"));
    }
    let mut pending = grant.pending.load(Ordering::SeqCst);
    loop {
        let next = pending
            .checked_add(1)
            .filter(|next| *next <= 256)
            .ok_or_else(|| fdo::Error::LimitsExceeded("remote input queue full".into()))?;
        match grant
            .pending
            .compare_exchange_weak(pending, next, Ordering::SeqCst, Ordering::SeqCst)
        {
            Ok(_) => break,
            Err(current) => pending = current,
        }
    }
    if to_loop
        .send(ToLoop::RemoteInput {
            session_id: grant.id,
            grant: grant.stopped.clone(),
            pending: grant.pending.clone(),
            input,
        })
        .is_err()
    {
        grant.pending.fetch_sub(1, Ordering::SeqCst);
        return Err(fdo::Error::Failed("compositor gone".into()));
    }
    Ok(())
}

fn device_types(value: Option<&OwnedVariant>) -> fdo::Result<u32> {
    let types = value
        .map(u32::try_from)
        .transpose()
        .map_err(|_| fdo::Error::InvalidArgs("device-types must be unsigned".into()))?
        // mutter 51 `handle_connect_to_eis`: every device type by default.
        .unwrap_or(DEVICE_TYPES);
    if types == 0 || types & !DEVICE_TYPES != 0 {
        return Err(fdo::Error::InvalidArgs(
            "only keyboard, pointer and touchscreen are supported".into(),
        ));
    }
    Ok(types)
}

pub(crate) fn finite_pair(x: f64, y: f64) -> fdo::Result<()> {
    if !x.is_finite() || !y.is_finite() || x.abs() > 1_000_000.0 || y.abs() > 1_000_000.0 {
        return Err(fdo::Error::InvalidArgs(
            "input coordinates must be finite and bounded".into(),
        ));
    }
    Ok(())
}
pub(crate) fn valid_key(key: u32) -> fdo::Result<()> {
    if key > 0x2ff {
        return Err(fdo::Error::InvalidArgs("invalid evdev keycode".into()));
    }
    Ok(())
}
pub(crate) fn valid_button(button: i32) -> fdo::Result<u32> {
    if !(0x110..=0x11f).contains(&button) {
        return Err(fdo::Error::InvalidArgs("unsupported pointer button".into()));
    }
    Ok(button as u32)
}

impl RemoteGrant {
    /// A fresh, unstarted grant for the unique bus name `owner`, admitted
    /// as `caller`.
    pub(crate) fn new(
        id: u64,
        owner: String,
        caller: crate::capture_security::CaptureCaller,
    ) -> Self {
        Self {
            id,
            owner,
            caller,
            stopped: Arc::new(AtomicBool::new(false)),
            started: Arc::new(AtomicBool::new(false)),
            pending: Arc::new(AtomicU32::new(0)),
            eis_opened: Arc::new(AtomicBool::new(false)),
            clipboard: Default::default(),
            locks: Default::default(),
            keymap: Default::default(),
            loading: Default::default(),
        }
    }
}

#[interface(name = "org.gnome.Mutter.RemoteDesktop")]
impl RemoteDesktop {
    async fn create_session(
        &mut self,
        #[zbus(object_server)] server: &ObjectServer,
        #[zbus(connection)] conn: &zbus::Connection,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<OwnedObjectPath> {
        let (owner, caller) = self.authority.admit_remote(conn, &header).await?;
        if self
            .remote
            .lock()
            .map_or(true, |sessions| sessions.len() >= 64)
        {
            return Err(fdo::Error::LimitsExceeded(
                "too many remote sessions".into(),
            ));
        }
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let grant = RemoteGrant::new(id, owner, caller);
        // The properties start at what a read returns now.
        if let Ok(mut locks) = grant.locks.lock() {
            *locks = self.keyboard.locks();
        }
        if let Ok(mut keymap) = grant.keymap.lock() {
            *keymap = current_keymap(&self.keyboard, id);
        }
        let session_id = format!("tuna-remote-{id}");
        let path =
            OwnedObjectPath::try_from(format!("/org/gnome/Mutter/RemoteDesktop/Session/u{id}"))
                .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        server
            .at(
                &path,
                RemoteSession {
                    grant: grant.clone(),
                    authority: self.authority.clone(),
                    captures: self.captures.clone(),
                    outputs: self.outputs.clone(),
                    keyboard: self.keyboard.clone(),
                    to_loop: self.to_loop.clone(),
                },
            )
            .await?;
        self.remote
            .lock()
            .map_err(|_| fdo::Error::Failed("remote registry unavailable".into()))?
            .insert(session_id, grant);
        self.scan.notify();
        Ok(path)
    }
    #[zbus(property)]
    fn supported_device_types(&self) -> u32 {
        DEVICE_TYPES
    }
    #[zbus(property)]
    fn version(&self) -> i32 {
        2
    }
}

#[interface(name = "org.gnome.Mutter.RemoteDesktop.Session")]
impl RemoteSession {
    #[zbus(property)]
    fn session_id(&self) -> String {
        format!("tuna-remote-{}", self.grant.id)
    }
    /// Deprecated upstream. A denied read is also left out of `GetAll`.
    #[zbus(property)]
    fn caps_lock_state(
        &self,
        #[zbus(header)] header: Option<zbus::message::Header<'_>>,
    ) -> fdo::Result<bool> {
        Ok(self.lock_keys(header)?.caps)
    }
    #[zbus(property)]
    fn num_lock_state(
        &self,
        #[zbus(header)] header: Option<zbus::message::Header<'_>>,
    ) -> fdo::Result<bool> {
        Ok(self.lock_keys(header)?.num)
    }
    #[zbus(property)]
    fn keymap_capabilities(
        &self,
        #[zbus(header)] header: Option<zbus::message::Header<'_>>,
    ) -> fdo::Result<HashMap<String, OwnedVariant>> {
        let header = header.ok_or_else(|| crate::capture_security::denied("unknown caller"))?;
        self.admitted(&header, false)?;
        owned_dict(HashMap::from([
            (
                "supported-keymap-types".to_owned(),
                Variant::from(vec![0u32]),
            ),
            (
                "supported-xkb-keymap-formats".to_owned(),
                Variant::from(vec![1u32]),
            ),
        ]))
    }
    #[zbus(property)]
    fn current_keymap(
        &self,
        #[zbus(header)] header: Option<zbus::message::Header<'_>>,
    ) -> fdo::Result<HashMap<String, OwnedVariant>> {
        let header = header.ok_or_else(|| crate::capture_security::denied("unknown caller"))?;
        self.admitted(&header, false)?;
        owned_dict(current_keymap_dict(current_keymap(
            &self.keyboard,
            self.grant.id,
        )))
    }
    async fn set_keymap(
        &self,
        options: HashMap<String, OwnedVariant>,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, false)?;
        let Some(request) = super::remote_keymap::request(&options)? else {
            return self.change_keymap(KeymapChange::Reset).await;
        };
        // A stalled descriptor keeps its thread: one per session at most.
        if self.grant.loading.swap(true, Ordering::SeqCst) {
            return Err(fdo::Error::LimitsExceeded(
                "a keymap is already being read".into(),
            ));
        }
        let (reply, answer) = std::sync::mpsc::channel();
        let (fd, layout, loading) = (request.fd, request.layout, self.grant.loading.clone());
        let spawned = std::thread::Builder::new()
            .name("tuna-remote-keymap".into())
            .spawn(move || {
                let keymap = super::remote_keymap::load(fd, layout);
                loading.store(false, Ordering::SeqCst);
                let _ = reply.send(keymap);
            });
        if let Err(error) = spawned {
            self.grant.loading.store(false, Ordering::SeqCst);
            return Err(fdo::Error::Failed(error.to_string()));
        }
        let keymap = super::remote_keymap::off_executor(answer).await??;
        self.change_keymap(KeymapChange::Set {
            keymap,
            layout,
            lock: request.lock,
        })
        .await
    }
    async fn set_keymap_layout_index(
        &self,
        index: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, false)?;
        self.change_keymap(KeymapChange::Layout(index)).await
    }
    async fn start(&self, #[zbus(header)] header: zbus::message::Header<'_>) -> fdo::Result<()> {
        self.admitted(&header, false)?;
        if self.grant.started.swap(true, Ordering::SeqCst) {
            return Err(fdo::Error::Failed("remote session already started".into()));
        }
        let captures = self
            .captures
            .lock()
            .map_err(|_| fdo::Error::Failed("capture registry unavailable".into()))?
            .clone();
        for (capture, _) in captures {
            if Arc::ptr_eq(&capture.stopped, &self.grant.stopped) {
                capture.start_streams()?;
            }
        }
        Ok(())
    }
    async fn stop(&self, #[zbus(header)] header: zbus::message::Header<'_>) -> fdo::Result<()> {
        // grd disconnects its EIS client, which ends the grant here, and
        // then calls Stop (`grd_session_stop` in grd-session.c): the
        // owner's Stop of an ended grant has nothing left to do.
        if self.grant.stopped.load(Ordering::SeqCst)
            && header
                .sender()
                .is_some_and(|sender| sender.as_str() == self.grant.owner)
        {
            return Ok(());
        }
        self.admitted(&header, false)?;
        self.grant.stopped.store(true, Ordering::SeqCst);
        self.to_loop
            .send(ToLoop::RemoteStop {
                session_id: self.grant.id,
            })
            .map_err(|_| fdo::Error::Failed("compositor gone".into()))?;
        Ok(())
    }
    #[zbus(signal)]
    pub async fn closed(ctxt: &SignalEmitter<'_>) -> zbus::Result<()>;
    async fn notify_keyboard_keycode(
        &self,
        keycode: u32,
        state: bool,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        valid_key(keycode)?;
        self.send(Input::Key {
            evdev: keycode,
            pressed: state,
        })
    }
    async fn notify_keyboard_keysym(
        &self,
        keysym: u32,
        state: bool,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        self.send(Input::Keysym {
            keysym,
            pressed: state,
        })
    }
    async fn notify_pointer_button(
        &self,
        button: i32,
        state: bool,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        self.send(Input::Button {
            button: valid_button(button)?,
            pressed: state,
        })
    }
    async fn notify_pointer_motion_relative(
        &self,
        dx: f64,
        dy: f64,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        finite_pair(dx, dy)?;
        self.send(Input::Relative { dx, dy })
    }
    async fn notify_pointer_motion_absolute(
        &self,
        stream: String,
        x: f64,
        y: f64,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        self.send(self.absolute(&stream, x, y)?)
    }
    async fn notify_pointer_axis(
        &self,
        dx: f64,
        dy: f64,
        flags: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        finite_pair(dx, dy)?;
        if flags & !15 != 0 || (flags & 14).count_ones() > 1 {
            return Err(fdo::Error::InvalidArgs("invalid axis flags".into()));
        }
        self.send(Input::Axis {
            dx,
            dy,
            wheel: false,
        })
    }
    async fn notify_pointer_axis_discrete(
        &self,
        axis: u32,
        steps: i32,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        if axis > 1 || steps.unsigned_abs() > 1000 {
            return Err(fdo::Error::InvalidArgs("invalid discrete axis".into()));
        }
        let delta = f64::from(steps) * 120.0;
        self.send(Input::Axis {
            dx: if axis == 1 { delta } else { 0.0 },
            dy: if axis == 0 { delta } else { 0.0 },
            wheel: true,
        })
    }
    async fn notify_touch_down(
        &self,
        stream: String,
        slot: u32,
        x: f64,
        y: f64,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        let slot = valid_slot(slot)?;
        match self.absolute(&stream, x, y)? {
            Input::Absolute { x, y } => self.send(Input::TouchDown { slot, x, y }),
            _ => Err(fdo::Error::Failed("unexpected position".into())),
        }
    }
    async fn notify_touch_motion(
        &self,
        stream: String,
        slot: u32,
        x: f64,
        y: f64,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        let slot = valid_slot(slot)?;
        match self.absolute(&stream, x, y)? {
            Input::Absolute { x, y } => self.send(Input::TouchMotion { slot, x, y }),
            _ => Err(fdo::Error::Failed("unexpected position".into())),
        }
    }
    async fn notify_touch_up(
        &self,
        slot: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, true)?;
        self.send(Input::TouchUp {
            slot: valid_slot(slot)?,
        })
    }
    #[zbus(name = "ConnectToEIS")]
    async fn connect_to_eis(
        &self,
        options: HashMap<String, OwnedVariant>,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<zbus::OwnedFd> {
        // Mutter's handle_connect_to_eis has no started check: grd
        // connects before Start; input waits for it (remote_eis.rs).
        self.admitted(&header, false)?;
        let types = device_types(options.get("device-types"))?;
        if self.grant.eis_opened.swap(true, Ordering::SeqCst) {
            return Err(fdo::Error::LimitsExceeded(
                "one EIS connection per remote session".into(),
            ));
        }
        let result = (|| {
            let (server, client) =
                UnixStream::pair().map_err(|e| fdo::Error::Failed(e.to_string()))?;
            let (reply, answer) = std::sync::mpsc::channel();
            self.to_loop
                .send(ToLoop::RemoteKeymap { reply })
                .map_err(|_| fdo::Error::Failed("compositor gone".into()))?;
            let (keymap, modifiers) = answer
                .recv_timeout(std::time::Duration::from_secs(2))
                .map_err(|_| fdo::Error::Failed("keyboard unavailable".into()))?;
            self.authority.unlocked()?;
            super::remote_eis::start(
                server,
                self.grant.clone(),
                types,
                keymap,
                modifiers,
                self.outputs.clone(),
                self.to_loop.clone(),
            )
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
            Ok(std::os::fd::OwnedFd::from(client).into())
        })();
        if result.is_err() {
            self.grant.eis_opened.store(false, Ordering::SeqCst);
        }
        result
    }
    #[zbus(signal)]
    pub async fn selection_owner_changed(
        ctxt: &SignalEmitter<'_>,
        options: HashMap<String, OwnedVariant>,
    ) -> zbus::Result<()>;
    #[zbus(signal)]
    pub async fn selection_transfer(
        ctxt: &SignalEmitter<'_>,
        mime_type: &str,
        serial: u32,
    ) -> zbus::Result<()>;
    /// mutter's `meta_clipboard_session_enable`: optionally take the
    /// selection at once, otherwise hear about the current owner.
    async fn enable_clipboard(
        &self,
        options: HashMap<String, OwnedVariant>,
        #[zbus(header)] header: zbus::message::Header<'_>,
        #[zbus(signal_emitter)] ctxt: SignalEmitter<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, false)?;
        let mime_types = super::remote_clipboard::mime_types(&options)?;
        if !self.grant.clipboard.enable() {
            return Err(fdo::Error::Failed("Already enabled".into()));
        }
        // Signals go to the session's owner only, as mutter emits them.
        let destination = zbus::names::BusName::try_from(self.grant.owner.clone())
            .map_err(|e| fdo::Error::Failed(e.to_string()))?;
        let request = super::remote_clipboard::Request::Enable {
            session_id: self.grant.id,
            stopped: self.grant.stopped.clone(),
            shared: self.grant.clipboard.clone(),
            signal: ctxt.to_owned().set_destination(destination),
            mime_types,
        };
        if self.to_loop.send(ToLoop::RemoteClipboard(request)).is_err() {
            self.grant.clipboard.disable();
            return Err(fdo::Error::Failed("compositor gone".into()));
        }
        Ok(())
    }
    async fn disable_clipboard(
        &self,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.admitted(&header, false)?;
        if !self.grant.clipboard.disable() {
            return Err(fdo::Error::Failed("Was not enabled".into()));
        }
        self.clipboard_request(super::remote_clipboard::Request::Disable {
            session_id: self.grant.id,
        })
    }
    async fn set_selection(
        &self,
        options: HashMap<String, OwnedVariant>,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.clipboard_admitted(&header)?;
        let mime_types = super::remote_clipboard::mime_types(&options)
            .map_err(|e| fdo::Error::InvalidArgs(format!("Invalid format list: {e}")))?;
        self.clipboard_request(super::remote_clipboard::Request::SetSelection {
            session_id: self.grant.id,
            mime_types,
        })
    }
    /// A pipe for the data a local client asked for with `serial`.
    async fn selection_write(
        &self,
        serial: u32,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<zbus::OwnedFd> {
        self.clipboard_admitted(&header)?;
        super::remote_clipboard::selection_write(&self.grant.clipboard, &self.grant.stopped, serial)
            .map(Into::into)
    }
    async fn selection_write_done(
        &self,
        _serial: u32,
        _success: bool,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<()> {
        self.clipboard_admitted(&header)
    }
    /// A pipe carrying the local selection in `mime_type`.
    async fn selection_read(
        &self,
        mime_type: String,
        #[zbus(header)] header: zbus::message::Header<'_>,
    ) -> fdo::Result<zbus::OwnedFd> {
        self.clipboard_admitted(&header)?;
        super::remote_clipboard::valid_mime_type(&mime_type)?;
        let shared = &self.grant.clipboard;
        let (local, source) = super::remote_clipboard::begin_read(shared)?.split();
        let (reply, answer) = std::sync::mpsc::channel();
        let request = super::remote_clipboard::Request::Read {
            session_id: self.grant.id,
            mime_type,
            fd: local,
            reply,
        };
        let accepted = if self.to_loop.send(ToLoop::RemoteClipboard(request)).is_err() {
            Err(fdo::Error::Failed("compositor gone".into()))
        } else {
            answer
                .recv_timeout(std::time::Duration::from_secs(2))
                .unwrap_or_else(|_| Err(fdo::Error::Failed("selection unavailable".into())))
        };
        if let Err(error) = accepted {
            super::remote_clipboard::abort_read(shared);
            return Err(error);
        }
        super::remote_clipboard::finish_read(shared, &self.grant.stopped, source).map(Into::into)
    }
}
#[cfg(test)]
mod tests {
    #[test]
    fn touch_slots_are_bounded() {
        assert_eq!(valid_slot(0).unwrap(), 0);
        assert_eq!(valid_slot(MAX_TOUCH_SLOT).unwrap(), MAX_TOUCH_SLOT);
        assert!(valid_slot(MAX_TOUCH_SLOT + 1).is_err());
        assert!(valid_slot(u32::MAX).is_err());
    }

    use super::*;
    #[test]
    fn session_introspection_uses_gnome_eis_acronym() {
        let (sender, _receiver) = calloop::channel::channel();
        let session = RemoteSession {
            grant: RemoteGrant {
                id: 1,
                owner: ":1.1".into(),
                caller: crate::capture_security::CaptureCaller::Portal,
                stopped: Arc::new(AtomicBool::new(false)),
                started: Arc::new(AtomicBool::new(false)),
                pending: Arc::new(AtomicU32::new(0)),
                eis_opened: Arc::new(AtomicBool::new(false)),
                clipboard: Default::default(),
                locks: Default::default(),
                keymap: Default::default(),
                loading: Default::default(),
            },
            keyboard: Default::default(),
            authority: Default::default(),
            captures: Default::default(),
            outputs: Default::default(),
            to_loop: sender,
        };
        let mut xml = String::new();
        zbus::object_server::Interface::introspect_to_writer(&session, &mut xml, 0);
        assert!(xml.contains("method name=\"ConnectToEIS\""));
        assert!(!xml.contains("method name=\"ConnectToEis\""));
    }
    #[test]
    fn selected_capabilities_reject_malformed_or_unadvertised_types() {
        // mutter 51 `handle_connect_to_eis`: every device type by default.
        assert_eq!(device_types(None).unwrap(), 7);
        for allowed in 1u32..=7 {
            assert_eq!(
                device_types(Some(&OwnedVariant::from(allowed))).unwrap(),
                allowed
            );
        }
        for denied in [0u32, 8, 9, u32::MAX] {
            assert!(device_types(Some(&OwnedVariant::from(denied))).is_err());
        }
        assert!(device_types(Some(&OwnedVariant::from(true))).is_err());
    }
    #[test]
    fn queue_bound_revocation_and_channel_failure_are_enforced() {
        let grant = RemoteGrant {
            id: 1,
            owner: ":1.1".into(),
            caller: crate::capture_security::CaptureCaller::Portal,
            stopped: Arc::new(AtomicBool::new(false)),
            started: Arc::new(AtomicBool::new(true)),
            pending: Arc::new(AtomicU32::new(0)),
            eis_opened: Arc::new(AtomicBool::new(false)),
            clipboard: Default::default(),
            locks: Default::default(),
            keymap: Default::default(),
            loading: Default::default(),
        };
        let (sender, receiver) = calloop::channel::channel();
        for _ in 0..256 {
            queue_input(&grant, &sender, Input::Relative { dx: 1.0, dy: 0.0 }).unwrap();
        }
        assert!(queue_input(&grant, &sender, Input::Relative { dx: 1.0, dy: 0.0 }).is_err());
        assert_eq!(grant.pending.load(Ordering::SeqCst), 256);
        grant.pending.store(0, Ordering::SeqCst);
        grant.stopped.store(true, Ordering::SeqCst);
        assert!(queue_input(&grant, &sender, Input::Relative { dx: 1.0, dy: 0.0 }).is_err());
        assert_eq!(grant.pending.load(Ordering::SeqCst), 0);
        grant.stopped.store(false, Ordering::SeqCst);
        drop(receiver);
        assert!(queue_input(&grant, &sender, Input::Relative { dx: 1.0, dy: 0.0 }).is_err());
        assert_eq!(grant.pending.load(Ordering::SeqCst), 0);
    }
    #[test]
    fn remote_coordinates_and_codes_are_bounded() {
        assert!(finite_pair(0.0, -32.0).is_ok());
        for bad in [f64::NAN, f64::INFINITY, -f64::INFINITY, 1_000_001.0] {
            assert!(finite_pair(bad, 0.0).is_err());
        }
        assert!(valid_key(0x2ff).is_ok());
        assert!(valid_key(0x300).is_err());
        assert_eq!(valid_button(0x110).unwrap(), 0x110);
        assert!(valid_button(-1).is_err());
    }
}
