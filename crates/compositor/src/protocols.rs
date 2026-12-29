//! Protocols beyond the core slice (#89): what GTK4, libadwaita and
//! Chromium look for on a GNOME 51 session.
//!
//! - linux-dmabuf (v5 with feedback naming the renderer's device, v3
//!   without one; formats from the renderer): GPU clients and the GTK4
//!   GL renderer stop falling back to software. The runtime creates the
//!   global once its renderer exists ([`State::enable_dmabuf`]); buffers
//!   import lazily at draw time.
//! - linux-drm-syncobj v1 (explicit sync): only when the renderer's
//!   device has timeline syncobjs, as Mutter; see [`crate::explicit_sync`].
//! - xdg-activation v1: an app may hand focus to another only with a
//!   token minted while the requesting client held keyboard focus,
//!   used within [`ACTIVATION_TOKEN_TTL`] (Mutter's focus-stealing
//!   shape). Valid requests focus and raise the window; one with a token
//!   minted without that right makes the window demand attention
//!   instead, as Mutter's `maybe_activate` does.
//! - viewporter, fractional-scale v1 (preferred scale follows the target output),
//!   single-pixel-buffer, cursor-shape v1.
//! - idle-inhibit: an inhibitor on a surface the user sees holds off the
//!   idle lock (video players, presentations); an unmapped, hidden or
//!   off-screen one holds off nothing.
//!
//! - text-input v3 and input-method v2 (#60): IMEs such as fcitx5 type
//!   into GTK apps; smithay relays focus and text, candidate popups are
//!   tracked like any other popup. The compositor's IBus bridge also
//!   hears where the text cursor is on screen: after smithay reports
//!   the cursor rectangle to its input popup (in the text field's
//!   surface coordinates, all input-method-v2 offers), the compositor
//!   reports it again in global coordinates, which IBus's
//!   `SetCursorLocation` wants (GNOME Shell knows them first-hand).
//! - pointer-gestures, relative-pointer and pointer-constraints (#60,
//!   #89): touchpad gestures reach apps, games get raw motion and a
//!   locked pointer.
//!
//! - xdg-dialog v1: a modal dialog is attached to its parent as in
//!   GNOME (attach-modal-dialogs): focusing the parent focuses the
//!   dialog. xdg-foreign v2 lets the portal parent its dialogs to the
//!   app's window the same way; v1 (GTK 3) shares v2's handle table.
//! - xdg-system-bell v1: rings GNOME's `bell-window-system` theme sound
//!   (Mutter's audible bell) through libcanberra's player.
//! - xdg-toplevel-tag v1: each window keeps its tag and description.
//! - keyboard-shortcuts-inhibit v1: virtual machines and remote desktops
//!   get every key while focused; Super+Escape (Mutter's
//!   restore-shortcuts) hands the shortcuts back until the window is
//!   focused again. A trusted shell consent response is required first;
//!   unapproved requests remain inactive, even after refocusing. The
//!   consent belongs to the window, not to one inhibitor object: as in
//!   Mutter, a client replacing its inhibitor while asked keeps the
//!   prompt up, and the answer applies to the window's current one.
//! - Xwayland keyboard grab v1 (Xwayland only): a granted X11 keyboard
//!   grab inhibits shortcuts the same way, without consent; see
//!   [`crate::xwayland_grab`].
//! - pointer-warp v1: a client may move the pointer within its own
//!   surface while it has pointer focus (the enter serial must match).
//! - presentation-time, fifo and commit-timing: see [`crate::frame_timing`].
//! - wl_fixes v1: `destroy_registry` frees a wl_registry, which the
//!   core protocol gives no destructor (Mutter's meta-wayland-fixes.c).
//! - ext-background-effect v1: the blur behind a surface's blur region
//!   (`background_effect.rs`, drawn by `background_blur.rs`).
//! - wp_drm_lease_device_v1 (native backend only): see `crate::drm::lease`.
//! - xdg-toplevel-drag v1: a window attached to a drag-and-drop follows
//!   the pointer (detachable tabs); see [`crate::toplevel_drag`].
//!
//! Wired from Smithay 0.7 beyond Mutter 51 (#1046; docs/protocols.md,
//! Deliberate differences):
//!
//! - security-context v1: a sandbox engine (Flatpak) creates a listener
//!   whose clients join the display tagged with the context
//!   (`State::take_security_contexts`, `ClientState::security_context`).
//!   Such a client passes no privileged global's filter
//!   (`ClientState::privileged`: layer-shell, the foreign toplevel list,
//!   input-method, virtual keyboard, tuna_osk_input_v1,
//!   mutter_x11_interop) and sees neither session-lock nor
//!   security-context itself, so it cannot nest.
//! - ext-idle-notify v2: served on the idle clock of
//!   org.gnome.Mutter.IdleMonitor, fed by the same input path
//!   (`idle_notify.rs`).
//! - content-type v1: Smithay keeps each surface's hint in its cached
//!   state ([`surface_content_type`]); recorded for future VRR and
//!   frame scheduling, nothing acts on it yet.
//! - ext-foreign-toplevel-list v1: the supervised shell's alone, as
//!   window titles and app ids are published only to the shell and the
//!   portal picker (docs/security-model.md); the list follows the window
//!   model (`State::sync_foreign_toplevels`).
//! - alpha-modifier v1: Smithay's `WaylandSurfaceRenderElement`, which
//!   every surface draw goes through, multiplies the surface's alpha.
//!
//! Deliberately absent, matching Mutter: xdg-decoration (GNOME is
//! client-side decorations only).

use std::collections::{HashMap, HashSet};
use std::time::{Duration, Instant};

use smithay::{
    backend::allocator::{dmabuf::Dmabuf, Format},
    delegate_alpha_modifier, delegate_content_type, delegate_cursor_shape, delegate_dmabuf,
    delegate_foreign_toplevel_list, delegate_fractional_scale, delegate_idle_inhibit,
    delegate_pointer_constraints, delegate_pointer_gestures, delegate_relative_pointer,
    delegate_security_context, delegate_single_pixel_buffer, delegate_tablet_manager,
    delegate_viewporter, delegate_xdg_activation, delegate_xdg_dialog, delegate_xdg_foreign,
    delegate_xdg_system_bell, delegate_xdg_toplevel_tag,
    input::pointer::PointerHandle,
    reexports::{
        wayland_protocols::{
            wp::{
                content_type::v1::server::wp_content_type_v1,
                linux_dmabuf::zv1::server::zwp_linux_dmabuf_feedback_v1::TrancheFlags,
                pointer_warp::v1::server::wp_pointer_warp_v1::{self, WpPointerWarpV1},
            },
            xdg::shell::server::xdg_toplevel::XdgToplevel,
        },
        wayland_server::{
            backend::GlobalId,
            protocol::{
                wl_fixes::{self, WlFixes},
                wl_surface::WlSurface,
            },
            Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch, New, Resource,
        },
    },
    utils::{Logical, Point, Rectangle},
    wayland::{
        alpha_modifier::AlphaModifierState,
        compositor::with_states,
        content_type::{ContentTypeState, ContentTypeSurfaceCachedState},
        cursor_shape::CursorShapeManagerState,
        dmabuf::{
            DmabufFeedback, DmabufFeedbackBuilder, DmabufGlobal, DmabufHandler, DmabufState,
            ImportNotifier, SurfaceDmabufFeedbackState,
        },
        foreign_toplevel_list::{
            ForeignToplevelHandle, ForeignToplevelListHandler, ForeignToplevelListState,
        },
        fractional_scale::{
            with_fractional_scale, FractionalScaleHandler, FractionalScaleManagerState,
        },
        idle_inhibit::{IdleInhibitHandler, IdleInhibitManagerState},
        input_method::{InputMethodHandler, InputMethodManagerState, PopupSurface as ImPopup},
        keyboard_shortcuts_inhibit::{
            KeyboardShortcutsInhibitHandler, KeyboardShortcutsInhibitState,
            KeyboardShortcutsInhibitor, KeyboardShortcutsInhibitorSeat,
        },
        pointer_constraints::{PointerConstraintsHandler, PointerConstraintsState},
        pointer_gestures::PointerGesturesState,
        relative_pointer::RelativePointerManagerState,
        security_context::{
            SecurityContext, SecurityContextHandler, SecurityContextListenerSource,
            SecurityContextState,
        },
        shell::xdg::dialog::{XdgDialogHandler, XdgDialogState},
        single_pixel_buffer::SinglePixelBufferState,
        tablet_manager::{TabletManagerState, TabletSeatHandler},
        text_input::TextInputManagerState,
        viewporter::ViewporterState,
        xdg_activation::{
            XdgActivationHandler, XdgActivationState, XdgActivationToken, XdgActivationTokenData,
        },
        xdg_foreign::{XdgForeignHandler, XdgForeignState},
        xdg_system_bell::{XdgSystemBellHandler, XdgSystemBellState},
        xdg_toplevel_tag::{XdgToplevelTagHandler, XdgToplevelTagManager},
    },
};

use crate::{State, WindowRequest};

/// How long an activation token stays usable (Mutter allows a few
/// seconds between the launching click and the new window's request).
pub const ACTIVATION_TOKEN_TTL: Duration = Duration::from_secs(10);

/// The dmabuf global's default feedback and what it was built from.
struct DefaultFeedback {
    main_device: libc::dev_t,
    formats: Vec<Format>,
    feedback: DmabufFeedback,
}

/// A surface told which buffers its output's primary plane can read.
struct ScanoutFeedback {
    surface: WlSurface,
    formats: Vec<Format>,
    feedback: DmabufFeedback,
}

/// Answers whether the renderer can import a dmabuf.
pub type DmabufImportCheck = Box<dyn Fn(&Dmabuf) -> bool>;

/// Protocol states held for the lifetime of the display.
pub(crate) struct Protocols {
    #[cfg(feature = "xwayland")]
    pub(crate) x11_interop: crate::x11_interop::Interop,
    #[cfg(feature = "xwayland")]
    pub(crate) xwayland_grabs: crate::xwayland_grab::XwaylandGrabs,
    pub(crate) dmabuf_state: DmabufState,
    pub(crate) dmabuf_global: Option<DmabufGlobal>,
    /// What a surface without a scanout tranche hears; `None` while the
    /// global is absent or stays at version 3.
    default_feedback: Option<DefaultFeedback>,
    /// The surfaces whose feedback has a scanout tranche
    /// ([`State::set_scanout_feedback`]).
    scanout_feedback: Vec<ScanoutFeedback>,
    /// Whether the renderer can import a client's buffer
    /// ([`State::set_dmabuf_import_check`]).
    pub(crate) dmabuf_import_check: Option<DmabufImportCheck>,
    /// wp_linux_drm_syncobj_manager_v1, once the renderer passes Mutter's
    /// checks ([`crate::explicit_sync`]).
    #[cfg(feature = "drm")]
    pub(crate) syncobj: Option<smithay::wayland::drm_syncobj::DrmSyncobjState>,
    /// wp_tearing_control_manager_v1, opt-in and only with a device that
    /// flips async ([`crate::tearing_control`]).
    pub(crate) tearing_control: Option<GlobalId>,
    /// Acquire points held commits wait on, until the event loop watches them.
    #[cfg(feature = "drm")]
    pub(crate) acquire_waits: Vec<(
        smithay::wayland::drm_syncobj::DrmSyncPointSource,
        smithay::reexports::wayland_server::Weak<WlSurface>,
    )>,
    /// How long this tick has waited for the GPU to finish the shell's own
    /// frames ([`crate::explicit_sync::SHELL_WAIT`]).
    #[cfg(feature = "drm")]
    pub(crate) shell_waited: std::time::Duration,
    pub(crate) activation_state: XdgActivationState,
    /// Tokens committed without the right to activate (a client without
    /// keyboard focus, or no input serial): kept like the rest, so an
    /// activation with one demands attention rather than being ignored
    /// as an unknown token is.
    pub(crate) refused_tokens: std::collections::HashSet<XdgActivationToken>,
    _viewporter: ViewporterState,
    _fractional_scale: FractionalScaleManagerState,
    _single_pixel_buffer: SinglePixelBufferState,
    _cursor_shape: CursorShapeManagerState,
    /// zwp_tablet_manager_v2 at Mutter 51's version 2 (P-IN-05).
    _tablet_manager: TabletManagerState,
    _idle_inhibit: IdleInhibitManagerState,
    _text_input: TextInputManagerState,
    _input_method: InputMethodManagerState,
    /// The bridge uses an unbuffered popup only to receive caret coordinates.
    /// Track its current parent independently of the rendered popup tree.
    bridge_cursor_popup: Option<ImPopup>,
    _gestures: PointerGesturesState,
    _relative_pointer: RelativePointerManagerState,
    _pointer_constraints: PointerConstraintsState,
    _virtual_keyboard: smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState,
    _dialog: XdgDialogState,
    _system_bell: XdgSystemBellState,
    _toplevel_tag: XdgToplevelTagManager,
    pub(crate) foreign: XdgForeignState,
    pub(crate) shortcuts_inhibit: KeyboardShortcutsInhibitState,
    shortcut_approved: Vec<KeyboardShortcutsInhibitor>,
    /// The request on screen: its id, the window surface it asks for,
    /// that window's app id and when it was asked.
    shortcut_pending: Option<(u64, WlSurface, String, Instant)>,
    shortcut_next: u64,
    shortcut_changed: bool,
    pub(crate) shortcut_locked: bool,
    /// Which side of the lock each key handed to the IBus bridge was
    /// routed on ([`crate::ime_returns`]).
    pub(crate) ime_returns: crate::ime_returns::ImeReturns,
    _pointer_warp: GlobalId,
    _fixes: GlobalId,
    /// ext_background_effect_manager_v1 (blur behind surfaces).
    pub(crate) background_effects: crate::background_effect::BackgroundEffects,
    /// xdg_toplevel_drag_manager_v1 and its toplevel drags.
    pub(crate) toplevel_drag: crate::toplevel_drag::ToplevelDrags,
    /// Pointer warps clients asked for, drained by the window manager:
    /// surface, surface-local position, enter serial.
    pub(crate) pointer_warps: Vec<(WlSurface, Point<f64, Logical>, u32)>,
    /// The system bell (xdg-system-bell).
    pub(crate) bell: Bell,
    /// Surfaces holding an idle inhibitor.
    pub(crate) inhibitors: Vec<WlSurface>,
    /// Scale fractional-scale clients are asked to render at (#59).
    pub(crate) preferred_scale: f64,
    /// Every text input's committed state, for the on-screen keyboard.
    pub(crate) text_inputs: crate::osk::TextInputs,
    /// wp_color_manager_v1 and wp_color_representation_manager_v1
    /// (P-DS-03, see [`crate::color_management`]).
    pub(crate) color: crate::color_management::ColorManagement,
    /// tuna_osk_input_v1: on-screen-keyboard text for the supervised IBus
    /// bridge alone, filtered like its input-method and virtual keyboard.
    pub(crate) osk_ime: crate::osk_ime::OskIme,
    /// wp_drm_lease_device_v1 on the native backend (Mutter advertises it
    /// nowhere else); see [`crate::drm::lease`].
    #[cfg(feature = "drm")]
    pub(crate) drm_lease: Option<crate::drm::lease::LeaseDevice>,
    /// wp_security_context_manager_v1 (#1046).
    _security_context: SecurityContextState,
    /// Contexts committed since the runtime last took them: each
    /// listener goes on the event loop, its clients inside the context.
    security_contexts: Vec<(SecurityContextListenerSource, SecurityContext)>,
    /// ext_idle_notifier_v1, fed by the input path (#1046).
    pub(crate) idle_notifier: crate::idle_notify::IdleNotifier,
    _content_type: ContentTypeState,
    _alpha_modifier: AlphaModifierState,
    /// ext_foreign_toplevel_list_v1, the supervised shell's alone.
    foreign_toplevels: ForeignToplevelListState,
    /// One list handle per window-model id.
    foreign_handles: HashMap<u64, ForeignToplevelHandle>,
    /// Window-model revision the list last followed.
    foreign_revision: Option<u64>,
}

impl Protocols {
    pub(crate) fn new(dh: &DisplayHandle) -> Self {
        Self {
            dmabuf_state: DmabufState::new(),
            osk_ime: crate::osk_ime::OskIme::new(dh),
            dmabuf_global: None,
            default_feedback: None,
            scanout_feedback: Vec::new(),
            dmabuf_import_check: None,
            #[cfg(feature = "drm")]
            syncobj: None,
            tearing_control: None,
            #[cfg(feature = "drm")]
            acquire_waits: Vec::new(),
            #[cfg(feature = "drm")]
            shell_waited: std::time::Duration::ZERO,
            activation_state: XdgActivationState::new::<State>(dh),
            refused_tokens: Default::default(),
            _viewporter: ViewporterState::new::<State>(dh),
            _fractional_scale: FractionalScaleManagerState::new::<State>(dh),
            _single_pixel_buffer: SinglePixelBufferState::new::<State>(dh),
            _cursor_shape: CursorShapeManagerState::new::<State>(dh),
            _tablet_manager: TabletManagerState::new::<State>(dh),
            _idle_inhibit: IdleInhibitManagerState::new::<State>(dh),
            _text_input: TextInputManagerState::new::<State>(dh),
            // Only the compositor-supervised connection may observe text or
            // own the seat's input method, just as for its virtual keyboard.
            _input_method: InputMethodManagerState::new::<State, _>(dh, |client| {
                crate::ClientState::privileged(client, |data| data.ime_bridge)
            }),
            bridge_cursor_popup: None,
            _gestures: PointerGesturesState::new::<State>(dh),
            _relative_pointer: RelativePointerManagerState::new::<State>(dh),
            _pointer_constraints: PointerConstraintsState::new::<State>(dh),
            // Only the compositor's IBus bridge may type for others: it
            // returns the keys IBus does not take (GNOME offers no such
            // protocol at all).
            _virtual_keyboard: smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState::new::<
                State,
                _,
            >(dh, |client| {
                crate::ClientState::privileged(client, |data| data.ime_bridge)
            }),
            _dialog: XdgDialogState::new::<State>(dh),
            _system_bell: XdgSystemBellState::new::<State>(dh),
            _toplevel_tag: XdgToplevelTagManager::new::<State>(dh),
            foreign: XdgForeignState::new::<State>(dh),
            shortcuts_inhibit: KeyboardShortcutsInhibitState::new::<State>(dh),
            shortcut_approved: Vec::new(),
            shortcut_pending: None,
            shortcut_next: 0,
            shortcut_changed: false,
            shortcut_locked: false,
            ime_returns: Default::default(),
            #[cfg(feature = "xwayland")]
            x11_interop: crate::x11_interop::Interop::new(dh),
            #[cfg(feature = "xwayland")]
            xwayland_grabs: crate::xwayland_grab::XwaylandGrabs::new(dh),
            _pointer_warp: dh.create_global::<State, WpPointerWarpV1, ()>(1, ()),
            _fixes: dh.create_global::<State, WlFixes, ()>(1, ()),
            background_effects: crate::background_effect::BackgroundEffects::new(dh),
            toplevel_drag: crate::toplevel_drag::ToplevelDrags::new(dh),
            pointer_warps: Vec::new(),
            bell: Bell::default(),
            inhibitors: Vec::new(),
            preferred_scale: 1.0,
            text_inputs: crate::osk::TextInputs::default(),
            color: crate::color_management::ColorManagement::new(dh),
            #[cfg(feature = "drm")]
            drm_lease: None,
            // Any client outside a security context may create one; a
            // client inside one must not see it (the protocol's nesting
            // rule, and Smithay's filter contract).
            _security_context: SecurityContextState::new::<State, _>(dh, |client| {
                !crate::ClientState::sandboxed(client)
            }),
            security_contexts: Vec::new(),
            idle_notifier: crate::idle_notify::IdleNotifier::new(dh),
            _content_type: ContentTypeState::new::<State>(dh),
            _alpha_modifier: AlphaModifierState::new::<State>(dh),
            // Window titles and app ids go to the shell and the portal
            // picker only (docs/security-model.md), so the list is the
            // supervised shell's, like layer-shell.
            foreign_toplevels: ForeignToplevelListState::new_with_filter::<State>(dh, |client| {
                crate::ClientState::privileged(client, |data| data.supervised_shell)
            }),
            foreign_handles: HashMap::new(),
            foreign_revision: None,
        }
    }
}

use crate::bell::Bell;
pub use crate::bell::BELL_SOUND;

/// A window's xdg-toplevel-tag: what it is to the app ("main window",
/// "settings") and a human description. Kept in the surface data.
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ToplevelTag {
    /// Untranslated tag, stable across runs.
    pub tag: Option<String>,
    /// Translated description for people.
    pub description: Option<String>,
}

/// The tag and description a window's client gave it.
pub fn toplevel_tag(surface: &WlSurface) -> ToplevelTag {
    let mut tag = with_states(surface, |states| {
        states
            .data_map
            .get::<std::sync::Mutex<ToplevelTag>>()
            .map(|tag| tag.lock().unwrap().clone())
            .unwrap_or_default()
    });
    if tag.tag.is_none() {
        tag.tag = surface.client().and_then(|client| {
            client
                .get_data::<crate::ClientState>()
                .and_then(|data| data.connection_window_tag.clone())
        });
    }
    tag
}

fn update_tag(state: &State, toplevel: &XdgToplevel, update: impl FnOnce(&mut ToplevelTag)) {
    let Some(surface) = state.xdg_shell_state.get_toplevel(toplevel) else {
        return;
    };
    with_states(surface.wl_surface(), |states| {
        let tag = states
            .data_map
            .get_or_insert_threadsafe(|| std::sync::Mutex::new(ToplevelTag::default()));
        update(&mut tag.lock().unwrap());
    });
}

/// The main device Mutter gives linux-dmabuf feedback
/// (`meta_wayland_dma_buf_manager_new` in meta-wayland-dma-buf.c): the
/// renderer's EGL device's render node, else its DRM device node. None
/// (no EGL device, neither extension, or the node cannot be read) keeps
/// the global at version 3, as in Mutter.
pub fn renderer_main_device(
    renderer: &smithay::backend::renderer::gles::GlesRenderer,
) -> Option<libc::dev_t> {
    use std::os::unix::fs::MetadataExt;
    let device =
        smithay::backend::egl::EGLDevice::device_for_display(renderer.egl_context().display())
            .ok()?;
    let path = device
        .render_device_path()
        .or_else(|_| device.drm_device_path())
        .ok()?;
    std::fs::metadata(path).ok().map(|meta| meta.rdev())
}

/// Whether the kernel's dma-buf filesystem backs `fd` (`DMA_BUF_MAGIC` in
/// linux/magic.h).
fn is_dmabuf_fd(fd: std::os::fd::BorrowedFd<'_>) -> bool {
    rustix::fs::fstatfs(fd).is_ok_and(|stat| stat.f_type == 0x444d_4142)
}

/// A check that every plane is a dma-buf, then [`renderer_buffer_check`].
/// Mesa's software EGL also imports a regular file, so EGL alone does not
/// refuse one.
pub fn renderer_import_check(
    renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
) -> DmabufImportCheck {
    let importable = renderer_buffer_check(renderer);
    Box::new(move |dmabuf| dmabuf.handles().all(is_dmabuf_fd) && importable(dmabuf))
}

/// Whether the CPU can read `fd`'s whole buffer through a shared mapping.
fn is_cpu_readable(fd: std::os::fd::BorrowedFd<'_>) -> bool {
    use std::os::fd::AsRawFd;
    let Some(len) = rustix::fs::seek(fd, rustix::fs::SeekFrom::End(0))
        .ok()
        .and_then(|size| usize::try_from(size).ok())
        .filter(|size| *size > 0)
    else {
        return false;
    };
    // SAFETY: a new mapping at an address the kernel picks; it is never
    // accessed and is unmapped at once.
    unsafe {
        let map = libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ,
            libc::MAP_SHARED,
            fd.as_raw_fd(),
            0,
        );
        if map == libc::MAP_FAILED {
            return false;
        }
        libc::munmap(map, len);
    }
    true
}

/// Imports the buffer as an EGL image on `renderer`'s display and drops the
/// image again. It needs no current context, so it can answer while the
/// request is dispatched, before any later reply.
///
/// Software GL draws through a CPU mapping, and Mesa imports a buffer it
/// cannot map (a GPU's without CPU access) only to crash when drawing it
/// (#3634), so there the buffer must map too.
pub fn renderer_buffer_check(
    renderer: &mut smithay::backend::renderer::gles::GlesRenderer,
) -> DmabufImportCheck {
    use smithay::backend::egl::ffi;
    let software = crate::runtime::gl_renderer_name(renderer)
        .as_deref()
        .is_some_and(tuna_shell_control::gl::is_software_renderer);
    let display = renderer.egl_context().display().clone();
    Box::new(move |dmabuf| {
        if software && !dmabuf.handles().all(is_cpu_readable) {
            return false;
        }
        match display.create_image_from_dmabuf(dmabuf) {
            Ok(image) => {
                // SAFETY: the image was just created on this display, which the
                // closure keeps alive, and nothing else holds it.
                unsafe { ffi::egl::DestroyImageKHR(**display.get_display_handle(), image) };
                true
            }
            Err(_) => false,
        }
    })
}

impl State {
    /// Refuse client dmabufs `check` turns down. Without a check every
    /// buffer is accepted.
    pub fn set_dmabuf_import_check(&mut self, check: DmabufImportCheck) {
        self.protocols.dmabuf_import_check = Some(check);
    }

    /// Advertise linux-dmabuf with the renderer's importable formats.
    /// No formats (software rendering) means no global: clients then
    /// use shm, exactly as before.
    ///
    /// With the renderer's `main_device` the global is version 5, as
    /// Mutter's: its default feedback names that device and one tranche
    /// of the same formats. Surface feedback is the default too, except
    /// for direct scanout's candidates ([`Self::set_scanout_feedback`]).
    /// Without a device it stays version 3, as Mutter does.
    pub fn enable_dmabuf(&mut self, formats: Vec<Format>, main_device: Option<libc::dev_t>) {
        if formats.is_empty() || self.protocols.dmabuf_global.is_some() {
            if formats.is_empty() {
                eprintln!("tuna-compositor: no dmabuf formats, linux-dmabuf not advertised");
            }
            return;
        }
        let feedback = main_device.and_then(|device| {
            let feedback = DmabufFeedbackBuilder::new(device, formats.iter().copied())
                .build()
                .map_err(|e| eprintln!("tuna-compositor: dmabuf feedback: {e}"))
                .ok()?;
            Some(DefaultFeedback {
                main_device: device,
                formats: formats.clone(),
                feedback,
            })
        });
        let dh = self.dh.clone();
        let global = match &feedback {
            Some(DefaultFeedback { feedback, .. }) => {
                eprintln!(
                    "tuna-compositor: linux-dmabuf v5 with {} formats on device {:#x}",
                    formats.len(),
                    main_device.unwrap_or_default()
                );
                self.protocols
                    .dmabuf_state
                    .create_global_with_default_feedback::<State>(&dh, feedback)
            }
            None => {
                eprintln!(
                    "tuna-compositor: linux-dmabuf v3 with {} formats (no renderer device)",
                    formats.len()
                );
                self.protocols
                    .dmabuf_state
                    .create_global::<State>(&dh, formats)
            }
        };
        self.protocols.dmabuf_global = Some(global);
        self.protocols.default_feedback = feedback;
    }

    /// Whether clients can ask for dmabuf feedback (version 4 or later).
    pub fn offers_dmabuf_feedback(&self) -> bool {
        self.protocols.default_feedback.is_some()
    }

    /// Give each of `surfaces` dmabuf feedback with a scanout tranche of its
    /// formats ahead of the renderer's, as Mutter's
    /// `meta_wayland_dma_buf_surface_feedback` does for a scanout candidate,
    /// and every other surface the default feedback again. An unchanged list
    /// sends nothing; no formats give no tranche. A surface listed twice
    /// keeps its first formats.
    pub fn set_scanout_feedback(&mut self, surfaces: &[(WlSurface, &[Format])]) {
        let Some(default) = &self.protocols.default_feedback else {
            return;
        };
        let send = |surface: &WlSurface, feedback: &DmabufFeedback| {
            smithay::wayland::compositor::with_states(surface, |states| {
                if let Some(state) = SurfaceDmabufFeedbackState::from_states(states) {
                    state.set_feedback(feedback);
                }
            });
        };
        let mut before = std::mem::take(&mut self.protocols.scanout_feedback);
        let mut given: Vec<ScanoutFeedback> = Vec::new();
        for (surface, formats) in surfaces {
            if formats.is_empty()
                || !surface.is_alive()
                || given.iter().any(|given| given.surface == *surface)
            {
                continue;
            }
            let known = before.iter().position(|old| old.surface == *surface);
            if let Some(old) = known.map(|index| before.swap_remove(index)) {
                if old.formats == *formats {
                    given.push(old);
                    continue;
                }
            }
            let built =
                DmabufFeedbackBuilder::new(default.main_device, default.formats.iter().copied())
                    .add_preference_tranche(
                        default.main_device,
                        Some(TrancheFlags::Scanout),
                        formats.iter().copied(),
                    )
                    .build();
            match built {
                Ok(feedback) => {
                    send(surface, &feedback);
                    given.push(ScanoutFeedback {
                        surface: surface.clone(),
                        formats: formats.to_vec(),
                        feedback,
                    });
                }
                Err(e) => {
                    eprintln!("tuna-compositor: dmabuf scanout feedback: {e}");
                    send(surface, &default.feedback);
                }
            }
        }
        for old in before.iter().filter(|old| old.surface.is_alive()) {
            send(&old.surface, &default.feedback);
        }
        self.protocols.scanout_feedback = given;
    }

    /// Scale for fractional-scale clients (the output scale, #59).
    pub fn set_preferred_scale(&mut self, scale: f64) {
        self.protocols.preferred_scale = scale;
    }

    /// Whether a surface the user sees holds an idle inhibitor. The
    /// protocol lets an inhibitor lapse while its surface is unmapped,
    /// occluded or not visible: it counts only if the surface has a
    /// buffer and its tree is in `shown` (what the screen draws, each
    /// tree where it sits, as [`crate::frame_timing::drawn_roots`]
    /// gives it) on some output.
    pub fn idle_inhibited(&mut self, shown: &[(WlSurface, Point<i32, Logical>)]) -> bool {
        self.protocols.inhibitors.retain(|s| s.is_alive());
        self.protocols.inhibitors.iter().any(|surface| {
            let mut root = surface.clone();
            while let Some(parent) = smithay::wayland::compositor::get_parent(&root) {
                root = parent;
            }
            let mapped = smithay::wayland::compositor::with_states(surface, |states| {
                states
                    .data_map
                    .get::<smithay::backend::renderer::utils::RendererSurfaceStateUserData>()
                    .and_then(|data| data.lock().ok().and_then(|data| data.surface_size()))
                    .is_some()
            });
            mapped
                && shown.iter().any(|(tree, at)| {
                    *tree == root
                        && self.outputs.iter().any(|output| {
                            Rectangle::new(output.loc.into(), output.size).contains(*at)
                        })
                })
        })
    }

    /// Where `surface`'s buffer origin lands globally: a mapped
    /// toplevel's (its window rect less the client's shadow margin), a
    /// layer surface's, or an xdg popup's placed under the toplevel or
    /// layer surface its chain hangs off. GTK 4 draws a GtkPopover's
    /// fields in such a popup and reports their caret in its coordinates
    /// (gtkimcontextwayland.c after_layout_cb).
    fn surface_origin(&self, surface: &WlSurface) -> Option<Point<i32, Logical>> {
        if let Some(window) = self.window_origins.get(surface) {
            return Some(*window - crate::popup::window_geometry_loc(surface));
        }
        let layers = crate::layer::layer_layout(self);
        if let Some((_, (x, y), _)) = layers.iter().find(|(s, _, _)| s == surface) {
            return Some((*x, *y).into());
        }
        self.popups.find_popup(surface)?;
        self.window_origins
            .iter()
            .flat_map(|(root, window)| {
                let origin = *window - crate::popup::window_geometry_loc(root);
                crate::popup::placed_popups(root, origin, true)
            })
            .chain(layers.iter().flat_map(|(root, (x, y), _)| {
                crate::popup::placed_popups(root, (*x, *y).into(), false)
            }))
            .find(|placed| &placed.surface == surface)
            .map(|placed| placed.origin)
    }

    /// Times the system bell rang.
    pub fn bell_rings(&self) -> u64 {
        self.protocols.bell.rings
    }

    /// Ring the system bell for the compositor itself (the keyboard
    /// accessibility beeps, #350).
    pub(crate) fn ring_bell(&mut self) {
        self.protocols.bell.ring(None);
    }

    /// Whether the surface holding keyboard focus inhibits the
    /// compositor's shortcuts (keyboard-shortcuts-inhibit, or a granted
    /// Xwayland keyboard grab).
    pub fn shortcuts_inhibited(&self) -> bool {
        if self.protocols.shortcut_locked {
            return false;
        }
        let Some(focus) = self.seat.get_keyboard().and_then(|k| k.current_focus()) else {
            return false;
        };
        #[cfg(feature = "xwayland")]
        if self.protocols.xwayland_grabs.inhibits(&focus) {
            return true;
        }
        self.seat
            .keyboard_shortcuts_inhibitor_for_surface(&focus)
            .is_some_and(|inhibitor| inhibitor.is_active())
    }

    /// Mutter's restore-shortcuts (Super+Escape): the focused surface's
    /// inhibitor goes inactive until it is focused again, and its
    /// Xwayland grab ends (`shortcuts_restored_cb`). Returns whether
    /// either was active.
    pub fn restore_shortcuts(&mut self) -> bool {
        if self.protocols.shortcut_locked {
            return false;
        }
        let Some(focus) = self.seat.get_keyboard().and_then(|k| k.current_focus()) else {
            return false;
        };
        #[cfg(feature = "xwayland")]
        let grab = self.protocols.xwayland_grabs.restore(&focus);
        #[cfg(not(feature = "xwayland"))]
        let grab = false;
        match self.seat.keyboard_shortcuts_inhibitor_for_surface(&focus) {
            Some(inhibitor) if inhibitor.is_active() => {
                inhibitor.inactivate();
                true
            }
            _ => grab,
        }
    }

    /// Keyboard focus moved to `surface`: an inhibitor the user
    /// suspended with restore-shortcuts takes effect again.
    pub(crate) fn reactivate_inhibitor(&mut self, surface: &WlSurface) {
        // A shell layer dialog may hold focus during consent. Switching
        // to a different app cancels it, so a late Allow cannot grant it.
        if self
            .toplevels()
            .iter()
            .any(|toplevel| toplevel.wl_surface() == surface)
            && self
                .protocols
                .shortcut_pending
                .as_ref()
                .is_some_and(|(_, asked, _, _)| asked != surface)
        {
            self.cancel_shortcut_consent();
        }
        self.protocols.shortcut_approved.retain(|i| {
            i.wl_surface().is_alive()
                && self
                    .seat
                    .keyboard_shortcuts_inhibitor_for_surface(i.wl_surface())
                    .as_ref()
                    == Some(i)
        });
        for inhibitor in &self.protocols.shortcut_approved {
            if inhibitor.wl_surface() == surface && !self.protocols.shortcut_locked {
                if !inhibitor.is_active() {
                    inhibitor.activate();
                }
            } else if inhibitor.is_active() {
                inhibitor.inactivate();
            }
        }
    }

    fn cancel_shortcut_consent(&mut self) {
        if self.protocols.shortcut_pending.take().is_some() {
            self.protocols.shortcut_changed = true;
        }
    }

    /// Lock transitions fail closed and invalidate outstanding consent.
    /// They are also the boundary keys returned by the IBus bridge may not
    /// cross ([`crate::ime_returns`]).
    pub fn set_shortcut_inhibition_locked(&mut self, locked: bool) {
        if self.protocols.shortcut_locked != locked {
            self.protocols.ime_returns.boundary();
        }
        self.protocols.shortcut_locked = locked;
        if locked {
            self.cancel_shortcut_consent();
            for i in &self.protocols.shortcut_approved {
                if i.is_active() {
                    i.inactivate();
                }
            }
        }
    }

    /// Current request, useful to protocol proofs as well as the shell.
    pub fn shortcut_consent_request(&self) -> Option<(u64, String)> {
        self.protocols
            .shortcut_pending
            .as_ref()
            .map(|(id, _, app, _)| (*id, app.clone()))
    }

    /// Apply a trusted shell answer only to the live, mapped inhibitor
    /// that issued this request. Denied requests never reactivate on focus.
    pub fn answer_shortcut_consent(&mut self, request: u64, allow: bool) {
        if self.protocols.shortcut_locked
            || !self
                .protocols
                .shortcut_pending
                .as_ref()
                .is_some_and(|(id, _, _, _)| *id == request)
        {
            return;
        }
        let (_, surface, _, since) = self.protocols.shortcut_pending.take().unwrap();
        self.protocols.shortcut_changed = true;
        if since.elapsed() > Duration::from_secs(30) || !allow {
            return;
        }
        // The client may have replaced its inhibitor while the prompt
        // was up (gtk-vnc drops it on every pointer leave and asks
        // again on enter): Mutter applies the answer to the surface
        // (meta-wayland-inhibit-shortcuts-dialog.c
        // inhibit_shortcuts_dialog_response_apply), so its live one
        // is granted.
        if !self.window_origins.contains_key(&surface) {
            return;
        }
        let Some(inhibitor) = self.seat.keyboard_shortcuts_inhibitor_for_surface(&surface) else {
            return;
        };
        if self
            .seat
            .get_keyboard()
            .and_then(|k| k.current_focus())
            .as_ref()
            == Some(&surface)
        {
            inhibitor.activate();
        }
        self.protocols.shortcut_approved.push(inhibitor);
    }

    /// The request to show the shell now, when it changed since the last
    /// call (`Some(None)`: none is pending any more). Expired requests
    /// and those whose window went away are withdrawn first.
    pub fn take_shortcut_consent_update(&mut self) -> Option<Option<(u64, String)>> {
        if self
            .protocols
            .shortcut_pending
            .as_ref()
            .is_some_and(|(_, surface, _, since)| {
                since.elapsed() > Duration::from_secs(30)
                    || !self.window_origins.contains_key(surface)
            })
        {
            self.cancel_shortcut_consent();
        }
        std::mem::take(&mut self.protocols.shortcut_changed)
            .then(|| self.shortcut_consent_request())
    }

    /// Drain the pointer warps clients asked for.
    pub(crate) fn take_pointer_warps(&mut self) -> Vec<(WlSurface, Point<f64, Logical>, u32)> {
        std::mem::take(&mut self.protocols.pointer_warps)
    }

    /// Client that currently holds keyboard focus, if any.
    fn keyboard_client(&self) -> Option<smithay::reexports::wayland_server::backend::ClientId> {
        let keyboard = self.seat.get_keyboard()?;
        let focus = keyboard.current_focus()?;
        focus.client().map(|c| c.id())
    }
}

impl DmabufHandler for State {
    fn dmabuf_state(&mut self) -> &mut DmabufState {
        &mut self.protocols.dmabuf_state
    }

    fn dmabuf_imported(
        &mut self,
        _global: &DmabufGlobal,
        dmabuf: Dmabuf,
        notifier: ImportNotifier,
    ) {
        // The renderer lives with the backend and imports a buffer when a
        // frame first draws it, but the client hears now whether it can:
        // `create` answers `failed`, `create_immed` is a protocol error.
        let importable = self
            .protocols
            .dmabuf_import_check
            .as_ref()
            .is_none_or(|check| check(&dmabuf));
        if importable {
            let _ = notifier.successful::<State>();
        } else {
            notifier.failed();
        }
    }

    /// A scanout candidate that asks only now gets its tranche at once.
    fn new_surface_feedback(
        &mut self,
        surface: &WlSurface,
        _global: &DmabufGlobal,
    ) -> Option<DmabufFeedback> {
        self.protocols
            .scanout_feedback
            .iter()
            .find(|given| given.surface == *surface)
            .map(|given| given.feedback.clone())
    }
}
delegate_dmabuf!(State);

impl XdgActivationHandler for State {
    fn activation_state(&mut self) -> &mut XdgActivationState {
        &mut self.protocols.activation_state
    }

    /// Only the client holding keyboard focus, with an input serial, or
    /// the supervised shell itself (e.g. for GlobalShortcuts
    /// `AcceleratorActivated`, notifications and tray activations), gets
    /// a token that activates: a background app cannot mint its way to
    /// focus. Mutter (`token_commit`) keeps every committed token and
    /// asks `token_can_activate` only at activation, where a refused one
    /// demands attention; the refused ones are kept too, until they
    /// expire as the rest do. A token the focused client mints starts a
    /// startup sequence, as mutter's `token_commit` does: the busy cursor
    /// until a window activates with it or it times out (#1193).
    ///
    /// A token only the shell's supervision lets activate starts none.
    /// GTK mints one for every `gtk_window_present` of the shell's own
    /// surfaces (`gdk_wayland_toplevel_focus`): the workspace switcher
    /// popup, OSDs, menus. A sequence there flashes the busy cursor for
    /// the few milliseconds until the surface activates with it, redrawing
    /// whichever output holds the pointer; GNOME Shell's own actors never
    /// make startup sequences.
    fn token_created(&mut self, token: XdgActivationToken, data: XdgActivationTokenData) -> bool {
        let focus_minted = data.serial.is_some()
            && data.client_id.is_some()
            && data.client_id == self.keyboard_client();
        let shell_minted = !focus_minted
            && data.client_id.clone().is_some_and(|id| {
                crate::ClientState::privileged_id(&self.dh, id, |s| s.supervised_shell)
            });
        let protocols = &mut self.protocols;
        protocols
            .activation_state
            .retain_tokens(|_, data| data.timestamp.elapsed() < ACTIVATION_TOKEN_TTL);
        let known = &protocols.activation_state;
        protocols
            .refused_tokens
            .retain(|token| known.data_for_token(token).is_some());
        if focus_minted {
            self.startup.add_token(
                token.to_string(),
                data.app_id.clone(),
                std::time::Instant::now(),
            );
        } else if !shell_minted {
            protocols.refused_tokens.insert(token);
        }
        true
    }

    fn request_activation(
        &mut self,
        token: XdgActivationToken,
        token_data: XdgActivationTokenData,
        surface: WlSurface,
    ) {
        // One use per token (ADR 0002's policy, now on the protocol).
        self.protocols.activation_state.remove_token(&token);
        let refused = self.protocols.refused_tokens.remove(&token);
        // maybe_activate completes the sequence whether or not it focuses.
        self.startup.complete_token(&token);
        if token_data.timestamp.elapsed() >= ACTIVATION_TOKEN_TTL {
            // Past its startup sequence's timeout Mutter no longer knows
            // the token, and ignores the request.
            return;
        }
        let request = if refused {
            // `token_can_activate` failed: `meta_window_set_demands_attention`.
            WindowRequest::DemandAttention
        } else {
            WindowRequest::Activate(token_data.timestamp)
        };
        self.window_requests.push((surface, request));
    }
}
delegate_xdg_activation!(State);

delegate_viewporter!(State);

impl State {
    pub(crate) fn initial_surface_scale(&self, surface: &WlSurface) -> f64 {
        let mut surface = surface.clone();
        // Bound traversal also protects against client-supplied parent cycles.
        for _ in 0..64 {
            if let Some(layer) = self.panel_surfaces.iter().find(|l| l.surface == surface) {
                let loc = self.loc_for_output(layer.output_name.as_deref());
                return self
                    .scale_for(smithay::utils::Rectangle::new(loc.into(), (1, 1).into()))
                    .fractional_scale();
            }
            if let Some(loc) = self.window_origins.get(&surface) {
                return self
                    .scale_for(smithay::utils::Rectangle::new(*loc, (1, 1).into()))
                    .fractional_scale();
            }
            let parent = self
                .xdg_shell_state
                .popup_surfaces()
                .iter()
                .find(|p| *p.wl_surface() == surface)
                .and_then(|p| p.get_parent_surface())
                .or_else(|| {
                    self.xdg_shell_state
                        .toplevel_surfaces()
                        .iter()
                        .find(|t| *t.wl_surface() == surface)
                        .and_then(|t| t.parent())
                });
            if let Some(parent) = parent {
                surface = parent;
                continue;
            }
            return self
                .initial_outputs
                .get(&surface)
                .and_then(|name| self.outputs.iter().find(|entry| &entry.name == name))
                .and_then(|entry| entry.output.as_ref())
                .map(|output| output.current_scale().fractional_scale())
                .unwrap_or_else(|| self.initial_window_scale());
        }
        self.initial_window_scale()
    }

    pub(crate) fn refresh_initial_surface_scale(&self, surface: &WlSurface) {
        let scale = self.initial_surface_scale(surface);
        with_states(surface, |states| {
            with_fractional_scale(states, |fractional| fractional.set_preferred_scale(scale));
        });
    }
}

impl FractionalScaleHandler for State {
    fn new_fractional_scale(&mut self, surface: WlSurface) {
        // Roles may already exist when the client creates its scale object.
        // Popups inherit their parent; layer surfaces use their bound output.
        if let Some(name) = self.new_window_output().map(|entry| entry.name.clone()) {
            self.initial_outputs.insert(surface.clone(), name);
        }
        let scale = self.initial_surface_scale(&surface);
        with_states(&surface, |states| {
            with_fractional_scale(states, |fractional| fractional.set_preferred_scale(scale));
        });
    }
}
delegate_fractional_scale!(State);

delegate_single_pixel_buffer!(State);

/// A client set a tablet tool's cursor (`zwp_tablet_tool_v2.set_cursor`
/// or a cursor shape): drawn while that tool hovers.
impl TabletSeatHandler for State {
    fn tablet_tool_image(
        &mut self,
        tool: &smithay::backend::input::TabletToolDescriptor,
        image: smithay::input::pointer::CursorImageStatus,
    ) {
        self.tablet_cursor_images.insert(tool.clone(), image);
    }
}
delegate_tablet_manager!(State);
delegate_cursor_shape!(State);

impl IdleInhibitHandler for State {
    fn inhibit(&mut self, surface: WlSurface) {
        if !self.protocols.inhibitors.contains(&surface) {
            self.protocols.inhibitors.push(surface);
        }
    }

    fn uninhibit(&mut self, surface: WlSurface) {
        self.protocols.inhibitors.retain(|s| *s != surface);
    }
}
delegate_idle_inhibit!(State);

impl SecurityContextHandler for State {
    fn context_created(&mut self, source: SecurityContextListenerSource, context: SecurityContext) {
        self.protocols.security_contexts.push((source, context));
    }
}
delegate_security_context!(State);

impl State {
    /// Security contexts committed since the last call. The caller puts
    /// each listener on its event loop inside a
    /// `security_listener::RestingListener` (a failed accept must not end
    /// the loop, #1071) and inserts every accepted stream with
    /// `ClientState::security_context`; the listener is dropped when its
    /// creator closes the context's close fd.
    pub(crate) fn take_security_contexts(
        &mut self,
    ) -> Vec<(SecurityContextListenerSource, SecurityContext)> {
        std::mem::take(&mut self.protocols.security_contexts)
    }

    /// Follow the window model in ext-foreign-toplevel-list: a handle per
    /// window with its title and app id (empty when unknown), updates
    /// when either changes, `closed` when it leaves the model. Called by
    /// the window manager at the end of each reconcile; an unchanged
    /// model revision costs nothing.
    pub(crate) fn sync_foreign_toplevels<'a>(
        &mut self,
        revision: u64,
        windows: impl Iterator<Item = &'a crate::state::WindowEntry>,
    ) {
        let protocols = &mut self.protocols;
        if protocols.foreign_revision == Some(revision) {
            return;
        }
        protocols.foreign_revision = Some(revision);
        let mut live = HashSet::new();
        for window in windows {
            if window.skip_taskbar {
                continue;
            }
            live.insert(window.id);
            let app_id = window.app_id.as_deref().unwrap_or_default();
            match protocols.foreign_handles.get(&window.id) {
                Some(handle) => {
                    if handle.title() != window.title || handle.app_id() != app_id {
                        handle.send_title(&window.title);
                        handle.send_app_id(app_id);
                        handle.send_done();
                    }
                }
                None => {
                    let handle = protocols
                        .foreign_toplevels
                        .new_toplevel::<State>(window.title.as_str(), app_id);
                    protocols.foreign_handles.insert(window.id, handle);
                }
            }
        }
        let list = &mut protocols.foreign_toplevels;
        protocols.foreign_handles.retain(|id, handle| {
            let keep = live.contains(id);
            if !keep {
                list.remove_toplevel(handle);
            }
            keep
        });
    }
}

impl ForeignToplevelListHandler for State {
    fn foreign_toplevel_list_state(&mut self) -> &mut ForeignToplevelListState {
        &mut self.protocols.foreign_toplevels
    }
}
delegate_foreign_toplevel_list!(State);

/// The content type a surface's client last committed through
/// wp_content_type_v1 (`None` when it never set one). Recorded for
/// future VRR and frame scheduling; nothing reads it for behaviour yet.
pub fn surface_content_type(surface: &WlSurface) -> wp_content_type_v1::Type {
    with_states(surface, |states| {
        *states
            .cached_state
            .get::<ContentTypeSurfaceCachedState>()
            .current()
            .content_type()
    })
}
delegate_content_type!(State);

// WaylandSurfaceRenderElement applies the committed multiplier itself.
delegate_alpha_modifier!(State);

// Keep Smithay's text-input state, but watch every request first: GNOME's
// on-screen keyboard follows the focused field's enable, content type and
// re-enable (input panel) whether or not an input method runs (#349).
smithay::reexports::wayland_server::delegate_global_dispatch!(State: [
    smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_manager_v3::ZwpTextInputManagerV3: ()
] => TextInputManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(State: [
    smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_manager_v3::ZwpTextInputManagerV3: ()
] => TextInputManagerState);

impl
    Dispatch<
        smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ZwpTextInputV3,
        smithay::wayland::text_input::TextInputUserData,
    > for State
{
    fn request(
        state: &mut State,
        client: &Client,
        resource: &smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ZwpTextInputV3,
        request: smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::Request,
        data: &smithay::wayland::text_input::TextInputUserData,
        handle: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        let focus = state.seat.get_keyboard().and_then(|k| k.current_focus());
        state
            .protocols
            .text_inputs
            .request(resource, &request, focus.as_ref());
        <TextInputManagerState as Dispatch<_, _, State>>::request(
            state, client, resource, request, data, handle, data_init,
        );
    }

    fn destroyed(
        state: &mut State,
        client: smithay::reexports::wayland_server::backend::ClientId,
        resource: &smithay::reexports::wayland_protocols::wp::text_input::zv3::server::zwp_text_input_v3::ZwpTextInputV3,
        data: &smithay::wayland::text_input::TextInputUserData,
    ) {
        state.protocols.text_inputs.destroyed(resource);
        <TextInputManagerState as Dispatch<_, _, State>>::destroyed(state, client, resource, data);
    }
}

impl InputMethodHandler for State {
    fn new_popup(&mut self, surface: ImPopup) {
        if surface.wl_surface().client().is_some_and(|client| {
            client
                .get_data::<crate::ClientState>()
                .is_some_and(|data| data.ime_bridge)
        }) {
            self.protocols.bridge_cursor_popup = Some(surface.clone());
        }
        let _ = self
            .popups
            .track_popup(smithay::desktop::PopupKind::from(surface));
    }

    fn dismiss_popup(&mut self, surface: ImPopup) {
        if self.protocols.bridge_cursor_popup.as_ref() == Some(&surface) {
            self.protocols.bridge_cursor_popup = None;
        }
        if let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) {
            let _ = smithay::desktop::PopupManager::dismiss_popup(
                &parent,
                &smithay::desktop::PopupKind::from(surface),
            );
        }
    }

    /// The text cursor moved. The IBus bridge's popup (and only its:
    /// other input methods keep the protocol's surface coordinates)
    /// hears the rectangle again, in global coordinates.
    fn popup_repositioned(&mut self, mut surface: ImPopup) {
        let is_bridge = surface.wl_surface().client().is_some_and(|c| {
            c.get_data::<crate::ClientState>()
                .is_some_and(|d| d.ime_bridge)
        });
        if !is_bridge {
            return;
        }
        let Some(parent) = surface.get_parent().map(|p| p.surface.clone()) else {
            return;
        };
        let Some(origin) = self.surface_origin(&parent) else {
            return;
        };
        // smithay just stored the field's rectangle (surface-local).
        let local = surface.text_input_rectangle();
        let global = global_cursor_rect(origin, local);
        surface.set_text_input_rectangle(global.loc.x, global.loc.y, global.size.w, global.size.h);
        // Placement stays relative to the parent, as smithay set it.
        surface.set_location(local.loc);
        self.protocols.bridge_cursor_popup = Some(surface);
    }

    /// Where the text field's window sits, so the candidate popup
    /// lands next to the caret.
    fn parent_geometry(&self, parent: &WlSurface) -> Rectangle<i32, Logical> {
        self.window_origins
            .get(parent)
            .map(|loc| Rectangle::new(*loc, (0, 0).into()))
            .unwrap_or_default()
    }
}
// Smithay's input-method-v2, but with every request of the seat's input
// method watched first: GNOME's held delete falls back to a held
// BackSpace while the input method shows preedit (`hasPreedit`, #1201).
smithay::reexports::wayland_server::delegate_global_dispatch!(State: [
    smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::zwp_input_method_manager_v2::ZwpInputMethodManagerV2:
    smithay::wayland::input_method::InputMethodManagerGlobalData
] => InputMethodManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(State: [
    smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::zwp_input_method_manager_v2::ZwpInputMethodManagerV2: ()
] => InputMethodManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(State: [
    smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::zwp_input_method_keyboard_grab_v2::ZwpInputMethodKeyboardGrabV2:
    smithay::wayland::input_method::InputMethodKeyboardUserData<State>
] => InputMethodManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(State: [
    smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::zwp_input_popup_surface_v2::ZwpInputPopupSurfaceV2:
    smithay::wayland::input_method::InputMethodPopupSurfaceUserData
] => InputMethodManagerState);

impl
    Dispatch<
        smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::zwp_input_method_v2::ZwpInputMethodV2,
        smithay::wayland::input_method::InputMethodUserData<State>,
    > for State
{
    fn request(
        state: &mut State,
        client: &Client,
        resource: &smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::zwp_input_method_v2::ZwpInputMethodV2,
        request: smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::zwp_input_method_v2::Request,
        data: &smithay::wayland::input_method::InputMethodUserData<State>,
        handle: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::zwp_input_method_v2::Request;
        // Only the seat's input method reaches the field.
        use smithay::wayland::input_method::InputMethodSeat;
        if state.seat.input_method().instance_serial(client).is_some() {
            match &request {
                Request::SetPreeditString { text, .. } => {
                    state.protocols.text_inputs.im_preedit(text);
                }
                Request::Commit { .. } => state.protocols.text_inputs.im_commit(),
                _ => {}
            }
        }
        <InputMethodManagerState as Dispatch<_, _, State>>::request(
            state, client, resource, request, data, handle, data_init,
        );
    }

    fn destroyed(
        state: &mut State,
        client: smithay::reexports::wayland_server::backend::ClientId,
        resource: &smithay::reexports::wayland_protocols_misc::zwp_input_method_v2::server::zwp_input_method_v2::ZwpInputMethodV2,
        data: &smithay::wayland::input_method::InputMethodUserData<State>,
    ) {
        <InputMethodManagerState as Dispatch<_, _, State>>::destroyed(state, client, resource, data);
    }
}

impl State {
    /// A moved parent changes the caret's global position even when the app
    /// does not send a new text-input rectangle.
    pub(crate) fn refresh_ime_cursor_origins(&mut self) {
        let Some(mut surface) = self.protocols.bridge_cursor_popup.clone() else {
            return;
        };
        if !surface.alive() {
            self.protocols.bridge_cursor_popup = None;
            return;
        }
        let Some(parent) = surface.get_parent().map(|parent| &parent.surface) else {
            return;
        };
        let Some(origin) = self.surface_origin(parent) else {
            return;
        };
        let current = surface.text_input_rectangle();
        let local = surface.location();
        let global = global_cursor_rect(origin, Rectangle::new(local, current.size));
        if current != global {
            surface.set_text_input_rectangle(
                global.loc.x,
                global.loc.y,
                global.size.w,
                global.size.h,
            );
            surface.set_location(local);
        }
    }

    /// The text caret's rectangle in global logical pixels, for
    /// magnifier caret tracking (#349). The bridge stores the
    /// rectangle globally on receipt and refreshes it when the parent
    /// moves; a dead popup clears the caret rather than reporting a
    /// stale position.
    pub(crate) fn ime_cursor_rect(&mut self) -> Option<Rectangle<i32, Logical>> {
        let surface = self.protocols.bridge_cursor_popup.clone()?;
        if !surface.alive() {
            self.protocols.bridge_cursor_popup = None;
            return None;
        }
        Some(surface.text_input_rectangle())
    }
}
// Keep Smithay's manager/object state, but route the trusted bridge's
// returned keys through the physical keyboard map. Smithay 0.7's virtual
// keyboard sends a different KeymapFile before each returned key; GTK then
// resets its keyboard state while an Escape is closing a layer popup.
smithay::reexports::wayland_server::delegate_global_dispatch!(State: [
    smithay::reexports::wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1:
    smithay::wayland::virtual_keyboard::VirtualKeyboardManagerGlobalData
] => smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState);
smithay::reexports::wayland_server::delegate_dispatch!(State: [
    smithay::reexports::wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1: ()
] => smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState);

impl Dispatch<
    smithay::reexports::wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
    smithay::wayland::virtual_keyboard::VirtualKeyboardUserData<State>,
> for State {
    fn request(
        state: &mut State,
        client: &Client,
        resource: &smithay::reexports::wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
        request: smithay::reexports::wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_v1::Request,
        data: &smithay::wayland::virtual_keyboard::VirtualKeyboardUserData<State>,
        handle: &DisplayHandle,
        data_init: &mut DataInit<'_, State>,
    ) {
        use smithay::reexports::wayland_protocols_misc::zwp_virtual_keyboard_v1::server::zwp_virtual_keyboard_v1::Request;
        use smithay::wayland::input_method::InputMethodKeyboardGrab;
        match request {
            Request::Key { time, key, state: pressed } => {
                let Some(keyboard) = state.seat.get_keyboard() else { return };
                // A key routed on the other side of a lock boundary is
                // dropped, never delivered to whatever now has focus.
                if !state.protocols.ime_returns.admit(key, pressed == 1, time) {
                    return;
                }
                // While locked a returned key goes only to the lock
                // client's surface, never to a focus a client took
                // behind the lock.
                if state.protocols.shortcut_locked
                    && keyboard.current_focus().as_ref()
                        != state.lock_focus_surface.as_ref()
                {
                    return;
                }
                // The physical event has already updated XKB. Do not update
                // it twice or send it back into the IM grab recursively.
                let ime_grab = keyboard.with_grab(|_, grab| {
                    grab.downcast_ref::<InputMethodKeyboardGrab>().is_some()
                }).unwrap_or(false);
                let key = key.saturating_add(8).into();
                let pressed = if pressed == 1 {
                    smithay::backend::input::KeyState::Pressed
                } else {
                    smithay::backend::input::KeyState::Released
                };
                let serial = smithay::utils::SERIAL_COUNTER.next_serial();
                if ime_grab {
                    keyboard.input_forward_to_focus(state, key, pressed, serial, time, false);
                } else {
                    keyboard.input_forward(state, key, pressed, serial, time, false);
                }
            }
            // Preserve the bridge's event order: newer physical events may
            // already have updated the compositor state while IBus replies.
            Request::Modifiers { mods_depressed, mods_latched, mods_locked, group } => {
                use smithay::input::keyboard::KeyboardTarget;
                if let Some(keyboard) = state.seat.get_keyboard() {
                    if let Some(focus) = keyboard.current_focus() {
                        let seat = state.seat.clone();
                        let mut modifiers = keyboard.modifier_state();
                        modifiers.serialized.depressed = mods_depressed;
                        modifiers.serialized.latched = mods_latched;
                        modifiers.serialized.locked = mods_locked;
                        modifiers.serialized.layout_effective = group;
                        focus.modifiers(&seat, state, modifiers, smithay::utils::SERIAL_COUNTER.next_serial());
                    }
                }
            },
            request => <smithay::wayland::virtual_keyboard::VirtualKeyboardManagerState as Dispatch<_, _, State>>::request(
                state, client, resource, request, data, handle, data_init),
        }
    }
}

delegate_pointer_gestures!(State);
delegate_relative_pointer!(State);

impl PointerConstraintsHandler for State {
    /// Registration alone cannot establish region eligibility. The window
    /// manager activates on actual motion using placed geometry and the
    /// committed input/constraint intersection; eligible pending constraints
    /// already own that motion before native pressure barriers.
    fn new_constraint(&mut self, _surface: &WlSurface, _pointer: &PointerHandle<Self>) {}

    fn cursor_position_hint(
        &mut self,
        _surface: &WlSurface,
        _pointer: &PointerHandle<Self>,
        _location: Point<f64, Logical>,
    ) {
    }
}
delegate_pointer_constraints!(State);

impl XdgDialogHandler for State {}
delegate_xdg_dialog!(State);

impl XdgForeignHandler for State {
    fn xdg_foreign_state(&mut self) -> &mut XdgForeignState {
        &mut self.protocols.foreign
    }
}
delegate_xdg_foreign!(State);

impl XdgSystemBellHandler for State {
    fn ring(&mut self, surface: Option<WlSurface>) {
        self.protocols.bell.ring(surface);
    }
}
delegate_xdg_system_bell!(State);

impl XdgToplevelTagHandler for State {
    fn set_tag(&mut self, toplevel: XdgToplevel, tag: String) {
        update_tag(self, &toplevel, |t| t.tag = Some(tag));
    }

    fn set_description(&mut self, toplevel: XdgToplevel, description: String) {
        update_tag(self, &toplevel, |t| t.description = Some(description));
    }
}
delegate_xdg_toplevel_tag!(State);

impl KeyboardShortcutsInhibitHandler for State {
    fn keyboard_shortcuts_inhibit_state(&mut self) -> &mut KeyboardShortcutsInhibitState {
        &mut self.protocols.shortcuts_inhibit
    }

    /// An unapproved inhibitor never becomes active, including on refocus.
    fn new_inhibitor(&mut self, inhibitor: KeyboardShortcutsInhibitor) {
        inhibitor.inactivate();
        if self.protocols.shortcut_locked
            || self.protocols.shortcut_pending.is_some()
            || !self.window_origins.contains_key(inhibitor.wl_surface())
            || self
                .seat
                .get_keyboard()
                .and_then(|k| k.current_focus())
                .as_ref()
                != Some(inhibitor.wl_surface())
        {
            return;
        }
        let app = with_states(inhibitor.wl_surface(), |states| {
            states
                .data_map
                .get::<smithay::wayland::shell::xdg::XdgToplevelSurfaceData>()
                .and_then(|data| data.lock().unwrap().app_id.clone())
                .unwrap_or_default()
        });
        self.protocols.shortcut_next += 1;
        self.protocols.shortcut_pending = Some((
            self.protocols.shortcut_next,
            inhibitor.wl_surface().clone(),
            app,
            Instant::now(),
        ));
        self.protocols.shortcut_changed = true;
    }
}
smithay::delegate_keyboard_shortcuts_inhibit!(State);

impl GlobalDispatch<WpPointerWarpV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WpPointerWarpV1>,
        _data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WpPointerWarpV1, ()> for State {
    fn request(
        state: &mut Self,
        _client: &Client,
        _resource: &WpPointerWarpV1,
        request: wp_pointer_warp_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        if let wp_pointer_warp_v1::Request::WarpPointer {
            surface,
            x,
            y,
            serial,
            ..
        } = request
        {
            state
                .protocols
                .pointer_warps
                .push((surface, (x, y).into(), serial));
        }
    }
}

impl GlobalDispatch<WlFixes, ()> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WlFixes>,
        _data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WlFixes, ()> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _resource: &WlFixes,
        request: wl_fixes::Request,
        _data: &(),
        dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        // Mutter's wl_fixes_destroy_registry: wl_resource_destroy on the
        // registry, which tells the client its id is free (delete_id)
        // and stops global announcements to it.
        if let wl_fixes::Request::DestroyRegistry { registry } = request {
            let _ = dh.backend_handle().destroy_object::<State>(&registry.id());
        }
    }
}

/// A text cursor rectangle in a surface's coordinates, placed globally
/// by the surface's buffer origin.
fn global_cursor_rect(
    origin: Point<i32, Logical>,
    local: Rectangle<i32, Logical>,
) -> Rectangle<i32, Logical> {
    Rectangle::new(origin + local.loc, local.size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_bridge_hears_the_text_cursor_in_global_coordinates() {
        // A window whose surface starts at (300, 200), caret 40 px in
        // and 12 px down, 1 px wide and 18 tall.
        let local = Rectangle::new((40, 12).into(), (1, 18).into());
        let global = global_cursor_rect((300, 200).into(), local);
        assert_eq!(global, Rectangle::new((340, 212).into(), (1, 18).into()));
    }
}
