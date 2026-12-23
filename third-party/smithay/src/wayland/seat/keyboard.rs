use std::{
    collections::HashMap,
    fmt,
    sync::atomic::Ordering,
    time::{Duration, Instant},
};

use tracing::{instrument, trace, warn};
use wayland_server::{
    backend::{ClientId, ObjectId},
    protocol::{
        wl_keyboard::{self, KeyState as WlKeyState, WlKeyboard},
        wl_surface::WlSurface,
    },
    Client, Dispatch, DisplayHandle, Resource,
};

use super::WaylandFocus;
use crate::{
    backend::input::{KeyState, Keycode},
    input::{
        keyboard::{KeyboardHandle, KeyboardTarget, KeysymHandle, ModifiersState},
        Seat, SeatHandler, SeatState,
    },
    utils::{iter::new_locked_obj_iter_from_vec, Serial, SERIAL_COUNTER},
    wayland::{input_method::InputMethodSeat, text_input::TextInputSeat},
};

/// The `wl_keyboard` version whose clients take a held key's repeats from the
/// seat, as `key_state.repeated`, instead of repeating it themselves.
const SEAT_REPEAT_VERSION: u32 = 10;

/// Tell `kbd` the repeat rate and delay: none from [`SEAT_REPEAT_VERSION`]
/// on, as Mutter's `notify_key_repeat_for_resource`, since the seat repeats.
pub(crate) fn send_repeat_info(kbd: &WlKeyboard, rate: i32, delay: i32) {
    if kbd.version() >= SEAT_REPEAT_VERSION {
        kbd.repeat_info(0, 0);
    } else if kbd.version() >= 4 {
        kbd.repeat_info(rate, delay);
    }
}

/// A key held on the focused surface and when it repeats next.
#[derive(Debug)]
struct HeldKey {
    surface: WlSurface,
    keycode: Keycode,
    /// The press's event time, and when it was sent.
    time: u32,
    sent: Instant,
    next: Instant,
}

/// The seat's own key repeat, for `wl_keyboard` version 10 clients.
///
/// Taken while the keyboard's internal lock is held, never before it.
#[derive(Debug)]
pub(crate) struct SeatKeyRepeat {
    rate: i32,
    delay: i32,
    held: Option<HeldKey>,
}

impl SeatKeyRepeat {
    pub(crate) fn new(rate: i32, delay: i32) -> Self {
        SeatKeyRepeat {
            rate,
            delay,
            held: None,
        }
    }

    pub(crate) fn configure(&mut self, rate: i32, delay: i32) {
        self.rate = rate;
        self.delay = delay;
        if self.interval().is_none() {
            self.held = None;
        }
    }

    pub(crate) fn cancel(&mut self) {
        self.held = None;
    }

    /// The time between repeats, or `None` with repeat turned off.
    fn interval(&self) -> Option<Duration> {
        let rate = u32::try_from(self.rate).ok().filter(|rate| *rate > 0)?;
        Some(Duration::from_secs(1) / rate)
    }

    fn press(&mut self, surface: &WlSurface, keycode: Keycode, time: u32) {
        let sent = Instant::now();
        self.held = self.interval().map(|_| HeldKey {
            surface: surface.clone(),
            keycode,
            time,
            sent,
            next: sent + Duration::from_millis(self.delay.max(0) as u64),
        });
    }

    fn release(&mut self, keycode: Keycode) {
        if self.held.as_ref().is_some_and(|held| held.keycode == keycode) {
            self.held = None;
        }
    }

    /// The repeat due at `now` as (surface, key, event time), scheduling the
    /// next one. A late caller gets one repeat, not those it missed.
    fn due(&mut self, now: Instant) -> Option<(WlSurface, Keycode, u32)> {
        let interval = self.interval()?;
        let held = self.held.as_mut().filter(|held| held.next <= now)?;
        held.next += interval;
        if held.next <= now {
            held.next = now + interval;
        }
        let elapsed = now.saturating_duration_since(held.sent).as_millis() as u32;
        Some((
            held.surface.clone(),
            held.keycode,
            held.time.wrapping_add(elapsed),
        ))
    }
}

/// Read-only evidence for one live `wl_keyboard` binding, not client consumption.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardDeliveryResource {
    /// Actual backend-generational resource identity.
    pub resource_id: ObjectId,
    /// Observer generation, never reused within this keyboard handle.
    pub binding_generation: u64,
    /// Number of actual `wl_keyboard.key` server sends.
    pub emitted_key_events: u64,
}

/// One live client's keyboard bindings. Consumers must compare the complete
/// identity and binding set, not interpret missing/recreated bindings as zero.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyboardDeliverySnapshot {
    /// Actual backend-generational connection identity.
    pub client_id: ClientId,
    /// Generation of this client's live binding cohort. Retiring its last
    /// binding invalidates this generation even if the connection survives.
    pub connection_generation: u64,
    /// All live bindings, ordered by generation.
    pub resources: Vec<KeyboardDeliveryResource>,
}

#[derive(Debug)]
struct DeliveryBinding {
    client_id: ClientId,
    connection_generation: u64,
    binding_generation: u64,
    emitted_key_events: u64,
    error: Option<&'static str>,
    resource: wayland_server::Weak<WlKeyboard>,
}

/// Opt-in storage bounded by live keyboard resources. No callback or keyboard
/// internal-state lock is involved in recording a send.
#[derive(Debug, Default)]
pub(crate) struct KeyboardDeliveryObserver {
    bindings: HashMap<ObjectId, DeliveryBinding>,
    generation: u64,
    error: Option<&'static str>,
}

impl KeyboardDeliveryObserver {
    fn next_generation(&mut self) -> Option<u64> {
        match self.generation.checked_add(1) {
            Some(next) => {
                self.generation = next;
                Some(next)
            }
            None => {
                self.error = Some("generation-overflow");
                None
            }
        }
    }

    fn bind(&mut self, keyboard: &WlKeyboard) {
        if self.error.is_some() {
            return;
        }
        let Some(client) = keyboard.client() else {
            self.error = Some("binding-client-unavailable");
            return;
        };
        let client_id = client.id();
        let connection_generation = self
            .bindings
            .values()
            .find(|binding| binding.client_id == client_id)
            .map(|binding| binding.connection_generation)
            .or_else(|| self.next_generation());
        let Some(connection_generation) = connection_generation else {
            return;
        };
        let Some(binding_generation) = self.next_generation() else {
            return;
        };
        self.bindings.insert(
            keyboard.id(),
            DeliveryBinding {
                client_id,
                connection_generation,
                binding_generation,
                emitted_key_events: 0,
                error: None,
                resource: keyboard.downgrade(),
            },
        );
    }

    fn emitted(&mut self, id: ObjectId) {
        if self.error.is_some() {
            return;
        }
        let Some(binding) = self.bindings.get_mut(&id) else {
            self.error = Some("unobserved-keyboard-binding");
            return;
        };
        match binding.emitted_key_events.checked_add(1) {
            Some(next) => binding.emitted_key_events = next,
            None => binding.error = Some("key-event-counter-overflow"),
        }
    }
}

/// Record only after an actual `wl_keyboard.key` send. In particular, this
/// must never call compositor code or reacquire the keyboard internal lock:
/// both physical and virtual send paths can already hold that lock.
#[inline]
pub(crate) fn record_key_emission<D: SeatHandler + 'static>(keyboard: &WlKeyboard) {
    if let Some(observer) = keyboard
        .data::<KeyboardUserData<D>>()
        .and_then(|data| data.handle.as_ref())
        .and_then(|handle| handle.arc.delivery_observer.get())
    {
        if let Ok(mut observer) = observer.lock() {
            observer.emitted(keyboard.id());
        }
    }
}

impl<D> KeyboardHandle<D>
where
    D: SeatHandler + 'static,
    <D as SeatHandler>::KeyboardFocus: WaylandFocus,
{
    /// Check if client of given resource currently has keyboard focus
    pub fn client_of_object_has_focus(&self, id: &ObjectId) -> bool {
        self.arc
            .internal
            .lock()
            .unwrap()
            .focus
            .as_ref()
            .map(|f| f.0.same_client_as(id))
            .unwrap_or(false)
    }

    /// Return all raw [`WlKeyboard`] instances for a particular [`Client`]
    pub fn client_keyboards<'a>(&'a self, client: &Client) -> impl Iterator<Item = WlKeyboard> + 'a {
        let guard = self.arc.known_kbds.lock().unwrap();

        new_locked_obj_iter_from_vec(guard, client.id())
    }

    /// Register a new keyboard to this handler
    ///
    /// The keymap will automatically be sent to it
    ///
    /// This should be done first, before anything else is done with this keyboard.
    #[instrument(parent = &self.arc.span, skip(self))]
    pub(crate) fn new_kbd(&self, kbd: WlKeyboard) {
        self.arc.keyboard_bindings_started.store(true, Ordering::Release);
        if let Some(observer) = self.arc.delivery_observer.get() {
            if let Ok(mut observer) = observer.lock() {
                observer.bind(&kbd);
            }
        }
        trace!("Sending keymap to client");

        // prepare a tempfile with the keymap, to send it to the client
        let keymap_file = self.arc.keymap.lock().unwrap();
        let ret = keymap_file.send(&kbd);

        if let Err(e) = ret {
            warn!(
                err = ?e,
                "Failed write keymap to client in a tempfile"
            );
            if let Some(observer) = self.arc.delivery_observer.get() {
                if let Ok(mut observer) = observer.lock() {
                    if let Some(binding) = observer.bindings.get_mut(&kbd.id()) {
                        binding.error = Some("binding-keymap-unavailable");
                    }
                }
            }
            return;
        };

        let guard = self.arc.internal.lock().unwrap();
        send_repeat_info(&kbd, guard.repeat_rate, guard.repeat_delay);
        if let Some((focused, serial)) = guard.focus.as_ref() {
            if focused.same_client_as(&kbd.id()) {
                let serialized = guard.mods_state.serialized;
                let keys = serialize_pressed_keys(guard.pressed_keys.iter().copied());
                kbd.enter((*serial).into(), &focused.wl_surface().unwrap(), keys);
                // Modifiers must be send after enter event.
                kbd.modifiers(
                    (*serial).into(),
                    serialized.depressed,
                    serialized.latched,
                    serialized.locked,
                    serialized.layout_effective,
                );
            }
        }
        drop(guard);
        self.arc.known_kbds.lock().unwrap().push(kbd.downgrade());
    }
}

impl<D: SeatHandler + 'static> KeyboardHandle<D> {
    /// When the held key repeats next for the focused client's version 10
    /// keyboards; `None` while no such keyboard was sent a held key.
    ///
    /// The compositor calls [`KeyboardHandle::repeat_key_if_due`] then.
    pub fn next_key_repeat(&self) -> Option<Instant> {
        self.arc.key_repeat.lock().unwrap().held.as_ref().map(|h| h.next)
    }

    /// Send the held key's repeat if it is due at `now`, to version 10
    /// keyboards only: older clients repeat by themselves. Returns whether
    /// one was due. Handle pending input first, so that a release stops it.
    pub fn repeat_key_if_due(&self, now: Instant) -> bool {
        let internal = self.arc.internal.lock().unwrap();
        let mut repeat = self.arc.key_repeat.lock().unwrap();
        let Some((surface, keycode, time)) = repeat.due(now) else {
            return false;
        };
        // An input method may keep the release of a key it handed back.
        if !surface.is_alive() || !internal.pressed_keys.contains(&keycode) {
            repeat.cancel();
            return false;
        }
        drop(repeat);
        drop(internal);
        let serial = SERIAL_COUNTER.next_serial();
        for kbd in &*self.arc.known_kbds.lock().unwrap() {
            let Ok(kbd) = kbd.upgrade() else {
                continue;
            };
            if kbd.version() >= SEAT_REPEAT_VERSION && kbd.id().same_client_as(&surface.id()) {
                kbd.key(serial.into(), time, keycode.raw() - 8, WlKeyState::Repeated);
                record_key_emission::<D>(&kbd);
            }
        }
        true
    }

    /// Attempt to retrieve a [`KeyboardHandle`] from an existing resource
    ///
    /// May return `None` for a valid `WlKeyboard` that was created without
    /// the keyboard capability.
    pub fn from_resource(seat: &WlKeyboard) -> Option<Self> {
        seat.data::<KeyboardUserData<D>>()?.handle.clone()
    }

    /// Enable send-only evidence before any keyboard binding exists.
    ///
    /// Repeated enable is idempotent. Late activation remains permanently
    /// unevaluable: earlier emissions cannot be reconstructed.
    pub fn enable_delivery_observer(&self) {
        self.arc.delivery_observer.get_or_init(|| {
            std::sync::Mutex::new(KeyboardDeliveryObserver {
                error: self
                    .arc
                    .keyboard_bindings_started
                    .load(Ordering::Acquire)
                    .then_some("late-activation"),
                ..KeyboardDeliveryObserver::default()
            })
        });
    }

    /// Observer availability, without allocating a resource snapshot.
    pub fn delivery_observer_status(&self) -> Result<(), &'static str> {
        let observer = self.arc.delivery_observer.get().ok_or("observer-disabled")?;
        let observer = observer.lock().map_err(|_| "observer-poisoned")?;
        observer.error.map_or(Ok(()), Err)
    }

    /// Snapshot only the specified live backend connection's actual bindings.
    /// Missing/retired bindings are an error, never a zero-count baseline.
    pub fn delivery_snapshot(&self, client: &Client) -> Result<KeyboardDeliverySnapshot, &'static str> {
        let observer = self.arc.delivery_observer.get().ok_or("observer-disabled")?;
        let observer = observer.lock().map_err(|_| "observer-poisoned")?;
        if let Some(error) = observer.error {
            return Err(error);
        }
        let mut resources = Vec::new();
        let mut connection_generation = None;
        for (id, binding) in &observer.bindings {
            if binding.client_id != client.id() {
                continue;
            }
            if !binding.resource.is_alive() {
                return Err("retired-keyboard-binding");
            }
            if let Some(error) = binding.error {
                return Err(error);
            }
            connection_generation = Some(binding.connection_generation);
            resources.push(KeyboardDeliveryResource {
                resource_id: id.clone(),
                binding_generation: binding.binding_generation,
                emitted_key_events: binding.emitted_key_events,
            });
        }
        let connection_generation = connection_generation.ok_or("missing-live-keyboard-binding")?;
        resources.sort_unstable_by_key(|resource| resource.binding_generation);
        Ok(KeyboardDeliverySnapshot {
            client_id: client.id(),
            connection_generation,
            resources,
        })
    }
}

/// User data for keyboard
pub struct KeyboardUserData<D: SeatHandler> {
    pub(crate) handle: Option<KeyboardHandle<D>>,
}

impl<D: SeatHandler> fmt::Debug for KeyboardUserData<D> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("KeyboardUserData")
            .field("handle", &self.handle)
            .finish()
    }
}

impl<D> Dispatch<WlKeyboard, KeyboardUserData<D>, D> for SeatState<D>
where
    D: 'static + Dispatch<WlKeyboard, KeyboardUserData<D>>,
    D: SeatHandler,
{
    fn request(
        _state: &mut D,
        _client: &wayland_server::Client,
        _resource: &WlKeyboard,
        _request: wl_keyboard::Request,
        _data: &KeyboardUserData<D>,
        _dhandle: &DisplayHandle,
        _data_init: &mut wayland_server::DataInit<'_, D>,
    ) {
    }

    fn destroyed(_state: &mut D, _client_id: ClientId, keyboard: &WlKeyboard, data: &KeyboardUserData<D>) {
        if let Some(ref handle) = data.handle {
            handle
                .arc
                .known_kbds
                .lock()
                .unwrap()
                .retain(|k| k.id() != keyboard.id());
            if let Some(observer) = handle.arc.delivery_observer.get() {
                if let Ok(mut observer) = observer.lock() {
                    observer.bindings.remove(&keyboard.id());
                    // Do not retain a historical high-water allocation after
                    // resource/connection retirement.
                    observer.bindings.shrink_to_fit();
                }
            }
        }
    }
}

pub(crate) fn for_each_focused_kbds<D: SeatHandler + 'static>(
    seat: &Seat<D>,
    surface: &WlSurface,
    mut f: impl FnMut(WlKeyboard),
) {
    if let Some(keyboard) = seat.get_keyboard() {
        let inner = keyboard.arc.known_kbds.lock().unwrap();
        for kbd in &*inner {
            let Ok(kbd) = kbd.upgrade() else {
                continue;
            };

            if kbd.id().same_client_as(&surface.id()) {
                f(kbd.clone())
            }
        }
    }
}

/// Serialize keycodes for the `WlKeyboard` interface
pub fn serialize_pressed_keys(keys: impl Iterator<Item = Keycode>) -> Vec<u8> {
    keys.flat_map(|key| (key.raw() - 8).to_ne_bytes()).collect()
}

impl<D: SeatHandler + 'static> KeyboardTarget<D> for WlSurface {
    fn enter(&self, seat: &Seat<D>, state: &mut D, keys: Vec<KeysymHandle<'_>>, serial: Serial) {
        *seat.get_keyboard().unwrap().arc.last_enter.lock().unwrap() = Some(serial);
        for_each_focused_kbds(seat, self, |kbd| {
            kbd.enter(
                serial.into(),
                self,
                serialize_pressed_keys(keys.iter().map(|h| h.raw_code())),
            )
        });

        let text_input = seat.text_input();
        let input_method = seat.input_method();

        if input_method.has_instance() {
            input_method.deactivate_input_method(state);
        }

        // NOTE: Always set focus regardless whether the client actually has the
        // text-input global bound due to clients doing lazy global binding.
        text_input.set_focus(Some(self.clone()));

        // Roost #349: announce text-input focus whether or not an input
        // method runs, as mutter does, so an on-screen keyboard can
        // follow text fields without IBus.
        text_input.enter();
    }

    fn leave(&self, seat: &Seat<D>, state: &mut D, serial: Serial) {
        let keyboard = seat.get_keyboard().unwrap();
        *keyboard.arc.last_enter.lock().unwrap() = None;
        keyboard.arc.key_repeat.lock().unwrap().cancel();
        for_each_focused_kbds(seat, self, |kbd| kbd.leave(serial.into(), self));
        let text_input = seat.text_input();
        let input_method = seat.input_method();

        if input_method.has_instance() {
            input_method.deactivate_input_method(state);
        }
        text_input.leave();

        text_input.set_focus(None);
    }

    fn key(
        &self,
        seat: &Seat<D>,
        _data: &mut D,
        key: KeysymHandle<'_>,
        state: KeyState,
        serial: Serial,
        time: u32,
    ) {
        let mut seat_repeats = false;
        for_each_focused_kbds(seat, self, |kbd| {
            kbd.key(serial.into(), time, key.raw_code().raw() - 8, state.into());
            record_key_emission::<D>(&kbd);
            seat_repeats |= kbd.version() >= SEAT_REPEAT_VERSION;
        });
        let Some(keyboard) = seat.get_keyboard() else {
            return;
        };
        let mut repeat = keyboard.arc.key_repeat.lock().unwrap();
        match state {
            KeyState::Pressed if seat_repeats && key.repeats() => {
                repeat.press(self, key.raw_code(), time);
            }
            KeyState::Pressed => {}
            KeyState::Released => repeat.release(key.raw_code()),
        }
    }

    fn modifiers(&self, seat: &Seat<D>, _data: &mut D, modifiers: ModifiersState, serial: Serial) {
        for_each_focused_kbds(seat, self, |kbd| {
            let modifiers = modifiers.serialized;
            kbd.modifiers(
                serial.into(),
                modifiers.depressed,
                modifiers.latched,
                modifiers.locked,
                modifiers.layout_effective,
            );
        })
    }
}

impl From<KeyState> for WlKeyState {
    #[inline]
    fn from(state: KeyState) -> WlKeyState {
        match state {
            KeyState::Pressed => WlKeyState::Pressed,
            KeyState::Released => WlKeyState::Released,
        }
    }
}

#[derive(Debug, thiserror::Error)]
#[error("Unknown KeyState {0:?}")]
pub struct UnknownKeyState(WlKeyState);

impl TryFrom<WlKeyState> for KeyState {
    type Error = UnknownKeyState;
    #[inline]
    fn try_from(state: WlKeyState) -> Result<Self, Self::Error> {
        match state {
            WlKeyState::Pressed => Ok(KeyState::Pressed),
            WlKeyState::Released => Ok(KeyState::Released),
            x => Err(UnknownKeyState(x)),
        }
    }
}
