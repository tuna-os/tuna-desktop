//! The surface with the name of what the pointer is on in the dash. It fades in and out.

use adw::shell;
use rune::*;

use crate::dash::{self, Named};
use crate::motion::Leaving;

#[derive(Default)]
pub struct Card {
    /// The last name stays while the surface goes away.
    named: Option<Named>,
    shown: bool,
    leaving: Leaving,
    surface: Option<OverlayHandle<Card>>,
}

impl Card {
    pub(crate) fn set(&mut self, named: Option<Named>, tx: &mut Tx) {
        tx.animated();
        self.shown = named.is_some();
        self.leaving.stop();
        if named.is_some() {
            self.named = named;
            return;
        }
        let leaves = match shell::look().still {
            true => 0.0,
            false => shell::time(shell::LABEL_LEAVES),
        };
        self.leaving.start(leaves, tx);
    }
}

/// Has the surface know itself, which it needs to go away.
pub fn start(surface: &OverlayHandle<Card>) {
    let own = surface.clone();
    surface.update(move |c: &mut Card, _| c.surface = Some(own));
}

/// Shows this name, or none.
pub fn show(surface: &OverlayHandle<Card>, named: Option<Named>) {
    let Some(named) = named else {
        return surface.update(|c: &mut Card, tx| match c.shown {
            true => c.set(None, tx),
            false => tx.live_only(),
        });
    };
    let [x, y, width, height] = dash::name_rect(&named);
    surface.set_display(named.on.target.clone());
    surface.resize((width, height));
    surface.set_placement(Some(OverlayPlacement::Rect {
        x,
        y,
        width,
        height,
    }));
    surface.show();
    // The first frame has nothing in it: what is in that doesn't move.
    surface.after_presented(move |c: &mut Card, _, tx| c.set(Some(named), tx));
}

pub fn poll(c: &mut Card, _: f64, tx: &mut Tx) -> bool {
    if c.leaving.done(tx)
        && let Some(surface) = &c.surface
    {
        surface.hide();
    }
    false
}

pub fn view(c: &Card, _: &mut Cx<Card>) -> El {
    let page = el().w_full().h_full();
    match c.named.as_ref().filter(|_| c.shown) {
        Some(named) => page.child(shell::label_fading(dash::name(named).key("name"))),
        None => page,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn opacity(rt: &Runtime<Card>) -> Option<f32> {
        let all = rt.elements().into_iter();
        let mut names = all.filter(|e| e.key.as_deref() == Some("name"));
        names.next().map(|e| e.opacity)
    }

    #[test]
    fn a_name_fades_in_and_out() {
        let mut rt = Runtime::new(Card::default(), view, (400.0, 33.0), Env::new(true, 1.0));
        rt.frame(0.0);
        let named = Named {
            name: "Files".into(),
            on: Default::default(),
            at: [600.0, 700.0],
            edge: ScreenEdge::Bottom,
        };
        rt.update(|c, tx| c.set(Some(named), tx));
        rt.frame(0.0);
        assert!(rt.frame(0.075), "it is there at once");
        // Ease-out-quad is at 75% in the middle.
        let half = opacity(&rt).expect("it is there");
        assert!((0.68..0.82).contains(&half), "{half}");
        rt.frame(0.08);
        assert!(!rt.frame(0.02), "it is drawn after its end");
        rt.update(|c, tx| c.set(None, tx));
        rt.frame(0.0);
        assert!(rt.frame(0.05), "it is gone at once");
        let half = opacity(&rt).expect("it is still there");
        assert!((0.18..0.32).contains(&half), "{half}");
        rt.frame(0.06);
        assert!(!rt.frame(0.02));
    }
}
