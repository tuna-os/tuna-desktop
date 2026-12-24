//! Who is redrawing: with `TUNA_REDRAW_STATS=1`, commits per client surface
//! and frames queued, logged at most every ten seconds.
//!
//! No timer drives the report. It goes out with the first commit or frame
//! after the window ends, so measuring never wakes an idle compositor.

use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::wayland::compositor::{get_parent, with_states};
use smithay::wayland::shell::xdg::XdgToplevelSurfaceData;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

const WINDOW: Duration = Duration::from_secs(10);
/// Names come from clients, so both their number and length are bounded.
const NAMES: usize = 64;
const NAME_CHARS: usize = 64;

static ENABLED: LazyLock<bool> =
    LazyLock::new(|| std::env::var_os("TUNA_REDRAW_STATS").is_some_and(|v| v == "1"));

thread_local! {
    static STATS: RefCell<Stats> = RefCell::new(Stats::default());
}

#[derive(Default)]
struct Stats {
    since: Option<Instant>,
    frames: u64,
    commits: BTreeMap<String, u64>,
}

impl Stats {
    fn commit(&mut self, name: &str) {
        let mut name: String = name
            .chars()
            .map(|c| {
                if c.is_control() || c.is_whitespace() {
                    '_'
                } else {
                    c
                }
            })
            .take(NAME_CHARS)
            .collect();
        if !self.commits.contains_key(&name) && self.commits.len() >= NAMES {
            name = "(others)".into();
        }
        *self.commits.entry(name).or_default() += 1;
    }

    /// The report for the window that ended at `now`, busiest first.
    fn report(&mut self, now: Instant) -> Option<String> {
        let since = *self.since.get_or_insert(now);
        let length = now.saturating_duration_since(since);
        if length < WINDOW {
            return None;
        }
        let mut commits: Vec<_> = std::mem::take(&mut self.commits).into_iter().collect();
        commits.sort_by(|a, b| b.1.cmp(&a.1).then_with(|| a.0.cmp(&b.0)));
        let mut line = format!(
            "tuna-redraw-stats: seconds={:.1} frames={}",
            length.as_secs_f64(),
            std::mem::take(&mut self.frames),
        );
        for (name, count) in commits {
            line.push_str(&format!(" {name}={count}"));
        }
        self.since = Some(now);
        Some(line)
    }
}

/// The layer namespace or app id of the surface's root.
fn name_of(layers: &[crate::layer::PanelSurface], surface: &WlSurface) -> String {
    let mut root = surface.clone();
    while let Some(parent) = get_parent(&root) {
        root = parent;
    }
    if let Some(layer) = layers.iter().find(|layer| layer.surface == root) {
        return format!("layer:{}", layer.namespace);
    }
    with_states(&root, |states| {
        states
            .data_map
            .get::<XdgToplevelSurfaceData>()
            .and_then(|data| data.lock().ok()?.app_id.clone())
    })
    // Cursors, popups, X11 windows and windows with no app id.
    .unwrap_or_else(|| "(unnamed)".into())
}

fn record(change: impl FnOnce(&mut Stats)) {
    STATS.with_borrow_mut(|stats| {
        let now = Instant::now();
        // Report first: this event belongs to the next window.
        if let Some(line) = stats.report(now) {
            eprintln!("{line}");
        }
        change(stats);
    });
}

pub(crate) fn commit(layers: &[crate::layer::PanelSurface], surface: &WlSurface) {
    if *ENABLED {
        let name = name_of(layers, surface);
        record(|stats| stats.commit(&name));
    }
}

pub(crate) fn frame() {
    if *ENABLED {
        record(|stats| stats.frames += 1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reports_once_per_window_busiest_first() {
        let start = Instant::now();
        let mut stats = Stats::default();
        assert_eq!(stats.report(start), None);
        stats.frames = 3;
        stats.commit("quiet");
        stats.commit("busy app");
        stats.commit("busy app");
        assert_eq!(stats.report(start + Duration::from_secs(9)), None);
        assert_eq!(
            stats.report(start + WINDOW).as_deref(),
            Some("tuna-redraw-stats: seconds=10.0 frames=3 busy_app=2 quiet=1")
        );
        assert_eq!(
            stats.report(start + WINDOW * 2).as_deref(),
            Some("tuna-redraw-stats: seconds=10.0 frames=0")
        );
    }

    #[test]
    fn client_names_are_bounded() {
        let mut stats = Stats::default();
        for index in 0..NAMES + 5 {
            stats.commit(&format!("{index}{}", "x".repeat(200)));
        }
        assert_eq!(stats.commits.len(), NAMES + 1);
        assert_eq!(stats.commits["(others)"], 5);
        assert!(stats
            .commits
            .keys()
            .all(|name| name.chars().count() <= NAME_CHARS));
    }
}
