//! Dialogs over the session or a window, Run a Command, and the window menu.

use std::sync::Arc;

use adw::icon::symbolic;
use adw::shell;
use rune::*;

use crate::direction;
use crate::end_session::BOOT_OPTIONS;
use crate::notices::Icon;
use crate::popups::Popup;
use crate::removal::Answer;
use crate::session::{Asker, Cmd, Cmds, Dialog, Ending, Files, Same, Session, Stuck, WindowMenu};
use crate::uninstall::text;
use crate::words::{ptr, ptrs, tr};

/// The width GNOME gives dialogs, without their padding.
const WIDTH: f32 = 352.0;
/// The same of the question before an app is uninstalled.
const REMOVE_WIDTH: f32 = 312.0;
/// The same of a question about files.
const FILES_WIDTH: f32 = 363.0;
/// The same of the dialog over a window.
const STUCK_WIDTH: f32 = 411.0;
/// The longest label of two buttons side by side, in letters of common width.
const SIDE_BY_SIDE: f32 = 12.0;
/// The room for the title, text, app and choices of a portal's question, which scroll when they
/// need more. It is what a title of two lines and the longest text take without choices.
const MIDDLE: f32 = 437.0;
/// What two buttons one under the other take more than side by side.
const STACKED: f32 = 55.0;
/// The room of the screen that is left for the buttons and the padding.
const AROUND: f32 = 140.0;

/// The card of a portal's question and what is written on it, when Dark Style is off: the colours
/// of libadwaita's dialogs. The rest of the shell stays dark.
const PAPER: u32 = 0xfafafb;
const PAPER_INK: u32 = 0x222226;
/// The keyboard's ring on that card: the shell's pale one doesn't show on it.
const PAPER_RING: u32 = 0x1c71d8;

/// Which colours a card is drawn in.
#[derive(Clone, Copy)]
struct Ink {
    light: bool,
}

impl Ink {
    const DARK: Self = Self { light: false };

    /// What is written on the card, `amount` of it over what is below.
    fn over(self, amount: f32) -> Color {
        match self.light {
            true => Color::srgb(PAPER_INK).alpha(amount),
            false => shell::tint(amount),
        }
    }
}

/// [`shell::modal_text`] in the card's colours.
fn paragraph(ink: Ink, content: &str, style: TextStyle) -> El {
    let words = text(content.to_owned()).font(style).color(ink.over(1.0));
    col()
        .w_full()
        .px(6.0)
        .mt(18.0)
        .child(words.align(Align::Center).w_full().wrap())
}

/// [`shell::modal_button`] on a light card, whose own words are white.
fn paper_button(ink: Ink, key: &str, label: &str) -> El {
    let words = shell::line(label, shell::bold()).color(ink.over(1.0));
    let button = row()
        .key(key.to_owned())
        .role("button")
        .label(label.to_owned())
        .focusable(true)
        .h((shell::bold().line_height + 14.0).max(43.0))
        .px(12.0)
        .items_center()
        .justify_center()
        .radius(9.0)
        .fill(ink.over(shell::pick(0.08, 0.16)))
        .hover_fill(ink.over(shell::pick(0.12, 0.2)))
        .focus_fill(Color::srgb(0x3584e4).alpha(0.15))
        .focus_ring(2.0, -2.0, Color::srgb(PAPER_RING))
        .child(words.a11y_hidden());
    match shell::look().high_contrast {
        true => button.border(1.0, ink.over(0.5)),
        false => button,
    }
}

/// About how wide a label is, in letters of common width.
fn letters(label: &str) -> f32 {
    let wide = |c| matches!(c, 'M' | 'W' | 'm' | 'w' | '@' | '%') || c >= '\u{1100}';
    label
        .chars()
        .map(|c| if wide(c) { 1.75 } else { 1.0 })
        .sum()
}

/// A check box or an option of a portal's question: a mark, and a label that wraps, which
/// [`shell::modal_check`]'s doesn't. [`shell::modal_radio`] has a second line, empty here.
fn control(ink: Ink, key: &str, role: &'static str, label: &str, on: bool) -> El {
    let check = role == "checkbox";
    let radius = if check { 6.0 } else { 10.0 };
    let dot = || match check {
        true => symbolic("object-select-symbolic", 14.0, Color::WHITE),
        false => el().size(8.0, 8.0).radius(4.0).fill(Color::WHITE),
    };
    let mark = col()
        .size(20.0, 20.0)
        .shrink_by(0.0)
        .items_center()
        .justify_center()
        .radius(radius)
        .children(on.then(dot));
    let mark = match on {
        true => mark.fill(Color::srgb(0x3584e4)),
        false => mark.border(2.0, ink.over(shell::pick(0.15, 0.5))),
    };
    let words = text(label.to_owned()).font(shell::body()).wrap_anywhere();
    let row = row()
        .key(key.to_owned())
        .role(role)
        .label(label.to_owned())
        .focusable(true)
        .checked(on)
        .w_full()
        .px(12.0)
        .py(10.0)
        .gap(4.0)
        .items_center()
        .radius(12.0)
        .hover_fill(ink.over(0.07))
        .child(mark)
        .child(
            words
                .color(ink.over(1.0))
                .grow(1.0)
                .min_w(0.0)
                .a11y_hidden(),
        );
    match ink.light {
        true => row.focus_ring(2.0, -2.0, Color::srgb(PAPER_RING)),
        false => row,
    }
}

/// A surface that can answer.
trait Answers: 'static {
    fn answer(&self, cmd: &Cmd);
}

impl Answers for Popup {
    fn answer(&self, cmd: &Cmd) {
        self.cmds.send(cmd.clone());
    }
}

impl Answers for Warning {
    fn answer(&self, cmd: &Cmd) {
        self.cmds.send(cmd.clone());
    }
}

impl Warning {
    fn stuck(&self) -> Option<&Stuck> {
        self.session.stuck.iter().find(|s| s.window == self.window)
    }
}

/// The dialog over one window that doesn't answer.
pub struct Warning {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub shown: bool,
    /// Whose it is. The surface keeps its last one while it goes away.
    pub window: u64,
}

/// Whether an app's data goes with it.
fn data_choice(delete: bool) -> El {
    let row = |key: &str, title, detail, on, answer| {
        shell::modal_radio(key, title, detail, on)
            .on_press(move |p: &mut Popup| p.cmds.send(Cmd::Remove(answer)))
    };
    let keep = row(
        "keep-data",
        text::KEEP_DATA,
        text::KEEP_DATA_SUBTITLE,
        !delete,
        Answer::DeleteData(false),
    );
    let gone = row(
        "delete-data",
        text::DELETE_DATA,
        text::DELETE_DATA_SUBTITLE,
        delete,
        Answer::DeleteData(true),
    );
    shell::modal_radios("App Data", [keep, gone])
}

/// The size of the pictures in the lists of a dialog.
pub const PICTURE: f32 = 64.0;

/// A list under its title. Each has a picture, a name and maybe something more. `key` tells it from
/// the dialog's other list.
fn list(
    key: &'static str,
    title: &str,
    rows: impl Iterator<Item = (El, String, Option<String>)>,
) -> [El; 2] {
    let rows = rows.map(|(picture, name, more)| {
        let more = more.map(|m| shell::line(m, shell::small(400.0)));
        let words = col()
            .grow(1.0)
            .min_w(0.0)
            .justify_center()
            .child(shell::line(name, shell::bold()))
            .children(more);
        row().w_full().gap(12.0).child(picture).child(words)
    });
    let list = col().w_full().mt(12.0).gap(6.0).children(rows);
    [
        shell::modal_text(title, shell::bold()),
        shell::scrolling(list.max_h(200.0), key, 0.0),
    ]
}

/// What is under the text of the dialog that ends the session, and in its list of people.
fn ending(ending: &Ending) -> (Vec<El>, Vec<El>) {
    let install = ending.install.map(|on| {
        let label = ptr("checkbox", "Install pending software updates");
        let check = shell::modal_check("install-updates", &label, on)
            .on_press(move |p: &mut Popup| p.cmds.send(Cmd::InstallUpdates(!on)));
        row().w_full().mt(18.0).justify_center().child(check)
    });
    let warning = ending.low_battery.then(|| {
        let text = tr("Low battery power: please plug in before installing updates");
        shell::modal_note(&text, true).mt(18.0)
    });
    let people = ending.people.iter().map(|(name, picture)| {
        let picture = match picture {
            Icon::Picture(picture) => el()
                .size(PICTURE, PICTURE)
                .radius(PICTURE / 2.0)
                .pixels(picture),
            _ => shell::avatar(PICTURE),
        };
        (picture, name.clone(), None)
    });
    let people = match ending.people.is_empty() {
        true => Vec::new(),
        false => list("people", &tr("Other users are logged in"), people).into(),
    };
    (install.into_iter().chain(warning).collect(), people)
}

/// How high the files of a question are together.
const FILES: f32 = 160.0;

/// The files a question is about. Only those in sight are built.
fn files(files: &Files) -> El {
    let count = files.names.len();
    let name = |p: &Popup, i: usize| {
        let files = p.session.files.as_ref();
        files
            .and_then(|f| f.names.get(i))
            .cloned()
            .unwrap_or_default()
    };
    let rows = col()
        .key("files")
        .w_full()
        .growth(GrowthSpec::default())
        .virtual_rows(
            count,
            23.0,
            |_: &Popup, i| i.to_string().into(),
            move |p: &Popup, i| {
                let words = text(name(p, i)).font(shell::body()).color(shell::tint(1.0));
                words.w_full().wrap().padding(2.0).role("listitem")
            },
        );
    let list = col()
        .w_full()
        .mt(18.0)
        .h(FILES)
        .fill(Color::srgb(0x1e1e1e))
        .child(rows);
    let list = list.role("list").label(files.label).focusable(true);
    shell::scrolling(list, "files-list", 0.0)
}

/// Light for a portal's question while Dark Style is known to be off.
fn ink(s: &Session, about: Option<&Asker>) -> Ink {
    match about {
        Some(_) => Ink {
            light: s.toggles.dark == Some(false),
        },
        None => Ink::DARK,
    }
}

/// The app a question is about: its icon, name and id.
fn asker(s: &Session, asker: &Asker) -> El {
    let ink = ink(s, Some(asker));
    let app = asker.app.as_deref().and_then(|id| s.app(id));
    let icon = match s.icon(app) {
        Some(icon) => el().size(PICTURE, PICTURE).pixels(icon),
        None => symbolic("application-x-executable-symbolic", PICTURE, ink.over(1.0)),
    };
    let name = app.map(|a| shell::line(a.name.clone(), shell::bold()).color(ink.over(1.0)));
    // All of it, however long: it is what an app can't choose as it likes.
    let id = text(asker.id.clone())
        .font(shell::small(400.0))
        .color(ink.over(0.7))
        .align(Align::Center)
        .w_full()
        .wrap_anywhere();
    col()
        .w_full()
        .mt(18.0)
        .gap(6.0)
        .items_center()
        .child(icon)
        .children(name)
        .child(id)
}

/// The size of the icon a portal names for its question.
const ICON: f32 = 32.0;

/// The icon a portal names for its question, if the theme has it.
fn question_icon(ink: Ink, asker: &Asker) -> Option<El> {
    let name = asker.icon.as_deref()?;
    adw::icon::lookup(name)?;
    let said = name.trim_end_matches("-symbolic").replace('-', " ");
    let picture = col()
        .key("question-icon")
        .role("img")
        .label(said)
        .child(symbolic(name, ICON, ink.over(1.0)));
    Some(col().w_full().mb(12.0).items_center().child(picture))
}

/// The label over a group of options: [`shell::modal_text`], but a long word wraps too.
fn caption(ink: Ink, label: &str) -> El {
    let words = text(label.to_owned())
        .font(shell::body())
        .color(ink.over(1.0));
    let words = words.align(Align::Center).w_full().wrap_anywhere();
    col().w_full().px(6.0).mt(18.0).child(words)
}

/// The choices of a portal's question: check boxes, and rows to pick one of.
fn choices(ink: Ink, asker: &Asker) -> impl Iterator<Item = El> + '_ {
    let number = asker.number;
    asker.choices.iter().enumerate().map(move |(i, choice)| {
        let pick = move |value: String| {
            move |p: &mut Popup| p.cmds.send(Cmd::PermitPick(number, i, value.clone()))
        };
        if choice.options.is_empty() {
            let on = choice.value == "true";
            let check = control(ink, &format!("choice-{i}"), "checkbox", &choice.label, on)
                .focus_ring_always()
                .on_press(pick((!on).to_string()));
            return col().w_full().mt(18.0).child(check);
        }
        let rows = choice.options.iter().enumerate().map(|(n, (id, label))| {
            let key = format!("choice-{i}-{n}");
            control(ink, &key, "radio", label, *id == choice.value)
                .focus_ring_always()
                .on_press(pick(id.clone()))
        });
        col()
            .w_full()
            .child(caption(ink, &choice.label))
            .child(radios(ink, &choice.label, rows))
    })
}

/// [`shell::modal_radios`], whose fill and lines are for a dark card.
fn radios(ink: Ink, label: &str, rows: impl Iterator<Item = El>) -> El {
    if !ink.light {
        return shell::modal_radios(label, rows).mt(8.0);
    }
    let mut list = col()
        .role("radiogroup")
        .label(label.to_owned())
        .w_full()
        .mt(8.0)
        .radius(12.0)
        .fill(ink.over(0.05));
    for (i, row) in rows.enumerate() {
        if i > 0 {
            list = list.child(el().w_full().h(1.0).fill(ink.over(0.15)));
        }
        list = list.child(row);
    }
    list
}

/// The card of a dialog, with more under its text and before its buttons.
fn card<S: Answers>(
    s: &Session,
    dialog: &Dialog,
    (under, more): (Vec<El>, Vec<El>),
    width: f32,
    boot_menu: bool,
    // The portal's question, when this dialog is it.
    about: Option<&Asker>,
) -> El {
    // Only a portal's question follows the style.
    let ink = ink(s, about);
    let text = |body: &str| paragraph(ink, body, shell::body());
    let texts: Vec<El> = match (s.delete_data, &s.files) {
        (Some(_), _) => vec![text(&dialog.body).mt(12.0)],
        (None, Some(_)) => dialog.body.split("\n\n").map(text).collect(),
        (None, None) => vec![text(&dialog.body)],
    };
    // A portal's own labels take the place of ours.
    let supplied = |i: usize| about?.labels.get(i)?.as_deref();
    // Long ones, one under the other: none is cut.
    let long = |(i, (label, _)): (usize, &(&str, Cmd))| {
        letters(supplied(i).unwrap_or(label)) > SIDE_BY_SIDE
    };
    let stacked = about.is_some() && dialog.buttons.iter().enumerate().any(long);
    let title = shell::modal_title(&dialog.title).color(ink.over(1.0));
    let mut card =
        direction::read(shell::modal_card(&dialog.title, width)).description(dialog.body.clone());
    if ink.light {
        card = card.fill(Color::srgb(PAPER));
    }
    card = match about {
        // What a portal says is as long as it likes: it scrolls, the buttons stay in sight.
        Some(about) => {
            let scale = shell::look().text_scale.max(1.0);
            let taken = if stacked { STACKED } else { 0.0 };
            let room = (MIDDLE - taken) * scale;
            let room = room.min(s.screen.1 - AROUND * scale - taken);
            let middle = col().w_full().min_h(0.0).max_h(room);
            let middle = middle.children(question_icon(ink, about));
            let middle = middle.child(title.wrap_anywhere());
            let middle = middle.children(texts).children(under);
            // A key for each question: the next one starts at its top.
            let asked = col().key(format!("asked-{}", about.number)).w_full();
            let middle = shell::scrolling_in(middle, "question", 0.0, ink.over(1.0));
            card.max_h(s.screen.1).child(asked.child(middle))
        }
        None => card.child(title).children(texts).children(under),
    };
    if !dialog.busy.is_empty() {
        let rows = dialog.busy.iter().map(|busy| {
            let app = s.app(&busy.app);
            let name = app.map_or(busy.app.clone(), |a| a.name.clone());
            let icon = match s.icon(app) {
                Some(icon) => el().size(PICTURE, PICTURE).pixels(icon),
                None => symbolic(
                    "application-x-executable-symbolic",
                    PICTURE,
                    shell::tint(1.0),
                ),
            };
            (icon, name, Some(busy.reason.clone()))
        });
        let title = tr("Some applications are busy or have unsaved work");
        card = card.children(list("busy", &title, rows));
    }
    card = card.children(more);
    let buttons = dialog.buttons.iter().enumerate().map(|(i, (label, cmd))| {
        // The boot menu takes the place of the button to restart.
        let (label, cmd, key) = match cmd {
            Cmd::EndSession(Some(_)) if boot_menu => {
                let label = ptrs("button", BOOT_OPTIONS);
                (label, Cmd::BootOptions, "boot-options".to_owned())
            }
            _ => (*label, cmd.clone(), format!("answer-{i}")),
        };
        let label = supplied(i).unwrap_or(label);
        let button = match cmd {
            Cmd::Remove(Answer::Uninstall) => shell::modal_destructive(&key, label),
            Cmd::CloudAnswer(_, true) if s.files.as_ref().is_some_and(|f| f.destructive) => {
                shell::modal_destructive(&key, label)
            }
            _ if ink.light => paper_button(ink, &key, label),
            _ => shell::modal_button(&key, label),
        };
        button
            .focus_ring_always()
            .on_press(move |p: &mut S| p.answer(&cmd))
    });
    let cancel = dialog.cancel.clone();
    let buttons = match stacked {
        true => col().w_full().mt(24.0).gap(12.0).children(buttons),
        false => shell::modal_buttons(buttons),
    };
    card.child(buttons)
        .modal(false, move |p: &mut S| p.answer(&cancel))
}

/// The key of the button Enter presses.
pub fn default_button(dialog: &Dialog) -> String {
    format!("answer-{}", dialog.default)
}

pub fn over(size: (f32, f32), shade: El, card: El) -> El {
    over_keys(size, 0.0, shade, card)
}

/// The same, with the card in the middle of what an on-screen keyboard this high leaves. One that is
/// higher than that starts at the top.
pub fn over_keys(size: (f32, f32), keys: f32, shade: El, card: El) -> El {
    let page = col()
        .size(size.0, size.1)
        .pb(keys)
        .items_center()
        .child(shade)
        .child(el().grow(1.0))
        .child(card)
        .child(el().grow(1.0));
    shell::fading(page.key("page")).hit()
}

pub fn dialog(p: &Popup, cx: &mut Cx<Popup>) -> El {
    asking(p, p.session.dialog.as_ref(), true, cx)
}

/// This dialog over all of the screen. What the session tells beside its `own` dialog, such as the
/// choice to delete data or who else is signed in, belongs to no other.
pub fn asking(p: &Popup, dialog: Option<&Dialog>, own: bool, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let Some(dialog) = dialog.filter(|_| p.shown) else {
        return el();
    };
    let (w, h) = p.session.screen;
    let about = p.session.asker.as_ref().filter(|_| own);
    let (more, width) = match (p.session.delete_data, &p.session.ending) {
        _ if !own => (Default::default(), WIDTH),
        (Some(delete), _) => ((Vec::new(), vec![data_choice(delete)]), REMOVE_WIDTH),
        _ if let Some(about) = &p.session.files => {
            let some = !about.names.is_empty();
            (
                (some.then(|| files(about)).into_iter().collect(), Vec::new()),
                FILES_WIDTH,
            )
        }
        (None, Some(more)) => (ending(more), WIDTH),
        (None, None) => {
            let who = about.map(|a| asker(&p.session, a));
            let ink = ink(&p.session, about);
            let choices = about.into_iter().flat_map(|a| choices(ink, a));
            (
                (who.into_iter().chain(choices).collect(), Vec::new()),
                WIDTH,
            )
        }
    };
    let ending = p.session.ending.as_ref().filter(|_| own && p.alt);
    let boot_menu = ending.is_some_and(|e| e.boot_menu);
    let card = card::<Popup>(&p.session, dialog, more, width, boot_menu, about);
    over((w, h), shell::modal_shade(w, h), card)
}

pub fn stuck(p: &Warning, cx: &mut Cx<Warning>) -> El {
    shell::focus_ring(cx);
    let Some(stuck) = p.stuck().filter(|_| p.shown) else {
        return el();
    };
    let [.., w, h] = stuck.at;
    let shade = el()
        .absolute(0.0, 0.0)
        .size(w, h)
        .fill(Color::srgb(0).alpha(0.3));
    over(
        (w, h),
        shade,
        card::<Warning>(
            &p.session,
            &stuck.dialog,
            Default::default(),
            STUCK_WIDTH,
            false,
            None,
        ),
    )
}

/// The Run a Command dialog.
pub struct Run {
    pub session: Arc<Session>,
    pub cmds: Cmds,
    pub shown: bool,
    pub edit: TextEdit,
    /// Which of the earlier commands is in the field, and what was in it before.
    past: Option<(usize, String)>,
    completed: Option<Same<(String, String)>>,
}

impl Run {
    pub fn new(cmds: Cmds) -> Self {
        Self {
            session: Arc::default(),
            cmds,
            shown: false,
            edit: TextEdit::default(),
            past: None,
            completed: None,
        }
    }

    pub fn open(&mut self, tx: &mut Tx) {
        self.edit = TextEdit::default();
        self.past = None;
        tx.focus_when_shown("command", false);
    }

    pub fn set(&mut self, session: Arc<Session>) {
        let completion = session.run.as_ref().and_then(|r| r.completion.clone());
        self.session = session;
        if completion == self.completed {
            return;
        }
        self.completed = completion;
        // Typing may have gone on.
        if let Some(done) = &self.completed
            && done.0 == self.edit.text
        {
            let text = format!("{}{}", done.0, done.1);
            self.fill(text);
        }
    }

    /// Puts something else in the field, with the caret after it.
    fn fill(&mut self, text: String) {
        // A new edit would lose the caret.
        let end = text.len();
        self.edit.replace_text(text);
        self.edit.set_caret(end);
    }

    fn run(&mut self, terminal: bool) {
        self.cmds.send(match self.edit.text.trim() {
            "" => Cmd::CloseRun,
            line => Cmd::Run(line.to_owned(), terminal),
        });
    }

    /// Goes through the earlier commands and back to what was typed.
    fn step(&mut self, back: bool) {
        let history = match &self.session.run {
            Some(run) => &run.history,
            None => return,
        };
        let (at, typed) = match self.past.take() {
            Some(past) => past,
            None => (history.len(), self.edit.text.clone()),
        };
        let at = match back {
            true => at.saturating_sub(1),
            false => (at + 1).min(history.len()),
        };
        let text = history.get(at).unwrap_or(&typed).clone();
        self.past = (at < history.len()).then_some((at, typed));
        self.fill(text);
    }
}

fn run_key(r: &mut Run, key: &KeyEvent, _: &mut Tx) -> bool {
    match key.key {
        Key::Escape => r.cmds.send(Cmd::CloseRun),
        Key::Tab => r.cmds.send(Cmd::CompleteRun(r.edit.text.to_string())),
        Key::Up => r.step(true),
        Key::Down => r.step(false),
        Key::Enter if key.mods.ctrl => r.run(true),
        _ => return false,
    }
    true
}

pub fn run(r: &Run, cx: &mut Cx<Run>) -> El {
    shell::focus_ring(cx);
    let Some(run) = r.session.run.as_ref().filter(|_| r.shown) else {
        return el();
    };
    let field = text_input(&r.edit, shell::body())
        .key("command")
        .label(tr("Run a Command"))
        .single_line()
        .grow(1.0)
        .color(shell::tint(0.98))
        .on_edit(|r: &mut Run| &mut r.edit)
        .on_submit(|r: &mut Run, _| r.run(false))
        .on_key_preview(run_key);
    let hint = run.error.clone();
    let hint = text(hint.unwrap_or_else(|| tr("Press ESC to close")))
        .font(shell::small(400.0))
        .color(Color::srgb(0xc4c4c7))
        .align(Align::Center)
        .w_full()
        .wrap()
        .mt(12.0)
        .role("status");
    let card = direction::read(shell::modal_card(&tr("Run a Command"), WIDTH))
        .pb(6.0)
        .child(shell::modal_title(&tr("Run a Command")))
        .child(shell::modal_entry().mt(11.0).child(field))
        .child(hint);
    let (w, h) = r.session.screen;
    over((w, h), shell::modal_shade(w, h), card)
}

/// Wide enough for the longest of GNOME's rows.
fn menu_width() -> f32 {
    (261.0 * shell::look().text_scale.max(1.0)).round()
}
/// The border and padding of the menu.
const MENU_AROUND: f32 = 7.0;

fn menu_height(menu: &WindowMenu) -> f32 {
    let height = |row: &Option<_>| match row {
        Some(_) => shell::window_menu_row_height(),
        None => shell::WINDOW_MENU_LINE,
    };
    menu.rows.iter().map(height).sum::<f32>() + 2.0 * MENU_AROUND
}

/// Where the menu goes to be all on the screen, a little below the pointer if it can.
fn menu_at(menu: &WindowMenu, screen: (f32, f32)) -> (f32, f32) {
    let fit = |at: f32, size: f32, screen: f32| at.min(screen - size).max(0.0);
    let (x, y) = menu.at;
    (
        fit(x, menu_width(), screen.0),
        fit(y + MENU_AROUND, menu_height(menu), screen.1),
    )
}

/// The size of the monitor that the menu is on.
pub fn menu_screen(s: &Session, menu: &WindowMenu) -> (f32, f32) {
    menu.monitor.as_ref().map_or(s.screen, |(_, size)| *size)
}

pub fn window_menu(p: &Popup, cx: &mut Cx<Popup>) -> El {
    shell::focus_ring(cx);
    let Some(menu) = p.session.window_menu.as_ref().filter(|_| p.shown) else {
        return el();
    };
    let rows = menu.rows.iter().enumerate().map(|(i, row)| match row {
        None => shell::window_menu_line(),
        Some(row) => {
            let cmd = row.cmd.clone();
            let icon = row.icon.map(|i| symbolic(i, 16.0, shell::tint(1.0)));
            shell::window_menu_row(&format!("row-{i}"), row.label, row.enabled, row.checked)
                .children(icon)
                .on_press(move |p: &mut Popup| p.cmds.send(cmd.clone()))
        }
    });
    let (w, h) = menu_screen(&p.session, menu);
    let (x, y) = menu_at(menu, (w, h));
    let card = direction::read(shell::window_menu("Window Menu"))
        .absolute(x, y)
        .w(menu_width())
        .children(rows);
    let close = |p: &mut Popup| p.cmds.send(Cmd::CloseWindowMenu(None));
    // The surface takes the pointer only where this asks for it: all of it, so that a click
    // outside the menu closes it and none reaches the window under it.
    el().size(w, h)
        .hit()
        .child(shell::appearing(card).modal(true, close))
}

/// Up and down go through the menu's rows.
pub fn menu_key(p: &mut Popup, key: &KeyEvent, tx: &mut Tx) -> bool {
    let Some(menu) = &p.session.window_menu else {
        return false;
    };
    let rows: Vec<usize> = (0..menu.rows.len())
        .filter(|i| menu.rows[*i].as_ref().is_some_and(|r| r.enabled))
        .collect();
    let at = tx
        .focused()
        .and_then(|k| k.rsplit("row-").next()?.parse().ok())
        .and_then(|i: usize| rows.iter().position(|r| *r == i));
    let next = match (&key.key, at) {
        (Key::Down, Some(at)) => (at + 1) % rows.len(),
        (Key::Up, Some(at)) => (at + rows.len() - 1) % rows.len(),
        (Key::Down, None) => 0,
        (Key::Up, None) => rows.len() - 1,
        _ => return false,
    };
    tx.focus(format!("row-{}", rows[next]), true);
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::session::WindowRow;

    #[test]
    fn window_menu_stays_on_the_screen() {
        let row = WindowRow {
            label: "Hide",
            enabled: true,
            checked: false,
            icon: None,
            cmd: Cmd::CloseWindowMenu(None),
        };
        let menu = |at| WindowMenu {
            at,
            monitor: None,
            rows: vec![Some(row.clone()), None],
        };
        assert_eq!(menu_height(&menu((0.0, 0.0))), 37.0 + 19.0 + 14.0);
        let at = |at| menu_at(&menu(at), (1280.0, 800.0));
        assert_eq!(at((100.0, 50.0)), (100.0, 57.0));
        assert_eq!(at((1270.0, 790.0)), (1019.0, 730.0));
        assert_eq!(at((-5.0, -5.0)), (0.0, 2.0));
    }

    #[test]
    fn run_goes_back_to_what_was_typed() {
        let (send, _keep) = async_channel::unbounded();
        let mut run = Run::new(Cmds(send, async_channel::unbounded().0));
        run.session = Arc::new(Session {
            run: Some(crate::session::RunCommand {
                error: None,
                history: vec!["old".into(), "new".into()],
                completion: None,
            }),
            ..Default::default()
        });
        run.edit = TextEdit::new("typed");
        let mut text = |back| {
            run.step(back);
            run.edit.text.clone()
        };
        assert_eq!([true, true, true].map(&mut text), ["new", "old", "old"]);
        assert_eq!(
            [false, false, false].map(&mut text),
            ["new", "typed", "typed"]
        );
    }
}
