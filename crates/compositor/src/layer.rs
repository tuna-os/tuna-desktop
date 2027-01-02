//! Layer-shell server state for the supervised panel (001 T4).
//!
//! Advertises `zwlr_layer_shell_v1` so the supervised shell can attach its
//! top-anchored Activities surface with an exclusive zone (001 spec R3).
//! The server keeps a small [`PanelSurface`] record per mapped layer
//! surface — namespace, layer, and whether the client has acknowledged a
//! configure — and sends the initial configure on map. It never draws or
//! positions anything here; placement and rendering belong to later
//! tasks. Behavioral reference: cosmic-comp's layer-shell handler (record
//! on map, configure on map) with original code throughout.
//!
//! Admission (#1048): the global is visible, and bindable, only to the
//! supervised shell's connection — the native connection whose peer is
//! the shell child the runtime spawned and still holds ([`is_shell_peer`],
//! the same pid identity the session lock and control socket use). Every
//! other client's registry omits it and a blind bind by name is a protocol
//! error. GNOME 51 has no client-placed shell layers at all; Mutter hides
//! its privileged globals per client through a global filter
//! (meta-wayland-filter-manager.c `global_filter_func`,
//! meta-wayland-x11-interop.c `x11_interop_filter`), the model followed
//! here. Recorded divergence: Mutter keys admission to a capability on a
//! compositor-created client; ours is the accepted connection's pid
//! until the shell gets an inherited socket (spek 004, ADR 0005).

use smithay::{
    delegate_layer_shell,
    desktop::PopupManager,
    input::pointer::CursorImageStatus,
    output::Output,
    reexports::wayland_server::{
        protocol::{wl_output::WlOutput, wl_surface::WlSurface},
        Resource,
    },
    utils::{Logical, Rectangle, Size},
    wayland::{
        compositor,
        shell::wlr_layer::{
            Anchor, ExclusiveZone, KeyboardInteractivity, LayerSurface, LayerSurfaceCachedState,
            LayerSurfaceConfigure, WlrLayerShellHandler, WlrLayerShellState,
        },
    },
};

use crate::{ClientState, State};

/// The layer a [`PanelSurface`] was created on.
///
/// Re-exported because `PanelSurface::layer` is public: without this a
/// caller cannot name the type of a field it can read, and every consumer
/// (including the shell-host tests) has to declare smithay just to spell
/// `Layer::Overlay`.
pub use smithay::wayland::shell::wlr_layer::Layer;

/// Layer-shell namespace and contract constants.
///
/// Shared with the shell-host: both the compositor and shell read these
/// from the same source to prevent drift.
pub use tuna_shell_control::{BANNER_NAMESPACE, OVERVIEW_NAMESPACE, PANEL_HEIGHT, PANEL_NAMESPACE};

use tuna_shell_control::SHARE_PROMPT_NAMESPACE;

/// Whether a native connection's peer is the supervised shell: its pid is
/// the shell child the runtime holds. An unknown pid on either side (no
/// shell running, between restarts, or unreadable peer credentials) never
/// matches.
pub fn is_shell_peer(peer_pid: Option<u32>, shell_pid: Option<u32>) -> bool {
    matches!((peer_pid, shell_pid), (Some(peer), Some(shell)) if peer == shell)
}

/// One layer surface's placement request, as committed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LayerRequest {
    /// Anchored edges.
    pub anchor: Anchor,
    /// Requested size (0 on an axis means "stretch between anchors").
    pub size: Size<i32, Logical>,
    /// Margins: top, right, bottom, left.
    pub margin: (i32, i32, i32, i32),
    /// Exclusive-zone request.
    pub zone: ExclusiveZone,
}

impl LayerRequest {
    /// Read the committed request of a layer surface.
    pub fn of(surface: &WlSurface) -> Self {
        compositor::with_states(surface, |states| {
            let mut cached = states.cached_state.get::<LayerSurfaceCachedState>();
            let c = cached.current();
            Self {
                anchor: c.anchor,
                size: c.size,
                margin: (c.margin.top, c.margin.right, c.margin.bottom, c.margin.left),
                zone: c.exclusive_zone,
            }
        })
    }
}

/// The single edge an exclusive zone applies to: anchored to exactly one
/// edge, or to one edge and both perpendicular ones (layer-shell rule).
fn exclusive_edge(anchor: Anchor) -> Option<Anchor> {
    let horiz = anchor.contains(Anchor::LEFT) && anchor.contains(Anchor::RIGHT);
    let vert = anchor.contains(Anchor::TOP) && anchor.contains(Anchor::BOTTOM);
    let only = |edge: Anchor| anchor == edge;
    if only(Anchor::TOP) || anchor == Anchor::TOP | Anchor::LEFT | Anchor::RIGHT {
        Some(Anchor::TOP)
    } else if only(Anchor::BOTTOM) || anchor == Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT {
        Some(Anchor::BOTTOM)
    } else if only(Anchor::LEFT) || anchor == Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM {
        Some(Anchor::LEFT)
    } else if only(Anchor::RIGHT) || anchor == Anchor::RIGHT | Anchor::TOP | Anchor::BOTTOM {
        Some(Anchor::RIGHT)
    } else {
        let _ = (horiz, vert);
        None
    }
}

/// Place one request inside `bounds`: stretch between opposite anchors
/// (minus margins) where the size is 0 or both are anchored, else use
/// the requested size; align to the anchored edge (plus its margin) or
/// center on that axis.
fn place(bounds: Rectangle<i32, Logical>, req: &LayerRequest) -> Rectangle<i32, Logical> {
    let (mt, mr, mb, ml) = req.margin;
    let (l, r, t, b) = (
        req.anchor.contains(Anchor::LEFT),
        req.anchor.contains(Anchor::RIGHT),
        req.anchor.contains(Anchor::TOP),
        req.anchor.contains(Anchor::BOTTOM),
    );
    let w = if l && r && req.size.w == 0 {
        bounds.size.w - ml - mr
    } else {
        req.size.w
    }
    .max(0);
    let h = if t && b && req.size.h == 0 {
        bounds.size.h - mt - mb
    } else {
        req.size.h
    }
    .max(0);
    let x = if l {
        bounds.loc.x + ml
    } else if r {
        bounds.loc.x + bounds.size.w - w - mr
    } else {
        bounds.loc.x + (bounds.size.w - w) / 2
    };
    let y = if t {
        bounds.loc.y + mt
    } else if b {
        bounds.loc.y + bounds.size.h - h - mb
    } else {
        bounds.loc.y + (bounds.size.h - h) / 2
    };
    Rectangle::new((x, y).into(), (w, h).into())
}

/// Shell surfaces that, asking for no output, open where the user is:
/// the pointer's monitor, else the focused window's, else the primary
/// (wlr-layer-shell leaves a null output to the compositor, "generally
/// the one that the user most recently interacted with"). The keyboard
/// shortcuts overlay (Super+?) is one; every other unbound surface keeps
/// the primary monitor.
pub const CURRENT_OUTPUT_NAMESPACES: [&str; 1] = ["tuna-shortcuts"];

/// Whether an unbound layer surface of `namespace` opens on the current
/// monitor rather than the primary one.
pub fn opens_on_current_output(namespace: &str) -> bool {
    CURRENT_OUTPUT_NAMESPACES.contains(&namespace)
}

/// Arrange the layer surfaces of one output (wlr layer-shell semantics):
/// surfaces with a positive exclusive zone are placed first, in order,
/// each reserving its zone plus margin along its edge; neutral surfaces
/// are then placed inside the remaining area; `DontCare` surfaces use the
/// whole output. Returns one rectangle per request, in input order.
pub fn arrange(
    output: Rectangle<i32, Logical>,
    reqs: &[LayerRequest],
) -> Vec<Rectangle<i32, Logical>> {
    let mut usable = output;
    let mut out = vec![Rectangle::default(); reqs.len()];
    for (i, req) in reqs.iter().enumerate() {
        let ExclusiveZone::Exclusive(zone) = req.zone else {
            continue;
        };
        let Some(edge) = exclusive_edge(req.anchor) else {
            continue;
        };
        out[i] = place(usable, req);
        let (mt, mr, mb, ml) = req.margin;
        let zone = zone as i32;
        if edge == Anchor::TOP {
            let cut = zone + mt;
            usable.loc.y += cut;
            usable.size.h -= cut;
        } else if edge == Anchor::BOTTOM {
            usable.size.h -= zone + mb;
        } else if edge == Anchor::LEFT {
            let cut = zone + ml;
            usable.loc.x += cut;
            usable.size.w -= cut;
        } else {
            usable.size.w -= zone + mr;
        }
    }
    for (i, req) in reqs.iter().enumerate() {
        let exclusive =
            matches!(req.zone, ExclusiveZone::Exclusive(_)) && exclusive_edge(req.anchor).is_some();
        if exclusive {
            continue;
        }
        let bounds = if matches!(req.zone, ExclusiveZone::DontCare) {
            output
        } else {
            usable
        };
        out[i] = place(bounds, req);
    }
    out
}

/// Whether `namespace` names a top bar: the shell panels and GNOME
/// Initial Setup's panel. A top bar's exclusive zone is not a further
/// work-area reservation: the work area already keeps the bar's strip
/// for it ([`crate::windows::WORK_AREA_TOP`]), so counting the zone
/// too would inset maximized windows twice below the bar.
fn is_top_bar_namespace(namespace: &str) -> bool {
    matches!(
        namespace,
        tuna_shell_control::GTK_PANEL_NAMESPACE
            | tuna_shell_control::PANEL_NAMESPACE
            | tuna_shell_control::INITIAL_SETUP_PANEL_NAMESPACE
    )
}

/// A layer whose popups close as GNOME's BoxPointer (`crate::menu_close`),
/// and so how its menus are told from its other popups.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BoxPointerLayer {
    /// The GTK shell's top bar: its grabbed popups are menus, the others
    /// tooltips.
    Panel,
    /// The login screen, in greeter mode: grabbed popups, as on the bar,
    /// and its on-screen keyboard's, which take no grab and share the
    /// layer with tooltips. GTK positions the keyboard's popovers above
    /// their key and every tooltip below what it describes, so an
    /// ungrabbed popup asked for above is the keyboard's. GTK's own
    /// ungrabbed popovers above a text entry (touch's selection bubble
    /// and magnifier) are asked for the same way and close so too.
    LoginScreen,
    /// The shell's on-screen keyboard: every popup directly on it is one.
    /// They are GNOME's `NoGrabPopup` and take no grab, so the text field
    /// keeps the keyboard. `crates/osk` sets no tooltips; one added on
    /// this layer would close as a menu, so revisit this rule first.
    Keyboard,
}

impl BoxPointerLayer {
    fn of(namespace: &str, greeter: bool) -> Option<Self> {
        match namespace {
            tuna_shell_control::GTK_PANEL_NAMESPACE => Some(Self::Panel),
            tuna_shell_control::GREETER_NAMESPACE if greeter => Some(Self::LoginScreen),
            tuna_shell_control::OSK_NAMESPACE => Some(Self::Keyboard),
            _ => None,
        }
    }

    /// The kind of BoxPointer menu a popup directly on this layer is, or
    /// `None` for a tooltip. `positioned_above` is whether its client's
    /// positioner asked for it above its anchor
    /// ([`crate::popup::positioned_above`]).
    pub fn menu_kind(self, grabbed: bool, positioned_above: bool) -> Option<MenuKind> {
        match self {
            Self::Keyboard => Some(MenuKind::NoGrab),
            _ if grabbed => Some(MenuKind::Grabbed),
            Self::LoginScreen if positioned_above => Some(MenuKind::NoGrab),
            Self::Panel | Self::LoginScreen => None,
        }
    }

    /// Whether `CloseMenuUnanimated`, a hidden panel button's request, can
    /// mean a popup of this layer.
    pub fn closes_unanimated(self) -> bool {
        self == Self::Panel
    }
}

/// How a BoxPointer menu is shown, which decides how its close behaves.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MenuKind {
    /// A menu holding a grab (`PopupMenu`).
    Grabbed,
    /// An on-screen keyboard's popup, the shell's or the login screen's
    /// (`keyboard.js` `NoGrabPopup`).
    NoGrab,
}

impl MenuKind {
    /// Whether a popup opening where another one closes is that menu
    /// opening again. A keyboard makes a new popup each time, so only
    /// the key it stands on tells; a grabbed menu keeps its surface.
    pub fn reopens_by_anchor(self) -> bool {
        self == Self::NoGrab
    }
}

/// Whether a fullscreen window covers a surface of `namespace`: the top
/// bars, and the layout tour's card, which is on the Overlay layer but is
/// no dialog of the system's (#3885).
fn is_covered_by_fullscreen(namespace: &str) -> bool {
    is_top_bar_namespace(namespace) || namespace == tuna_shell_control::LAYOUT_TOUR_NAMESPACE
}

/// Whether `surface` is a mapped top bar ([`is_top_bar_namespace`]).
pub(crate) fn is_top_bar_surface(state: &State, surface: &WlSurface) -> bool {
    state
        .panel_surfaces
        .iter()
        .any(|record| &record.surface == surface && is_top_bar_namespace(&record.namespace))
}

/// What layer surfaces with exclusive zones reserve along each edge of
/// their output, as [`arrange`] cuts the usable area: `(top, right,
/// bottom, left)` in logical pixels, each zone plus its margin.
pub fn reserved(reqs: &[LayerRequest]) -> (i32, i32, i32, i32) {
    let (mut top, mut right, mut bottom, mut left) = (0, 0, 0, 0);
    for req in reqs {
        let ExclusiveZone::Exclusive(zone) = req.zone else {
            continue;
        };
        let Some(edge) = exclusive_edge(req.anchor) else {
            continue;
        };
        let (mt, mr, mb, ml) = req.margin;
        let zone = zone as i32;
        if edge == Anchor::TOP {
            top += zone + mt;
        } else if edge == Anchor::BOTTOM {
            bottom += zone + mb;
        } else if edge == Anchor::LEFT {
            left += zone + ml;
        } else {
            right += zone + mr;
        }
    }
    (top, right, bottom, left)
}

/// Arranged size of one surface against an output of `output` size
/// with no other layer surfaces (kept for callers that size a lone
/// surface; the runtime arranges per output with [`arrange`]).
pub fn arranged_size(surface: &LayerSurface, output: Size<i32, Logical>) -> Size<i32, Logical> {
    let req = LayerRequest::of(surface.wl_surface());
    arrange(Rectangle::from_size(output), &[req])[0].size
}

/// Every mapped layer surface of one output key, in creation order, with
/// its request.
/// Layer surfaces of one output: `(output key, [(surface, request, layer)])`.
type OutputGroup = (Option<String>, Vec<(WlSurface, LayerRequest, Layer)>);

fn output_requests(state: &State) -> Vec<OutputGroup> {
    let mut groups: Vec<OutputGroup> = Vec::new();
    // An unbound surface arranges against the primary output, together
    // with the surfaces bound to it (a dock bound to the primary keeps
    // clear of the unbound top bar's zone).
    let primary = state.primary_output_name();
    for record in &state.panel_surfaces {
        let live = state
            .layer_shell_state
            .layer_surfaces()
            .any(|surface| surface.wl_surface() == &record.surface);
        if !live {
            continue;
        }
        let entry = (
            record.surface.clone(),
            LayerRequest::of(&record.surface),
            record.layer,
        );
        let key = record.output_name.clone().or_else(|| primary.clone());
        match groups.iter_mut().find(|(k, _)| *k == key) {
            Some((_, list)) => list.push(entry),
            None => groups.push((key, vec![entry])),
        }
    }
    groups
}

/// Re-arrange every layer surface after a commit and send a configure
/// only where the arranged size changed. Surfaces arrange per output,
/// with exclusive zones and margins applied (see [`arrange`]).
pub fn arrange_after_commit(state: &State) {
    for (key, list) in output_requests(state) {
        let size = state.size_for_output(key.as_deref());
        let reqs: Vec<LayerRequest> = list.iter().map(|(_, r, _)| *r).collect();
        let rects = arrange(Rectangle::from_size(size), &reqs);
        for ((wl, _, _), rect) in list.iter().zip(rects) {
            let Some(surface) = state
                .layer_shell_state
                .layer_surfaces()
                .find(|s| s.wl_surface() == wl)
            else {
                continue;
            };
            if surface.current_state().size != Some(rect.size) {
                surface.with_pending_state(|pending| {
                    pending.size = Some(rect.size);
                });
                surface.send_pending_configure();
            }
        }
    }
}

/// Server-side record of one mapped layer surface (the slice-1 panel).
#[derive(Debug, Clone)]
pub struct PanelSurface {
    /// Namespace the client advertised (the shell panel uses
    /// `tuna-shell-panel`).
    pub namespace: String,
    /// Layer the surface was created on (the panel uses top).
    pub layer: Layer,
    /// Whether the client has acknowledged any configure yet.
    pub configured: bool,
    /// Inventory name of the output the surface was created on
    /// (`None` for unbound/global surfaces, which arrange against
    /// primary). Resolved once at creation: the client's resource
    /// identifies the output through its protocol handle.
    pub output_name: Option<String>,
    /// The window a close dialog belongs to
    /// ([`tuna_shell_control::close_dialog_window`]): it stacks and takes
    /// focus with that window, not with its layer.
    pub window: Option<u64>,
    pub(crate) surface: WlSurface,
}

impl WlrLayerShellHandler for State {
    fn shell_state(&mut self) -> &mut WlrLayerShellState {
        &mut self.layer_shell_state
    }

    fn new_layer_surface(
        &mut self,
        surface: LayerSurface,
        output: Option<WlOutput>,
        layer: Layer,
        namespace: String,
    ) {
        // A reused wl_surface gets a live layer role again.
        self.dead_layer_surfaces
            .remove(&smithay::reexports::wayland_server::Resource::id(
                surface.wl_surface(),
            ));
        // Bare initial configure (the protocol requires one before
        // the first commit); real geometry follows on commit via
        // `arrange_after_commit`, once the client's size/anchor
        // requests have arrived.
        surface.send_configure();
        let output_name = output
            .as_ref()
            .and_then(Output::from_resource)
            .map(|bound| bound.name())
            .or_else(|| {
                opens_on_current_output(&namespace)
                    .then(|| self.pointer_focus_output().map(|entry| entry.name.clone()))
                    .flatten()
            });
        // A close dialog's namespace is its role and its window.
        let window = tuna_shell_control::close_dialog_window(&namespace);
        let namespace = match window {
            Some(_) => tuna_shell_control::CLOSE_DIALOG_NAMESPACE.to_owned(),
            None => namespace,
        };
        self.panel_surfaces.push(PanelSurface {
            namespace,
            window,
            layer,
            configured: false,
            output_name,
            surface: surface.wl_surface().clone(),
        });
        self.refresh_initial_surface_scale(surface.wl_surface());
    }

    fn ack_configure(&mut self, surface: WlSurface, _configure: LayerSurfaceConfigure) {
        if let Some(record) = self
            .panel_surfaces
            .iter_mut()
            .find(|record| record.surface == surface)
        {
            record.configured = true;
        }
    }

    fn layer_destroyed(&mut self, surface: LayerSurface) {
        self.pointer_scene_dirty = true;
        let gone = surface.wl_surface().clone();
        self.panel_surfaces.retain(|record| record.surface != gone);
        // Keep only the id (see `dead_layer_surfaces`): holding the
        // `WlSurface` would pin its last buffer and SHM pool mapping.
        // A fresh role on the same surface clears the entry in
        // `new_layer_surface`; stale ids never match a live surface
        // because object ids are never reused within a client.
        self.dead_layer_surfaces
            .insert(smithay::reexports::wayland_server::Resource::id(&gone));
    }
}

delegate_layer_shell!(State);

/// What the share confirmation, link offer and warning (ADR 0020) keep
/// from being drawn over them. The confirmation's delay starts again only
/// when it loses focus, so no client may cover it while it keeps focus.
impl State {
    /// Whether the shell has one of them up. Only the supervised shell can
    /// place a layer surface, so the namespace is its own.
    pub(crate) fn share_prompt_open(&self) -> bool {
        self.panel_surfaces
            .iter()
            .any(|record| record.namespace == SHARE_PROMPT_NAMESPACE)
    }

    /// The drag icon to draw over the scene: none over a share prompt.
    pub fn drawn_dnd_icon(&self) -> Option<WlSurface> {
        self.dnd_icon().filter(|_| !self.share_prompt_open())
    }

    /// The pointer image to draw when a client asked for `image`. A cursor
    /// surface is of any size, and a held button keeps the pointer, and so
    /// the image, with its client; over a share prompt only the shell's
    /// is drawn, and the default arrow replaces any other.
    pub fn drawn_cursor_image(&self, image: &CursorImageStatus) -> CursorImageStatus {
        let foreign = |surface: &WlSurface| {
            !surface.client().is_some_and(|client| {
                ClientState::privileged(&client, |data| data.supervised_shell)
            })
        };
        match image {
            CursorImageStatus::Surface(surface) if self.share_prompt_open() && foreign(surface) => {
                CursorImageStatus::default_named()
            }
            image => image.clone(),
        }
    }
}

/// Where a layer surface belongs in the render stack.
fn layer_order(layer: Layer) -> u8 {
    match layer {
        Layer::Background => 0,
        Layer::Bottom => 1,
        Layer::Top => 2,
        Layer::Overlay => 3,
    }
}

/// Where a layer surface of `namespace` on `layer` stacks, lowest
/// first: by layer, and within its layer the dash above the rest, then the
/// window picker's preview chrome, the on-screen keyboard and an input
/// method's candidates, a notification banner, a surface with a menu and
/// the top bar. A hovered preview's title reaches down over the dash, and
/// GNOME draws it on top; the chrome takes input only on its close buttons,
/// so presses elsewhere still reach the dash. GNOME adds
/// its app display to the overview's controls before the dash
/// (overviewControls.js), so the app grid slides up from below the monitor
/// behind the dash. Menus draw with their surface (the grid's, or a search
/// result's), so while a surface `has_menu` it goes above the dash.
/// GNOME Shell keeps the panel and its menus above the overview
/// (layout.js puts the panel box in the chrome over the overview
/// group), but on the Top layer the overview's surfaces (search, dash,
/// app grid) are mapped after the bar, so in creation order they, and
/// not the date menu or quick settings hanging off the bar, were drawn
/// on top. Popups draw with their parent ([`layer_layout`]'s callers),
/// so raising the bar raises its menus too.
/// The on-screen keyboard goes over the dialogs of its layer, as GNOME's
/// `keyboardBox` over its modal dialogs: a password question that opens
/// while the keyboard is up would hide it. An input method's candidates
/// go with it, so that the keyboard doesn't cover them.
/// GNOME's message tray is chrome above the overview, so a banner already
/// showing stays over the overview's surfaces mapped after it (#3897).
/// Only on the Top layer, where Runa has it: the GTK shell's is on Overlay
/// and must not go over a later dialog.
fn stack_rank(layer: Layer, namespace: &str, has_menu: bool) -> (u8, u8) {
    let within = match namespace {
        _ if is_top_bar_namespace(namespace) => 6,
        _ if has_menu => 5,
        tuna_shell_control::GTK_BANNERS_NAMESPACE if layer == Layer::Top => 4,
        tuna_shell_control::OSK_NAMESPACE | tuna_shell_control::IBUS_CANDIDATES_NAMESPACE => 3,
        tuna_shell_control::PREVIEW_CHROME_NAMESPACE => 2,
        tuna_shell_control::DASH_NAMESPACE => 1,
        _ => 0,
    };
    (layer_order(layer), within)
}

/// Render placement for mapped layer surfaces: position from the
/// client anchor, size from the last configured server state.
/// Surfaces with no configured size yet are skipped. Sorted
/// background-to-overlay, the dash, banner and then the top bar last in
/// their layer ([`stack_rank`]), otherwise in creation order; callers draw
/// windows first, then these, each with its popups. A top bar on an output a
/// fullscreen window covers is left out ([`State::set_fullscreen_outputs`]),
/// with the layout tour's card, as is every top bar while hidden ([`State::set_top_bar_hidden`]).
pub fn layer_layout(state: &State) -> Vec<(WlSurface, (i32, i32), Layer)> {
    let bars_hidden = state.top_bar_out_of_view();
    let mut placed = arranged_layers(state);
    let namespace_of = |surface: &WlSurface| {
        state
            .panel_surfaces
            .iter()
            .find(|record| &record.surface == surface)
            .map_or("", |record| record.namespace.as_str())
    };
    placed.retain(|(surface, _, _, fullscreen)| {
        !(*fullscreen && is_covered_by_fullscreen(namespace_of(surface))
            || bars_hidden && is_top_bar_surface(state, surface))
    });
    // What can take the keyboard from a share prompt, the prompt itself
    // included: not a banner, which any app can fill, or an OSD.
    let contends = |surface: &WlSurface, layer: Layer| {
        layer == Layer::Overlay
            && (namespace_of(surface) == SHARE_PROMPT_NAMESPACE
                || wants_exclusive_keyboard(surface) && !state.is_banner_surface(surface))
    };
    // The prompt is kept on top only while it is the newest of those. Under
    // a newer dialog it has lost the keyboard, which it notices, and what
    // types into that dialog (the on-screen keyboard, an input method's
    // candidates) must be able to go over it.
    let prompt_on_top = placed
        .iter()
        .rev()
        .find(|(surface, _, layer, _)| contends(surface, *layer))
        .is_some_and(|(surface, ..)| namespace_of(surface) == SHARE_PROMPT_NAMESPACE);
    // Stable: equal ranks keep creation order.
    placed.sort_by_cached_key(|(surface, _, layer, _)| {
        let rank = stack_rank(*layer, namespace_of(surface), has_menu(state, surface));
        if prompt_on_top && contends(surface, *layer) {
            (rank.0, 7)
        } else {
            rank
        }
    });
    placed
        .into_iter()
        .map(|(surface, origin, layer, _)| (surface, origin, layer))
        .collect()
}

/// The namespace of the layer surface the pointer is on, itself or one of
/// its popups or subsurfaces. None while it is on nothing or on a window.
pub fn pointer_focus_namespace(state: &State) -> Option<String> {
    let mut surface = state.seat.get_pointer()?.current_focus()?;
    while let Some(parent) = smithay::wayland::compositor::get_parent(&surface) {
        surface = parent;
    }
    if let Some(popup) = state.popups.find_popup(&surface) {
        surface = smithay::desktop::find_popup_root_surface(&popup).ok()?;
    }
    state
        .panel_surfaces
        .iter()
        .find(|record| record.surface == surface)
        .map(|record| record.namespace.clone())
}

/// Whether a menu is open on `surface`: a popup holding the grab. An
/// input method's candidate popup stays tracked on a surface while it
/// shows nothing, and neither it nor a tooltip takes a grab (#3073).
fn has_menu(state: &State, surface: &WlSurface) -> bool {
    PopupManager::popups_for_surface(surface).any(|(popup, _)| {
        state
            .popup_grab
            .iter()
            .any(|grabbed| grabbed.wl_surface() == popup.wl_surface())
    })
}

/// Where a mapped layer surface sits, in view or not: a top bar
/// [`layer_layout`] leaves out keeps its place, and a menu opened from it
/// is configured against that place.
pub(crate) fn layer_origin(state: &State, surface: &WlSurface) -> Option<(i32, i32)> {
    arranged_layers(state)
        .into_iter()
        .find(|(placed, _, _, _)| placed == surface)
        .map(|(_, origin, _, _)| origin)
}

/// Every configured layer surface with its origin, its layer and whether
/// a fullscreen window covers its output, in creation order per output.
fn arranged_layers(state: &State) -> Vec<(WlSurface, (i32, i32), Layer, bool)> {
    let mut placed = Vec::new();
    for (key, list) in output_requests(state) {
        let size = state.size_for_output(key.as_deref());
        let (ox, oy) = state.loc_for_output(key.as_deref());
        let reqs: Vec<LayerRequest> = list.iter().map(|(_, r, _)| *r).collect();
        let rects = arrange(Rectangle::from_size(size), &reqs);
        let fullscreen = key
            .as_deref()
            .is_some_and(|name| state.fullscreen_outputs.iter().any(|f| f == name));
        for ((wl, _, layer), rect) in list.iter().zip(rects) {
            // Skip surfaces never configured with a size yet.
            let configured = state
                .layer_shell_state
                .layer_surfaces()
                .find(|s| s.wl_surface() == wl)
                .and_then(|s| s.current_state().size)
                .is_some();
            if !configured {
                continue;
            }
            placed.push((
                wl.clone(),
                (ox + rect.loc.x, oy + rect.loc.y),
                *layer,
                fullscreen,
            ));
        }
    }
    placed
}

/// Whether a mapped layer surface asked for exclusive keyboard
/// interactivity.
fn wants_exclusive_keyboard(surface: &WlSurface) -> bool {
    compositor::with_states(surface, |states| {
        states
            .cached_state
            .get::<LayerSurfaceCachedState>()
            .current()
            .keyboard_interactivity
            == KeyboardInteractivity::Exclusive
    })
}

/// The topmost mapped surface on the top or overlay layer that asked
/// for exclusive keyboard interactivity: under wlr-layer-shell it gets
/// the keyboard while mapped (a modal dialog, the unlock prompt).
///
/// The notification banner asks for it when the pointer comes onto it, but
/// is not modal: while a menu is open elsewhere the menu keeps the
/// keyboard, as under GNOME's modal grab, and the banner's turn comes once
/// it has closed.
pub fn exclusive_keyboard_layer(state: &State) -> Option<WlSurface> {
    let menu_root = state.popup_grab_root();
    layer_layout(state)
        .into_iter()
        .rev()
        .filter(|(_, _, layer)| matches!(layer, Layer::Top | Layer::Overlay))
        .map(|(surface, _, _)| surface)
        .filter(wants_exclusive_keyboard)
        .find(|surface| {
            menu_root.as_ref().is_none_or(|root| root == surface)
                || !state.is_banner_surface(surface)
        })
}

/// Exclusive popups use their own accelerator mode. A focused notification
/// banner is no popup: GNOME's tray moves the key focus without a modal
/// grab (messageTray.js FocusGrabber), so every shortcut still works. The
/// shell's overview surfaces also own the keyboard exclusively (the search entry, and the
/// app grid or window picker under keyboard navigation), but retain
/// overview navigation/accelerators.
pub fn exclusive_popup_keyboard_layer(state: &State) -> Option<WlSurface> {
    let surface = exclusive_keyboard_layer(state)?;
    (state.overview_surface().as_ref() != Some(&surface)
        && !state.is_banner_surface(&surface)
        && !state.is_overview_keynav_surface(&surface))
    .then_some(surface)
}

/// Shell overview surfaces that take the keyboard from the search
/// surface while they ask for it exclusively: GNOME's keyboard
/// navigation from the search entry into the app grid or the window
/// picker's previews (overviewControls.js `vfunc_navigate_focus`), and
/// on into the dash.
const OVERVIEW_KEYNAV_NAMESPACES: [&str; 3] = [
    tuna_shell_control::APP_GRID_NAMESPACE,
    tuna_shell_control::PREVIEW_CHROME_NAMESPACE,
    tuna_shell_control::DASH_NAMESPACE,
];

/// Modal prompts that can map on their own over the open overview: the
/// welcome dialog a login opens (#2530) and the authentication prompts
/// (Wi-Fi secrets, PolicyKit, keyring, volume passphrases) that can
/// arrive then too. Each takes the keyboard and Escape until it closes,
/// and a password must never reach the search entry (#4179). Consent and
/// confirmation prompts opened by a user action are not here.
const MODAL_PROMPT_NAMESPACES: [&str; 5] = [
    tuna_shell_control::WELCOME_NAMESPACE,
    tuna_shell_control::NETWORK_AGENT_NAMESPACE,
    tuna_shell_control::POLKIT_NAMESPACE,
    tuna_shell_control::KEYRING_PROMPT_NAMESPACE,
    tuna_shell_control::MOUNT_OPERATION_NAMESPACE,
];

/// Every shell overview surface that holds the keyboard while it asks for
/// it exclusively, first match wins: the app folder dialog (a grid tile
/// opened by keyboard keeps the keyboard in the folder, as GNOME's
/// AppFolderDialog grabs key focus) over the keyboard-navigated grid or
/// window picker or the dash. The folder dialog keeps its popup
/// accelerator mode.
/// Ctrl+Alt+Tab comes first: its popup holds the keyboard while open
/// (SwitcherPopup's modal grab), and its Top Bar group moves the
/// keyboard into the panel while the overview stays open
/// (ctrlAltTab.js).
/// The modal prompts are before them all ([`MODAL_PROMPT_NAMESPACES`]).
const OVERVIEW_KEYBOARD_PRIORITY: [&str; 11] = [
    tuna_shell_control::WELCOME_NAMESPACE,
    tuna_shell_control::NETWORK_AGENT_NAMESPACE,
    tuna_shell_control::POLKIT_NAMESPACE,
    tuna_shell_control::KEYRING_PROMPT_NAMESPACE,
    tuna_shell_control::MOUNT_OPERATION_NAMESPACE,
    tuna_shell_control::CTRL_ALT_TAB_NAMESPACE,
    tuna_shell_control::GTK_PANEL_NAMESPACE,
    tuna_shell_control::FOLDER_DIALOG_NAMESPACE,
    tuna_shell_control::APP_GRID_NAMESPACE,
    tuna_shell_control::PREVIEW_CHROME_NAMESPACE,
    tuna_shell_control::DASH_NAMESPACE,
];

/// Whether a press on a layer surface with this keyboard interactivity
/// gives it the keyboard. wlr-layer-shell: a surface asking for `none`
/// "is not interested in keyboard events and the compositor should
/// never assign it the keyboard focus". IBus's candidate window is one:
/// clicking a candidate must leave the keyboard (and with it the text
/// field's input method) where it was, as in GNOME Shell.
pub fn press_takes_keyboard(interactivity: KeyboardInteractivity) -> bool {
    interactivity != KeyboardInteractivity::None
}

/// [`press_takes_keyboard`] for a mapped layer surface.
pub fn surface_takes_keyboard_on_press(surface: &WlSurface) -> bool {
    compositor::with_states(surface, |states| {
        press_takes_keyboard(
            states
                .cached_state
                .get::<LayerSurfaceCachedState>()
                .current()
                .keyboard_interactivity,
        )
    })
}

/// Frame draw order from a bottom-to-top stack: Smithay 0.7's
/// `draw_render_elements` draws the first element topmost (it reverses
/// the slice internally for painter's order), while the runtime builds
/// windows bottom-to-top followed by background-to-overlay layers.
/// Passing that stack straight through inverts the session: the banner
/// draws beneath the dock and floating windows stack upside down.
/// Reverse once so the first element is the topmost surface.
pub fn front_to_back<T>(bottom_to_top: Vec<T>) -> Vec<T> {
    bottom_to_top.into_iter().rev().collect()
}

/// Topmost-first hit test over placed layer rects `(x, y, w, h)`.
/// Pure so unit tests pin the ordering without a live backend: later
/// rects paint over earlier ones, so the last containing rect wins.
pub fn hit_layer_rect(rects: &[(i32, i32, i32, i32)], x: i32, y: i32) -> Option<usize> {
    rects
        .iter()
        .rposition(|(rx, ry, w, h)| x >= *rx && x < rx + w && y >= *ry && y < ry + h)
}

/// Whether `surface` accepts input at `local` (surface coordinates):
/// inside its committed input region, or anywhere when it set none.
pub fn accepts_input(surface: &WlSurface, local: (i32, i32)) -> bool {
    smithay::wayland::compositor::with_states(surface, |states| {
        let mut attrs = states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>();
        attrs
            .current()
            .input_region
            .as_ref()
            .is_none_or(|region| region.contains(local))
    })
}

/// Whether `surface` committed an input region with nothing in it.
pub fn takes_no_input(surface: &WlSurface) -> bool {
    smithay::wayland::compositor::with_states(surface, |states| {
        let mut attrs = states
            .cached_state
            .get::<smithay::wayland::compositor::SurfaceAttributes>();
        attrs
            .current()
            .input_region
            .as_ref()
            .is_some_and(|region| region.rects.is_empty())
    })
}

/// The size a placed layer surface covers on screen: its committed
/// buffer, which is what is drawn at its [`layer_layout`] origin, as
/// Mutter's actors are their buffer's size. The last acked configure
/// lags a client's `set_size` by a round trip: gtk4-layer-shell maps a
/// surface asking 200x200 before GTK has measured it
/// (layer-surface.c `layer_surface_send_set_size`), so the workspace
/// popup's 114x58 pill was once taken for 200x200 past the output's
/// bottom edge. Before the first buffer, the configured size.
pub fn placed_size(state: &State, surface: &WlSurface) -> Option<Size<i32, Logical>> {
    crate::windows::buffer_size(surface).or_else(|| {
        state
            .layer_shell_state
            .layer_surfaces()
            .find(|handle| handle.wl_surface() == surface)
            .and_then(|handle| handle.current_state().size)
    })
}

/// Topmost layer surface at output coordinates, with its placed origin.
/// Returns `None` where no mapped layer surface covers the point, so the
/// caller falls through to window routing. A window's close dialog is
/// left to that routing: it is hit where its window is
/// ([`close_dialog_layer`]).
pub fn topmost_layer_at(state: &State, x: i32, y: i32) -> Option<(WlSurface, (i32, i32))> {
    topmost_layer_entry_at(state, x, y).map(|(surface, origin, _)| (surface, origin))
}

/// [`topmost_layer_at`] with the layer the surface is on.
pub fn topmost_layer_entry_at(
    state: &State,
    x: i32,
    y: i32,
) -> Option<(WlSurface, (i32, i32), Layer)> {
    let mut placed = layer_layout(state);
    placed.retain(|(surface, _, _)| state.close_dialog_window(surface).is_none());
    let rects: Vec<(i32, i32, i32, i32)> = placed
        .iter()
        .map(|(surface, (ox, oy), _)| {
            let (w, h) = placed_size(state, surface)
                .map(|size| (size.w, size.h))
                .unwrap_or((0, 0));
            // A surface takes no input outside its wl_surface input
            // region (no region: all of it), so a click-through overlay
            // such as the overview's preview chrome passes presses on.
            if accepts_input(surface, (x - ox, y - oy)) {
                (*ox, *oy, w, h)
            } else {
                (*ox, *oy, 0, 0)
            }
        })
        .collect();
    hit_layer_rect(&rects, x, y).map(|index| placed[index].clone())
}

/// The mapped close dialog of window `window` and its rectangle.
pub(crate) fn close_dialog_layer(
    state: &State,
    window: u64,
) -> Option<(WlSurface, Rectangle<i32, Logical>)> {
    let surface = &state
        .panel_surfaces
        .iter()
        .find(|record| record.window == Some(window))?
        .surface;
    // Mapped once it has a buffer; until then it takes no focus.
    let size = crate::windows::buffer_size(surface)?;
    let origin = layer_origin(state, surface)?;
    Some((surface.clone(), Rectangle::new(origin.into(), size)))
}

impl State {
    /// The window whose close dialog `surface` is.
    pub(crate) fn close_dialog_window(&self, surface: &WlSurface) -> Option<u64> {
        self.panel_surfaces
            .iter()
            .find(|record| &record.surface == surface)?
            .window
    }

    /// Record which outputs a fullscreen window covers
    /// ([`crate::windows::WindowManager::fullscreen_outputs`]): their top
    /// bar leaves [`layer_layout`], so it is neither drawn nor hit over
    /// the fullscreen window, as GNOME Shell hides the panel on a monitor
    /// in fullscreen (layout.js `trackFullscreen`, #1894). Its exclusive
    /// zone is unchanged, so nothing re-arranges. Menus open on a bar that
    /// goes close, as GNOME's do when their button is unmapped
    /// (popupMenu.js). Returns whether the set changed.
    pub fn set_fullscreen_outputs(&mut self, outputs: Vec<String>) -> bool {
        if self.fullscreen_outputs == outputs {
            return false;
        }
        self.fullscreen_outputs = outputs;
        let popups: Vec<_> = self
            .panel_surfaces
            .iter()
            .filter(|record| self.bar_covered(&record.surface))
            .flat_map(|record| smithay::desktop::PopupManager::popups_for_surface(&record.surface))
            .collect();
        for (popup, _) in popups {
            if self.popup_grabbed(popup.wl_surface()) {
                self.dismiss_popup_grab();
            } else if let smithay::desktop::PopupKind::Xdg(popup) = popup {
                popup.send_popup_done();
            }
        }
        true
    }

    /// Whether `popup` is of a top bar that a fullscreen window covers:
    /// it would open unseen and take the keys. GNOME opens no menu while
    /// the panel is unmapped (panel.js `_toggleMenu`).
    pub(crate) fn popup_unseen(&self, popup: &smithay::wayland::shell::xdg::PopupSurface) -> bool {
        smithay::desktop::find_popup_root_surface(&smithay::desktop::PopupKind::Xdg(popup.clone()))
            .is_ok_and(|root| self.bar_covered(&root))
    }

    /// Whether `surface` is a top bar on an output that a fullscreen
    /// window covers.
    fn bar_covered(&self, surface: &WlSurface) -> bool {
        self.panel_surfaces
            .iter()
            .find(|record| &record.surface == surface)
            .filter(|record| is_top_bar_namespace(&record.namespace))
            .and_then(|record| {
                record
                    .output_name
                    .clone()
                    .or_else(|| self.primary_output_name())
            })
            .is_some_and(|name| self.fullscreen_outputs.contains(&name))
    }

    /// Hide the top bar on every output, or show it again
    /// ([`crate::windows::WindowManager::top_bar_hidden`]): like a
    /// fullscreen output's bar it is neither drawn nor hit, and its strip
    /// of the work area stays, so no window moves. A bar in use stays up:
    /// a menu opened from the keyboard (Super+S, Super+V) and Ctrl+Alt+Tab
    /// focus would otherwise hold the keyboard unseen.
    pub fn set_top_bar_hidden(&mut self, hidden: bool) {
        if self.top_bar_hidden != hidden {
            self.top_bar_hidden = hidden;
            // What is under a still pointer changed.
            self.pointer_scene_dirty = true;
        }
    }

    /// Whether [`Self::set_top_bar_hidden`] keeps the top bars out of view
    /// right now. Whether one is in use is read afresh each time: the
    /// commit that opens its menu or asks for the keyboard brings it back
    /// for the lookups of the same dispatch.
    pub(crate) fn top_bar_out_of_view(&self) -> bool {
        self.top_bar_hidden && !self.top_bar_in_use()
    }

    /// Whether a top bar has a menu open or holds the keyboard.
    fn top_bar_in_use(&self) -> bool {
        self.panel_surfaces
            .iter()
            .filter(|record| is_top_bar_namespace(&record.namespace))
            .any(|record| {
                wants_exclusive_keyboard(&record.surface)
                    || smithay::desktop::PopupManager::popups_for_surface(&record.surface)
                        .next()
                        .is_some()
            })
    }

    /// Layer surfaces the server currently tracks (the slice-1 panel).
    pub fn panel_surfaces(&self) -> Vec<PanelSurface> {
        self.panel_surfaces.clone()
    }

    /// Live handles to all known layer surfaces, for configure/close
    /// driving by the runtime and tests.
    pub fn layer_surfaces(&self) -> Vec<LayerSurface> {
        self.layer_shell_state.layer_surfaces().collect()
    }

    /// The shell's overview layer surface, if currently mapped. The
    /// window manager parks keyboard (and selection) focus here while
    /// the overview is open.
    pub fn overview_surface(&self) -> Option<WlSurface> {
        self.panel_surfaces
            .iter()
            .find(|record| record.namespace == OVERVIEW_NAMESPACE)
            .map(|record| record.surface.clone())
    }

    /// Whether `surface` is a shell overview surface that takes the
    /// keyboard from the search surface while it asks for it exclusively
    /// (the app grid, the window previews' chrome).
    pub fn is_overview_keynav_surface(&self, surface: &WlSurface) -> bool {
        self.panel_surfaces.iter().any(|record| {
            &record.surface == surface
                && OVERVIEW_KEYNAV_NAMESPACES.contains(&record.namespace.as_str())
        })
    }

    /// Whether `surface` is the shell's top bar or its dash, which is the
    /// dock as well: a click on a window takes the keyboard from these.
    pub fn yields_keyboard_to_windows(&self, surface: &WlSurface) -> bool {
        self.panel_surfaces.iter().any(|record| {
            &record.surface == surface
                && matches!(
                    record.namespace.as_str(),
                    tuna_shell_control::DASH_NAMESPACE | tuna_shell_control::GTK_PANEL_NAMESPACE
                )
        })
    }

    /// Whether `surface` is the shell's notification banners.
    pub fn is_banner_surface(&self, surface: &WlSurface) -> bool {
        self.panel_surfaces.iter().any(|record| {
            &record.surface == surface
                && record.namespace == tuna_shell_control::GTK_BANNERS_NAMESPACE
        })
    }

    /// Whether a modal prompt ([`MODAL_PROMPT_NAMESPACES`]) is on screen.
    /// It is modal over the overview a login opens, so Escape is its Skip
    /// or Cancel button and not the overview's close (#2530, #4179).
    pub fn modal_prompt_open(&self) -> bool {
        layer_layout(self).iter().any(|(surface, _, _)| {
            self.panel_surfaces.iter().any(|record| {
                &record.surface == surface
                    && MODAL_PROMPT_NAMESPACES.contains(&record.namespace.as_str())
            })
        })
    }

    /// Whether an open app folder has the keyboard, or the app menu that
    /// Runa shows on the same surface. Escape is theirs then and closes
    /// them alone, as in GNOME (appDisplay.js `AppFolderDialog`); the
    /// overview stays.
    pub fn app_folder_has_keyboard(&self) -> bool {
        self.keyboard_focus_root().is_some_and(|focus| {
            self.panel_surfaces.iter().any(|record| {
                record.surface == focus
                    && record.namespace == tuna_shell_control::FOLDER_DIALOG_NAMESPACE
            })
        })
    }

    /// Where the open overview parks the keyboard: a modal prompt over
    /// it, the Ctrl+Alt+Tab popup or the top bar it focused, the app folder
    /// dialog, or the app grid, window picker or dash while the shell
    /// navigates them by keyboard (each asks for exclusive keyboard
    /// meanwhile), otherwise the search surface. `None` without a mapped
    /// search surface.
    pub fn overview_keyboard_surface(&self) -> Option<WlSurface> {
        let search = self.overview_surface()?;
        let placed = layer_layout(self);
        let keynav = OVERVIEW_KEYBOARD_PRIORITY.iter().find_map(|namespace| {
            self.panel_surfaces
                .iter()
                .filter(|record| record.namespace == *namespace)
                .map(|record| &record.surface)
                .find(|surface| {
                    placed.iter().any(|(mapped, _, _)| mapped == *surface)
                        && wants_exclusive_keyboard(surface)
                })
                .cloned()
        });
        Some(keynav.unwrap_or(search))
    }

    /// What the layer surfaces on the primary output (and the unbound
    /// ones, which arrange against it) reserve along its edges:
    /// [`reserved`]'s `(top, right, bottom, left)`. A fixed Dash to
    /// Dock dock's zone is among them, which maximized and tiled
    /// windows keep clear of.
    ///
    /// The top bar is left out: the work area keeps GNOME's strip under
    /// it ([`crate::windows::WORK_AREA_TOP`]) whatever its zone, so the
    /// window geometry every proof measures is unchanged until a dock
    /// reserves space.
    pub fn primary_reserved(&self) -> (i32, i32, i32, i32) {
        let primary = self.primary_output_name();
        let bar = |surface: &WlSurface| {
            self.panel_surfaces
                .iter()
                .any(|record| &record.surface == surface && is_top_bar_namespace(&record.namespace))
        };
        let reqs: Vec<LayerRequest> = output_requests(self)
            .into_iter()
            .filter(|(key, _)| key.is_none() || *key == primary)
            .flat_map(|(_, list)| list.into_iter())
            .filter(|(surface, _, _)| !bar(surface))
            .map(|(_, req, _)| req)
            .collect();
        reserved(&reqs)
    }

    /// Every mapped layer surface (only the supervised shell may create
    /// them, [`is_shell_peer`]) and the popups it opened from them (quick
    /// settings, menus).
    pub fn shell_layer_surfaces(&self) -> Vec<(WlSurface, tuna_shell_control::BlurPart)> {
        use tuna_shell_control::BlurPart;
        let mut surfaces = Vec::new();
        for record in &self.panel_surfaces {
            surfaces.push((
                record.surface.clone(),
                BlurPart::of_namespace(&record.namespace),
            ));
            for (popup, _) in smithay::desktop::PopupManager::popups_for_surface(&record.surface) {
                surfaces.push((popup.wl_surface().clone(), BlurPart::Popup));
            }
        }
        surfaces
    }

    /// Whether `surface` is one of the shell's layer surfaces itself.
    #[cfg(feature = "drm")]
    pub(crate) fn is_shell_surface(&self, surface: &WlSurface) -> bool {
        self.panel_surfaces.iter().any(|r| r.surface == *surface)
    }

    /// The GTK dash surfaces with the output each is on (the primary's
    /// name for an unbound one): the docks Dash to Dock's intellihide
    /// watches.
    pub fn dock_edges(&self) -> Vec<(WlSurface, Option<String>)> {
        let primary = self.primary_output_name();
        self.panel_surfaces
            .iter()
            .filter(|record| record.namespace == tuna_shell_control::DOCK_EDGE_NAMESPACE)
            .map(|record| {
                (
                    record.surface.clone(),
                    record.output_name.clone().or_else(|| primary.clone()),
                )
            })
            .collect()
    }

    /// The GTK dash surfaces with the output each is on (the primary's
    /// name for an unbound one).
    pub fn gtk_dashes(&self) -> Vec<(WlSurface, Option<String>)> {
        let primary = self.primary_output_name();
        self.panel_surfaces
            .iter()
            .filter(|record| record.namespace == tuna_shell_control::DASH_NAMESPACE)
            .map(|record| {
                (
                    record.surface.clone(),
                    record.output_name.clone().or_else(|| primary.clone()),
                )
            })
            .collect()
    }

    /// Whether `surface` is the GTK shell's top bar, whose popovers are
    /// GNOME's BoxPointer menus (`crate::menu_close`). A namespace names a
    /// role, not an owner: this only chooses a visual effect.
    pub fn is_gtk_panel(&self, surface: &WlSurface) -> bool {
        self.panel_surfaces.iter().any(|record| {
            &record.surface == surface
                && record.namespace == tuna_shell_control::GTK_PANEL_NAMESPACE
        })
    }

    /// The kind of layer `surface` is when its menus close as GNOME's
    /// BoxPointer (`crate::menu_close`): the GTK shell's top bar, its
    /// on-screen keyboard, or the login screen's layer when the compositor
    /// runs as the `greeter`. Like [`Self::is_gtk_panel`], this only
    /// chooses a visual effect.
    pub fn boxpointer_layer(&self, surface: &WlSurface, greeter: bool) -> Option<BoxPointerLayer> {
        self.panel_surfaces
            .iter()
            .find(|record| &record.surface == surface)
            .and_then(|record| BoxPointerLayer::of(&record.namespace, greeter))
    }

    /// Whether `surface` holds the GTK window switcher's app icons, drawn
    /// over the switcher's window images rather than in its layer
    /// (altTab.js `WindowIcon`). Like [`Self::is_gtk_panel`], this only
    /// chooses where an already-visible shell surface is drawn.
    pub fn is_switcher_icons(&self, surface: &WlSurface) -> bool {
        self.panel_surfaces.iter().any(|record| {
            &record.surface == surface
                && record.namespace == tuna_shell_control::SWITCHER_ICONS_NAMESPACE
        })
    }
}

#[cfg(test)]
mod tests {
    use super::{
        front_to_back, hit_layer_rect, is_shell_peer, is_top_bar_namespace, press_takes_keyboard,
        stack_rank, BoxPointerLayer, KeyboardInteractivity, Layer, MenuKind,
        MODAL_PROMPT_NAMESPACES, OVERVIEW_KEYBOARD_PRIORITY, OVERVIEW_KEYNAV_NAMESPACES,
    };

    #[test]
    fn the_top_bar_and_its_menus_stack_above_the_overview() {
        // Creation order as the shell maps them: the bar at startup, the
        // overview's surfaces later. Sorted (stably) by rank, the bar
        // ends its layer, so its popups (the date menu, quick settings)
        // are drawn over the app grid, as GNOME draws its panel menus.
        let mapped = [
            (Layer::Top, tuna_shell_control::GTK_PANEL_NAMESPACE),
            (Layer::Bottom, "a-desktop-widget"),
            (Layer::Top, tuna_shell_control::OVERVIEW_NAMESPACE),
            (Layer::Top, tuna_shell_control::DASH_NAMESPACE),
            (Layer::Top, tuna_shell_control::APP_GRID_NAMESPACE),
            (Layer::Overlay, tuna_shell_control::FOLDER_DIALOG_NAMESPACE),
            (Layer::Top, tuna_shell_control::DOCK_NAMESPACE),
        ];
        let mut stack = mapped.to_vec();
        stack.sort_by_key(|(layer, namespace)| stack_rank(*layer, namespace, false));
        let stack: Vec<&str> = stack.iter().map(|(_, namespace)| *namespace).collect();
        assert_eq!(
            stack,
            [
                "a-desktop-widget",
                tuna_shell_control::OVERVIEW_NAMESPACE,
                tuna_shell_control::APP_GRID_NAMESPACE,
                tuna_shell_control::DOCK_NAMESPACE,
                // The app grid slides up from below the monitor behind
                // the dash, as GNOME adds its app display under the dash.
                tuna_shell_control::DASH_NAMESPACE,
                tuna_shell_control::GTK_PANEL_NAMESPACE,
                // The Overlay layer still covers the bar (the folder
                // dialog, banners, OSDs, modal dialogs).
                tuna_shell_control::FOLDER_DIALOG_NAMESPACE,
            ]
        );
        // Every session's bar ranks so; an Overlay surface stays above it.
        for bar in [
            tuna_shell_control::PANEL_NAMESPACE,
            tuna_shell_control::INITIAL_SETUP_PANEL_NAMESPACE,
        ] {
            assert!(stack_rank(Layer::Top, bar, false) > stack_rank(Layer::Top, "other", false));
            assert!(
                stack_rank(Layer::Top, bar, false) < stack_rank(Layer::Overlay, "other", false)
            );
        }
    }

    #[test]
    fn a_banner_stacks_above_the_overview_that_opens_later() {
        let top = |namespace| stack_rank(Layer::Top, namespace, false);
        let banner = top(tuna_shell_control::GTK_BANNERS_NAMESPACE);
        for surface in [
            tuna_shell_control::OVERVIEW_NAMESPACE,
            tuna_shell_control::APP_GRID_NAMESPACE,
            tuna_shell_control::PREVIEW_CHROME_NAMESPACE,
            tuna_shell_control::DASH_NAMESPACE,
            tuna_shell_control::DOCK_NAMESPACE,
        ] {
            assert!(banner > top(surface), "{surface}");
        }
        // Menus, and the bar with its own, stay over it.
        let menu = stack_rank(Layer::Top, tuna_shell_control::APP_GRID_NAMESPACE, true);
        assert!(banner < menu);
        assert!(banner < top(tuna_shell_control::GTK_PANEL_NAMESPACE));
        assert!(menu < top(tuna_shell_control::GTK_PANEL_NAMESPACE));
        // The GTK shell's banners, on Overlay, don't cover a later dialog.
        let overlay = |namespace| stack_rank(Layer::Overlay, namespace, false);
        assert_eq!(
            overlay(tuna_shell_control::GTK_BANNERS_NAMESPACE),
            overlay(tuna_shell_control::POLKIT_NAMESPACE)
        );
    }

    #[test]
    fn a_hovered_previews_title_stacks_above_the_dash() {
        let top = |namespace| stack_rank(Layer::Top, namespace, false);
        let chrome = top(tuna_shell_control::PREVIEW_CHROME_NAMESPACE);
        assert!(chrome > top(tuna_shell_control::DASH_NAMESPACE));
        assert!(chrome < top(tuna_shell_control::GTK_BANNERS_NAMESPACE));
        assert!(chrome < top(tuna_shell_control::GTK_PANEL_NAMESPACE));
        assert!(chrome < top(tuna_shell_control::OSK_NAMESPACE));
        assert!(chrome < top(tuna_shell_control::IBUS_CANDIDATES_NAMESPACE));
    }

    #[test]
    fn the_on_screen_keyboard_stacks_above_a_dialog_that_opens_later() {
        let rank = |namespace| stack_rank(Layer::Overlay, namespace, false);
        let keyboard = rank(tuna_shell_control::OSK_NAMESPACE);
        assert!(keyboard > rank(tuna_shell_control::POLKIT_NAMESPACE));
        assert!(keyboard > rank(tuna_shell_control::END_SESSION_NAMESPACE));
    }

    #[test]
    fn a_surface_with_an_open_menu_stacks_above_the_dash() {
        // The menu draws with its surface and may reach the dash (or the
        // dock): an app's in the grid or on a search result, say.
        let rank = |namespace, popup| stack_rank(Layer::Top, namespace, popup);
        let dash = tuna_shell_control::DASH_NAMESPACE;
        let bar = tuna_shell_control::GTK_PANEL_NAMESPACE;
        for surface in [
            tuna_shell_control::APP_GRID_NAMESPACE,
            tuna_shell_control::OVERVIEW_NAMESPACE,
        ] {
            assert!(rank(surface, false) < rank(dash, false), "{surface}");
            assert!(rank(surface, true) > rank(dash, false), "{surface}");
            assert!(rank(surface, true) < rank(bar, false), "{surface}");
        }
    }

    #[test]
    fn the_shells_bar_keyboard_and_the_login_screen_have_boxpointer_menus() {
        use tuna_shell_control::{GREETER_NAMESPACE, GTK_PANEL_NAMESPACE, OSK_NAMESPACE};
        let of = BoxPointerLayer::of;
        assert_eq!(of(GTK_PANEL_NAMESPACE, false), Some(BoxPointerLayer::Panel));
        assert_eq!(of(OSK_NAMESPACE, false), Some(BoxPointerLayer::Keyboard));
        assert_eq!(
            of(GREETER_NAMESPACE, true),
            Some(BoxPointerLayer::LoginScreen)
        );
        // The login screen's name means nothing in a user's session.
        assert_eq!(of(GREETER_NAMESPACE, false), None);
        for other in [
            tuna_shell_control::INITIAL_SETUP_PANEL_NAMESPACE,
            tuna_shell_control::DASH_NAMESPACE,
        ] {
            assert_eq!(of(other, true), None, "{other}");
        }
    }

    #[test]
    fn a_grabbed_popup_is_a_menu_and_the_bars_others_are_tooltips() {
        use BoxPointerLayer::{LoginScreen, Panel};
        for above in [false, true] {
            for layer in [Panel, LoginScreen] {
                // The login screen's bottom menus stand above their buttons.
                assert_eq!(
                    layer.menu_kind(true, above),
                    Some(MenuKind::Grabbed),
                    "{layer:?}"
                );
            }
            assert_eq!(Panel.menu_kind(false, above), None);
        }
    }

    #[test]
    fn the_login_keyboards_popups_are_menus_and_its_tooltips_are_not() {
        use BoxPointerLayer::{Keyboard, LoginScreen};
        // keyboard.js NoGrabPopup: no grab. GTK positions a popover of a
        // key above it and every tooltip below what it describes.
        assert_eq!(LoginScreen.menu_kind(false, true), Some(MenuKind::NoGrab));
        assert_eq!(LoginScreen.menu_kind(false, false), None);
        // The shell's keyboard layer has no tooltips to tell apart.
        for above in [false, true] {
            assert_eq!(Keyboard.menu_kind(false, above), Some(MenuKind::NoGrab));
        }
    }

    #[test]
    fn every_sessions_top_bar_is_a_top_bar() {
        // The shell's two panels and GNOME Initial Setup's panel: each
        // is its session's bar, whose zone the work area's strip
        // already counts. The initial-setup panel was the one left
        // out, which inset that session's maximized windows by the
        // panel height a second time.
        assert!(is_top_bar_namespace(
            tuna_shell_control::GTK_PANEL_NAMESPACE
        ));
        assert!(is_top_bar_namespace(tuna_shell_control::PANEL_NAMESPACE));
        assert!(is_top_bar_namespace(
            tuna_shell_control::INITIAL_SETUP_PANEL_NAMESPACE
        ));
        // A dock reserves real work-area space; it is not a bar.
        assert!(!is_top_bar_namespace(tuna_shell_control::DOCK_NAMESPACE));
        assert!(super::is_covered_by_fullscreen(
            tuna_shell_control::LAYOUT_TOUR_NAMESPACE
        ));
        assert!(!super::is_covered_by_fullscreen(
            tuna_shell_control::DOCK_NAMESPACE
        ));
        assert!(!is_top_bar_namespace(tuna_shell_control::DASH_NAMESPACE));
        assert!(!is_top_bar_namespace(
            tuna_shell_control::OVERVIEW_NAMESPACE
        ));
    }

    #[test]
    fn ctrl_alt_tab_and_the_bar_it_focuses_hold_the_overview_keyboard_first() {
        // Only the modal prompts are ahead of them.
        let modal = MODAL_PROMPT_NAMESPACES.len();
        assert_eq!(OVERVIEW_KEYBOARD_PRIORITY[..modal], MODAL_PROMPT_NAMESPACES);
        assert_eq!(
            OVERVIEW_KEYBOARD_PRIORITY[modal..modal + 2],
            [
                tuna_shell_control::CTRL_ALT_TAB_NAMESPACE,
                tuna_shell_control::GTK_PANEL_NAMESPACE
            ]
        );
        // The dash's Ctrl+Alt+Tab group navigates it like the grid.
        assert!(OVERVIEW_KEYBOARD_PRIORITY.contains(&tuna_shell_control::DASH_NAMESPACE));
        assert!(OVERVIEW_KEYNAV_NAMESPACES.contains(&tuna_shell_control::DASH_NAMESPACE));
    }

    #[test]
    fn only_the_held_shell_child_is_a_shell_peer() {
        assert!(is_shell_peer(Some(4242), Some(4242)));
        assert!(!is_shell_peer(Some(4243), Some(4242)), "another process");
        assert!(!is_shell_peer(Some(4242), None), "no shell running");
        assert!(!is_shell_peer(None, Some(4242)), "unreadable peer");
        assert!(!is_shell_peer(None, None));
    }

    #[test]
    fn a_press_never_gives_the_keyboard_to_a_surface_that_wants_none() {
        assert!(!press_takes_keyboard(KeyboardInteractivity::None));
        assert!(press_takes_keyboard(KeyboardInteractivity::OnDemand));
        assert!(press_takes_keyboard(KeyboardInteractivity::Exclusive));
    }

    #[test]
    fn topmost_rect_wins_and_edges_hold() {
        // Panel strip under a popup: the later (popup) rect wins overlap.
        let rects = [(0, 0, 1280, 32), (976, 40, 292, 200)];
        assert_eq!(hit_layer_rect(&rects, 1000, 100), Some(1));
        assert_eq!(hit_layer_rect(&rects, 100, 16), Some(0));
        assert_eq!(hit_layer_rect(&rects, 10, 500), None);
        // Right/bottom edges are exclusive.
        assert_eq!(hit_layer_rect(&rects, 1280, 16), None);
        assert_eq!(hit_layer_rect(&rects, 1279, 16), Some(0));
        // Zero-size rects never hit.
        assert_eq!(hit_layer_rect(&[(5, 5, 0, 0)], 5, 5), None);
    }

    #[test]
    fn draw_order_is_topmost_first() {
        // Bottom-to-top stack as the runtime builds it: windows in
        // stacking order, then background-to-overlay layers. The draw
        // slice must lead with the topmost surface (the Overlay banner
        // over the dock, the dock over the panel, the panel over the
        // focused window) or lower layers cover the banner.
        let stack = vec!["win-bottom", "win-focused", "panel", "dock", "banner"];
        assert_eq!(
            front_to_back(stack),
            vec!["banner", "dock", "panel", "win-focused", "win-bottom",]
        );
        // Empty and singleton stacks are fixed points.
        assert!(front_to_back(Vec::<u8>::new()).is_empty());
        assert_eq!(front_to_back(vec![7]), vec![7]);
    }
}

#[cfg(test)]
mod arrange_tests {
    use super::*;

    #[test]
    fn only_the_shortcuts_overlay_follows_the_current_monitor() {
        assert!(opens_on_current_output("tuna-shortcuts"));
        // The bar, the run dialog and the OSD keep the primary monitor.
        for namespace in ["tuna-shell", "tuna-run-dialog", "tuna-osd", ""] {
            assert!(!opens_on_current_output(namespace), "{namespace}");
        }
    }

    fn req(anchor: Anchor, w: i32, h: i32, zone: ExclusiveZone) -> LayerRequest {
        LayerRequest {
            anchor,
            size: (w, h).into(),
            margin: (0, 0, 0, 0),
            zone,
        }
    }

    fn output() -> Rectangle<i32, Logical> {
        Rectangle::from_size((1280, 800).into())
    }

    #[test]
    fn exclusive_panel_pushes_neutral_surfaces_below_it() {
        let panel = req(
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            0,
            32,
            ExclusiveZone::Exclusive(32),
        );
        let mut search = req(Anchor::TOP, 370, 48, ExclusiveZone::Neutral);
        search.margin = (12, 0, 0, 0);
        let rects = arrange(output(), &[panel, search]);
        assert_eq!(rects[0], Rectangle::new((0, 0).into(), (1280, 32).into()));
        // Centered horizontally, 12 px below the panel.
        assert_eq!(rects[1], Rectangle::new((455, 44).into(), (370, 48).into()));
    }

    #[test]
    fn dont_care_surfaces_ignore_exclusive_zones() {
        let panel = req(
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            0,
            32,
            ExclusiveZone::Exclusive(32),
        );
        let lock = req(Anchor::all(), 0, 0, ExclusiveZone::DontCare);
        let rects = arrange(output(), &[panel, lock]);
        assert_eq!(rects[1], output());
    }

    #[test]
    fn stretched_surfaces_respect_margins_and_both_zones() {
        let top = req(
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            0,
            32,
            ExclusiveZone::Exclusive(32),
        );
        let bottom = req(
            Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
            0,
            60,
            ExclusiveZone::Exclusive(60),
        );
        let mut grid = req(Anchor::all(), 0, 0, ExclusiveZone::Neutral);
        grid.margin = (64, 0, 112, 0);
        let rects = arrange(output(), &[top, bottom, grid]);
        assert_eq!(rects[1], Rectangle::new((0, 740).into(), (1280, 60).into()));
        assert_eq!(
            rects[2],
            Rectangle::new((0, 32 + 64).into(), (1280, 800 - 32 - 60 - 64 - 112).into())
        );
    }

    #[test]
    fn reserved_sums_each_edges_zones_and_margins() {
        let req = |anchor, zone, margin| LayerRequest {
            anchor,
            size: Size::from((0, 0)),
            margin,
            zone,
        };
        let bar = req(
            Anchor::TOP | Anchor::LEFT | Anchor::RIGHT,
            ExclusiveZone::Exclusive(32),
            (0, 0, 0, 0),
        );
        let dock = req(Anchor::BOTTOM, ExclusiveZone::Exclusive(64), (0, 0, 8, 0));
        let left = req(
            Anchor::LEFT | Anchor::TOP | Anchor::BOTTOM,
            ExclusiveZone::Exclusive(70),
            (0, 0, 0, 4),
        );
        // A floating dock and a corner anchor reserve nothing.
        let floating = req(Anchor::BOTTOM, ExclusiveZone::Neutral, (0, 0, 8, 0));
        let corner = req(
            Anchor::BOTTOM | Anchor::LEFT,
            ExclusiveZone::Exclusive(50),
            (0, 0, 0, 0),
        );
        assert_eq!(reserved(&[bar, dock, floating, corner]), (32, 0, 72, 0));
        assert_eq!(reserved(&[bar, left]), (32, 0, 0, 74));
        assert_eq!(reserved(&[]), (0, 0, 0, 0));
    }

    #[test]
    fn exclusive_zone_on_a_corner_anchor_is_neutral() {
        let corner = req(
            Anchor::TOP | Anchor::RIGHT,
            300,
            40,
            ExclusiveZone::Exclusive(40),
        );
        let other = req(Anchor::TOP, 100, 20, ExclusiveZone::Neutral);
        let rects = arrange(output(), &[corner, other]);
        assert_eq!(rects[0].loc, (980, 0).into());
        assert_eq!(rects[1].loc.y, 0, "a corner surface reserves nothing");
    }
}
