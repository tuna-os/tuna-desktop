//! What an input method offers in the menu, as the GTK shell's `ibus_property_menu` keeps it: only
//! from the daemon, only for the text field in use, and never while the screen is locked.

use std::cell::{Cell, RefCell};

use tuna_ibus::engines::parse_engine;
use tuna_ibus::ibus_properties::{self as wire, Properties, Token};

use crate::engine_menu::EngineRows;

const INVALID: &str = "org.freedesktop.DBus.Error.InvalidArgs";

#[derive(Default)]
pub struct Engine {
    known: RefCell<Properties>,
    /// The panel's name is ours. Without it nothing is told to us, and nothing is ours to ask.
    pub owned: Cell<bool>,
    pub locked: Cell<bool>,
    /// The last question about the daemon's state. What it tells by itself is newer.
    question: Cell<u64>,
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

    /// What to tell the engine about a row that was picked.
    pub fn pick(&self, token: &Token) -> Vec<(String, u32)> {
        if !self.owned.get() || self.locked.get() {
            return Vec::new();
        }
        self.known.borrow_mut().activate(token)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use glib::prelude::*;
    use tuna_ibus::ibus_properties::{Kind, Property, list_variant};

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
        assert_eq!(engine.pick(&mode), [("mode".to_owned(), 1)]);
        // Rows from before another engine or field do nothing.
        engine
            .told("FocusIn", &("/context/2",).to_variant())
            .unwrap();
        assert_eq!(engine.pick(&mode), []);
        assert!(engine.rows().is_empty());
    }

    #[test]
    fn nothing_is_shown_or_told_while_locked_or_without_the_name() {
        for (owned, locked) in [(false, false), (true, true)] {
            let engine = engine();
            engine.owned.set(owned);
            engine.locked.set(locked);
            assert!(engine.rows().is_empty());
            assert_eq!(engine.pick(&token(&engine, "mode")), []);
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
