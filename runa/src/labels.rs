//! The numbers Settings puts in a corner of every monitor, to tell them apart.

use std::cell::Cell;
use std::sync::Arc;

use adw::shell;
use rune::*;
use tuna_shell_control::OSD_NAMESPACE;

use crate::session::Session;

/// How many monitors can have one.
const MONITORS: usize = 8;
const SIZE: (f32, f32) = (400.0, 160.0);

pub struct Label {
    text: String,
}

pub fn view(l: &Label, cx: &mut Cx<Label>) -> El {
    shell::focus_ring(cx);
    if l.text.is_empty() {
        return el();
    }
    row()
        .w_full()
        .items_start()
        .child(shell::monitor_label(&l.text))
}

pub struct Labels {
    surfaces: Vec<OverlayHandle<Label>>,
    /// How many of them are in use.
    used: Cell<usize>,
}

impl Labels {
    pub fn new(app: &mut App<()>) -> Self {
        let label = |_| {
            let spec = OverlaySpec::new(OSD_NAMESPACE, SIZE, view)
                .edge(ScreenEdge::Top)
                .margin(0.0)
                .interactive(false)
                .wayland_layer(WaylandLayer::Overlay)
                .exclusive_zone(ExclusiveZone::Ignore);
            let text = String::new();
            app.overlay(spec, Label { text })
        };
        Self {
            surfaces: (0..MONITORS).map(label).collect(),
            used: Cell::new(0),
        }
    }

    /// Follows the session, after every change and whenever monitors come and go.
    pub fn set(&self, s: &Arc<Session>) {
        let labels = s.labels.iter().filter(|_| !s.locked);
        let labels = labels.map(|(c, l)| (c.clone(), l.clone()));
        let mut used = 0;
        for (surface, (connector, text)) in self.surfaces.iter().zip(labels) {
            used += 1;
            let own = surface.clone();
            // On the thread that knows the displays.
            surface.update(move |l: &mut Label, _| {
                let at = displays()
                    .into_iter()
                    .find(|d| d.name.as_ref() == Some(&connector));
                l.text = text;
                // A monitor that isn't there gets none, as in GNOME.
                let Some(id) = at.and_then(|d| d.id) else {
                    return own.hide();
                };
                own.set_display(DisplayTarget::Id(id));
                own.set_placement(Some(OverlayPlacement::Rect {
                    x: 0.0,
                    y: 0.0,
                    width: SIZE.0,
                    height: SIZE.1,
                }));
                own.show();
            });
        }
        let before = self.used.replace(used).max(used);
        self.surfaces[used..before]
            .iter()
            .for_each(OverlayHandle::hide);
    }
}

#[cfg(test)]
pub fn label(text: &str) -> Label {
    Label { text: text.into() }
}
