//! Questions other programs have for the user: a password for an administrator's right, a keyring
//! or a network, and permission for a shortcut or the location.
//!
//! The GTK shell's own services ask, check who may ask and carry the answers; they are its files,
//! without its windows. This keeps what they want shown, one question at a time and the oldest
//! first, so that a new one never takes over the keys in the middle of a password. Each question
//! has a number, and an answer to any other number goes nowhere. What is typed passes through
//! [`Prompts::reply`] once and isn't kept.

use std::cell::{Cell, OnceCell, RefCell};
use std::collections::BTreeMap;
use std::rc::{Rc, Weak};

use gio::prelude::*;
use tuna_shell_agents::Secret;
use tuna_shell_agents::keyring_prompter::{self as keyring, Kind};
use tuna_shell_agents::location::LocationAgent;
use tuna_shell_agents::network_agent::{self as network, NetworkAgent};
use tuna_shell_agents::polkit::{self, Place};
use tuna_shell_control::gsettings;

use crate::access::{self, Access};
use crate::bus_names::private_session_bus;
use crate::consent::{self, Choice};
use crate::location::{self, LocationPrompt};
use crate::matrix_setup::{self, Dismissed, Setup};
use crate::mount_handler;
use crate::mount_rules;
use crate::secret::Typed;
use crate::session::{Cmd, Dialog, FieldKind, Needs, Prompt, PromptField};
use crate::shortcut_consent;
use crate::words::{fill, later, tr, trs};

/// Who asks for something to be typed. Each has one question at a time.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Source {
    Polkit,
    Network,
    Keyring,
    /// A mount, by a number of its own: there can be several.
    Mount(u64),
    /// The set up of a Matrix account.
    Matrix,
}

/// The user's answer about a mount.
pub enum MountAnswer {
    Refused,
    Chosen(i32),
    /// A value for each field, the check boxes above them, and the one below.
    Typed(Vec<Typed>, Vec<bool>, bool),
}

type OnMount = Rc<dyn Fn(MountAnswer)>;

/// Who asks for permission.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
enum Topic {
    Shortcuts,
    Location,
    /// A portal of Tuna's, about an app.
    Access,
}

struct Permission {
    id: u64,
    title: String,
    detail: String,
    /// A portal's question, which says more than the two texts.
    question: Option<access::Question>,
    chosen: consent::OnChoice,
}

/// The questions there are.
pub struct Board {
    last: Cell<u64>,
    prompts: RefCell<Vec<(Source, Prompt)>>,
    permissions: RefCell<BTreeMap<Topic, Permission>>,
    mounts: RefCell<BTreeMap<u64, OnMount>>,
    /// Shows the first question again, later: this is called in the middle of things.
    changed: Box<dyn Fn()>,
}

impl Board {
    fn next(&self) -> u64 {
        self.last.set(self.last.get() + 1);
        self.last.get()
    }

    /// Asks something new, in the place of what the source asked before.
    fn put(&self, source: Source, prompt: Prompt) {
        let prompt = Prompt {
            id: self.next(),
            ..prompt
        };
        let mut prompts = self.prompts.borrow_mut();
        match prompts.iter_mut().find(|(s, _)| *s == source) {
            Some((_, old)) => *old = prompt,
            None => prompts.push((source, prompt)),
        }
        drop(prompts);
        (self.changed)();
    }

    fn edit(&self, source: Source, change: impl FnOnce(&mut Prompt)) {
        let mut prompts = self.prompts.borrow_mut();
        if let Some((_, prompt)) = prompts.iter_mut().find(|(s, _)| *s == source) {
            change(prompt);
        }
        drop(prompts);
        (self.changed)();
    }

    fn remove(&self, source: Source) {
        self.prompts.borrow_mut().retain(|(s, _)| *s != source);
        (self.changed)();
    }

    /// Asks something about a mount. Returns the number it has here.
    pub fn ask_mount(&self, prompt: Prompt, answered: OnMount) -> u64 {
        let mount = self.next();
        self.mounts.borrow_mut().insert(mount, answered);
        self.put(Source::Mount(mount), prompt);
        mount
    }

    pub fn edit_mount(&self, mount: u64, change: impl FnOnce(&mut Prompt)) {
        self.edit(Source::Mount(mount), change);
    }

    pub fn close_mount(&self, mount: u64) {
        self.mounts.borrow_mut().remove(&mount);
        self.remove(Source::Mount(mount));
    }

    fn tell_mount(&self, mount: u64, answer: MountAnswer) {
        let answered = self.mounts.borrow().get(&mount).cloned();
        if let Some(answered) = answered {
            answered(answer);
        }
    }
}

/// Where the Matrix set up asks.
struct MatrixView(Rc<Board>);

impl matrix_setup::Board for MatrixView {
    fn put(&self, prompt: Prompt) {
        self.0.put(Source::Matrix, prompt);
    }

    fn edit(&self, change: &dyn Fn(&mut Prompt)) {
        self.0.edit(Source::Matrix, change);
    }

    fn close(&self) {
        self.0.remove(Source::Matrix);
    }
}

/// Where polkit's agent shows its dialog.
struct PolkitView {
    board: Rc<Board>,
    /// The request the dialog is for: what an answer carries.
    request: Cell<u64>,
    /// Where the dialog is, once it is put somewhere.
    place: Cell<Option<Place>>,
}

impl PolkitView {
    fn new(board: Rc<Board>) -> Self {
        Self {
            board,
            request: Cell::default(),
            place: Cell::default(),
        }
    }

    fn drop_dialog(&self) {
        self.place.set(None);
        self.board.remove(Source::Polkit);
    }
}

impl polkit::Surface for PolkitView {
    fn show(&self, view: &polkit::View) {
        self.request.set(view.request);
        self.place.set(None);
        self.board.put(
            Source::Polkit,
            Prompt {
                title: tr("Authentication Required"),
                body: view.message.clone(),
                user: Some((
                    if view.root {
                        tr("Administrator")
                    } else {
                        view.user.clone()
                    },
                    view.root,
                )),
                login: view.login.clone(),
                fields: vec![PromptField {
                    label: tr("Password"),
                    needs: Needs::Something,
                    ..Default::default()
                }],
                cancel: tr("Cancel"),
                ok: tr("Authenticate"),
                ..Default::default()
            },
        );
    }

    fn present(&self, place: Place) {
        self.place.set(Some(place));
    }

    fn focus(&self, _lock_screen: bool) {}

    // The approval of more screen time stays on the lock screen.
    fn hide_overlay(&self) {
        if self.place.get() != Some(Place::LockScreen) {
            self.drop_dialog();
        }
    }

    fn leave_lock_screen(&self) {
        if self.place.get() == Some(Place::LockScreen) {
            self.drop_dialog();
        }
    }

    fn close(&self) {
        self.drop_dialog();
    }

    fn clear(&self) {
        self.board.edit(Source::Polkit, |p| p.clears += 1);
    }

    fn reopen(&self) {
        self.board.edit(Source::Polkit, |p| {
            p.open = true;
            p.retry = false;
            p.clears += 1;
        });
    }

    fn set_hint(&self, hint: &str) {
        let usual = later("Password");
        let label = if hint == usual {
            tr(usual)
        } else {
            hint.into()
        };
        self.board.edit(Source::Polkit, |p| {
            p.fields.iter_mut().for_each(|f| f.label = label.clone());
        });
    }

    fn ready(&self) {}

    fn retry(&self) {
        self.board.edit(Source::Polkit, |p| {
            p.open = true;
            p.retry = true;
        });
    }

    fn checking(&self) {
        self.board.edit(Source::Polkit, |p| {
            p.open = false;
            p.retry = false;
        });
    }

    fn set_error(&self, error: Option<&str>) {
        self.board.edit(Source::Polkit, |p| p.error = error.map(tr));
    }

    fn set_info(&self, info: Option<&str>) {
        self.board
            .edit(Source::Polkit, |p| p.info = info.map(Into::into));
    }
}

/// Where NetworkManager's agent shows its dialog.
struct NetworkView {
    board: Rc<Board>,
    /// The passwords that are known already. They aren't shown; an empty field stands for them.
    known: Rc<RefCell<Vec<Secret>>>,
    /// The agent, which hands the stored passwords over.
    agent: OnceCell<Weak<NetworkAgent>>,
    /// The request the dialog is for: what an answer carries.
    request: Cell<u64>,
}

impl NetworkView {
    fn new(board: Rc<Board>, known: Rc<RefCell<Vec<Secret>>>) -> Self {
        Self {
            board,
            known,
            agent: OnceCell::new(),
            request: Cell::default(),
        }
    }

    /// Shows the fields with `values`, one for each: what is stored for them.
    fn show_fields(&self, view: &network::View, values: Vec<Secret>) {
        let field = |(f, value): (&network::ViewField, &Secret)| PromptField {
            label: network_label(&f.label),
            fixed: !f.editable,
            kind: match f.password {
                true => FieldKind::Secret {
                    known: f.valid(value.expose()),
                },
                false => FieldKind::Plain {
                    text: value.expose().to_owned(),
                },
            },
            needs: Needs::Network {
                pin: f.pin,
                validator: f.validator.clone(),
            },
        };
        let shown = view.fields.iter().zip(&values).map(field).collect();
        // The stored passwords move here, and are no copies.
        let known = |(f, value): (&network::ViewField, Secret)| match f.password {
            true => value,
            false => Secret::default(),
        };
        *self.known.borrow_mut() = view.fields.iter().zip(values).map(known).collect();
        self.request.set(view.request);
        self.board.put(
            Source::Network,
            Prompt {
                title: network_title(&view.title),
                body: network_message(&view.message),
                fields: shown,
                cancel: tr("Cancel"),
                ok: tr("Connect"),
                open: true,
                ..Default::default()
            },
        );
    }
}

impl network::Surface for NetworkView {
    fn show(&self, view: &network::View) {
        let Some(agent) = self.agent.get().and_then(Weak::upgrade) else {
            return;
        };
        let values = (0..view.fields.len())
            .map(|i| agent.take_value(view.request, i))
            .collect();
        self.show_fields(view, values);
    }

    fn close(&self) {
        self.known.borrow_mut().clear();
        self.board.remove(Source::Network);
    }
}

const WIFI_MESSAGE: &str =
    later("Passwords or encryption keys are required to access the wireless network “%s”");

/// A label of the agent in the user's language, when it is one of GNOME's own. A VPN's stays.
fn network_label(label: &str) -> String {
    if [later("Password"), later("Key")].contains(&label) {
        tr(label)
    } else {
        label.into()
    }
}

fn network_title(title: &str) -> String {
    let usual = later("Authentication required");
    if title == usual {
        tr(usual)
    } else {
        title.into()
    }
}

/// The agent's description of a Wi-Fi network in the user's language. Any other stays as it is.
fn network_message(message: &str) -> String {
    let (before, after) = WIFI_MESSAGE.split_once("%s").unwrap_or_default();
    message
        .strip_prefix(before)
        .and_then(|rest| rest.strip_suffix(after))
        .filter(|ssid| !before.is_empty() && !ssid.is_empty())
        .map_or_else(|| message.into(), |ssid| fill(WIFI_MESSAGE, &[ssid]))
}

/// The cancel button: GNOME's word when the client sent none.
fn keyring_cancel(label: &str) -> String {
    let usual = later("Cancel");
    if label == usual {
        tr(usual)
    } else {
        label.into()
    }
}

/// Where the keyring's prompter shows its dialog.
struct KeyringView {
    board: Rc<Board>,
    /// What is asked for now, and whether that is a new password. Nothing once it was answered.
    asked: Rc<Cell<Option<(Kind, bool)>>>,
}

impl keyring::Surface for KeyringView {
    fn show(&self, view: &keyring::View) {
        let props = &view.props;
        self.asked.set(Some((view.kind, props.password_new)));
        let field = |label: &str| PromptField {
            label: label.into(),
            ..Default::default()
        };
        let fields = match (view.kind, props.password_new) {
            (Kind::Confirm, _) => vec![],
            (Kind::Password, false) => vec![field(&tr("Password"))],
            (Kind::Password, true) => vec![field(&tr("Password")), field("Confirm Password")],
        };
        let some = |t: &String| (!t.is_empty()).then(|| t.clone());
        self.board.put(
            Source::Keyring,
            Prompt {
                title: props.message.clone(),
                body: props.description.clone(),
                wiggles: u32::from(!props.warning.is_empty()),
                fields,
                check: some(&props.choice_label).map(|label| (label, props.choice_chosen)),
                // Under a password there is always room for it.
                error: some(&props.warning).or((view.kind == Kind::Password).then(String::new)),
                cancel: keyring_cancel(&props.cancel_label),
                ok: props.continue_label.clone(),
                open: true,
                ..Default::default()
            },
        );
    }

    fn close(&self) {
        self.asked.set(None);
        self.board.remove(Source::Keyring);
    }
}

/// Where a permission is asked for.
struct PermissionView {
    board: Rc<Board>,
    topic: Topic,
    chosen: consent::OnChoice,
}

impl consent::View for PermissionView {
    fn show(&self, title: &str, detail: &str) {
        let permission = Permission {
            id: self.board.next(),
            title: title.into(),
            detail: detail.into(),
            question: None,
            chosen: self.chosen.clone(),
        };
        let mut permissions = self.board.permissions.borrow_mut();
        permissions.insert(self.topic, permission);
        drop(permissions);
        (self.board.changed)();
    }

    fn hide(&self) {
        self.board.permissions.borrow_mut().remove(&self.topic);
        (self.board.changed)();
    }
}

/// Where the portals' questions are shown.
fn access_dialog(board: &Rc<Board>) -> Rc<Access> {
    let board = board.clone();
    Access::new(move |question, chosen| {
        match question {
            Some(question) => {
                let permission = Permission {
                    id: board.next(),
                    title: question.title.clone(),
                    detail: question.body.clone(),
                    question: Some(question.clone()),
                    chosen,
                };
                let mut permissions = board.permissions.borrow_mut();
                permissions.insert(Topic::Access, permission);
            }
            None => {
                board.permissions.borrow_mut().remove(&Topic::Access);
            }
        }
        (board.changed)();
    })
}

pub const MISMATCH: &str = later("Passwords do not match");
pub const BLANK: &str = later("Password cannot be blank");

/// The checks on a new password: the two entries match, and with `GNOME_KEYRING_PARANOID` set it is
/// not blank.
fn check_new_password(password: &str, confirm: &str, paranoid: bool) -> Result<(), &'static str> {
    if password != confirm {
        return Err(MISMATCH);
    }
    if paranoid && password.is_empty() {
        return Err(BLANK);
    }
    Ok(())
}

fn paranoid() -> bool {
    std::env::var_os("GNOME_KEYRING_PARANOID").is_some_and(|v| !v.is_empty())
}

/// What goes to NetworkManager's agent: what was typed, and for a field left empty what was known
/// before.
fn network_values(values: Vec<Typed>, known: &[Secret]) -> Vec<Secret> {
    let known = known.iter().map(Some).chain(std::iter::repeat(None));
    let value = |(value, known): (Typed, Option<&Secret>)| match known {
        // The agent may refuse the answer and be asked again, so this one stays.
        Some(known) if value.is_empty() => Secret::new(known.expose().to_owned()),
        _ => Secret::new(value.into_string()),
    };
    values.into_iter().zip(known).map(value).collect()
}

type OnEvent = Rc<dyn Fn(keyring::Event)>;

/// The services that ask, and what they ask.
pub struct Prompts {
    board: Rc<Board>,
    polkit: Rc<polkit::Agent>,
    polkit_view: Rc<PolkitView>,
    network: Rc<NetworkAgent>,
    network_view: Rc<NetworkView>,
    known: Rc<RefCell<Vec<Secret>>>,
    keyring: Rc<keyring::Prompter>,
    asked: Rc<Cell<Option<(Kind, bool)>>>,
    on_keyring: Rc<OnceCell<OnEvent>>,
    shortcuts: Rc<shortcut_consent::Consent>,
    location: Rc<LocationAgent>,
    access: Rc<Access>,
    matrix: Rc<Setup>,
    lockdown: Option<gio::Settings>,
}

impl Prompts {
    /// Makes the services, which stay off the buses until [`serve`](Self::serve).
    ///
    /// `changed` is called whenever there is something else to show, in the middle of things.
    /// `shortcuts` carries the user's answer about a program that wants the shell's shortcuts,
    /// and `located` gets the icon that says that something knows where the user is.
    fn new(
        changed: impl Fn() + Clone + 'static,
        shortcuts: shortcut_consent::Answer,
        located: impl Fn(Option<&str>) + 'static,
    ) -> Rc<Self> {
        let board = Rc::new(Board {
            last: Cell::default(),
            prompts: RefCell::default(),
            permissions: RefCell::default(),
            mounts: RefCell::default(),
            changed: Box::new(changed.clone()),
        });
        let polkit_view = Rc::new(PolkitView::new(board.clone()));
        let polkit = polkit::Agent::new(polkit_view.clone());
        let known = Rc::default();
        let network_view = Rc::new(NetworkView::new(board.clone(), Rc::clone(&known)));
        let network = NetworkAgent::new(network_view.clone());
        let _ = network_view.agent.set(Rc::downgrade(&network));
        let asked: Rc<Cell<_>> = Rc::default();
        let on_keyring: Rc<OnceCell<OnEvent>> = Rc::default();
        let keyring = keyring::Prompter::new({
            let (board, asked, on_keyring) = (board.clone(), asked.clone(), on_keyring.clone());
            Box::new(move |on_event| {
                let _ = on_keyring.set(on_event);
                Rc::new(KeyringView {
                    board: board.clone(),
                    asked: asked.clone(),
                })
            })
        });
        let permission = |topic| {
            let board = board.clone();
            move |chosen| -> Rc<dyn consent::View> {
                Rc::new(PermissionView {
                    board,
                    topic,
                    chosen,
                })
            }
        };
        let shortcuts = shortcut_consent::Consent::new(permission(Topic::Shortcuts), shortcuts);
        let location = LocationAgent::new();
        location.set_indicator(located);
        let ask = LocationPrompt::new(permission(Topic::Location));
        location::ask_with(&location, ask);
        let access = access_dialog(&board);
        let matrix = Setup::new(MatrixView(board.clone()), Dismissed::in_state());
        let lockdown = gsettings::settings("org.gnome.desktop.lockdown");
        if let Some(s) = &lockdown {
            let changed = changed.clone();
            s.connect_changed(None, move |_, _| changed());
        }
        Rc::new(Self {
            board,
            polkit,
            polkit_view,
            network,
            network_view,
            known,
            keyring,
            asked,
            on_keyring,
            shortcuts,
            location,
            access,
            matrix,
            lockdown,
        })
    }

    /// Makes the services and offers them on the buses.
    pub fn start(
        changed: impl Fn() + Clone + 'static,
        shortcuts: shortcut_consent::Answer,
        located: impl Fn(Option<&str>) + 'static,
    ) -> Rc<Self> {
        let me = Self::new(changed, shortcuts, located);
        mount_handler::start(&me.board);
        me.polkit.start();
        me.network.start();
        let (keyring, location) = (me.keyring.clone(), me.location.clone());
        glib::spawn_future_local(async move {
            match private_session_bus() {
                Ok(bus) => keyring.own(&bus),
                Err(e) => eprintln!("runa-tuna: no session bus for the keyring's prompts: {e}"),
            }
            if let Ok(bus) = gio::bus_get_future(gio::BusType::System).await {
                location.attach(&bus);
            }
        });
        me
    }

    /// The session has been locked or unlocked. polkit waits meanwhile, but for a parent's approval,
    /// the keyring asks nothing, and a program that wants the shortcuts has to ask again.
    pub fn lock(&self, locked: bool, limited: bool) {
        self.polkit.set_limited(limited);
        self.polkit.set_locked(locked);
        self.keyring.sync_lock(Some(locked));
        self.access.lock(locked);
        if locked && self.asks_for(Topic::Shortcuts) {
            self.shortcuts.dismiss();
        }
    }

    fn asks_for(&self, topic: Topic) -> bool {
        self.board.permissions.borrow().contains_key(&topic)
    }

    /// Offers the portals' dialog on the shell's own bus connection, the one the compositor
    /// names as the shell's.
    pub fn serve_access(&self, bus: &gio::DBusConnection) {
        access::serve(&self.access, bus);
    }

    /// Follows the Matrix account and offers to finish its set up.
    pub fn serve_matrix_setup(&self, bus: &gio::DBusConnection) {
        self.matrix.serve(bus);
    }

    /// The portal's question, when the [`permission`](Self::permission) is one, and its number.
    pub fn asked(&self) -> Option<(u64, access::Question)> {
        let permissions = self.board.permissions.borrow();
        let p = permissions.values().min_by_key(|p| p.id)?;
        Some((p.id, p.question.clone()?))
    }

    /// The person changes a choice of a portal's question. The question keeps its number, so that
    /// the keys stay where they are.
    pub fn pick(&self, id: u64, choice: usize, value: &str) {
        let mut permissions = self.board.permissions.borrow_mut();
        let asked = permissions.values_mut().find(|p| p.id == id);
        let Some(question) = asked.and_then(|p| p.question.as_mut()) else {
            return;
        };
        if !self.access.pick(choice, value) {
            return;
        }
        if let Some(control) = question.choices.get_mut(choice) {
            control.value = value.into();
        }
        drop(permissions);
        (self.board.changed)();
    }

    /// Whether a portal's question is what the person sees.
    pub fn access_on_screen(&self, there: bool) {
        self.access.on_screen(there);
    }

    /// The compositor asks whether a program may have the shell's shortcuts, or no longer does.
    pub fn shortcuts(&self, request: Option<(u64, String)>) {
        self.shortcuts.sync(request);
    }

    /// The question to show. The Matrix set up is not one: see [`setup`](Self::setup).
    pub fn first(&self) -> Option<Prompt> {
        let prompts = self.board.prompts.borrow();
        let urgent = prompts.iter().find(|(s, _)| *s != Source::Matrix);
        urgent.map(|(_, p)| p.clone())
    }

    /// The Matrix set up's question, which shows only when there is no other question or dialog:
    /// nothing waits for it, and it may need the keyring that another question unlocks.
    pub fn setup(&self) -> Option<Prompt> {
        let prompts = self.board.prompts.borrow();
        let found = prompts.iter().find(|(s, _)| *s == Source::Matrix);
        found.map(|(_, p)| p.clone())
    }

    /// The question to show on the lock screen: only a parent's approval of more screen time.
    pub fn approval(&self) -> Option<Prompt> {
        let prompts = self.board.prompts.borrow();
        let (_, prompt) = prompts.iter().find(|(s, _)| *s == Source::Polkit)?;
        (self.polkit_view.place.get() == Some(Place::LockScreen)).then(|| prompt.clone())
    }

    /// Where mounts ask.
    pub fn board(&self) -> &Rc<Board> {
        &self.board
    }

    /// The permission to ask for.
    pub fn permission(&self) -> Option<Dialog> {
        let permissions = self.board.permissions.borrow();
        let p = permissions.values().min_by_key(|p| p.id)?;
        let answer = |choice| Cmd::Permit(p.id, choice);
        let (deny, allow) = match p.question {
            Some(_) => (trs("Deny Access"), trs("Grant Access")),
            None => (trs("Deny"), trs("Allow")),
        };
        Some(Dialog {
            title: p.title.clone(),
            body: p.detail.clone(),
            busy: Vec::new(),
            buttons: vec![(deny, answer(Choice::Deny)), (allow, answer(Choice::Allow))],
            default: 0,
            cancel: answer(Choice::Escape),
        })
    }

    /// Whether what is typed in secret may be shown.
    pub fn may_reveal(&self) -> bool {
        let key = "disable-show-password";
        let s = self.lockdown.as_ref();
        s.filter(|s| crate::core::has(s, key))
            .is_none_or(|s| !s.boolean(key))
    }

    /// The user's answer to a permission.
    pub fn permit(&self, id: u64, choice: Choice) {
        let chosen = {
            let permissions = self.board.permissions.borrow();
            let asked = permissions.values().find(|p| p.id == id);
            asked.map(|p| p.chosen.clone())
        };
        if let Some(chosen) = chosen {
            chosen(choice);
        }
    }

    /// Who asked the question of this number, if it is still there.
    fn source(&self, id: u64) -> Option<Source> {
        let prompts = self.board.prompts.borrow();
        prompts.iter().find(|(_, p)| p.id == id).map(|(s, _)| *s)
    }

    /// The user's answer to a question: a value for each field, the check mark, and the options.
    pub fn reply(&self, id: u64, values: Vec<Typed>, check: bool, options: &[bool]) {
        match self.source(id) {
            Some(Source::Polkit) => {
                let password = values.into_iter().next().map(Typed::into_string);
                let password = Secret::new(password.unwrap_or_default());
                self.polkit.answer(self.polkit_view.request.get(), password);
            }
            Some(Source::Network) => {
                let values = network_values(values, &self.known.borrow());
                // The agent refuses what isn't valid.
                self.network.submit(self.network_view.request.get(), values);
            }
            Some(Source::Keyring) => self.answer_keyring(values, check),
            Some(Source::Matrix) => {
                if let Some(key) = values.into_iter().next() {
                    self.matrix.submit(key);
                }
            }
            Some(Source::Mount(mount)) => {
                let answer = MountAnswer::Typed(values, options.to_vec(), check);
                self.board.tell_mount(mount, answer);
            }
            None => {}
        }
    }

    fn answer_keyring(&self, values: Vec<Typed>, choice: bool) {
        let Some((kind, new)) = self.asked.get() else {
            return;
        };
        let event = match kind {
            Kind::Confirm => keyring::Event::Confirm { choice },
            Kind::Password => {
                let mut values = values.into_iter();
                let Some(secret) = values.next() else {
                    return;
                };
                let checked = match (new, values.next()) {
                    (true, Some(again)) => secret.expose(|secret| {
                        again.expose(|again| check_new_password(secret, again, paranoid()))
                    }),
                    (true, None) => Err(MISMATCH),
                    (false, _) => Ok(()),
                };
                if let Err(why) = checked.map_err(tr) {
                    self.board.edit(Source::Keyring, |p| {
                        p.error = Some(why.clone());
                        p.wiggles += 1;
                    });
                    return self.tell_keyring(keyring::Event::Warning(why));
                }
                let secret = Secret::new(secret.into_string());
                keyring::Event::Password { secret, choice }
            }
        };
        self.end_keyring(event);
    }

    /// The question is answered, and stays without taking anything until the client goes on.
    fn end_keyring(&self, event: keyring::Event) {
        self.asked.set(None);
        self.board.edit(Source::Keyring, |p| {
            p.open = false;
            p.clears += 1;
        });
        self.tell_keyring(event);
    }

    fn tell_keyring(&self, event: keyring::Event) {
        if let Some(tell) = self.on_keyring.get() {
            tell(event);
        }
    }

    /// The user doesn't want to answer a question.
    pub fn refuse(&self, id: u64) {
        match self.source(id) {
            Some(Source::Polkit) => self.polkit.cancel(self.polkit_view.request.get()),
            Some(Source::Network) => self.network.cancel(self.network_view.request.get()),
            Some(Source::Keyring) => self.end_keyring(keyring::Event::Cancel),
            Some(Source::Mount(mount)) => self.board.tell_mount(mount, MountAnswer::Refused),
            Some(Source::Matrix) => self.matrix.refuse(),
            None => {}
        }
    }

    /// The user picked one of a question's choices, by its number.
    pub fn choose(&self, id: u64, choice: i32) {
        let offered = {
            let prompts = self.board.prompts.borrow();
            let asked = prompts.iter().find(|(_, p)| p.id == id);
            asked.is_some_and(|(_, p)| p.choices.iter().any(|(n, _)| *n == choice))
        };
        match self.source(id).filter(|_| offered) {
            Some(Source::Mount(mount)) => {
                self.board.tell_mount(mount, MountAnswer::Chosen(choice));
            }
            Some(Source::Matrix) => self.matrix.choose(choice),
            _ => {}
        }
    }

    /// The user goes to another app with a volume that needs keyfiles.
    pub fn instead(&self, id: u64) {
        if let Some(Source::Mount(_)) = self.source(id) {
            mount_rules::open_disks();
            self.refuse(id);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use consent::View as _;
    use keyring::Surface as _;
    use network::Surface as _;
    use polkit::Surface as _;

    use super::*;

    pub(crate) type Answers = Rc<RefCell<Vec<(u64, bool)>>>;

    pub(crate) fn prompts() -> (Rc<Prompts>, Answers) {
        let answers = Answers::default();
        let shortcuts = {
            let answers = answers.clone();
            Rc::new(move |request, allow| answers.borrow_mut().push((request, allow)))
        };
        (Prompts::new(|| (), shortcuts, |_| ()), answers)
    }

    /// The password a network has already.
    pub(crate) const STORED: &str = "stored-secret";

    pub(crate) fn ask_polkit(p: &Prompts) {
        polkit(p);
    }

    pub(crate) fn ask_network(p: &Prompts) {
        ask_fields(p, vec![(wifi(), STORED)]);
    }

    /// Asks for a keyring's password, and returns what the keyring is told.
    pub(crate) fn ask_keyring(p: &Prompts, new: bool) -> Rc<RefCell<Vec<String>>> {
        keyring_asks(p, new).1
    }

    /// Asks for the fields, each with the value the agent has stored for it.
    fn ask_fields(p: &Prompts, fields: Vec<(network::ViewField, &str)>) {
        let (fields, values): (Vec<_>, Vec<_>) = fields.into_iter().unzip();
        let view = network::View {
            request: 1,
            title: "Authentication required".into(),
            message: "Home".into(),
            fields,
        };
        let values = values
            .iter()
            .map(|v| Secret::new((*v).to_owned()))
            .collect();
        p.network_view.show_fields(&view, values);
    }

    fn polkit(p: &Prompts) -> Rc<PolkitView> {
        let view = p.polkit_view.clone();
        view.show(&polkit::View {
            request: 1,
            message: "Change the time".into(),
            user: "Ada".into(),
            login: "ada".into(),
            root: false,
        });
        view.reopen();
        view
    }

    fn wifi() -> network::ViewField {
        network::ViewField {
            label: tr("Password"),
            password: true,
            editable: true,
            stored: true,
            pin: false,
            validator: Some(network::WifiSecret::Psk),
        }
    }

    /// The keyring's dialog, and what it is told.
    fn keyring_asks(p: &Prompts, new: bool) -> (KeyringView, Rc<RefCell<Vec<String>>>) {
        let heard = Rc::<RefCell<Vec<String>>>::default();
        let tell = heard.clone();
        let _ = p.on_keyring.set(Rc::new(move |event| {
            tell.borrow_mut().push(match event {
                keyring::Event::Password { secret, choice } => {
                    format!("password {} {choice}", secret.expose())
                }
                keyring::Event::Confirm { choice } => format!("confirm {choice}"),
                keyring::Event::Cancel => "cancel".into(),
                keyring::Event::Warning(why) => why,
            });
        }));
        let view = KeyringView {
            board: p.board.clone(),
            asked: p.asked.clone(),
        };
        view.show(&keyring::View {
            kind: Kind::Password,
            props: keyring::Props {
                message: "Unlock".into(),
                password_new: new,
                ..Default::default()
            },
        });
        (view, heard)
    }

    pub(crate) fn secrets(values: &[&str]) -> Vec<Typed> {
        let typed = |v: &&str| Typed::from(rune::SecretString::from(*v));
        values.iter().map(typed).collect()
    }

    #[test]
    fn a_network_gets_what_was_typed_or_else_what_was_known() {
        let known = [STORED, STORED, ""].map(|k| Secret::new(k.to_owned()));
        let values = network_values(secrets(&["typed", "", ""]), &known);
        let values: Vec<_> = values.iter().map(Secret::expose).collect();
        assert_eq!(values, ["typed", STORED, ""]);
    }

    #[test]
    fn a_network_field_takes_what_the_agent_takes() {
        let (p, _) = prompts();
        let pin = network::ViewField {
            pin: true,
            validator: None,
            ..wifi()
        };
        let name = network::ViewField {
            editable: false,
            password: false,
            pin: false,
            ..pin.clone()
        };
        let fields = [wifi(), wifi(), pin, name];
        ask_fields(
            &p,
            fields
                .iter()
                .cloned()
                .zip([STORED, "", "", "ada"])
                .collect(),
        );
        let shown = p.first().unwrap().fields;
        for text in ["12345678", "1234", "abc", "abcdefgh", &"f".repeat(64)] {
            for (field, shown) in fields.iter().zip(&shown) {
                assert_eq!(shown.takes(text), field.valid(text), "{shown:?}: {text}");
            }
        }
        // Empty stands for what is known, if that is any good.
        assert_eq!(
            shown.iter().map(|f| f.takes("")).collect::<Vec<_>>(),
            [true, false, false, true]
        );
        let ada = FieldKind::Plain { text: "ada".into() };
        assert!(shown[3].kind == ada && shown[3].fixed);
    }

    #[test]
    fn the_oldest_question_shows_until_it_is_over() {
        let (p, _) = prompts();
        let first = polkit(&p);
        ask_network(&p);
        let shown = p.first().unwrap();
        assert_eq!(shown.title, "Authentication Required");
        first.close();
        let next = p.first().unwrap();
        assert!(next.body == "Home" && next.id != shown.id);
        // The stored password is known here and shown to nobody.
        assert_eq!(next.fields[0].kind, FieldKind::Secret { known: true });
        assert!(!format!("{next:?}").contains(STORED));
        p.network_view.close();
        assert!(p.first().is_none() && p.known.borrow().is_empty());
    }

    #[test]
    fn an_answer_only_reaches_the_question_it_was_typed_for() {
        let (p, _) = prompts();
        let (view, heard) = keyring_asks(&p, false);
        let id = p.first().unwrap().id;
        // The client asks again, or somebody else does, while the user presses Enter.
        view.close();
        polkit(&p);
        p.reply(id, secrets(&["hunter2"]), false, &[]);
        p.refuse(id);
        assert!(heard.borrow().is_empty() && p.first().is_some());
    }

    #[test]
    fn a_keyring_takes_one_answer_and_a_new_password_twice() {
        let (p, _) = prompts();
        let (_view, heard) = keyring_asks(&p, true);
        let id = p.first().unwrap().id;
        p.reply(id, secrets(&["one", "two"]), false, &[]);
        assert_eq!(*heard.borrow(), [MISMATCH]);
        let shown = p.first().unwrap();
        assert!(shown.open && shown.id == id && shown.wiggles == 1);
        p.reply(id, secrets(&["one", "one"]), true, &[]);
        p.reply(id, secrets(&["one", "one"]), true, &[]);
        assert_eq!(heard.borrow()[1..], ["password one true"]);
        assert!(
            !p.first().unwrap().open,
            "nothing more until the client goes on"
        );
    }

    #[test]
    fn the_lock_screen_keeps_an_approval_and_loses_the_rest() {
        let (p, _) = prompts();
        let view = polkit(&p);
        view.present(Place::LockScreen);
        assert!(p.approval().is_some());
        view.hide_overlay();
        assert!(p.approval().is_some() && p.first().is_some());
        view.leave_lock_screen();
        assert!(p.approval().is_none() && p.first().is_none());
        let view = polkit(&p);
        view.present(Place::Overlay);
        assert!(p.approval().is_none());
        view.hide_overlay();
        assert!(p.first().is_none());
    }

    #[test]
    fn a_permission_is_answered_once_and_denied_by_default() {
        let (p, answers) = prompts();
        p.shortcuts(Some((5, "no-such-app/".into())));
        let dialog = p.permission().unwrap();
        assert_eq!(dialog.title, "Allow this app to inhibit shortcuts?");
        assert_eq!(dialog.buttons[dialog.default].0, "Deny");
        let Cmd::Permit(id, Choice::Allow) = dialog.buttons[1].1 else {
            panic!("the second button allows");
        };
        p.permit(id + 1, Choice::Allow);
        assert!(answers.borrow().is_empty());
        p.permit(id, Choice::Deny);
        p.permit(id, Choice::Allow);
        assert_eq!(*answers.borrow(), [(5, false)]);
        assert!(p.permission().is_none());
    }

    fn portal_asks(p: &Prompts, options: &[(&str, glib::Variant)]) {
        let options: std::collections::HashMap<&str, glib::Variant> =
            options.iter().cloned().collect();
        let question = access::Question::parse("a.b", "Allow?", &options.to_variant());
        p.access.lock(false);
        p.access.ask(question.unwrap(), Box::new(|_| ()));
    }

    #[test]
    fn a_portals_buttons_say_what_it_says_or_else_grant_and_deny_access() {
        let _one = crate::test_dispatch_guard();
        let (p, _) = prompts();
        portal_asks(&p, &[]);
        let dialog = p.permission().unwrap();
        let labels = dialog.buttons.iter().map(|b| b.0).collect::<Vec<_>>();
        assert_eq!(
            (labels, dialog.default),
            (vec!["Deny Access", "Grant Access"], 0)
        );
        let (_, question) = p.asked().unwrap();
        assert_eq!((question.deny_label, question.grant_label), (None, None));
        p.access.end();

        let (p, _) = prompts();
        let supplied = [
            ("deny_label", "_No".to_variant()),
            ("grant_label", "Yes".to_variant()),
        ];
        portal_asks(&p, &supplied);
        let (_, question) = p.asked().unwrap();
        assert_eq!(question.deny_label.as_deref(), Some("No"));
        assert_eq!(question.grant_label.as_deref(), Some("Yes"));
        let dialog = p.permission().unwrap();
        assert!(matches!(dialog.buttons[0].1, Cmd::Permit(_, Choice::Deny)));
        p.access.end();
    }

    #[test]
    fn a_picked_choice_shows_and_the_question_keeps_its_number() {
        let _one = crate::test_dispatch_guard();
        let (p, _) = prompts();
        let choices = vec![("box", "A box", Vec::<(&str, &str)>::new(), "false")];
        portal_asks(&p, &[("choices", choices.to_variant())]);
        let (id, _) = p.asked().unwrap();
        p.pick(id, 0, "true");
        assert_eq!(
            p.asked().unwrap().1.choices[0].value,
            "false",
            "not seen yet"
        );
        p.access.on_screen(true);
        std::thread::sleep(std::time::Duration::from_millis(1050));
        p.pick(id + 1, 0, "true");
        assert_eq!(p.asked().unwrap().1.choices[0].value, "false");
        p.pick(id, 0, "true");
        let (same, question) = p.asked().unwrap();
        assert_eq!((same, question.choices[0].value.as_str()), (id, "true"));
        p.access.end();
    }

    #[test]
    fn locking_takes_the_shortcuts_question_away() {
        let (p, answers) = prompts();
        p.shortcuts(Some((5, "no-such-app/".into())));
        p.lock(true, false);
        assert!(p.permission().is_none() && answers.borrow().is_empty());
    }

    #[test]
    fn another_question_for_the_same_permission_has_another_number() {
        let (p, _) = prompts();
        let view = PermissionView {
            board: p.board.clone(),
            topic: Topic::Location,
            chosen: Rc::new(|_| ()),
        };
        view.show("Allow Maps?", "exact");
        let first = p.permission().unwrap().cancel;
        view.show("Allow Clock?", "city");
        assert_ne!(p.permission().unwrap().cancel, first);
        view.hide();
        assert!(p.permission().is_none());
    }

    #[test]
    fn the_agents_own_words_are_translated_and_a_clients_are_not() {
        let wifi = tuna_shell_agents::network_agent::wifi_message("Caf\u{e9} %s");
        assert_eq!(network_message(&wifi), wifi);
        let vpn = "Authentication is required to connect to “Work”";
        assert_eq!(network_message(vpn), vpn);
        assert_eq!(network_message(""), "");
        assert_eq!(network_label("Key"), "Key");
        assert_eq!(network_label("Gateway"), "Gateway");
        assert_eq!(network_title("Work VPN"), "Work VPN");
        assert_eq!(keyring_cancel("_Abort"), "_Abort");
        assert_eq!(keyring_cancel("Cancel"), "Cancel");
    }

    #[test]
    fn every_other_question_goes_before_the_matrix_set_up() {
        let (p, _) = prompts();
        matrix_setup::Board::put(&MatrixView(p.board.clone()), Prompt::default());
        assert!(p.first().is_none() && p.setup().is_some());
        polkit(&p);
        assert_ne!(p.first().unwrap().id, p.setup().unwrap().id);
    }
}
