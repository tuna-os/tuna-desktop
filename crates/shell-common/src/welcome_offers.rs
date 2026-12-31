//! What the welcome offers: Tuna's tour, where it can run. Online accounts and
//! AI agent setup belong to GNOME Initial Setup, not here (#3057). It draws
//! nothing: `welcome` does.

/// Dialog description.
pub const DESCRIPTION: &str = "Start with the tour, or skip it";

/// One thing the welcome offers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Offer {
    /// Tuna's tour: the desktop, Scrolling and Mosaic.
    Tour,
}

impl Offer {
    pub fn label(self) -> &'static str {
        match self {
            Self::Tour => "Take Tour",
        }
    }
}

/// The offers this session can make.
pub fn session_offers(tour: bool) -> Vec<Offer> {
    tour.then_some(Offer::Tour).into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn welcome_offers_only_the_tour() {
        assert_eq!(session_offers(true), [Offer::Tour]);
        assert_eq!(session_offers(false), []);
    }
}
