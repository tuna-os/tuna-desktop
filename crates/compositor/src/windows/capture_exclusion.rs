//! Hide from Screen Sharing (#1725): windows the user left out of screen
//! casts and screenshots from the window menu, ahead of mutter!5466's
//! `MetaWindow:capture-exclusion`. They stay on screen; only captures skip
//! them. Offered with `org.tuna.shell.privacy capture-exclusion` on.
//!
//! The mark covers a window's transients, as in the merge request. It is the
//! family's: toggled on a dialog, it toggles the window the dialog belongs to.

use std::collections::{HashMap, HashSet};

use smithay::reexports::wayland_server::{protocol::wl_surface::WlSurface, Resource};

use super::WindowManager;
use crate::transient_family::{ancestors, inherit_flags};
use crate::State;

impl WindowManager {
    /// Every window captures leave out: the marked ones and their transients.
    /// A closed window keeps its mark (ids are never reused), so its close
    /// effect does not show in a cast either.
    pub fn capture_excluded(&self) -> HashSet<u64> {
        if self.capture_marks.is_empty() {
            return HashSet::new();
        }
        self.with_transients(&self.capture_marks, &self.transient_parents())
    }

    fn with_transients(&self, marks: &HashSet<u64>, parents: &HashMap<u64, u64>) -> HashSet<u64> {
        let ids = self.windows.keys().chain(marks).copied();
        inherit_flags(parents, marks, ids)
    }

    /// Whether captures leave `id` out; `None` while the setting is off.
    pub fn capture_exclusion_of(&self, id: u64) -> Option<bool> {
        (self.workspace_policy.capture_exclusion && self.windows.contains_key(&id))
            .then(|| self.capture_excluded().contains(&id))
    }

    pub(super) fn toggle_capture_exclusion(&mut self, id: u64) -> bool {
        let Some(excluded) = self.capture_exclusion_of(id) else {
            return false;
        };
        let parents = self.transient_parents();
        let root = ancestors(id, &parents).last().copied().unwrap_or(id);
        let family = self.with_transients(&HashSet::from([root]), &parents);
        if excluded {
            self.capture_marks.retain(|id| !family.contains(id));
        } else {
            self.capture_marks.extend(family);
        }
        true
    }

    /// Mark the transients that opened since: one that outlives its parent
    /// stays hidden, and so does its close effect.
    pub(super) fn follow_capture_marks(&mut self) {
        if !self.capture_marks.is_empty() {
            self.capture_marks = self.capture_excluded();
        }
    }

    /// Whether the drag icon belongs to a client with a window in `excluded`:
    /// it is a picture of what is dragged, and does not say from which window.
    pub(crate) fn drag_icon_excluded(&self, state: &State, excluded: &HashSet<u64>) -> bool {
        if excluded.is_empty() {
            return false;
        }
        let client = |surface: WlSurface| surface.client().map(|client| client.id());
        let Some(owner) = state.dnd_icon().and_then(client) else {
            return false;
        };
        excluded
            .iter()
            .filter_map(|id| client(self.surface_of(*id)?))
            .any(|other| other == owner)
    }
}
