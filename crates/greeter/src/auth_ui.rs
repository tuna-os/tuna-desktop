//! The prompt's steps other than the entry (gnome-shell 51
//! `js/gdm/authPrompt.js`): the choice list (`authList.js`, a ChoiceList
//! query or SSSD's certificates; [`ChoiceList`]) and web login's button and
//! dialog ([`WebLogin`]), both shared with the lock, plus the prompt's
//! timed login indicator.

use std::rc::Rc;

use gtk4 as gtk;
use gtk4::prelude::*;
use tuna_auth_prompt::choice_list::ChoiceList;
use tuna_auth_prompt::web_login::WebLogin;
use tuna_auth_prompt::View;

pub struct AuthUi {
    /// Everything below the entry row that replaces it.
    pub root: gtk::Box,
    choices: Rc<ChoiceList>,
    web: Rc<WebLogin>,
    /// The prompt's `login-dialog-timed-login-indicator` (shown when
    /// the user list is disabled).
    pub timed: gtk::ProgressBar,
}

impl AuthUi {
    pub fn new() -> Rc<Self> {
        let choices = ChoiceList::new();
        let web = WebLogin::new(true);

        let timed = gtk::ProgressBar::new();
        timed.add_css_class("login-dialog-timed-login-indicator");
        timed.update_property(&[gtk::accessible::Property::Label("Automatic login")]);
        timed.set_visible(false);

        let root = gtk::Box::new(gtk::Orientation::Vertical, 12);
        root.add_css_class("login-dialog-input-well");
        root.append(&choices.root);
        root.append(&web.root);
        root.append(&timed);
        Rc::new(Self {
            root,
            choices,
            web,
            timed,
        })
    }

    /// `choose(answer)` for a list item, the button or Done;
    /// `cancel()` for web login's Cancel (authPrompt.js `_handleCancel`).
    pub fn connect(&self, choose: impl Fn(String) + 'static, cancel: impl Fn() + 'static) {
        let choose = Rc::new(choose);
        let pick = choose.clone();
        self.choices.connect(move |key| pick(key));
        self.web.connect(move || choose(String::new()), cancel);
    }

    /// Show the machine's step.
    pub fn render(&self, view: &View) {
        self.choices.render(view);
        self.web.render(view);
    }
}
