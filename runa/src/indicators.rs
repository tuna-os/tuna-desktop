//! The icons of the top bar's system button.

use tuna_extension::protocol::IconTone;

/// Where an icon goes: GNOME's order, which is the order of these.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Place {
    Recording,
    Microphone,
    Camera,
    Network,
    Location,
    Thunderbolt,
    /// Those of extensions, where GNOME puts others than its own.
    Extension,
    NightLight,
    Airplane,
    Caffeine,
    NewWindows,
    FocusedColumn,
    Updates,
    Volume,
    PowerMode,
}

/// One of them, and what it says to those who can't see it.
#[derive(Clone, Debug, PartialEq)]
pub struct Status {
    pub place: Place,
    pub icon: String,
    pub label: String,
    /// Something watches or listens: it has the colour of the privacy indicators.
    pub alert: bool,
    /// How much attention an extension's asks for.
    pub tone: IconTone,
}

impl Status {
    pub fn new(place: Place, icon: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            place,
            icon: icon.into(),
            label: label.into(),
            alert: false,
            tone: IconTone::Normal,
        }
    }

    pub fn private(place: Place, icon: impl Into<String>, label: impl Into<String>) -> Self {
        Self {
            alert: true,
            ..Self::new(place, icon, label)
        }
    }
}

/// All of them in their order.
pub fn arranged(all: impl IntoIterator<Item = Status>) -> Vec<Status> {
    let mut all: Vec<_> = all.into_iter().collect();
    all.sort_by_key(|s| s.place);
    all
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_watches_the_user_comes_first() {
        let all = arranged([
            Status::new(Place::Volume, "v", "Volume"),
            Status::private(Place::Camera, "c", "Camera in use"),
            Status::new(Place::Network, "n", "Wired"),
            Status::private(Place::Recording, "r", "Screen is being recorded"),
        ]);
        let icons: Vec<_> = all.iter().map(|s| s.icon.as_str()).collect();
        assert_eq!(icons, ["r", "c", "n", "v"]);
        assert_eq!(all.iter().filter(|s| s.alert).count(), 2);
    }
    #[test]
    fn a_thunderbolt_device_that_is_looked_at_is_no_alert() {
        let all = arranged([
            Status::new(Place::Network, "n", "Wired"),
            Status::new(Place::Thunderbolt, "t", "Thunderbolt"),
            Status::private(Place::Microphone, "m", "Microphone in use"),
        ]);
        let icons: Vec<_> = all.iter().map(|s| (s.icon.as_str(), s.alert)).collect();
        assert_eq!(icons, [("m", true), ("n", false), ("t", false)]);
    }
}
