//! What an input method offers in the menu, as the GTK shell's `ibus_property_menu` keeps it: only
//! from the daemon, only for the text field in use, and never while the screen is locked.

use std::cell::{Cell, RefCell};

use tuna_ibus::engines::parse_engine;
use tuna_ibus::ibus_properties::{self as wire, Kind, Properties, Property, Token};

use crate::engine_menu::EngineRows;

const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";

/// An action that was picked while the menu had the keyboard.
struct Waiting {
    engine: Option<String>,
    /// What had the keyboard then, which wasn't the field that is written in.
    context: Option<String>,
    label: String,
    sends: (String, u32),
    /// Tells it from the one before.
    turn: u64,
}

/// What to do about a row that was picked.
#[derive(Debug, PartialEq, Eq)]
pub enum Picked {
    /// Tell the engine.
    Tell(Vec<(String, u32)>),
    /// Tell it what [`Engine::due`] says then, or at last [`Engine::overdue`] with this.
    Wait(u64),
}

#[derive(Default)]
pub struct Engine {
    known: RefCell<Properties>,
    /// The panel's name is ours. Without it nothing is told to us, and nothing is ours to ask.
    pub owned: Cell<bool>,
    pub locked: Cell<bool>,
    /// The last question about the daemon's state. What it tells by itself is newer.
    question: Cell<u64>,
    waiting: RefCell<Option<Waiting>>,
    turn: Cell<u64>,
}

fn find<'a>(items: &'a [Property], key: &str) -> Option<&'a Property> {
    let within = |p: &'a Property| find(&p.children, key);
    items
        .iter()
        .find(|p| p.key == key)
        .or_else(|| items.iter().find_map(within))
}

impl Engine {
    /// The rows to show.
    pub fn rows(&self) -> EngineRows {
        match self.owned.get() && !self.locked.get() {
            true => EngineRows::of(&self.known.borrow()),
            false => EngineRows::default(),
        }
    }

    pub fn forget(&self) {
        self.waiting.take();
        self.known.borrow_mut().reset();
        self.ask();
    }

    /// Starts a question. The answers to those before it are none any more.
    pub fn ask(&self) -> u64 {
        self.question.set(self.question.get().wrapping_add(1));
        self.question.get()
    }

    /// One call of the daemon to the panel, which has been seen to be the daemon's.
    pub fn told(&self, method: &str, args: &glib::Variant) -> Result<bool, &'static str> {
        let mut known = self.known.borrow_mut();
        let locked = self.locked.get();
        let path = || {
            let path = args.try_child_value(0).ok_or(INVALID)?;
            let path = path.str().filter(|s| s.len() <= wire::MAX_TEXT);
            path.map(str::to_owned).ok_or(INVALID)
        };
        match method {
            "RegisterProperties" => {
                let items = args.try_child_value(0).map(|v| wire::parse_list(&v));
                let Some(Ok(items)) = items else {
                    known.register(Vec::new());
                    return Err(INVALID);
                };
                known.register(if locked { Vec::new() } else { items });
            }
            "UpdateProperty" => {
                let item = args.try_child_value(0).map(|v| wire::parse_property(&v));
                let Some(Ok(item)) = item else {
                    known.register(Vec::new());
                    return Err(INVALID);
                };
                if !locked {
                    known.update(item);
                }
            }
            "FocusIn" => {
                known.focus_in(path()?);
            }
            "FocusOut" | "DestroyContext" => known.focus_out(&path()?),
            _ => return Ok(false),
        }
        Ok(true)
    }

    /// Another engine is in use.
    pub fn changed(&self, name: String) {
        self.ask();
        let name = Some(name).filter(|n| !n.is_empty() && n.len() <= wire::MAX_TEXT);
        self.waiting.borrow_mut().take_if(|w| w.engine != name);
        self.known.borrow_mut().engine(name);
    }

    /// The daemon's answer to which engine is in use.
    pub fn is(&self, question: u64, engine: &glib::Variant) -> bool {
        let engine = engine.child_value(0).as_variant();
        let engine = engine.and_then(|v| parse_engine(&v));
        let current = question == self.question.get() && !self.locked.get();
        let Some(engine) = engine.filter(|_| current) else {
            return false;
        };
        self.known.borrow_mut().initial_engine(engine.name);
        true
    }

    /// The daemon's answer to which text field is in use. One it told of itself is newer.
    pub fn is_in(&self, question: u64, context: &glib::Variant) {
        let context = context.child_value(0).as_variant();
        let context = context.filter(|v| v.is_type(glib::VariantTy::OBJECT_PATH));
        let path = context.as_ref().and_then(|v| v.str());
        let current = question == self.question.get() && !self.locked.get();
        let mut known = self.known.borrow_mut();
        if let Some(path) = path.filter(|p| current && p.len() <= wire::MAX_TEXT)
            && known.context.is_none()
        {
            known.focus_in(path.into());
        }
    }

    /// A row was picked. An action, such as to start dictating, is about the text field, and an input
    /// method ends what it does when that loses the keyboard. The menu has it until it is closed, so
    /// the action waits for the field.
    pub fn pick(&self, token: &Token) -> Picked {
        if !self.owned.get() || self.locked.get() {
            return Picked::Tell(Vec::new());
        }
        let mut known = self.known.borrow_mut();
        let sends = known.activate(token);
        let action = find(&known.items, &token.key).filter(|p| p.kind == Kind::Action);
        let (Some(action), Some(sent)) = (action, sends.first()) else {
            return Picked::Tell(sends);
        };
        self.turn.set(self.turn.get() + 1);
        self.waiting.replace(Some(Waiting {
            engine: known.engine.clone(),
            context: known.context.clone(),
            label: action.label.clone(),
            sends: sent.clone(),
            turn: self.turn.get(),
        }));
        Picked::Wait(self.turn.get())
    }

    /// The action that waited, once the input method has said what it offers for another field.
    pub fn due(&self) -> Option<(String, u32)> {
        let known = self.known.borrow();
        let there = !known.items.is_empty() && known.context.is_some();
        let waiting = self
            .waiting
            .borrow_mut()
            .take_if(|w| there && w.context != known.context)?;
        self.still(&known, waiting)
    }

    /// The action, if it still waits: no field got the keyboard.
    pub fn overdue(&self, turn: u64) -> Option<(String, u32)> {
        let waiting = self.waiting.borrow_mut().take_if(|w| w.turn == turn)?;
        self.still(&self.known.borrow(), waiting)
    }

    /// Nothing, when the row would do something else by now, or nothing.
    fn still(&self, known: &Properties, waiting: Waiting) -> Option<(String, u32)> {
        let can = self.owned.get() && !self.locked.get() && known.engine == waiting.engine;
        let same = match find(&known.items, &waiting.sends.0) {
            Some(p) => p.visible && p.sensitive && p.label == waiting.label,
            None => known.items.is_empty(),
        };
        (can && same).then_some(waiting.sends)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glib::prelude::*;
    use tuna_ibus::ibus_properties::list_variant;

    fn item(key: &str) -> Property {
        Property {
            key: key.into(),
            kind: Kind::Toggle,
            label: key.into(),
            symbol: None,
            tooltip: String::new(),
            sensitive: true,
            visible: true,
            state: 0,
            children: Vec::new(),
        }
    }

    fn list(keys: &[&str]) -> glib::Variant {
        let items: Vec<_> = keys.iter().map(|k| item(k)).collect();
        glib::Variant::tuple_from_iter([list_variant(&items)])
    }

    fn engine() -> Engine {
        let engine = Engine::default();
        engine.owned.set(true);
        engine.changed("pinyin".into());
        engine
            .told("FocusIn", &("/context/1",).to_variant())
            .unwrap();
        engine.told("RegisterProperties", &list(&["mode"])).unwrap();
        engine
    }

    fn token(engine: &Engine, key: &str) -> Token {
        engine.known.borrow().token(key)
    }

    #[test]
    fn a_picked_row_is_told_to_the_engine_once() {
        let engine = engine();
        assert!(!engine.rows().is_empty());
        let mode = token(&engine, "mode");
        assert_eq!(engine.pick(&mode), Picked::Tell(vec![("mode".into(), 1)]));
        // Rows from before another engine or field do nothing.
        engine
            .told("FocusIn", &("/context/2",).to_variant())
            .unwrap();
        assert_eq!(engine.pick(&mode), Picked::Tell(vec![]));
        assert!(engine.rows().is_empty());
    }

    fn offers(engine: &Engine, field: &str, label: &str) {
        let start = Property {
            kind: Kind::Action,
            label: label.into(),
            ..item("start")
        };
        let all = glib::Variant::tuple_from_iter([list_variant(&[start])]);
        engine.told("FocusIn", &(field,).to_variant()).unwrap();
        engine.told("RegisterProperties", &all).unwrap();
    }

    /// While the menu is open, the daemon has a field of its own.
    fn picked() -> (Engine, u64) {
        let engine = engine();
        offers(&engine, "/menu", "Start");
        let Picked::Wait(turn) = engine.pick(&token(&engine, "start")) else {
            panic!("an action waits");
        };
        assert_eq!(engine.due(), None);
        (engine, turn)
    }

    #[test]
    fn an_action_waits_for_the_field() {
        let start = Some(("start".to_owned(), 0));
        let (engine, turn) = picked();
        engine
            .told("FocusIn", &("/context/1",).to_variant())
            .unwrap();
        assert_eq!(engine.due(), None, "it hasn't been told of the field yet");
        offers(&engine, "/context/1", "Start");
        assert_eq!(engine.due(), start);
        assert_eq!((engine.due(), engine.overdue(turn)), (None, None));
        // There is no field.
        let (engine, turn) = picked();
        assert_eq!(engine.overdue(turn + 1), None);
        assert_eq!(engine.overdue(turn), start);
        assert_eq!(engine.overdue(turn), None);
    }

    #[test]
    fn an_action_that_means_something_else_by_then_is_dropped() {
        let (engine, turn) = picked();
        offers(&engine, "/context/1", "Stop");
        assert_eq!((engine.due(), engine.overdue(turn)), (None, None));
        let (engine, turn) = picked();
        engine.changed("anthy".into());
        assert_eq!(engine.overdue(turn), None);
        let (engine, turn) = picked();
        engine.locked.set(true);
        assert_eq!(engine.overdue(turn), None);
        let (engine, turn) = picked();
        engine.forget();
        assert_eq!(engine.overdue(turn), None);
    }

    #[test]
    fn nothing_is_shown_or_told_while_locked_or_without_the_name() {
        for (owned, locked) in [(false, false), (true, true)] {
            let engine = engine();
            engine.owned.set(owned);
            engine.locked.set(locked);
            assert!(engine.rows().is_empty());
            assert_eq!(engine.pick(&token(&engine, "mode")), Picked::Tell(vec![]));
        }
        let engine = engine();
        engine.locked.set(true);
        engine
            .told("RegisterProperties", &list(&["secret"]))
            .unwrap();
        engine.locked.set(false);
        assert!(engine.rows().is_empty(), "it was told while locked");
    }

    #[test]
    fn what_isnt_a_list_of_properties_clears_it() {
        for method in ["RegisterProperties", "UpdateProperty"] {
            let engine = engine();
            assert_eq!(engine.told(method, &(1,).to_variant()), Err(INVALID));
            assert_eq!(engine.told(method, &().to_variant()), Err(INVALID));
            assert!(engine.rows().is_empty());
        }
        assert_eq!(engine().told("FocusIn", &(1,).to_variant()), Err(INVALID));
        assert_eq!(engine().told("StartSetup", &().to_variant()), Ok(false));
    }

    #[test]
    fn an_answer_that_came_too_late_is_none() {
        let engine = Engine::default();
        let question = engine.ask();
        engine.changed("anthy".into());
        assert!(!engine.is(question, &(0u32.to_variant(),).to_variant()));
        let path = glib::variant::ObjectPath::try_from("/late").unwrap();
        engine.is_in(question, &(path.to_variant(),).to_variant());
        assert_eq!(engine.known.borrow().context, None);
    }
}
