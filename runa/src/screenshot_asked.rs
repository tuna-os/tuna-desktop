//! What an app's interactive screenshot request does to Runa's screenshot tool, as
//! `ScreenshotUi::open_for_request` does in the GTK shell. Every request gets one answer: the
//! saved file, or nothing when the tool closes, locks or fails without one.

use crate::capture::{Shot, Tool};
use crate::screenshot_portal::{Done, Requests, Waiting};

/// A request came in. True when the tool has to be opened for it; a tool that is already open or
/// opening answers it too.
pub fn request(asked: &Requests, tool: &mut Tool, locked: bool, done: Done) -> bool {
    if locked {
        done(None);
        return false;
    }
    asked.add(done);
    if tool.open.is_some() {
        pictures_only(tool);
        return false;
    }
    true
}

/// The screen was frozen, or could not be.
pub fn opened(asked: &Requests, tool: &mut Tool) {
    if !asked.pending() {
        return;
    }
    match tool.open {
        Some(_) => pictures_only(tool),
        None => asked.take().finish(None),
    }
}

/// An app asked for a picture: the tool has no video switch for as long as it is open.
fn pictures_only(tool: &mut Tool) {
    (tool.records, tool.record) = (false, false);
}

/// The session is locked, which closes the tool.
pub fn locked(asked: &Requests) {
    asked.take().finish(None);
}

/// What is left to do with what the tool said.
pub enum Then {
    Nothing,
    Record,
    /// Take the picture, and tell these its file.
    Take(Waiting),
}

/// The open tool said `shot`, and closes on it. Whoever gets no picture from it is told so here.
pub fn chosen(asked: &Requests, shot: &Shot, locked: bool) -> Then {
    let app_waits = asked.pending();
    let waiting = asked.take();
    match shot {
        _ if locked => Then::Nothing,
        Shot::Close => Then::Nothing,
        // Sent before the tool heard that an app wants a picture.
        Shot::Record(..) if app_waits => Then::Nothing,
        Shot::Record(..) => Then::Record,
        _ => Then::Take(waiting),
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;
    use std::path::PathBuf;
    use std::rc::Rc;

    use super::*;
    use crate::capture::Frozen;
    use crate::session::Same;

    type Answers = Rc<RefCell<Vec<Option<PathBuf>>>>;

    fn done(answers: &Answers) -> Done {
        let answers = answers.clone();
        Box::new(move |file| answers.borrow_mut().push(file))
    }

    fn open_tool() -> Tool {
        let frozen = Frozen {
            screens: Vec::new(),
            windows: Vec::new(),
        };
        Tool {
            open: Some(Same::new(frozen)),
            records: true,
            record: true,
            ..Tool::default()
        }
    }

    /// A request waiting on an open tool.
    fn waiting() -> (Requests, Answers) {
        let (asked, answers) = (Requests::default(), Answers::default());
        assert!(!request(&asked, &mut open_tool(), false, done(&answers)));
        assert!(answers.borrow().is_empty());
        (asked, answers)
    }

    #[test]
    fn a_locked_session_opens_nothing_and_answers() {
        let (asked, answers) = (Requests::default(), Answers::default());
        assert!(!request(&asked, &mut Tool::default(), true, done(&answers)));
        assert_eq!(*answers.borrow(), [None]);
        assert!(!asked.pending());
    }

    #[test]
    fn an_opening_for_an_app_is_for_pictures_only() {
        let (asked, answers) = (Requests::default(), Answers::default());
        assert!(request(&asked, &mut Tool::default(), false, done(&answers)));
        let mut tool = open_tool();
        opened(&asked, &mut tool);
        assert_eq!((tool.records, tool.record), (false, false));
        assert!(answers.borrow().is_empty());
    }

    #[test]
    fn an_open_recording_tool_loses_its_switch_and_answers_everyone_once() {
        let (asked, answers) = waiting();
        let mut tool = open_tool();
        assert!(!request(&asked, &mut tool, false, done(&answers)));
        assert_eq!((tool.records, tool.record), (false, false));
        let Then::Take(taken) = chosen(&asked, &Shot::Screen(0, false), false) else {
            panic!("no picture is taken");
        };
        // The tool closing afterwards must not answer them again.
        locked(&asked);
        assert!(answers.borrow().is_empty());
        let file = Some(PathBuf::from("/p/a.png"));
        taken.finish(file.clone());
        assert_eq!(*answers.borrow(), [file.clone(), file]);
    }

    /// Lockdown: the picture is taken, for the clipboard, but there is no file to tell of.
    #[test]
    fn a_picture_that_was_not_saved_answers_nothing() {
        let (asked, answers) = waiting();
        let Then::Take(taken) = chosen(&asked, &Shot::Screen(0, false), false) else {
            panic!("no picture is taken");
        };
        taken.finish(None);
        assert_eq!(*answers.borrow(), [None]);
    }

    #[test]
    fn a_capture_that_fails_answers_nothing() {
        let (asked, answers) = waiting();
        drop(chosen(&asked, &Shot::Screen(0, false), false));
        assert_eq!(*answers.borrow(), [None]);
    }

    #[test]
    fn closing_locking_and_a_failed_freeze_answer_nothing() {
        let (asked, answers) = waiting();
        assert!(matches!(chosen(&asked, &Shot::Close, false), Then::Nothing));
        assert_eq!(*answers.borrow(), [None]);

        let (asked, answers) = waiting();
        locked(&asked);
        assert_eq!(*answers.borrow(), [None]);

        let (asked, answers) = waiting();
        let shot = Shot::Screen(0, false);
        assert!(matches!(chosen(&asked, &shot, true), Then::Nothing));
        assert_eq!(*answers.borrow(), [None]);

        let (asked, answers) = waiting();
        opened(&asked, &mut Tool::default());
        assert_eq!(*answers.borrow(), [None]);
    }

    #[test]
    fn a_request_never_turns_into_a_recording() {
        let record = Shot::Record((0, 0, 10, 10), false, false, false);
        let (asked, answers) = waiting();
        assert!(matches!(chosen(&asked, &record, false), Then::Nothing));
        assert_eq!(*answers.borrow(), [None]);
        // Without a request the user records as before.
        assert!(matches!(chosen(&asked, &record, false), Then::Record));
    }
}
