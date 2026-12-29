//! Runa's recording of the screen: the GTK shell's recorder ([`crate::screencast_recorder`]) with
//! what Runa needs to draw its button and to end it.
//!
//! The button is in the top bar from before the first picture until the file is finished. It is
//! drawn from [`Recording::seconds`], which asks the recorder itself, and the recorder only starts
//! when the bar says that the button is on the screen ([`Recording::shown`]).

use std::cell::{Cell, RefCell};
use std::path::PathBuf;
use std::rc::Rc;
use std::time::{Duration, Instant};

use crate::screencast_recorder::{self, Notify, Recorder, TEMPLATE};
use crate::screenshot_screens::recording_area;
use crate::screenshot_selection::Rect;
use crate::words::later;

/// The tool goes away before the first picture.
const TOOL_GONE: Duration = Duration::from_millis(150);

/// How long the button may take to be on the screen. Then nothing is recorded.
const BUTTON_SHOWN: Duration = Duration::from_secs(2);

/// What to record: x, y, width and height on the desktop.
pub type Area = (i32, i32, i32, i32);

/// A recording that waits for its button.
struct Waiting {
    area: Area,
    pointer: bool,
    allowed: Box<dyn FnOnce() -> bool>,
    number: u32,
}

pub struct Recording {
    recorder: Rc<Recorder>,
    waiting: Rc<RefCell<Option<Waiting>>>,
    /// The timer of what was asked for while the tool is still on the screen.
    asking: Rc<RefCell<Option<glib::SourceId>>>,
    asked: Rc<Cell<u32>>,
    notify: Notify,
    changed: Rc<dyn Fn()>,
    since: Rc<Cell<Option<Instant>>>,
    last_path: Rc<RefCell<Option<PathBuf>>>,
}

impl Recording {
    /// `changed` is called when a recording begins, on every second of it, and when it is over;
    /// `finished` receives the recorded file's path once the file has been written.
    pub fn new(
        notify: Notify,
        changed: impl Fn() + Clone + 'static,
        finished: impl Fn(PathBuf) + 'static,
    ) -> Self {
        let recorder = Recorder::new(notify.clone());
        // Counts up with each recording, so that the clock of an earlier one stops.
        let (since, count) = (Rc::<Cell<_>>::default(), Rc::new(Cell::new(0u32)));
        let last_path: Rc<RefCell<Option<PathBuf>>> = Rc::default();
        let told: Rc<dyn Fn()> = Rc::new(changed.clone());
        recorder.watch({
            let since = since.clone();
            let last_path = last_path.clone();
            Rc::new(move |on| {
                let now = count.get().wrapping_add(1);
                count.set(now);
                since.set(on.then(Instant::now));
                if on {
                    let (changed, count) = (changed.clone(), count.clone());
                    glib::timeout_add_local(Duration::from_secs(1), move || {
                        if count.get() != now {
                            return glib::ControlFlow::Break;
                        }
                        changed();
                        glib::ControlFlow::Continue
                    });
                } else if let Some(path) = last_path.borrow_mut().take() {
                    finished(path);
                }
                changed();
            })
        });
        Self {
            recorder,
            waiting: Rc::default(),
            asking: Rc::default(),
            asked: Rc::default(),
            notify,
            changed: told,
            since,
            last_path,
        }
    }

    /// Takes the name `org.gnome.Shell.Screencast`, under which every caller is refused: they have
    /// the desktop portal, which asks the user.
    pub fn serve(&self) {
        screencast_recorder::serve(self.recorder.clone());
    }

    /// Records this microphone too from the next recording on, empty for the default one.
    pub fn set_microphone(&self, source: Option<String>) {
        self.recorder.set_microphone(source);
    }

    /// How long it has gone on, 0 while it waits for its button. `None` when nothing is recorded.
    pub fn seconds(&self) -> Option<u64> {
        let on = self.recorder.in_progress() || self.waiting.borrow().is_some();
        on.then(|| self.since.get().map_or(0, |at| at.elapsed().as_secs()))
    }

    /// From [`Self::begin`] until it is over, so also before [`Self::seconds`] says anything.
    pub fn live(&self) -> bool {
        self.asking.borrow().is_some() || self.seconds().is_some()
    }

    /// A file is being written, so another recording can't begin.
    pub fn in_progress(&self) -> bool {
        self.recorder.in_progress()
    }

    /// Asks for the button once the tool is off the screen, unless `allowed` says no by then. The
    /// recording starts with [`Self::shown`].
    pub fn begin(&self, area: Area, pointer: bool, allowed: impl FnOnce() -> bool + 'static) {
        let number = self.asked.get().wrapping_add(1);
        self.asked.set(number);
        self.not_asking();
        let (waiting, asking) = (self.waiting.clone(), self.asking.clone());
        let (recorder, notify, changed, last_path) = (
            self.recorder.clone(),
            self.notify.clone(),
            self.changed.clone(),
            self.last_path.clone(),
        );
        let timer = glib::timeout_add_local_once(TOOL_GONE, move || {
            // It has run, so there is nothing to remove any more.
            asking.borrow_mut().take();
            if recorder.in_progress() {
                return;
            }
            // The recorder refuses these itself, and says so.
            let saves = crate::lockdown::read().entry_visibility().save_to_disk;
            if !saves || !screencast_recorder::supported() {
                return start(&recorder, area, pointer, &last_path);
            }
            let allowed = Box::new(allowed);
            *waiting.borrow_mut() = Some(Waiting {
                area,
                pointer,
                allowed,
                number,
            });
            changed();
            glib::timeout_add_local_once(BUTTON_SHOWN, move || {
                let late = waiting.borrow_mut().take_if(|w| w.number == number);
                if late.is_some() {
                    eprintln!("runa-tuna: nothing is recorded: its button isn't on the screen");
                    changed();
                    notify(later("Screencast Failed to Start"), "");
                }
            });
        });
        *self.asking.borrow_mut() = Some(timer);
    }

    fn not_asking(&self) {
        if let Some(timer) = self.asking.borrow_mut().take() {
            timer.remove();
        }
    }

    /// The button is on the screen: what waits for it starts, if it is still allowed.
    pub fn shown(&self) {
        let waiting = self.waiting.borrow_mut().take();
        if let Some(Waiting {
            area,
            pointer,
            allowed,
            ..
        }) = waiting
        {
            if allowed() {
                start(&self.recorder, area, pointer, &self.last_path);
            } else {
                (self.changed)();
            }
        }
    }

    /// Ends it. The file is finished first.
    pub fn stop(&self) {
        self.asked.set(self.asked.get().wrapping_add(1));
        self.not_asking();
        let waiting = self.waiting.borrow_mut().take();
        if waiting.is_some() {
            (self.changed)();
        }
        self.recorder.stop(|_| {});
    }
}

fn start(
    recorder: &Rc<Recorder>,
    area: Area,
    pointer: bool,
    last_path: &Rc<RefCell<Option<PathBuf>>>,
) {
    let last_path = last_path.clone();
    recorder.start(area, pointer, TEMPLATE, None, move |done| match done {
        Ok(path) => *last_path.borrow_mut() = Some(path),
        Err(e) => eprintln!("runa-tuna: nothing is recorded: {e}"),
    });
}

/// What the tool records: the chosen area of the primary monitor, or else the chosen monitor.
/// `None` when there is nothing in the area.
pub fn chosen(area: Option<Rect>, primary: Rect, screen: Rect) -> Option<Area> {
    let found = recording_area(area, primary, screen);
    (found.2 > 0 && found.3 > 0).then_some(found)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_recording_is_of_an_area_or_a_monitor() {
        let rect = |x, y, w, h| Rect { x, y, w, h };
        let (primary, other) = (
            rect(1280.0, 0.0, 1280.0, 800.0),
            rect(0.0, 0.0, 1280.0, 800.0),
        );
        let area = Some(rect(10.0, 20.0, 300.0, 200.0));
        assert_eq!(chosen(area, primary, other), Some((1290, 20, 300, 200)));
        assert_eq!(chosen(None, primary, other), Some((0, 0, 1280, 800)));
        let nothing = Some(rect(10.0, 20.0, 0.0, 200.0));
        assert_eq!(chosen(nothing, primary, other), None);
    }

    #[test]
    fn nothing_is_said_to_be_recorded_before_it_is() {
        let recording = Recording::new(Rc::new(|_, _| {}), || {}, |_| {});
        assert_eq!(recording.seconds(), None);
        recording.stop();
        assert_eq!(recording.seconds(), None);
    }
    fn waits(recording: &Recording, allowed: bool) {
        *recording.waiting.borrow_mut() = Some(Waiting {
            area: (0, 0, 0, 0),
            pointer: false,
            allowed: Box::new(move || allowed),
            number: 1,
        });
    }

    #[test]
    fn the_button_comes_first() {
        let recording = Recording::new(Rc::new(|_, _| {}), || {}, |_| {});
        waits(&recording, true);
        assert_eq!(recording.seconds(), Some(0), "the button shows");
        assert!(!recording.recorder.in_progress(), "but nothing is recorded");
        recording.stop();
        assert_eq!(recording.seconds(), None);
        recording.shown();
        assert!(!recording.recorder.in_progress());
        waits(&recording, false);
        recording.shown();
        assert_eq!(recording.seconds(), None, "it was locked in the meantime");
    }
}
