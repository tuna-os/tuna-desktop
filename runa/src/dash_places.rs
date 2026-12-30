//! The apps that come into the dash and leave it: GNOME makes room for the one and closes the gap
//! of the other while they grow and shrink.

use adw::shell;
use rune::Tx;

use crate::motion::Leaving;

#[derive(Default)]
pub struct Places {
    /// The apps in the dash.
    now: Vec<String>,
    /// Those that are drawn without their room for one frame, to have it after that.
    coming: Vec<String>,
    /// Those that are still seen, and the one of `now` that each is in front of.
    going: Vec<(usize, String)>,
    moving: Leaving,
    /// It has been filled once.
    begun: bool,
}

impl Places {
    /// Takes the apps that are in it now. They move when it is `seen`. True when some come, and
    /// [`come`](Self::come) has to be called after a frame.
    pub fn follow(&mut self, now: Vec<String>, seen: bool, tx: &mut Tx) -> bool {
        let seen = std::mem::replace(&mut self.begun, true) && seen;
        if now == self.now {
            return false;
        }
        let old = std::mem::replace(&mut self.now, now);
        if !seen || shell::look().still {
            self.rest();
            return false;
        }
        let new = self.now.iter().filter(|app| !old.contains(app)).cloned();
        self.coming.retain(|app| self.now.contains(app));
        self.coming.extend(new);
        let before = std::mem::take(&mut self.going);
        for at in 0..=old.len() {
            let still = before.iter().filter(|(b, _)| *b == at).map(|(_, app)| app);
            for app in still.chain(old.get(at)) {
                if !self.now.contains(app) {
                    let next = old[at..]
                        .iter()
                        .find_map(|o| self.now.iter().position(|n| n == o));
                    let next = next.unwrap_or(self.now.len());
                    self.going.push((next, app.clone()));
                }
            }
        }
        if self.coming.is_empty() && self.going.is_empty() {
            return false;
        }
        self.start(tx);
        !self.coming.is_empty()
    }

    fn start(&mut self, tx: &mut Tx) {
        tx.animated();
        self.moving.start(shell::time(shell::DASH_ITEM_MOVES), tx);
    }

    /// Those that come have been drawn once.
    pub fn come(&mut self, tx: &mut Tx) {
        if !self.coming.is_empty() {
            self.coming.clear();
            self.start(tx);
        }
    }

    fn rest(&mut self) {
        self.coming.clear();
        self.going.clear();
        self.moving.stop();
    }

    /// True once, when all have arrived and those that left need no room any more.
    pub fn done(&mut self, tx: &mut Tx) -> bool {
        let done = self.moving.done(tx);
        if done {
            self.rest();
        }
        done
    }

    pub fn moving(&self) -> bool {
        self.moving.under_way()
    }

    /// Whether an app that is in it has its room.
    pub fn there(&self, app: &str) -> bool {
        !self.coming.iter().any(|c| c == app)
    }

    /// Those that go away in front of the app that is number `at`.
    pub fn going(&self, at: usize) -> impl Iterator<Item = &str> {
        let here = self.going.iter().filter(move |(before, _)| *before == at);
        here.map(|(_, app)| app.as_str())
    }

    /// How many more than those in it are seen.
    pub fn more(&self) -> usize {
        self.going.len()
    }
}

/// The room for an app that is dragged over the dash. It grows and shrinks, but one that moves to
/// another place is there at once, as in GNOME.
#[derive(Default)]
pub struct Room {
    /// The place that it was at last: it is seen there until it has shrunk.
    last: Option<usize>,
    /// It has just changed places.
    jumped: Option<[usize; 2]>,
    closing: Leaving,
}

impl Room {
    /// It was at `old` and is at `new` now.
    pub fn follow(&mut self, old: Option<usize>, new: Option<usize>, tx: &mut Tx) {
        if old == new {
            return;
        }
        self.jumped = old.zip(new).map(|(old, new)| [old, new]);
        match (old, new) {
            (_, Some(new)) => {
                self.last = Some(new);
                self.closing.stop();
            }
            (Some(_), None) if moves() => {
                tx.animated();
                self.closing.start(shell::time(shell::DASH_ITEM_MOVES), tx);
            }
            _ => self.last = None,
        }
    }

    /// Where it is seen while it goes.
    pub fn closing(&self) -> Option<usize> {
        self.last.filter(|_| self.closing.under_way())
    }

    /// Whether its width at this place changes without a motion.
    pub fn jumps(&self, at: usize) -> bool {
        !moves() || self.jumped.is_some_and(|places| places.contains(&at))
    }

    /// True once, when it has gone.
    pub fn done(&mut self, tx: &mut Tx) -> bool {
        let done = self.closing.done(tx);
        if done {
            self.last = None;
        }
        done
    }
}

fn moves() -> bool {
    let look = shell::look();
    !look.still && !look.fades_only
}

#[cfg(test)]
mod tests {
    use rune::{Env, Runtime, el};

    use super::*;

    type Dash = Runtime<Places>;

    fn dash(apps: &str) -> Dash {
        let view = |_: &Places, _: &mut rune::Cx<Places>| el();
        let mut rt = Runtime::new(Places::default(), view, (9.0, 9.0), Env::new(true, 1.0));
        rt.update(|p, tx| assert!(!p.follow(all(apps), false, tx)));
        rt
    }

    fn all(apps: &str) -> Vec<String> {
        apps.chars().map(String::from).collect()
    }

    /// What is seen, with those that go in capitals and those that come in brackets.
    fn seen(p: &Places) -> String {
        let mut out = String::new();
        for at in 0..=p.now.len() {
            out.extend(p.going(at).map(str::to_uppercase));
            out.extend(p.now.get(at).map(|app| match p.there(app) {
                true => app.clone(),
                false => format!("({app})"),
            }));
        }
        out
    }

    #[test]
    fn those_that_go_keep_their_place_for_a_while() {
        let mut rt = dash("abcd");
        rt.update(|p, tx| {
            assert!(!p.follow(all("acd"), true, tx));
            assert_eq!((seen(p).as_str(), p.more()), ("aBcd", 1));
            // Another one, and one after it, while that is under way.
            p.follow(all("ae"), true, tx);
            assert_eq!(seen(p), "a(e)BCD");
            p.come(tx);
            assert_eq!(seen(p), "aeBCD");
            // One is back.
            assert!(p.follow(all("abe"), true, tx));
            assert_eq!(seen(p), "a(b)eCD");
            assert!(p.moving() && !p.done(tx));
        });
    }

    #[test]
    fn nothing_moves_that_nobody_sees() {
        let mut rt = dash("ab");
        rt.update(|p, tx| {
            assert!(!p.follow(all("bc"), false, tx));
            assert_eq!((seen(p).as_str(), p.moving()), ("bc", false));
            // The same apps in another order just change places.
            assert!(!p.follow(all("cb"), true, tx) && !p.moving());
        });
    }
}
