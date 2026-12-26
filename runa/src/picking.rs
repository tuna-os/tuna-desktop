//! A popup that a key opens and goes on in, and that ends when the key's modifier is let go: GNOME's
//! `SwitcherPopup`, for the popups whose keys the shell has.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::Duration;

use crate::input::Request;
use crate::input_source_policy::{NO_MODS_TIMEOUT, POPUP_DELAY, primary_modifier, released};
use crate::monitor_switch_rules::step;

/// How long after the popup has the keyboard its modifiers are known.
const MODIFIERS_KNOWN: Duration = Duration::from_millis(30);

/// The popup, while it is up.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Now {
    pub chosen: usize,
    /// It has the keyboard before it is seen, so that a quick press shows nothing.
    pub shown: bool,
    /// Another one each time it comes up.
    pub number: u32,
}

struct Open {
    now: Now,
    count: usize,
    /// The modifier that ends it when it is let go.
    mask: u32,
    focused: bool,
    held: u32,
}

pub struct Picking {
    open: RefCell<Option<Open>>,
    number: Cell<u32>,
    /// Counts what puts off the choice that comes by itself.
    waits: Cell<u32>,
    picked: Box<dyn Fn(usize)>,
    changed: Box<dyn Fn()>,
    own: Weak<Self>,
}

impl Picking {
    pub fn new(picked: impl Fn(usize) + 'static, changed: impl Fn() + 'static) -> Rc<Self> {
        Rc::new_cyclic(|own| Self {
            open: RefCell::default(),
            number: Cell::default(),
            waits: Cell::default(),
            picked: Box::new(picked),
            changed: Box::new(changed),
            own: own.clone(),
        })
    }

    pub fn now(&self) -> Option<Now> {
        self.open.borrow().as_ref().map(|o| o.now)
    }

    /// Comes up with `chosen` of `count` things, for a key with these modifiers.
    pub fn open(&self, count: usize, chosen: usize, mods: u32) {
        if count == 0 {
            return;
        }
        let number = self.number.get().wrapping_add(1);
        self.number.set(number);
        let mask = primary_modifier(mods);
        *self.open.borrow_mut() = Some(Open {
            now: Now {
                chosen,
                shown: false,
                number,
            },
            count,
            mask,
            focused: false,
            held: 0,
        });
        self.after(POPUP_DELAY, move |p| {
            if let Some(o) = &mut *p.open.borrow_mut()
                && o.now.number == number
            {
                o.now.shown = true;
            }
            (p.changed)();
        });
        if mask == 0 {
            self.wait();
        }
        (self.changed)();
    }

    fn after(&self, wait: Duration, f: impl FnOnce(&Self) + 'static) {
        let own = self.own.clone();
        // `timeout_add_local` would use the default context, also in a test that has its own.
        glib::MainContext::ref_thread_default().spawn_local(async move {
            glib::timeout_future(wait).await;
            if let Some(p) = own.upgrade() {
                f(&p);
            }
        });
    }

    /// Without a modifier to let go of, it chooses by itself after a while.
    fn wait(&self) {
        let (count, number) = (self.waits.get().wrapping_add(1), self.number.get());
        self.waits.set(count);
        self.after(NO_MODS_TIMEOUT, move |p| {
            if p.waits.get() == count && p.number.get() == number {
                p.pick();
            }
        });
    }

    /// Goes on, or back, when it is up.
    pub fn step(&self, backward: bool) -> bool {
        let mask = match &mut *self.open.borrow_mut() {
            Some(o) => {
                o.now.chosen = step(o.now.chosen, o.count, backward);
                o.now.shown = true;
                o.mask
            }
            None => return false,
        };
        if mask == 0 {
            self.wait();
        }
        (self.changed)();
        true
    }

    /// Picks when the modifier has been let go, which may have been before the popup had the
    /// keyboard.
    fn check(&self, number: u32) {
        let let_go = self
            .open
            .borrow()
            .as_ref()
            .is_some_and(|o| o.now.number == number && o.focused && released(o.mask, o.held));
        if let_go {
            self.pick();
        }
    }

    fn pick(&self) {
        let open = self.open.borrow_mut().take();
        if let Some(open) = open {
            (self.picked)(open.now.chosen);
            (self.changed)();
        }
    }

    pub fn end(&self) {
        if self.open.borrow_mut().take().is_some() {
            (self.changed)();
        }
    }

    pub fn ask(&self, request: Request) {
        match request {
            Request::Focused(mods) => {
                if let Some(o) = &mut *self.open.borrow_mut() {
                    (o.focused, o.held) = (true, mods);
                }
                let number = self.number.get();
                self.after(MODIFIERS_KNOWN, move |p| p.check(number));
            }
            Request::Held(mods) => {
                let mask = self.open.borrow_mut().as_mut().map(|o| {
                    o.held = mods;
                    o.mask
                });
                match mask {
                    Some(0) => self.wait(),
                    Some(_) => self.check(self.number.get()),
                    None => {}
                }
            }
            Request::Step(backward) => _ = self.step(backward),
            Request::Choose(index) => {
                let there = match &mut *self.open.borrow_mut() {
                    Some(o) if index < o.count => {
                        o.now.chosen = index;
                        true
                    }
                    _ => false,
                };
                if there {
                    self.pick();
                }
            }
            Request::Pick => self.pick(),
            Request::Cancel => self.end(),
            _ => {}
        }
    }
}
