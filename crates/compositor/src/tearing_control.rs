//! wp_tearing_control_v1 (#2660): a client says that a surface's frames may
//! be shown with tearing for lower latency.
//!
//! GNOME 51 does not offer it, so the global is opt-in. It exists only with
//! `TUNA_TEARING_CONTROL=1` and a DRM device that reports async page flips
//! for the KMS API in use ([`TearingSupport`]), never nested. One
//! `wp_tearing_control_v1` per surface (`tearing_control_exists`
//! otherwise); its hint is double-buffered, and destroying the object goes
//! back to `vsync` on the next commit. Only a frame the plane reads straight
//! from the client's buffer can act on the hint (`drm/async_flip.rs`).

use std::ffi::OsStr;
use std::sync::atomic::{AtomicBool, Ordering};

use smithay::backend::renderer::element::Id;
use smithay::reexports::wayland_protocols::wp::tearing_control::v1::server::{
    wp_tearing_control_manager_v1::{self, WpTearingControlManagerV1},
    wp_tearing_control_v1::{self, PresentationHint, WpTearingControlV1},
};
use smithay::reexports::wayland_server::{
    protocol::wl_surface::WlSurface, Client, DataInit, Dispatch, DisplayHandle, GlobalDispatch,
    New, Resource, WEnum, Weak,
};
use smithay::wayland::compositor::{
    with_states, with_surface_tree_downward, Cacheable, TraversalAction,
};

use crate::State;

/// Set to `1` to offer the protocol where the device can flip async.
pub const ENV: &str = "TUNA_TEARING_CONTROL";

const VERSION: u32 = 1;

/// What decides whether the global is offered.
#[derive(Debug, Clone, Copy)]
pub struct TearingSupport {
    /// [`ENV`] is set.
    pub enabled: bool,
    /// The display device reports async page flips.
    pub async_flips: bool,
}

impl TearingSupport {
    /// Support as [`ENV`] and the display device say.
    pub fn from_env(async_flips: bool) -> Self {
        Self {
            enabled: enabled(std::env::var_os(ENV).as_deref()),
            async_flips,
        }
    }
}

/// Whether [`ENV`]'s value turns the protocol on: only exactly `1`.
fn enabled(value: Option<&OsStr>) -> bool {
    value == Some(OsStr::new("1"))
}

impl State {
    /// Advertise `wp_tearing_control_manager_v1` if `support` allows it.
    /// Returns whether the global exists. Once only.
    pub fn enable_tearing_control(&mut self, support: TearingSupport) -> bool {
        if self.protocols.tearing_control.is_some() {
            return true;
        }
        if !support.enabled {
            return false;
        }
        if !support.async_flips {
            eprintln!("tuna-compositor: tearing control not offered: no async page flips");
            return false;
        }
        eprintln!("tuna-compositor: tearing control offered");
        self.protocols.tearing_control = Some(
            self.dh
                .create_global::<State, WpTearingControlManagerV1, ()>(VERSION, ()),
        );
        true
    }
}

/// The surface's committed hint (`vsync` when it never set one).
pub fn presentation_hint(surface: &WlSurface) -> PresentationHint {
    with_states(surface, |states| {
        states.cached_state.get::<HintState>().current().0
    })
}

/// The hint of the surface drawn as element `id`, among the trees of `roots`.
pub fn hint_of_element(roots: &[WlSurface], id: &Id) -> PresentationHint {
    let mut hint = PresentationHint::Vsync;
    for root in roots {
        with_surface_tree_downward(
            root,
            (),
            |_, _, ()| TraversalAction::DoChildren(()),
            |surface, states, ()| {
                if Id::from_wayland_resource(surface) == *id {
                    hint = states.cached_state.get::<HintState>().current().0;
                }
            },
            |_, _, ()| true,
        );
    }
    hint
}

/// The double-buffered hint.
#[derive(Debug, Clone, Copy)]
struct HintState(PresentationHint);

impl Default for HintState {
    fn default() -> Self {
        Self(PresentationHint::Vsync)
    }
}

impl Cacheable for HintState {
    fn commit(&mut self, _dh: &DisplayHandle) -> Self {
        *self
    }

    fn merge_into(self, into: &mut Self, _dh: &DisplayHandle) {
        *into = self;
    }
}

/// Whether the surface has its tearing control object.
#[derive(Default)]
struct HasObject(AtomicBool);

fn set_pending(surface: &WlSurface, hint: PresentationHint) {
    with_states(surface, |states| {
        states.cached_state.get::<HintState>().pending().0 = hint;
    });
}

impl GlobalDispatch<WpTearingControlManagerV1, ()> for State {
    fn bind(
        _state: &mut Self,
        _dh: &DisplayHandle,
        _client: &Client,
        resource: New<WpTearingControlManagerV1>,
        _data: &(),
        data_init: &mut DataInit<'_, Self>,
    ) {
        data_init.init(resource, ());
    }
}

impl Dispatch<WpTearingControlManagerV1, ()> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        manager: &WpTearingControlManagerV1,
        request: wp_tearing_control_manager_v1::Request,
        _data: &(),
        _dh: &DisplayHandle,
        data_init: &mut DataInit<'_, Self>,
    ) {
        if let wp_tearing_control_manager_v1::Request::GetTearingControl { id, surface } = request {
            let taken = with_states(&surface, |states| {
                states
                    .data_map
                    .get_or_insert_threadsafe(HasObject::default)
                    .0
                    .swap(true, Ordering::AcqRel)
            });
            data_init.init(id, surface.downgrade());
            if taken {
                manager.post_error(
                    wp_tearing_control_manager_v1::Error::TearingControlExists,
                    "the surface already has a wp_tearing_control_v1",
                );
            }
        }
    }
}

impl Dispatch<WpTearingControlV1, Weak<WlSurface>> for State {
    fn request(
        _state: &mut Self,
        _client: &Client,
        _object: &WpTearingControlV1,
        request: wp_tearing_control_v1::Request,
        surface: &Weak<WlSurface>,
        _dh: &DisplayHandle,
        _data_init: &mut DataInit<'_, Self>,
    ) {
        // Inert once the surface is gone.
        let Ok(surface) = surface.upgrade() else {
            return;
        };
        match request {
            // The protocol has no error for an unknown hint: ignored.
            wp_tearing_control_v1::Request::SetPresentationHint {
                hint: WEnum::Value(hint),
            } => set_pending(&surface, hint),
            wp_tearing_control_v1::Request::Destroy => {
                set_pending(&surface, PresentationHint::Vsync);
                with_states(&surface, |states| {
                    if let Some(object) = states.data_map.get::<HasObject>() {
                        object.0.store(false, Ordering::Release);
                    }
                });
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tearing_control_is_off_unless_the_flag_is_exactly_one() {
        assert!(enabled(Some(OsStr::new("1"))));
        for value in [None, Some(""), Some("0"), Some("true")] {
            assert!(!enabled(value.map(OsStr::new)), "{value:?}");
        }
    }
}
