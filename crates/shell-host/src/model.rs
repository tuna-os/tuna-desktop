//! Shell-side view model for the supervised shell host.
//!
//! Plain types only: this module depends on nothing outside `std` and
//! deliberately does not depend on any other workspace crate.
//!
//! Merge seam (later work): the control-protocol wiring that feeds this
//! model — `Hello` / `Snapshot` / ordered state changes from the
//! compositor, and activation requests back through compositor policy —
//! is owned by another stream (001 spec R4, ADR 0002). When that schema
//! lands, a small adapter will translate its snapshot/change types into
//! [`ShellModel::apply_window_list`] calls and its activation results
//! into [`ShellModel::select_window`] calls. Nothing in this file assumes
//! that wire format.

/// One window as the shell shows it in the overview list.
///
/// `id` is the compositor-issued opaque window id (never reused during a
/// compositor session per the 001 spec); `title` is untrusted
/// client-provided text; `active` marks the focused/selected window;
/// `workspace` scopes overview rendering to the active workspace.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WindowEntry {
    pub icon: Option<String>,
    /// Compositor-issued opaque window id.
    pub id: u64,
    /// Untrusted client-provided title.
    pub title: String,
    /// Whether this window is the currently active one.
    pub active: bool,
    /// Workspace this window belongs to (0 when unknown).
    pub workspace: u32,
    /// Client-supplied application id, when the compositor knows it.
    /// The dock matches running windows to desktop entries on this;
    /// `None` falls back to title matching.
    pub app_id: Option<String>,
    pub on_all_workspaces: bool,
}

impl WindowEntry {
    /// Build a window entry with the given id, title, and active flag.
    pub fn new(id: u64, title: impl Into<String>, active: bool) -> Self {
        Self {
            icon: None,
            on_all_workspaces: false,
            id,
            title: title.into(),
            active,
            workspace: 0,
            app_id: None,
        }
    }

    pub fn with_icon(mut self, icon: Option<String>) -> Self {
        self.icon = icon;
        self
    }

    /// Attach the workspace, for overview filtering.
    pub fn with_workspace(mut self, workspace: u32) -> Self {
        self.workspace = workspace;
        self
    }

    /// Attach the client-supplied application id, for dock matching.
    pub fn with_app_id(mut self, app_id: Option<String>) -> Self {
        self.app_id = app_id;
        self
    }

    pub fn with_all_workspaces(mut self, on_all_workspaces: bool) -> Self {
        self.on_all_workspaces = on_all_workspaces;
        self
    }
}

/// Shell-side view state: window list, workspace set, overview flag.
///
/// Rendering reads this; the (later) control-protocol adapter writes it.
/// Selection is single: at most one window is `active` at a time.
///
/// MRU order derives here from `active` transitions (002 workspaces):
/// every selection and snapshot application refreshes it, and Alt-Tab
/// renders from it — the compositor never sends recency, it only sends
/// the switcher drive events.
#[derive(Debug, Default)]
pub struct ShellModel {
    windows: Vec<WindowEntry>,
    workspaces: Vec<u32>,
    active_workspace: u32,
    overview_open: bool,
    /// Most-recently-active window ids, front = most recent. Holds only
    /// known ids; refreshed on selection and on every list replacement.
    mru: Vec<u64>,
    /// Alt-Tab switcher overlay: open while Alt is held.
    switcher_open: bool,
    /// Index into [`mru`](Self::mru_order) of the switcher selection.
    switcher_index: usize,
    /// The thumbnails' focus: an index into the selected app's windows
    /// (GNOME's `_currentWindow` with `_thumbnailsFocused`), or `None`
    /// while the app icon itself is selected.
    switcher_window: Option<usize>,
    switcher_all_windows: bool,
    /// Which app a window belongs to (GNOME's WindowTracker).
    app_resolver: AppResolver,
    /// The Flatpak or Snap app id of each sandboxed window.
    sandboxes: std::collections::HashMap<u64, String>,
    switcher_workspace_policy: SwitcherWorkspacePolicy,
    fixed_workspace_count: Option<u32>,
    /// Scroll mode's floating windows and their dialogs; empty outside it.
    floating: std::collections::HashSet<u64>,
    /// `switcher-floating-separately`: list the focused layer first.
    floating_separately: bool,
    /// [`layers`](Self::layers) as the open switcher found them.
    switcher_layers: Option<(bool, std::collections::HashSet<u64>)>,
}

/// Live GNOME app and window switcher workspace preferences.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SwitcherWorkspacePolicy {
    pub applications_current_workspace_only: bool,
    pub windows_current_workspace_only: bool,
}

impl Default for SwitcherWorkspacePolicy {
    fn default() -> Self {
        Self {
            applications_current_workspace_only: false,
            windows_current_workspace_only: true,
        }
    }
}

/// Maps a window's app id and its sandbox's to the desktop entry it
/// belongs to, or `None` when no entry claims it: GNOME then makes the window an app of its
/// own (a window-backed app). Unset, every app id is its own app.
#[derive(Default)]
pub struct AppResolver(Option<ResolveFn>);

type ResolveFn = Box<dyn Fn(Option<&str>, Option<&str>) -> Option<String>>;

impl std::fmt::Debug for AppResolver {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(if self.0.is_some() {
            "AppResolver(set)"
        } else {
            "AppResolver(unset)"
        })
    }
}

/// What a key in the open switcher asks of the caller (GNOME's
/// AppSwitcherPopup `_keyPressHandler`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SwitcherEffect {
    /// Nothing beyond the selection change.
    None,
    /// Close this window (W or F4 on a thumbnail).
    CloseWindow(u64),
    /// Quit the selected app: close each of its windows (Q).
    QuitApp(Vec<u64>),
}

/// Keysyms the switcher acts on, shared with the compositor wire producer.
pub use tuna_shell_control::switcher_keys;

impl ShellModel {
    /// Empty model: no windows, no workspaces, overview closed.
    pub fn new() -> Self {
        Self::default()
    }

    /// Current window list in display order.
    pub fn windows(&self) -> &[WindowEntry] {
        &self.windows
    }

    /// Known workspace ids, sorted and deduplicated.
    pub fn workspaces(&self) -> &[u32] {
        &self.workspaces
    }

    pub fn fixed_workspace_count(&self) -> Option<u32> {
        self.fixed_workspace_count
    }

    pub fn set_fixed_workspace_count(&mut self, count: Option<u32>) {
        self.fixed_workspace_count = count.map(|count| count.clamp(1, 36));
    }

    /// Active workspace id scoping overview rendering.
    pub fn active_workspace(&self) -> u32 {
        self.active_workspace
    }

    /// Track the compositor's active workspace (snapshot application
    /// and exclusive `WorkspaceChanged` ops converge here).
    pub fn set_active_workspace(&mut self, workspace: u32) {
        self.active_workspace = workspace;
    }

    /// Whether the overview is currently open.
    pub fn is_overview_open(&self) -> bool {
        self.overview_open
    }

    /// Id of the active window, if any.
    pub fn selected(&self) -> Option<u64> {
        self.windows.iter().find(|w| w.active).map(|w| w.id)
    }

    /// Replace the window list and workspace set (snapshot application).
    ///
    /// The list is stored in the given order. If more than one entry
    /// arrives marked active, the first one wins and the rest are cleared,
    /// keeping the single-selection invariant. A snapshot never changes
    /// the overview flag: opening/closing the overview is local UI state.
    pub fn apply_window_list(&mut self, windows: Vec<WindowEntry>, workspaces: Vec<u32>) {
        let mut seen_active = false;
        self.windows = windows
            .into_iter()
            .map(|mut entry| {
                if entry.active {
                    if seen_active {
                        entry.active = false;
                    } else {
                        seen_active = true;
                    }
                }
                entry
            })
            .collect();
        let mut sorted = workspaces;
        sorted.sort_unstable();
        sorted.dedup();
        self.workspaces = sorted;
        self.refresh_mru();
    }

    /// Select a window by id, marking it active and clearing the others.
    ///
    /// Returns `true` when the id names a known window. Returns `false`
    /// and changes nothing when the list is empty or the id is unknown.
    pub fn select_window(&mut self, id: u64) -> bool {
        if !self.windows.iter().any(|w| w.id == id) {
            return false;
        }
        for window in &mut self.windows {
            window.active = window.id == id;
        }
        self.touch_mru(id);
        true
    }

    /// Set the overview flag from a compositor intent (`Handled::Overview`).
    ///
    /// Preserves window order and selection; a selected id survives when
    /// it is still present.
    pub fn set_overview_open(&mut self, open: bool) {
        self.overview_open = open;
    }

    /// Flip the overview open/closed state, returning the new state.
    ///
    /// Toggling is local UI state and works with any window list,
    /// including an empty one.
    pub fn toggle_overview(&mut self) -> bool {
        self.overview_open = !self.overview_open;
        self.overview_open
    }

    /// Replace state from a plain snapshot view.
    ///
    /// Same semantics as [`ShellModel::apply_window_list`]: order kept,
    /// first-active-wins, overview flag untouched. The view's active
    /// workspace scopes overview rendering. This is the method the
    /// control-protocol adapter (`control.rs`) calls after mapping the
    /// schema `Snapshot` into a [`SnapshotView`].
    pub fn apply_snapshot_view(&mut self, snapshot: SnapshotView) {
        self.apply_window_list(snapshot.windows, snapshot.workspaces);
        self.set_active_workspace(snapshot.active_workspace);
    }

    /// Most-recently-active window ids, front = most recent. The
    /// Alt-Tab switcher renders and steps through this order.
    pub fn mru_order(&self) -> &[u64] {
        &self.mru
    }

    /// The window `global.display.focus_default_window` gives the keyboard:
    /// none while a window holds it, else the most recently used one of the
    /// active workspace. Activating any other would switch workspace.
    pub fn default_window(&self) -> Option<u64> {
        if self.selected().is_some() {
            return None;
        }
        self.mru.iter().copied().find(|id| self.is_here(*id))
    }

    /// Whether window `id` is on the active workspace or on all of them,
    /// so that activating it does not switch workspace.
    pub fn is_here(&self, id: u64) -> bool {
        self.windows
            .iter()
            .any(|w| w.id == id && (w.on_all_workspaces || w.workspace == self.active_workspace))
    }

    /// `ids` in `shell_app_get_windows` order: the windows here first,
    /// then the rest, each most recently used first.
    pub fn raise_order(&self, mut ids: Vec<u64>) -> Vec<u64> {
        ids.sort_by_key(|id| {
            let recency = self.mru.iter().position(|known| known == id);
            (!self.is_here(*id), recency.unwrap_or(usize::MAX))
        });
        ids
    }

    /// The window of the desktop app `app_id` to raise.
    pub fn app_window(&self, app_id: &str) -> Option<u64> {
        let app_id = app_id.strip_suffix(".desktop").unwrap_or(app_id);
        let windows = self
            .windows
            .iter()
            .filter(|w| self.window_app(w.id).as_deref() == Some(app_id))
            .map(|w| w.id)
            .collect();
        self.raise_order(windows).first().copied()
    }

    /// Whether the Alt-Tab switcher overlay is open.
    pub fn is_switcher_open(&self) -> bool {
        self.switcher_open
    }

    /// The switcher's items: GNOME's Alt+Tab (`switch-applications`)
    /// shows one item per app, in most-recently-used order, each standing
    /// for that app's most recent window. Windows with no app id, or
    /// none a desktop entry claims, are their own app.
    pub fn switcher_all_windows(&self) -> bool {
        self.switcher_all_windows
    }

    pub fn switcher_items(&self) -> Vec<u64> {
        if self.switcher_all_windows {
            return self
                .switcher_order()
                .into_iter()
                .filter(|id| self.switcher_window_allowed(*id, true))
                .collect();
        }
        let mut seen: Vec<String> = Vec::new();
        self.switcher_order()
            .into_iter()
            .filter(|id| {
                if !self.switcher_window_allowed(*id, false) {
                    return false;
                }
                let key = self.app_key(*id);
                if seen.contains(&key) {
                    false
                } else {
                    seen.push(key);
                    true
                }
            })
            // Apps keep their recency; each stands for the first of its
            // windows.
            .map(|id| self.app_windows(id).first().copied().unwrap_or(id))
            .collect()
    }

    /// How many windows the app of window `id` has open (GNOME draws an
    /// arrow under switcher items with more than one).
    pub fn app_window_count(&self, id: u64) -> usize {
        if self.switcher_all_windows {
            return 1;
        }
        let key = self.app_key(id);
        self.windows
            .iter()
            .filter(|w| self.app_key(w.id) == key && self.switcher_window_allowed(w.id, false))
            .count()
    }

    /// Resolve windows to desktop entries from now on (GNOME's
    /// WindowTracker), from their app id and their sandbox's: windows no
    /// entry claims stop grouping by app id in the switcher.
    pub fn set_app_resolver(
        &mut self,
        resolve: impl Fn(Option<&str>, Option<&str>) -> Option<String> + 'static,
    ) {
        self.app_resolver = AppResolver(Some(Box::new(resolve)));
    }

    /// The sandboxed windows, with the app id of the Flatpak or Snap each
    /// comes from.
    pub fn set_sandboxes(&mut self, sandboxes: std::collections::HashMap<u64, String>) {
        self.sandboxes = sandboxes;
    }

    /// The desktop id (without `.desktop`) of the entry that claims window
    /// `id`. Without one, the sandbox it comes from, else the app id its
    /// client gave: a sandboxed window never passes for another app.
    pub fn window_app(&self, id: u64) -> Option<String> {
        self.claimed(id).or_else(|| {
            self.sandboxes.get(&id).cloned().or_else(|| {
                let window = self.windows.iter().find(|w| w.id == id)?;
                window.app_id.clone()
            })
        })
    }

    fn claimed(&self, id: u64) -> Option<String> {
        let window = self.windows.iter().find(|w| w.id == id)?;
        let app_id = window.app_id.as_deref();
        match &self.app_resolver.0 {
            Some(resolve) => resolve(app_id, self.sandboxes.get(&id).map(String::as_str))
                .map(|entry| entry.trim_end_matches(".desktop").to_owned()),
            None => app_id.map(str::to_owned),
        }
    }

    pub fn set_switcher_workspace_policy(&mut self, policy: SwitcherWorkspacePolicy) {
        if self.switcher_workspace_policy == policy {
            return;
        }
        let selected = self.switcher_selection();
        self.switcher_workspace_policy = policy;
        if !self.switcher_open {
            return;
        }
        let items = self.switcher_items();
        if items.is_empty() {
            self.switcher_cancel();
            return;
        }
        self.switcher_index = selected
            .and_then(|id| {
                items.iter().position(|item| {
                    *item == id
                        || (!self.switcher_all_windows && self.app_key(*item) == self.app_key(id))
                })
            })
            .unwrap_or_else(|| self.switcher_index.min(items.len() - 1));
        self.switcher_window = selected.and_then(|id| {
            self.app_windows(items[self.switcher_index])
                .iter()
                .position(|window| *window == id)
                .filter(|_| self.switcher_window.is_some())
        });
    }

    pub fn set_floating_windows(&mut self, ids: Vec<u64>) {
        self.floating = ids.into_iter().collect();
    }

    pub fn set_switcher_floating_separately(&mut self, on: bool) {
        self.floating_separately = on;
    }

    /// The layers the switcher lists apart, if it does: whether the
    /// floating one comes first, and its windows. The focused window's
    /// layer leads, and an open switcher keeps what it opened with.
    fn layers(&self) -> Option<(bool, &std::collections::HashSet<u64>)> {
        if self.switcher_open {
            let held = self.switcher_layers.as_ref();
            return held.map(|(first, floating)| (*first, floating));
        }
        if !self.floating_separately || self.floating.is_empty() {
            return None;
        }
        let focused = self.selected().or_else(|| self.mru.first().copied())?;
        Some((self.floating.contains(&focused), &self.floating))
    }

    /// Call before the switcher opens.
    fn hold_layers(&mut self) {
        if !self.switcher_open {
            let layers = self.layers();
            self.switcher_layers = layers.map(|(first, floating)| (first, floating.clone()));
        }
    }

    fn in_other_layer(&self, id: u64) -> bool {
        self.layers()
            .is_some_and(|(first, floating)| floating.contains(&id) != first)
    }

    /// The recency order, the focused layer's windows ahead of the other's.
    fn switcher_order(&self) -> Vec<u64> {
        let mut order = self.mru.clone();
        order.sort_by_key(|id| self.in_other_layer(*id));
        order
    }

    fn switcher_window_allowed(&self, id: u64, all_windows: bool) -> bool {
        let current_only = if all_windows {
            self.switcher_workspace_policy
                .windows_current_workspace_only
        } else {
            self.switcher_workspace_policy
                .applications_current_workspace_only
        };
        self.windows.iter().any(|window| window.id == id) && (!current_only || self.is_here(id))
    }

    fn app_key(&self, id: u64) -> String {
        self.claimed(id).unwrap_or_else(|| format!("window:{id}"))
    }

    /// Current switcher selection, if the switcher is open and nonempty:
    /// the focused thumbnail's window, else the selected app's first.
    pub fn switcher_selection(&self) -> Option<u64> {
        let app = self
            .switcher_open
            .then(|| self.switcher_items().get(self.switcher_index).copied())
            .flatten()?;
        if self.switcher_all_windows {
            return Some(app);
        }
        match self.switcher_window {
            Some(w) => self.app_windows(app).get(w).copied().or(Some(app)),
            None => Some(app),
        }
    }

    /// The selected app's representative window while the switcher is
    /// open (the icon highlighted).
    pub fn switcher_app(&self) -> Option<u64> {
        self.switcher_open
            .then(|| self.switcher_items().get(self.switcher_index).copied())
            .flatten()
    }

    /// The focused thumbnail, if the thumbnails hold the focus.
    pub fn switcher_window(&self) -> Option<usize> {
        self.switcher_open.then_some(self.switcher_window).flatten()
    }

    /// The windows of the app of window `id` in
    /// [`raise_order`](Self::raise_order) (GNOME's `cachedWindows`).
    pub fn app_windows(&self, id: u64) -> Vec<u64> {
        let key = self.app_key(id);
        let windows = self
            .mru
            .iter()
            .copied()
            .filter(|w| self.app_key(*w) == key && self.switcher_window_allowed(*w, false))
            .collect();
        let mut windows = self.raise_order(windows);
        windows.sort_by_key(|w| (!self.is_here(*w), self.in_other_layer(*w)));
        windows
    }

    /// GNOME's `switch-group` (Alt+Above_Tab): open on the current app
    /// with its next window focused (its only one when it has one), or
    /// step through the selected app's windows. Returns the selection.
    pub fn switcher_step_window(&mut self, forward: bool) -> Option<u64> {
        self.switcher_all_windows = false;
        let items = self.switcher_items();
        let first = *items.first()?;
        if !self.switcher_open {
            self.hold_layers();
            self.switcher_open = true;
            self.switcher_index = 0;
            let n = self.app_windows(first).len();
            self.switcher_window = Some(match (forward, n) {
                (false, n) => n.saturating_sub(1),
                (true, n) if n > 1 => 1,
                _ => 0,
            });
            return self.switcher_selection();
        }
        let app = items.get(self.switcher_index).copied()?;
        let n = self.app_windows(app).len().max(1);
        self.switcher_window = Some(match self.switcher_window {
            // The first Above_Tab only moves the focus into the
            // thumbnails, onto the first window.
            None if forward => 0,
            None => n - 1,
            Some(w) if forward => (w + 1) % n,
            Some(w) => (w + n - 1) % n,
        });
        self.switcher_selection()
    }

    /// A key in the open switcher: arrows move between apps, or between
    /// windows once the thumbnails hold the focus; Down focuses the
    /// thumbnails, Up leaves them; Q quits the app, W or F4 closes the
    /// focused thumbnail's window.
    pub fn switcher_key(&mut self, keysym: u32) -> SwitcherEffect {
        use switcher_keys::*;
        let items = self.switcher_items();
        let Some(app) = self.switcher_app() else {
            return SwitcherEffect::None;
        };
        let windows = if self.switcher_all_windows {
            vec![app]
        } else {
            self.app_windows(app)
        };
        let n_apps = items.len();
        match (keysym, self.switcher_window) {
            (Q | Q_UPPER, _) => return SwitcherEffect::QuitApp(windows),
            (W | W_UPPER | F4, Some(w)) => {
                if let Some(id) = windows.get(w) {
                    return SwitcherEffect::CloseWindow(*id);
                }
            }
            (LEFT, Some(w)) => self.switcher_window = Some((w + windows.len() - 1) % windows.len()),
            (RIGHT, Some(w)) => self.switcher_window = Some((w + 1) % windows.len()),
            (UP, Some(_)) => self.switcher_window = None,
            (LEFT, None) => {
                self.switcher_index = (self.switcher_index + n_apps - 1) % n_apps;
            }
            (RIGHT, None) => self.switcher_index = (self.switcher_index + 1) % n_apps,
            (DOWN, None) if !self.switcher_all_windows => self.switcher_window = Some(0),
            _ => {}
        }
        SwitcherEffect::None
    }

    /// Move `id` to the MRU front (no-op for unknown ids).
    fn touch_mru(&mut self, id: u64) {
        if !self.windows.iter().any(|w| w.id == id) {
            return;
        }
        self.mru.retain(|known| *known != id);
        self.mru.insert(0, id);
    }

    /// Rebuild MRU after a list replacement: survivors keep their
    /// relative order, new ids arrive in list order at the front, and
    /// the selected window goes first. An open switcher re-clamps to
    /// the new list, closing when nothing remains.
    fn refresh_mru(&mut self) {
        self.mru
            .retain(|id| self.windows.iter().any(|w| w.id == *id));
        for window in self.windows.iter().rev() {
            if !self.mru.contains(&window.id) {
                self.mru.insert(0, window.id);
            }
        }
        if let Some(selected) = self.selected() {
            self.touch_mru(selected);
        }
        if self.switcher_open {
            let items = self.switcher_items().len();
            if items == 0 {
                self.switcher_open = false;
                self.switcher_index = 0;
                self.switcher_window = None;
            } else {
                self.switcher_index = self.switcher_index.min(items - 1);
                // A closed window can leave the focus past the end.
                let app = self.switcher_items()[self.switcher_index];
                let n = self.app_windows(app).len();
                self.switcher_window = self.switcher_window.filter(|w| *w < n);
            }
        }
    }

    /// Advance the switcher selection, opening it on first step. The
    /// first step lands past the current window (`mru[1]`); further
    /// steps wrap around. Returns the new selection, or `None` with no
    /// windows (the switcher stays closed).
    pub fn switcher_step(&mut self, forward: bool) -> Option<u64> {
        self.step_switcher(forward, false)
    }

    pub fn switcher_step_all_windows(&mut self, forward: bool) -> Option<u64> {
        self.step_switcher(forward, true)
    }

    /// Direct cycle keys activate immediately and leave the popup closed.
    pub fn cycle_window(&mut self, forward: bool, group: bool) -> Option<u64> {
        let focused = self.selected()?;
        let items: Vec<u64> = self
            .mru
            .iter()
            .copied()
            .filter(|id| {
                self.is_here(*id) && (!group || self.app_key(*id) == self.app_key(focused))
            })
            .collect();
        let index = items.iter().position(|id| *id == focused).unwrap_or(0);
        let next = if forward {
            (index + 1) % items.len().max(1)
        } else {
            (index + items.len().saturating_sub(1)) % items.len().max(1)
        };
        items.get(next).copied()
    }

    fn step_switcher(&mut self, forward: bool, all_windows: bool) -> Option<u64> {
        if self.switcher_all_windows != all_windows {
            self.switcher_open = false;
        }
        self.switcher_all_windows = all_windows;
        let items = self.switcher_items();
        if items.is_empty() {
            return None;
        }
        // A new app takes the focus back from the thumbnails.
        self.switcher_window = None;
        if !self.switcher_open {
            self.hold_layers();
            self.switcher_open = true;
            self.switcher_index = if !forward {
                items.len() - 1
            } else if items.len() >= 2 {
                1
            } else {
                0
            };
        } else if forward {
            self.switcher_index = (self.switcher_index + 1) % items.len();
        } else {
            self.switcher_index = self
                .switcher_index
                .checked_sub(1)
                .unwrap_or(items.len() - 1);
        }
        items.get(self.switcher_index).copied()
    }

    /// Commit the switcher: close it and return the selection for the
    /// caller to activate. Returns `None` when closed or empty.
    pub fn switcher_commit(&mut self) -> Option<u64> {
        let selection = self.switcher_selection();
        self.switcher_all_windows = false;
        self.switcher_open = false;
        self.switcher_index = 0;
        self.switcher_window = None;
        selection
    }

    /// Cancel the switcher without activating.
    pub fn switcher_cancel(&mut self) {
        self.switcher_all_windows = false;
        self.switcher_open = false;
        self.switcher_index = 0;
        self.switcher_window = None;
    }

    /// Mirror another model's switcher overlay (host sync path, after
    /// the window list already matches): open with the same selection
    /// when it names a known window, else close.
    pub fn apply_switcher_state(&mut self, open: bool, selection: Option<u64>, all_windows: bool) {
        self.switcher_all_windows = all_windows;
        match (open, selection) {
            (true, Some(id)) => {
                self.hold_layers();
                if let Some(index) = self.switcher_items().iter().position(|known| *known == id) {
                    self.switcher_open = true;
                    self.switcher_index = index;
                } else {
                    self.switcher_cancel();
                }
            }
            _ => self.switcher_cancel(),
        }
    }
}

/// Plain snapshot payload owned by `shell-host` (no dependency on any
/// other workspace crate).
///
/// Schema-mapping seam: `control.rs` translates the protocol's `Snapshot
/// { windows, workspaces }` into this view (`WindowInfo.focused` maps to
/// [`WindowEntry::active`]; workspace ids narrow from the schema's `u64`
/// to the `u32` ids this model keeps). This file never imports
/// `tuna-shell-control`, so the wire format can evolve without churning
/// the view model.
#[derive(Debug, Clone, Default)]
pub struct SnapshotView {
    /// Window list in display order.
    pub windows: Vec<WindowEntry>,
    /// Workspace ids (sorted and deduped on apply).
    pub workspaces: Vec<u32>,
    /// Active workspace id scoping overview rendering.
    pub active_workspace: u32,
}

#[cfg(test)]
mod tests {
    use super::*;

    fn workspace_switcher_model() -> ShellModel {
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "Local editor", true).with_app_id(Some("editor".into())),
                WindowEntry::new(2, "Remote editor", false)
                    .with_workspace(1)
                    .with_app_id(Some("editor".into())),
                WindowEntry::new(3, "Remote browser", false)
                    .with_workspace(1)
                    .with_app_id(Some("browser".into())),
                WindowEntry::new(4, "Local terminal", false).with_app_id(Some("terminal".into())),
            ],
            vec![0, 1],
        );
        model
    }

    /// Focus order 1, 2, 3, 4; windows 2 and 4 float.
    fn layered_model() -> ShellModel {
        let mut model = ShellModel::new();
        let window =
            |id, app: &str| WindowEntry::new(id, app, id == 1).with_app_id(Some(app.into()));
        model.apply_window_list(
            vec![
                window(1, "editor"),
                window(2, "browser"),
                window(3, "terminal"),
                window(4, "editor"),
            ],
            vec![0],
        );
        model.set_floating_windows(vec![2, 4]);
        model
    }

    #[test]
    fn floating_windows_stay_in_recency_order_with_the_setting_off() {
        let mut model = layered_model();
        assert_eq!(model.switcher_step_all_windows(true), Some(2));
        assert_eq!(model.switcher_items(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn a_focused_strip_window_lists_the_strip_first() {
        let mut model = layered_model();
        model.set_switcher_floating_separately(true);
        assert_eq!(model.switcher_step_all_windows(true), Some(3));
        assert_eq!(model.switcher_items(), vec![1, 3, 2, 4]);
        // The stored recency is left alone.
        assert_eq!(model.mru_order(), &[1, 2, 3, 4]);
    }

    #[test]
    fn a_focused_floating_window_lists_the_floating_layer_first() {
        let mut model = layered_model();
        model.set_switcher_floating_separately(true);
        model.select_window(2);
        assert_eq!(model.switcher_step_all_windows(true), Some(4));
        assert_eq!(model.switcher_items(), vec![2, 4, 1, 3]);
    }

    #[test]
    fn apps_are_grouped_after_the_layers_are_listed() {
        let mut model = layered_model();
        model.set_switcher_floating_separately(true);
        // The editor's strip window stands for it and leads its windows.
        assert_eq!(model.switcher_items(), vec![1, 3, 2]);
        assert_eq!(model.app_windows(4), vec![1, 4]);
        // From a floating browser the editor's floating window stands for it.
        model.select_window(2);
        assert_eq!(model.switcher_items(), vec![2, 4, 3]);
        assert_eq!(model.app_windows(1), vec![4, 1]);
        assert_eq!(model.switcher_step(true), Some(4));
    }

    #[test]
    fn leaving_scroll_mode_restores_the_recency_order() {
        let mut model = layered_model();
        model.set_switcher_floating_separately(true);
        model.set_switcher_workspace_policy(SwitcherWorkspacePolicy::default());
        // Outside scroll mode the compositor reports no floating window.
        model.set_floating_windows(Vec::new());
        model.switcher_step_all_windows(true);
        assert_eq!(model.switcher_items(), vec![1, 2, 3, 4]);
    }

    #[test]
    fn the_order_holds_while_the_switcher_is_open() {
        let mut model = layered_model();
        model.set_switcher_floating_separately(true);
        model.switcher_step_all_windows(true);
        model.select_window(2);
        model.set_floating_windows(vec![3]);
        model.set_switcher_floating_separately(false);
        // A focus change reorders recency, but not the layers.
        assert_eq!(model.switcher_items(), vec![1, 3, 2, 4]);
        model.switcher_cancel();
        model.switcher_step_all_windows(true);
        assert_eq!(model.switcher_items(), vec![2, 1, 3, 4]);
    }

    #[test]
    fn application_workspace_filter_scopes_groups_counts_and_thumbnails() {
        let mut model = workspace_switcher_model();
        assert_eq!(model.app_window_count(1), 2);
        assert!(model.switcher_items().contains(&3));
        model.set_switcher_workspace_policy(SwitcherWorkspacePolicy {
            applications_current_workspace_only: true,
            ..Default::default()
        });
        assert_eq!(model.switcher_items(), vec![1, 4]);
        assert_eq!(model.app_windows(1), vec![1]);
        assert_eq!(model.app_window_count(1), 1);
        assert_eq!(model.app_windows(3), Vec::<u64>::new());
    }

    #[test]
    fn window_workspace_filter_is_independent_and_changes_live() {
        let mut model = workspace_switcher_model();
        model.switcher_step_all_windows(true);
        assert_eq!(model.switcher_items(), vec![1, 4]);
        model.set_switcher_workspace_policy(SwitcherWorkspacePolicy {
            applications_current_workspace_only: true,
            windows_current_workspace_only: false,
        });
        assert_eq!(model.switcher_items(), vec![1, 2, 3, 4]);
        assert_eq!(model.switcher_selection(), Some(4));
        model.switcher_cancel();
        model.switcher_step(true);
        assert_eq!(model.switcher_items(), vec![1, 4]);
    }

    #[test]
    fn enabling_filter_reconciles_an_open_remote_selection() {
        let mut model = workspace_switcher_model();
        assert_eq!(model.switcher_step(true), Some(3));
        model.set_switcher_workspace_policy(SwitcherWorkspacePolicy {
            applications_current_workspace_only: true,
            ..Default::default()
        });
        assert!(model.is_switcher_open());
        assert_eq!(model.switcher_selection(), Some(4));
    }

    #[test]
    fn enabling_filter_closes_popup_with_no_remaining_windows() {
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![WindowEntry::new(1, "Elsewhere", false).with_workspace(1)],
            vec![0, 1],
        );
        assert_eq!(model.switcher_step(true), Some(1));
        model.set_switcher_workspace_policy(SwitcherWorkspacePolicy {
            applications_current_workspace_only: true,
            ..Default::default()
        });
        assert!(!model.is_switcher_open());
        assert_eq!(model.switcher_commit(), None);
    }

    #[test]
    fn all_workspace_windows_survive_both_current_workspace_filters() {
        let mut model = workspace_switcher_model();
        let mut windows = model.windows().to_vec();
        windows[1].on_all_workspaces = true;
        model.apply_window_list(windows, vec![0, 1]);
        model.set_switcher_workspace_policy(SwitcherWorkspacePolicy {
            applications_current_workspace_only: true,
            windows_current_workspace_only: true,
        });
        assert_eq!(model.app_windows(1), vec![1, 2]);
        assert_eq!(model.app_window_count(1), 2);
        model.switcher_step_all_windows(true);
        assert_eq!(model.switcher_items(), vec![1, 2, 4]);
    }

    fn two_windows() -> Vec<WindowEntry> {
        vec![
            WindowEntry::new(1, "Terminal", true),
            WindowEntry::new(2, "Browser", false),
        ]
    }

    #[test]
    fn window_switcher_keeps_same_app_windows_and_scopes_the_workspace() {
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "Editor one", true).with_app_id(Some("editor".into())),
                WindowEntry::new(2, "Browser", false).with_app_id(Some("browser".into())),
                WindowEntry::new(3, "Editor two", false).with_app_id(Some("editor".into())),
                WindowEntry::new(4, "Elsewhere", false).with_workspace(1),
            ],
            vec![0, 1],
        );
        assert_eq!(model.switcher_step_all_windows(true), Some(2));
        assert_eq!(model.switcher_items(), vec![1, 2, 3]);
        assert_eq!(model.switcher_step_all_windows(true), Some(3));
        assert_eq!(model.app_window_count(1), 1);
        assert_eq!(model.switcher_commit(), Some(3));
        assert!(!model.is_switcher_open());
        assert_eq!(model.cycle_window(true, true), Some(3));
        assert_eq!(model.cycle_window(true, false), Some(2));
        assert_eq!(model.cycle_window(false, false), Some(3));
        assert!(!model.is_switcher_open(), "cycling never opens the popup");
        assert_eq!(model.switcher_step_all_windows(false), Some(3));
    }

    #[test]
    fn switcher_groups_windows_by_app_like_gnome() {
        let mut model = ShellModel::new();
        let windows = vec![
            WindowEntry::new(1, "Doc 1", true).with_app_id(Some("editor".into())),
            WindowEntry::new(2, "Web", false).with_app_id(Some("browser".into())),
            WindowEntry::new(3, "Doc 2", false).with_app_id(Some("editor".into())),
        ];
        model.apply_window_list(windows, vec![0]);
        // One item per app, each the app's most recent window.
        let items = model.switcher_items();
        assert_eq!(items.len(), 2);
        assert_eq!(items[0], 1, "the focused editor window leads");
        assert_eq!(model.app_window_count(1), 2);
        assert_eq!(model.app_window_count(2), 1);
        // Alt+Tab goes straight to the other app.
        assert_eq!(model.switcher_step(true), Some(2));
        assert_eq!(
            model.switcher_step(true),
            Some(1),
            "wraps over apps, not windows"
        );
    }

    #[test]
    fn window_backed_apps_stand_alone_like_gnome() {
        // Only "editor" has a desktop entry (editor.desktop): the two
        // "tool" windows have none, so each is its own app.
        let mut model = ShellModel::new();
        model.set_app_resolver(|app_id, _| {
            (app_id == Some("editor")).then(|| "editor.desktop".into())
        });
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "Doc 1", true).with_app_id(Some("editor".into())),
                WindowEntry::new(2, "Tool A", false).with_app_id(Some("tool".into())),
                WindowEntry::new(3, "Doc 2", false).with_app_id(Some("editor".into())),
                WindowEntry::new(4, "Tool B", false).with_app_id(Some("tool".into())),
            ],
            vec![0],
        );
        assert_eq!(model.switcher_items().len(), 3);
        assert_eq!(model.app_window_count(1), 2);
        assert_eq!(model.app_window_count(2), 1);
        assert_eq!(model.app_windows(4), vec![4]);
    }

    #[test]
    fn a_window_is_its_entrys_app_else_its_sandboxs_else_its_own() {
        let mut model = ShellModel::new();
        model.set_app_resolver(|app_id, _| {
            (app_id == Some("rio")).then(|| "com.rioterm.Rio.desktop".into())
        });
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "Shell", true).with_app_id(Some("rio".into())),
                WindowEntry::new(2, "Claims Rio", false)
                    .with_app_id(Some("com.rioterm.Rio".into())),
                WindowEntry::new(3, "Tool", false).with_app_id(Some("tool".into())),
                WindowEntry::new(4, "Nameless", false),
            ],
            vec![0],
        );
        model.set_sandboxes([(2, "org.example.Other".to_owned())].into());
        let app = |id| model.window_app(id);
        assert_eq!(app(1).as_deref(), Some("com.rioterm.Rio"));
        assert_eq!(app(2).as_deref(), Some("org.example.Other"));
        assert_eq!(app(3).as_deref(), Some("tool"));
        assert_eq!(app(4), None);
        assert_eq!(app(5), None);
    }

    fn editor_and_browser() -> ShellModel {
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "Doc 1", true).with_app_id(Some("editor".into())),
                WindowEntry::new(2, "Web", false).with_app_id(Some("browser".into())),
                WindowEntry::new(3, "Doc 2", false).with_app_id(Some("editor".into())),
            ],
            vec![0],
        );
        model
    }

    #[test]
    fn switch_group_steps_through_the_apps_windows_like_gnome() {
        let mut model = editor_and_browser();
        assert_eq!(model.app_windows(1), vec![1, 3]);
        // Alt+Above_Tab opens on the current app's next window.
        assert_eq!(model.switcher_step_window(true), Some(3));
        assert_eq!(model.switcher_window(), Some(1));
        assert_eq!(model.switcher_step_window(true), Some(1), "wraps");
        // Left/Right move between windows while the thumbnails hold the
        // focus; Up gives it back to the icon.
        model.switcher_key(switcher_keys::RIGHT);
        assert_eq!(model.switcher_selection(), Some(3));
        model.switcher_key(switcher_keys::UP);
        assert_eq!(model.switcher_window(), None);
        assert_eq!(model.switcher_selection(), Some(1));
        // Now Right moves to the next app; Down focuses its windows.
        model.switcher_key(switcher_keys::RIGHT);
        assert_eq!(model.switcher_selection(), Some(2));
        model.switcher_key(switcher_keys::DOWN);
        assert_eq!(model.switcher_window(), Some(0));
        assert_eq!(model.switcher_commit(), Some(2));
    }

    #[test]
    fn switcher_keys_close_and_quit_like_gnome() {
        let mut model = editor_and_browser();
        model.switcher_step_window(true);
        // Exercise the schema-owned values through the preserved public API.
        for key in [switcher_keys::W, switcher_keys::W_UPPER, switcher_keys::F4] {
            assert_eq!(model.switcher_key(key), SwitcherEffect::CloseWindow(3));
        }
        for key in [switcher_keys::Q, switcher_keys::Q_UPPER] {
            assert_eq!(model.switcher_key(key), SwitcherEffect::QuitApp(vec![1, 3]));
        }
        // Alt+Tab takes the focus back to the app icons.
        model.switcher_step(true);
        assert_eq!(model.switcher_window(), None);
        for key in [switcher_keys::W, switcher_keys::W_UPPER, switcher_keys::F4] {
            assert_eq!(
                model.switcher_key(key),
                SwitcherEffect::None,
                "close only applies to a focused thumbnail"
            );
        }
    }

    #[test]
    fn select_known_window_moves_active_flag() {
        let mut model = ShellModel::new();
        model.apply_window_list(two_windows(), vec![0]);
        assert!(model.select_window(2));
        assert_eq!(model.selected(), Some(2));
        assert_eq!(
            model.windows().iter().filter(|w| w.active).count(),
            1,
            "exactly one window stays active"
        );
    }

    #[test]
    fn select_on_empty_list_returns_false_and_changes_nothing() {
        let mut model = ShellModel::new();
        assert!(!model.select_window(1));
        assert_eq!(model.selected(), None);
        assert!(model.windows().is_empty());
    }

    #[test]
    fn select_unknown_id_returns_false_and_keeps_selection() {
        let mut model = ShellModel::new();
        model.apply_window_list(two_windows(), vec![0]);
        assert!(!model.select_window(99));
        assert_eq!(model.selected(), Some(1));
        assert!(model.windows()[0].active);
    }

    #[test]
    fn apply_replaces_list_and_normalizes_multiple_active() {
        let mut model = ShellModel::new();
        model.apply_window_list(two_windows(), vec![0]);
        model.apply_window_list(
            vec![
                WindowEntry::new(7, "A", true),
                WindowEntry::new(8, "B", true),
                WindowEntry::new(9, "C", false),
            ],
            vec![1, 0, 1],
        );
        assert_eq!(model.selected(), Some(7), "first active entry wins");
        assert_eq!(model.workspaces(), &[0, 1], "workspaces sorted and deduped");
    }

    #[test]
    fn apply_empty_list_clears_windows_and_selection() {
        let mut model = ShellModel::new();
        model.apply_window_list(two_windows(), vec![0]);
        model.apply_window_list(Vec::new(), Vec::new());
        assert!(model.windows().is_empty());
        assert_eq!(model.selected(), None);
        assert!(model.workspaces().is_empty());
    }

    #[test]
    fn apply_snapshot_does_not_touch_overview_flag() {
        let mut model = ShellModel::new();
        model.toggle_overview();
        model.apply_window_list(two_windows(), vec![0]);
        assert!(model.is_overview_open());
    }

    #[test]
    fn toggle_overview_flips_with_no_windows() {
        let mut model = ShellModel::new();
        assert!(model.windows().is_empty());
        assert!(model.toggle_overview());
        assert!(model.is_overview_open());
        assert!(!model.toggle_overview());
        assert!(!model.is_overview_open());
    }

    #[test]
    fn toggle_overview_preserves_selection() {
        let mut model = ShellModel::new();
        model.apply_window_list(two_windows(), vec![0]);
        model.toggle_overview();
        model.toggle_overview();
        assert_eq!(model.selected(), Some(1));
    }

    #[test]
    fn apply_snapshot_view_scopes_active_workspace() {
        let mut model = ShellModel::new();
        model.apply_snapshot_view(SnapshotView {
            windows: vec![
                WindowEntry::new(1, "alpha", false).with_workspace(0),
                WindowEntry::new(2, "beta", true).with_workspace(1),
            ],
            workspaces: vec![1, 0, 1],
            active_workspace: 1,
        });
        assert_eq!(model.active_workspace(), 1);
        assert_eq!(model.workspaces(), &[0, 1]);
        assert_eq!(model.selected(), Some(2));
        model.set_active_workspace(0);
        assert_eq!(model.active_workspace(), 0);
    }

    #[test]
    fn mru_tracks_selection_churn_most_recent_first() {
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "a", true),
                WindowEntry::new(2, "b", false),
                WindowEntry::new(3, "c", false),
            ],
            vec![0],
        );
        // Snapshot order with the selected window first.
        assert_eq!(model.mru_order(), &[1, 2, 3]);
        assert!(model.select_window(3));
        assert_eq!(model.mru_order(), &[3, 1, 2]);
        assert!(model.select_window(2));
        assert_eq!(model.mru_order(), &[2, 3, 1]);
        // Unknown selections change nothing.
        assert!(!model.select_window(99));
        assert_eq!(model.mru_order(), &[2, 3, 1]);
    }

    #[test]
    fn default_window_stays_on_the_active_workspace() {
        let mut model = ShellModel::new();
        let windows = vec![
            WindowEntry::new(1, "elsewhere", false).with_workspace(1),
            WindowEntry::new(2, "here", false).with_workspace(0),
        ];
        model.apply_window_list(windows.clone(), vec![0, 1, 2]);
        // The most recent window is on another workspace: skip it, since
        // activating it would switch there.
        assert_eq!(model.mru_order().first(), Some(&1));
        assert_eq!(model.default_window(), Some(2));

        // An empty workspace has no default window.
        model.set_active_workspace(2);
        assert_eq!(model.default_window(), None);

        // A window on all workspaces counts on any of them.
        let mut sticky = windows;
        sticky[0].on_all_workspaces = true;
        model.apply_window_list(sticky, vec![0, 1, 2]);
        assert_eq!(model.default_window(), Some(1));

        // A focused window keeps the keyboard.
        assert!(model.select_window(1));
        assert_eq!(model.default_window(), None);
    }

    /// One app with windows 1 (elsewhere, most recent), 2 and 3 (here),
    /// and another app with window 4 only elsewhere.
    fn split_app_model() -> ShellModel {
        let mut model = ShellModel::new();
        let window = |id, app: &str, workspace| {
            WindowEntry::new(id, app, false)
                .with_app_id(Some(app.into()))
                .with_workspace(workspace)
        };
        model.apply_window_list(
            vec![
                window(1, "files", 1),
                window(2, "files", 0),
                window(3, "files", 0),
                window(4, "web", 1),
            ],
            vec![0, 1],
        );
        assert_eq!(model.mru_order(), &[1, 2, 3, 4]);
        model
    }

    #[test]
    fn raising_an_app_prefers_the_active_workspace() {
        let mut model = split_app_model();
        assert_eq!(model.app_window("files"), Some(2));
        assert_eq!(model.app_window("files.desktop"), Some(2));
        // Only elsewhere: go there.
        assert_eq!(model.app_window("web"), Some(4));
        assert_eq!(model.app_window("absent"), None);
        // A window on all workspaces is here too.
        model.set_active_workspace(2);
        assert_eq!(model.app_window("files"), Some(1));
        let mut windows = model.windows().to_vec();
        windows[2].on_all_workspaces = true;
        model.apply_window_list(windows, vec![0, 1, 2]);
        assert_eq!(model.app_window("files"), Some(3));
    }

    #[test]
    fn switcher_lists_an_apps_active_workspace_windows_first() {
        let mut model = split_app_model();
        // Apps keep their most-recently-used order; each stands for its
        // window here, if it has one.
        assert_eq!(model.switcher_items(), vec![2, 4]);
        assert_eq!(model.app_windows(1), vec![2, 3, 1]);
        model.switcher_step(true);
        model.switcher_step(true);
        assert_eq!(model.switcher_commit(), Some(2));
        // Picking the thumbnail of the window elsewhere still goes there.
        model.switcher_step_window(true);
        model.switcher_key(switcher_keys::RIGHT);
        assert_eq!(model.switcher_selection(), Some(1));
    }

    #[test]
    fn mru_survives_resync_with_relative_order() {
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "a", false),
                WindowEntry::new(2, "b", false),
                WindowEntry::new(3, "c", true),
            ],
            vec![0],
        );
        assert!(model.select_window(2));
        assert_eq!(model.mru_order(), &[2, 3, 1]);
        // Window 3 closes; survivors keep order, newcomer 4 fronts.
        model.apply_window_list(
            vec![
                WindowEntry::new(4, "d", true),
                WindowEntry::new(1, "a", false),
                WindowEntry::new(2, "b", false),
            ],
            vec![0],
        );
        assert_eq!(model.mru_order(), &[4, 2, 1]);
    }

    #[test]
    fn switcher_steps_from_previous_and_wraps() {
        let mut model = ShellModel::new();
        model.apply_window_list(two_windows(), vec![0]);
        assert!(!model.is_switcher_open());
        // First step skips the current window (id 1).
        assert_eq!(model.switcher_step(true), Some(2));
        assert!(model.is_switcher_open());
        assert_eq!(model.switcher_selection(), Some(2));
        // Wrap around both directions.
        assert_eq!(model.switcher_step(true), Some(1));
        assert_eq!(model.switcher_step(true), Some(2));
        assert_eq!(model.switcher_step(false), Some(1));
        // Commit closes and yields the selection for activation.
        assert_eq!(model.switcher_commit(), Some(1));
        assert!(!model.is_switcher_open());
        assert_eq!(model.switcher_selection(), None);
        // Commit while closed yields nothing.
        assert_eq!(model.switcher_commit(), None);
    }

    #[test]
    fn switcher_cancel_closes_without_selection() {
        let mut model = ShellModel::new();
        model.apply_window_list(two_windows(), vec![0]);
        assert_eq!(model.switcher_step(true), Some(2));
        model.switcher_cancel();
        assert!(!model.is_switcher_open());
        assert_eq!(model.switcher_selection(), None);
    }

    #[test]
    fn switcher_stays_closed_with_no_windows() {
        let mut model = ShellModel::new();
        assert_eq!(model.switcher_step(true), None);
        assert!(!model.is_switcher_open());
    }

    #[test]
    fn set_overview_open_from_compositor_intent_preserves_state() {
        let mut model = ShellModel::new();
        model.apply_window_list(two_windows(), vec![0]);
        model.set_overview_open(true);
        assert!(model.is_overview_open());
        assert_eq!(model.selected(), Some(1));
        assert_eq!(model.windows().len(), 2);
        model.set_overview_open(false);
        assert!(!model.is_overview_open());
        assert_eq!(model.selected(), Some(1));
    }
}
