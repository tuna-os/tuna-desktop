//! The location consent dialog's words and its one open question. The GeoClue
//! agent behind it is `tuna_shell_agents::location`; the shell draws the
//! [`View`].

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use tuna_shell_agents::location::{self as service, accuracy_name, LocationAgent, ACC_NONE};

use crate::consent::{Choice, OnChoice, View};

/// First-use location consent: the overlay dialog behind `on_prompt`.
/// Allow answers at the requested level (clamped to the live ceiling
/// by the caller); Deny, Escape and close answer `NONE`. A prompt that
/// arrives while one is pending denies the older one first (latest
/// wins, fail closed).
pub struct LocationPrompt {
    view: Rc<dyn View>,
    pending: RefCell<Option<PendingPrompt>>,
}

/// One pending consent: the app id, its requested level, and the
/// answer callback (the user's level, or `NONE`).
type PendingPrompt = (String, u32, Rc<dyn Fn(u32)>);

impl LocationPrompt {
    pub fn new(make: impl FnOnce(OnChoice) -> Rc<dyn View>) -> Rc<Self> {
        Rc::new_cyclic(|weak: &Weak<Self>| {
            let weak = weak.clone();
            Self {
                view: make(Rc::new(move |choice| {
                    if let Some(ui) = weak.upgrade() {
                        ui.respond(choice == Choice::Allow);
                    }
                })),
                pending: RefCell::new(None),
            }
        })
    }

    /// Show first-use consent for `desktop_id` at `req`. Denies any
    /// older pending prompt first.
    pub fn show(&self, desktop_id: String, req: u32, respond: Rc<dyn Fn(u32)>) {
        if let Some((_, _, old)) = self.pending.borrow_mut().take() {
            old(ACC_NONE);
        }
        let title = format!(
            "Allow {} to access your location?",
            app_display_name(&desktop_id)
        );
        let level = accuracy_name(req).to_ascii_lowercase();
        let detail = format!(
            "This app is asking for {level} location. You can change this later in Settings."
        );
        *self.pending.borrow_mut() = Some((desktop_id, req, respond));
        self.view.show(&title, &detail);
    }

    fn respond(&self, allow: bool) {
        if let Some((_, req, respond)) = self.pending.borrow_mut().take() {
            self.view.hide();
            respond(if allow { req } else { ACC_NONE });
        } else {
            self.view.hide();
        }
    }
}

/// An app's display name for the consent dialog: its desktop entry's
/// name when installed, else the id stem.
fn app_display_name(desktop_id: &str) -> String {
    let file = format!("{desktop_id}.desktop");
    let desktop = (!desktop_id.contains('/'))
        .then(|| {
            tuna_shell_host::apps::default_app_dirs()
                .into_iter()
                .map(|dir| dir.join(&file))
                .find(|path| path.is_file())
        })
        .flatten();
    desktop
        .as_deref()
        .and_then(tuna_shell_host::apps::handler_entry_from_file)
        .map(|entry| entry.name)
        .unwrap_or_else(|| desktop_id.to_owned())
}

/// Puts the agent's questions to `prompt`, and hands it the answers.
pub fn ask_with(agent: &Rc<LocationAgent>, prompt: Rc<LocationPrompt>) {
    let weak = Rc::downgrade(agent);
    agent.on_question(move |question| {
        let agent = weak.clone();
        let request = question.request;
        let respond = move |level| {
            let choice = if level == ACC_NONE {
                service::Choice::Deny
            } else {
                service::Choice::Allow
            };
            if let Some(agent) = agent.upgrade() {
                agent.answer(request, choice);
            }
        };
        prompt.show(question.app_id, question.level, Rc::new(respond));
    });
}
