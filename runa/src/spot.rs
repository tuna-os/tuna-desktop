//! On which monitor something is. Most of the shell is on the primary one, where the compositor
//! puts what names none; a dock and what belongs to it can be on another.

use rune::{Display, DisplayTarget};

/// A monitor that surfaces can be put on.
#[derive(Clone, Debug, PartialEq)]
pub struct Screen {
    pub name: String,
    pub target: DisplayTarget,
    /// Its corner among all monitors.
    pub at: [f32; 2],
}

/// Those that Rune knows. It can hear of one later than the compositor says that it is there.
pub fn screens(all: &[Display]) -> Vec<Screen> {
    let screen = |d: &Display| {
        let [x, y, ..] = d.native_bounds();
        Some(Screen {
            name: d.name.clone()?,
            target: DisplayTarget::Id(d.id.clone()?),
            at: [x as f32, y as f32],
        })
    };
    all.iter().filter_map(screen).collect()
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Spot {
    /// Its connector, where that matters.
    pub output: Option<String>,
    pub target: DisplayTarget,
    /// Its corner, seen from that of the primary one.
    pub at: [f32; 2],
    pub size: (f32, f32),
    /// The top bar is on another one.
    pub bare: bool,
}

impl Spot {
    pub fn primary(size: (f32, f32)) -> Self {
        Self {
            size,
            ..Self::default()
        }
    }

    /// How much of its top the bar takes.
    pub fn top(&self) -> f32 {
        match self.bare {
            true => 0.0,
            false => crate::panel::panel_height(),
        }
    }

    /// A point of the primary monitor as this one has it, if it is on this one.
    pub fn here(&self, [x, y]: [f32; 2]) -> Option<[f32; 2]> {
        let (x, y) = (x - self.at[0], y - self.at[1]);
        let on = (0.0..=self.size.0).contains(&x) && (0.0..=self.size.1).contains(&y);
        on.then_some([x, y])
    }

    /// The other way round.
    pub fn out(&self, [x, y]: [f32; 2]) -> [f32; 2] {
        [x + self.at[0], y + self.at[1]]
    }
}
