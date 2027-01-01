//! Fuzz model of the shell's extension request handling (issue #1904).
//!
//! Protocol framing and validation are covered by the `control_*` targets
//! and the broker's unit tests. "An extension cannot take down the shell"
//! also depends on what happens *after* a valid request is accepted: the
//! shell-side lifecycle registry, the contribution map's quota and the menu
//! and toggle state the shell draws. This model feeds arbitrary request
//! sequences (after the mandatory hello) through the real
//! [`tuna_extension::broker::Session`] and the shell's real lifecycle
//! registry (compiled from `crates/shell-common/src/extensions/registry.rs`,
//! which is toolkit-free), applying the actions the shell would perform.
//!
//! After every operation it asserts the bounds the shell promises: at most
//! [`MAX_CONTRIBUTIONS`] live contributions, bounded menu items and text,
//! themed icon names and keys, contributions only for granted capabilities,
//! and tray-superseding rules only from running extensions that declared and
//! still hold `supersede-tray-items`. Nothing here may panic.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use arbitrary::Arbitrary;
use tuna_extension::broker::{Contribution, Outcome, Session};
use tuna_extension::capability::Capability;
use tuna_extension::discovery::{Found, Installed, Origin};
use tuna_extension::limits::{
    valid_icon_name, valid_key, valid_text, MAX_BODY, MAX_CONTRIBUTIONS, MAX_MENU_ITEMS, MAX_TEXT,
};
use tuna_extension::protocol::{
    Event, IndicatorArea, MenuItem, MenuItemKind, PanelBox, PanelPlacement, Request,
};
use tuna_extension::tray::SupersedeRule;
use tuna_extension::{Manifest, API_VERSION};

use crate::extension_registry::{Action, Registry, Settings, State};

/// The extensions the model installs. One has every capability and two tray
/// supersede rules; the other only supersedes a tray item.
const IDS: [&str; 2] = ["org.fuzz.One", "org.fuzz.Two"];
const TRAY_RULES: usize = 2;

/// Upper bound on operations per input. libFuzzer already bounds the input
/// bytes; this keeps a single case from spending the whole time budget on
/// one enormous structured sequence.
const MAX_OPS: usize = 512;

#[derive(Debug, Clone, Arbitrary)]
pub struct SequenceInput {
    pub ops: Vec<Op>,
}

#[derive(Debug, Clone, Arbitrary)]
pub enum Op {
    /// A request on one of the installed extensions.
    Request { extension: u8, request: FuzzRequest },
    /// A manifest/settings rescan, as a settings change or a disk change.
    Reconcile(FuzzSettings),
    /// A backoff timer firing.
    RestartDue { extension: u8 },
    /// The Extensions window's Restart.
    ManualRestart { extension: u8 },
    /// The shell's five-second heartbeat.
    Ping,
    /// Advance the clock by this many milliseconds (rate/notification
    /// buckets and restart windows depend on it).
    Advance { millis: u32 },
    /// A user pressing an indicator/toggle, or choosing a menu row.
    Press {
        extension: u8,
        key: String,
        active: bool,
    },
    MenuItem {
        extension: u8,
        key: String,
        item: String,
    },
}

#[derive(Debug, Clone, Arbitrary)]
pub struct FuzzSettings {
    pub enabled: [bool; IDS.len()],
    pub disable_user_extensions: bool,
    /// Bit `n` revokes `Capability::ALL[n]` for each extension.
    pub revoked: [u16; IDS.len()],
}

#[derive(Debug, Clone, Arbitrary)]
pub enum FuzzRequest {
    Hello {
        api: u32,
        id: String,
    },
    SetIndicator {
        key: String,
        icon: String,
        label: String,
        tooltip: String,
        area: FuzzArea,
    },
    SetPanelMenu {
        key: String,
        icon: String,
        label: String,
        tooltip: String,
        items: Vec<FuzzMenuItem>,
        placement: Option<FuzzPlacement>,
    },
    SetToggle {
        key: String,
        title: String,
        subtitle: String,
        icon: String,
        active: bool,
        menu_title: String,
        items: Vec<FuzzMenuItem>,
    },
    Remove {
        key: String,
    },
    Notify {
        title: String,
        body: String,
        icon: String,
    },
    Pong {
        serial: u64,
    },
}

#[derive(Debug, Clone, Copy, Arbitrary)]
pub enum FuzzArea {
    Panel,
    QuickSettings,
}

#[derive(Debug, Clone, Copy, Arbitrary)]
pub enum FuzzBox {
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, Copy, Arbitrary)]
pub struct FuzzPlacement {
    #[arbitrary(with = |u: &mut arbitrary::Unstructured<'_>| u.arbitrary::<FuzzBox>().map(PanelBox::from))]
    pub panel_box: PanelBox,
    pub position: u32,
}

#[derive(Debug, Clone, Copy, Arbitrary)]
pub enum FuzzMenuItemKind {
    Action,
    Check,
    Radio,
    Header,
    Separator,
    // Added within API 1 (#1991); last, so older seeds keep their kinds.
    Submenu,
    Slider,
    Segment,
    Gauge,
    Switch,
    Progress,
}

#[derive(Debug, Clone, Arbitrary)]
pub struct FuzzMenuItem {
    pub id: String,
    pub label: String,
    pub icon: String,
    pub kind: FuzzMenuItemKind,
    pub checked: bool,
    pub sensitive: bool,
    pub detail: String,
    pub detail_icon: String,
    /// A submenu row's id, or empty for a top-level row.
    pub parent: String,
    /// A slider's or a gauge's level.
    pub value: u8,
    pub subtitle: String,
    /// A progress row's fraction, out of range and NaN included.
    pub fraction: Option<f64>,
}

impl From<FuzzArea> for IndicatorArea {
    fn from(area: FuzzArea) -> Self {
        match area {
            FuzzArea::Panel => IndicatorArea::Panel,
            FuzzArea::QuickSettings => IndicatorArea::QuickSettings,
        }
    }
}

impl From<FuzzBox> for PanelBox {
    fn from(panel_box: FuzzBox) -> Self {
        match panel_box {
            FuzzBox::Left => PanelBox::Left,
            FuzzBox::Center => PanelBox::Center,
            FuzzBox::Right => PanelBox::Right,
        }
    }
}

impl From<FuzzMenuItemKind> for MenuItemKind {
    fn from(kind: FuzzMenuItemKind) -> Self {
        match kind {
            FuzzMenuItemKind::Action => MenuItemKind::Action,
            FuzzMenuItemKind::Check => MenuItemKind::Check,
            FuzzMenuItemKind::Radio => MenuItemKind::Radio,
            FuzzMenuItemKind::Header => MenuItemKind::Header,
            FuzzMenuItemKind::Separator => MenuItemKind::Separator,
            FuzzMenuItemKind::Submenu => MenuItemKind::Submenu,
            FuzzMenuItemKind::Slider => MenuItemKind::Slider,
            FuzzMenuItemKind::Segment => MenuItemKind::Segment,
            FuzzMenuItemKind::Gauge => MenuItemKind::Gauge,
            FuzzMenuItemKind::Switch => MenuItemKind::Switch,
            FuzzMenuItemKind::Progress => MenuItemKind::Progress,
        }
    }
}

impl From<&FuzzMenuItem> for MenuItem {
    fn from(item: &FuzzMenuItem) -> Self {
        MenuItem {
            id: item.id.clone(),
            label: item.label.clone(),
            icon: item.icon.clone(),
            kind: item.kind.into(),
            checked: item.checked,
            sensitive: item.sensitive,
            detail: item.detail.clone(),
            detail_icon: item.detail_icon.clone(),
            parent: item.parent.clone(),
            value: item.value,
            copy: String::new(),
            show_applications: false,
            subtitle: item.subtitle.clone(),
            fraction: item.fraction,
        }
    }
}

impl From<&FuzzRequest> for Request {
    fn from(request: &FuzzRequest) -> Self {
        match request {
            FuzzRequest::Hello { api, id } => Request::Hello {
                api: *api,
                id: id.clone(),
            },
            FuzzRequest::SetIndicator {
                key,
                icon,
                label,
                tooltip,
                area,
            } => Request::SetIndicator {
                key: key.clone(),
                icon: icon.clone(),
                label: label.clone(),
                tooltip: tooltip.clone(),
                area: (*area).into(),
                tone: Default::default(),
            },
            FuzzRequest::SetPanelMenu {
                key,
                icon,
                label,
                tooltip,
                items,
                placement,
            } => Request::SetPanelMenu {
                key: key.clone(),
                icon: icon.clone(),
                label: label.clone(),
                tooltip: tooltip.clone(),
                items: items.iter().map(MenuItem::from).collect(),
                placement: placement.map(|p| PanelPlacement {
                    panel_box: p.panel_box,
                    position: p.position,
                }),
                tone: Default::default(),
            },
            FuzzRequest::SetToggle {
                key,
                title,
                subtitle,
                icon,
                active,
                menu_title,
                items,
            } => Request::SetToggle {
                key: key.clone(),
                title: title.clone(),
                subtitle: subtitle.clone(),
                icon: icon.clone(),
                active: *active,
                menu_title: menu_title.clone(),
                items: items.iter().map(MenuItem::from).collect(),
                tone: Default::default(),
            },
            FuzzRequest::Remove { key } => Request::Remove { key: key.clone() },
            FuzzRequest::Notify { title, body, icon } => Request::Notify {
                title: title.clone(),
                body: body.clone(),
                icon: icon.clone(),
                id: String::new(),
                actions: Vec::new(),
            },
            FuzzRequest::Pong { serial } => Request::Pong { serial: *serial },
        }
    }
}

fn manifest(id: &str, capabilities: &[Capability], supersede_rules: usize) -> Manifest {
    let caps: Vec<String> = capabilities
        .iter()
        .map(|c| format!("\"{}\"", c.as_str()))
        .collect();
    let mut text = format!(
        "id = \"{id}\"\nname = \"Fuzz {id}\"\nexec = \"/bin/true\"\napi = 1\ncapabilities = [{}]\n",
        caps.join(", ")
    );
    for index in 0..supersede_rules {
        text.push_str(&format!("[[supersedes-tray-item]]\nid = \"app{index}\"\n"));
    }
    Manifest::parse(&text, Path::new(&format!("/fuzz/{id}.toml")), true)
        .expect("fixed fuzz manifest is valid")
}

fn installed() -> Found {
    let one = manifest(
        IDS[0],
        &[
            Capability::AddIndicator,
            Capability::AddPanelMenu,
            Capability::AddQuickSettingsToggle,
            Capability::SendNotification,
            Capability::SupersedeTrayItems,
        ],
        TRAY_RULES,
    );
    let two = manifest(IDS[1], &[Capability::SupersedeTrayItems], 1);
    let extensions = [(IDS[0], one, Origin::System), (IDS[1], two, Origin::System)]
        .into_iter()
        .map(|(id, manifest, origin)| {
            (
                id.to_owned(),
                Installed {
                    manifest,
                    path: PathBuf::from(format!("/fuzz/{id}.toml")),
                    origin,
                },
            )
        })
        .collect();
    Found {
        extensions,
        problems: Vec::new(),
    }
}

fn enabled_settings() -> Settings {
    Settings {
        enabled: IDS.iter().map(|id| (*id).to_owned()).collect(),
        developing: BTreeSet::new(),
        disable_user_extensions: false,
        revoked: BTreeMap::new(),
    }
}

fn settings(spec: &FuzzSettings) -> Settings {
    let mut result = Settings {
        enabled: IDS
            .iter()
            .zip(spec.enabled)
            .filter(|(_, enabled)| *enabled)
            .map(|(id, _)| (*id).to_owned())
            .collect(),
        developing: BTreeSet::new(),
        disable_user_extensions: spec.disable_user_extensions,
        revoked: BTreeMap::new(),
    };
    for (id, bits) in IDS.iter().zip(spec.revoked) {
        let revoked: BTreeSet<Capability> = Capability::ALL
            .into_iter()
            .enumerate()
            .filter(|(index, _)| bits & (1 << index) != 0)
            .map(|(_, capability)| capability)
            .collect();
        if !revoked.is_empty() {
            result.revoked.insert((*id).to_owned(), revoked);
        }
    }
    result
}

fn id_for(extension: u8) -> &'static str {
    IDS[usize::from(extension) % IDS.len()]
}

/// One live connection, as `Host::conns` holds it.
struct Conn {
    generation: u64,
    session: Session,
}

struct Model {
    registry: Registry,
    settings: Settings,
    conns: BTreeMap<String, Conn>,
    generations: BTreeMap<String, u64>,
    tray_rules: Vec<SupersedeRule>,
    /// Launches whose hello arrives after the current action batch, as
    /// the shell's asynchronous reader thread delivers it.
    pending_welcomes: Vec<(String, u64)>,
    now: Instant,
}

impl Model {
    fn new() -> Self {
        let mut model = Self {
            registry: Registry::default(),
            settings: enabled_settings(),
            conns: BTreeMap::new(),
            generations: BTreeMap::new(),
            tray_rules: Vec::new(),
            pending_welcomes: Vec::new(),
            now: Instant::now(),
        };
        let actions = model
            .registry
            .reconcile(installed(), model.settings.clone());
        model.apply(actions, 0);
        model.settle();
        model.check();
        model
    }

    /// Perform the registry's actions the way `Host::run` does, except
    /// restarts are applied immediately instead of after their backoff.
    fn apply(&mut self, actions: Vec<Action>, depth: usize) {
        assert!(depth < 64, "registry actions must not recurse forever");
        for action in actions {
            match action {
                Action::Launch { id, generation } => self.launch(&id, generation),
                Action::Stop { id, generation } => {
                    if self
                        .conns
                        .get(&id)
                        .is_some_and(|conn| conn.generation == generation)
                    {
                        self.conns.remove(&id);
                    }
                }
                Action::RestartAfter {
                    id,
                    generation,
                    delay,
                } => {
                    assert!(
                        delay <= Duration::from_secs(4),
                        "restart backoff stays bounded"
                    );
                    let actions = self.registry.restart_due(&id, generation);
                    self.apply(actions, depth + 1);
                }
                Action::Notice { title, body, .. } => {
                    assert!(!title.is_empty(), "a failure notice has a title");
                    assert!(!body.is_empty(), "a failure notice says why");
                }
                Action::TrayRules(rules) => self.tray_rules = rules,
            }
        }
    }

    fn launch(&mut self, id: &str, generation: u64) {
        let previous = self.generations.insert(id.to_owned(), generation);
        assert!(
            previous.is_none_or(|previous| previous < generation),
            "a launch uses a fresh generation"
        );
        let entry = self
            .registry
            .entry(id)
            .unwrap_or_else(|| panic!("launch for unknown extension {id}"));
        assert_eq!(
            entry.generation, generation,
            "the registry and launch agree on generation"
        );
        let manifest = entry.installed.manifest.clone();
        let revoked = self.registry.revoked(id);
        let mut session = Session::new(&manifest, &revoked, self.now);
        let hello = Request::Hello {
            api: API_VERSION,
            id: id.to_owned(),
        };
        let frame = serde_json::to_vec(&hello).expect("hello serializes");
        match session.handle_frame(&frame, self.now) {
            Ok(Outcome::Welcome(Event::Welcome { api, granted, .. })) => {
                assert_eq!(api, API_VERSION);
                let expected: BTreeSet<Capability> = manifest
                    .capabilities
                    .difference(&revoked)
                    .copied()
                    .collect();
                assert_eq!(granted.into_iter().collect::<BTreeSet<_>>(), expected);
            }
            other => panic!("hello must be welcomed: {other:?}"),
        }
        self.conns.insert(
            id.to_owned(),
            Conn {
                generation,
                session,
            },
        );
        self.pending_welcomes.push((id.to_owned(), generation));
    }

    /// Deliver the hellos the shell's reader threads would have delivered
    /// after the action batch: `Host::run` launches first, and the
    /// registry only sees `welcomed` when the extension's first frame
    /// arrives. A connection stopped in the same batch never welcomes.
    fn settle(&mut self) {
        for _ in 0..64 {
            if self.pending_welcomes.is_empty() {
                return;
            }
            let pending = std::mem::take(&mut self.pending_welcomes);
            for (id, generation) in pending {
                if !self
                    .conns
                    .get(&id)
                    .is_some_and(|conn| conn.generation == generation)
                {
                    continue;
                }
                let actions = self.registry.welcomed(&id, generation);
                self.apply(actions, 0);
            }
        }
        panic!("welcome/restart actions did not settle");
    }

    fn request(&mut self, id: &str, request: &FuzzRequest) {
        let Some(conn) = self.conns.get_mut(id) else {
            // The extension is off (disabled, failed, or mid-restart
            // without an immediate relaunch in this model): the shell
            // would not deliver a frame to it.
            return;
        };
        let generation = conn.generation;
        let request = Request::from(request);
        let frame = match serde_json::to_vec(&request) {
            Ok(frame) if frame.len() <= tuna_extension::limits::MAX_FRAME => frame,
            // `write_frame` refuses an oversized body too; the broker
            // would see `FrameTooLarge` if a peer ignored that.
            _ => return,
        };
        let outcome = conn.session.handle_frame(&frame, self.now);
        self.check();
        match outcome {
            Ok(Outcome::Upsert(key)) => {
                assert!(valid_key(&key), "an accepted key is valid");
                assert!(
                    self.conns[id].session.contribution(&key).is_some(),
                    "upsert left a contribution"
                );
            }
            Ok(Outcome::Removed(key)) => {
                assert!(
                    self.conns[id].session.contribution(&key).is_none(),
                    "removed contribution is gone"
                );
            }
            Ok(Outcome::Notify {
                title, body, icon, ..
            }) => {
                assert!(!title.is_empty(), "a notification has a title");
                assert!(valid_text(&title, MAX_TEXT, false));
                assert!(valid_text(&body, MAX_BODY, true));
                assert!(icon.is_empty() || valid_icon_name(&icon));
            }
            Ok(Outcome::CopySecret(_)) => assert!(
                self.conns[id]
                    .session
                    .granted()
                    .contains(&Capability::SetClipboard),
                "a secret needs its granted capability"
            ),
            Ok(
                Outcome::Nothing
                | Outcome::Subscribed
                | Outcome::SearchResults(_)
                | Outcome::Reply(_)
                | Outcome::Welcome(_),
            ) => {}
            Err(fault) => {
                let actions = self.registry.failed(id, generation, &fault, self.now);
                self.apply(actions, 0);
            }
        }
        self.settle();
        self.check();
    }

    fn press(&mut self, id: &str, key: &str, active: bool) {
        let Some(conn) = self.conns.get(id) else {
            return;
        };
        let event = conn.session.press(key, active);
        if let Some(Event::Activate { key, .. }) = &event {
            assert!(conn.session.contribution(key).is_some());
        }
        assert!(
            event.is_none() || matches!(event, Some(Event::Activate { .. })),
            "a press reports an activation"
        );
    }

    fn menu_item(&mut self, id: &str, key: &str, item: &str) {
        let Some(conn) = self.conns.get(id) else {
            return;
        };
        let event = conn.session.menu_item(key, item, None);
        if let Some(Event::MenuItem { key, item, .. }) = &event {
            let contribution = conn
                .session
                .contribution(key)
                .expect("a menu event names a live contribution");
            assert!(
                contribution.has_item(item),
                "a menu event names a row the extension drew"
            );
        }
    }

    fn ping(&mut self) {
        let ids: Vec<String> = self.conns.keys().cloned().collect();
        for id in ids {
            let Some(conn) = self.conns.get_mut(&id) else {
                continue;
            };
            let generation = conn.generation;
            match conn.session.ping() {
                Ok(Event::Ping { serial }) => assert!(serial > 0),
                Ok(_) => unreachable!("a ping is a ping"),
                Err(fault) => {
                    let actions = self.registry.failed(&id, generation, &fault, self.now);
                    self.apply(actions, 0);
                }
            }
        }
        self.settle();
        self.check();
    }

    fn reconcile(&mut self, spec: &FuzzSettings) {
        self.settings = settings(spec);
        let actions = self.registry.reconcile(installed(), self.settings.clone());
        self.apply(actions, 0);
        self.settle();
        self.check();
    }

    fn restart_due(&mut self, id: &str) {
        let Some(entry) = self.registry.entry(id) else {
            return;
        };
        let generation = entry.generation;
        let actions = self.registry.restart_due(id, generation);
        self.apply(actions, 0);
        self.settle();
        self.check();
    }

    fn manual_restart(&mut self, id: &str) {
        let actions = self.registry.manual_restart(id);
        self.apply(actions, 0);
        self.settle();
        self.check();
    }

    /// The invariants the shell promises, checked after every operation.
    fn check(&self) {
        self.check_sessions();
        self.check_registry();
    }

    fn check_sessions(&self) {
        for conn in self.conns.values() {
            let session = &conn.session;
            assert!(
                session.contributions().len() <= MAX_CONTRIBUTIONS,
                "at most {MAX_CONTRIBUTIONS} live contributions"
            );
            for (key, contribution) in session.contributions() {
                assert!(valid_key(key), "contribution key is valid");
                assert!(
                    session.granted().contains(&contribution.capability()),
                    "a contribution needs its granted capability"
                );
                check_contribution(contribution);
                let _ = session.press(key, false);
                if let Contribution::PanelMenu { items, .. } | Contribution::Toggle { items, .. } =
                    contribution
                {
                    for item in items {
                        let _ = session.menu_item(key, &item.id, None);
                    }
                }
            }
        }
    }

    fn check_registry(&self) {
        for (id, entry) in self.registry.entries() {
            assert_eq!(id, &entry.installed.manifest.id);
            assert!(
                self.generations
                    .get(id)
                    .is_none_or(|g| *g >= entry.generation),
                "generation never goes backwards"
            );
        }
        let active = self.registry.active_tray_rules();
        assert_eq!(
            active, self.tray_rules,
            "the tray receives exactly the active rules"
        );
        for rule in &active {
            assert!(rule.validate().is_ok(), "active tray rules are valid");
            assert!(
                self.registry.entries().values().any(|entry| {
                    entry.state == State::Running
                        && entry
                            .installed
                            .manifest
                            .capabilities
                            .contains(&Capability::SupersedeTrayItems)
                        && !self
                            .settings
                            .revoked
                            .get(&entry.installed.manifest.id)
                            .is_some_and(|revoked| {
                                revoked.contains(&Capability::SupersedeTrayItems)
                            })
                        && entry
                            .installed
                            .manifest
                            .supersedes_tray_items
                            .contains(rule)
                }),
                "a tray rule comes from a running, granted extension"
            );
        }
    }
}

/// Check one contribution against the bounds `broker::check_contribution`
/// enforces before it can be drawn.
fn check_contribution(contribution: &Contribution) {
    match contribution {
        Contribution::Indicator {
            icon,
            label,
            tooltip,
            ..
        } => {
            assert!(valid_icon_name(icon));
            assert!(valid_text(label, MAX_TEXT, false));
            assert!(valid_text(tooltip, MAX_TEXT, false));
        }
        Contribution::PanelMenu {
            icon,
            label,
            tooltip,
            items,
            ..
        } => {
            assert!(valid_icon_name(icon));
            assert!(valid_text(label, MAX_TEXT, false));
            assert!(valid_text(tooltip, MAX_TEXT, false));
            check_items(items);
        }
        Contribution::Toggle {
            title,
            subtitle,
            icon,
            menu_title,
            items,
            ..
        } => {
            assert!(!title.is_empty());
            assert!(valid_icon_name(icon));
            assert!(valid_text(title, MAX_TEXT, false));
            assert!(valid_text(subtitle, MAX_TEXT, false));
            assert!(valid_text(menu_title, MAX_TEXT, false));
            check_items(items);
        }
        // Not in this grammar: the fuzzer sends no `set-decoration`.
        Contribution::Decoration { .. } => {}
    }
}

fn check_items(items: &[MenuItem]) {
    assert!(items.len() <= MAX_MENU_ITEMS, "at most 32 menu rows");
    let mut ids = BTreeSet::new();
    for item in items {
        assert!(valid_text(&item.label, MAX_TEXT, false));
        assert!(valid_text(&item.detail, MAX_TEXT, false));
        assert!(item.icon.is_empty() || valid_icon_name(&item.icon));
        assert!(item.detail_icon.is_empty() || valid_icon_name(&item.detail_icon));
        assert!(valid_text(&item.subtitle, MAX_TEXT, false));
        assert!(item.fraction.is_none_or(|f| (0.0..=1.0).contains(&f)));
        assert!(item.value <= 100, "a slider or gauge level is 0 to 100");
        if !matches!(item.kind, MenuItemKind::Header | MenuItemKind::Separator) {
            assert!(valid_key(&item.id), "menu row ids are valid keys");
            assert!(ids.insert(&item.id), "menu row ids are unique");
        }
    }
}

/// Drive one arbitrary sequence through the broker and registry. Any panic
/// is a fuzz finding.
pub fn check_sequence(input: SequenceInput) {
    let mut model = Model::new();
    for op in input.ops.into_iter().take(MAX_OPS) {
        match op {
            Op::Request { extension, request } => {
                model.request(id_for(extension), &request);
            }
            Op::Reconcile(spec) => model.reconcile(&spec),
            Op::RestartDue { extension } => model.restart_due(id_for(extension)),
            Op::ManualRestart { extension } => model.manual_restart(id_for(extension)),
            Op::Ping => model.ping(),
            Op::Advance { millis } => {
                model.now += Duration::from_millis(u64::from(millis));
            }
            Op::Press {
                extension,
                key,
                active,
            } => model.press(id_for(extension), &key, active),
            Op::MenuItem {
                extension,
                key,
                item,
            } => model.menu_item(id_for(extension), &key, &item),
        }
        model.check();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use arbitrary::Unstructured;

    #[test]
    fn fixed_sequence_exercises_all_contribution_kinds() {
        let input = SequenceInput {
            ops: vec![
                Op::Request {
                    extension: 0,
                    request: FuzzRequest::SetIndicator {
                        key: "indicator".into(),
                        icon: "network-vpn-symbolic".into(),
                        label: "VPN".into(),
                        tooltip: "Connected".into(),
                        area: FuzzArea::QuickSettings,
                    },
                },
                Op::Request {
                    extension: 0,
                    request: FuzzRequest::SetPanelMenu {
                        key: "menu".into(),
                        icon: "open-menu-symbolic".into(),
                        label: "Menu".into(),
                        tooltip: String::new(),
                        items: vec![FuzzMenuItem {
                            id: "row".into(),
                            label: "Row".into(),
                            icon: String::new(),
                            kind: FuzzMenuItemKind::Check,
                            checked: true,
                            sensitive: true,
                            detail: String::new(),
                            detail_icon: String::new(),
                            parent: String::new(),
                            value: 0,
                            subtitle: String::new(),
                            fraction: None,
                        }],
                        placement: Some(FuzzPlacement {
                            panel_box: PanelBox::Right,
                            position: 3,
                        }),
                    },
                },
                Op::Request {
                    extension: 0,
                    request: FuzzRequest::SetToggle {
                        key: "toggle".into(),
                        title: "Toggle".into(),
                        subtitle: String::new(),
                        icon: "network-vpn-symbolic".into(),
                        active: true,
                        menu_title: String::new(),
                        items: vec![],
                    },
                },
                Op::Request {
                    extension: 0,
                    request: FuzzRequest::Notify {
                        title: "Hi".into(),
                        body: "There".into(),
                        icon: String::new(),
                    },
                },
                Op::MenuItem {
                    extension: 0,
                    key: "menu".into(),
                    item: "row".into(),
                },
                Op::Ping,
                Op::Reconcile(FuzzSettings {
                    enabled: [true, true],
                    disable_user_extensions: false,
                    revoked: [1 << 4, 0],
                }),
                Op::ManualRestart { extension: 0 },
                Op::Advance { millis: 5_000 },
                Op::Ping,
            ],
        };
        check_sequence(input);
    }

    #[test]
    fn arbitrary_bytes_build_a_sequence() {
        let bytes = [7u8; 64];
        let mut unstructured = Unstructured::new(&bytes);
        if let Ok(input) = SequenceInput::arbitrary(&mut unstructured) {
            check_sequence(input);
        }
    }

    #[test]
    fn quota_and_revocation_hold() {
        let mut model = Model::new();
        for index in 0..MAX_CONTRIBUTIONS {
            model.request(
                IDS[0],
                &FuzzRequest::SetIndicator {
                    key: format!("key{index}"),
                    icon: "network-vpn-symbolic".into(),
                    label: String::new(),
                    tooltip: String::new(),
                    area: FuzzArea::Panel,
                },
            );
        }
        assert_eq!(
            model.conns[IDS[0]].session.contributions().len(),
            MAX_CONTRIBUTIONS
        );
        model.request(
            IDS[0],
            &FuzzRequest::SetIndicator {
                key: "one-too-many".into(),
                icon: "network-vpn-symbolic".into(),
                label: String::new(),
                tooltip: String::new(),
                area: FuzzArea::Panel,
            },
        );
        assert_eq!(
            model.conns[IDS[0]].session.contributions().len(),
            MAX_CONTRIBUTIONS
        );
        model.reconcile(&FuzzSettings {
            enabled: [true, true],
            disable_user_extensions: false,
            revoked: [1, 0],
        });
        assert!(model.conns[IDS[0]]
            .session
            .contributions()
            .values()
            .all(|c| c.capability() != Capability::AddIndicator));
    }
}
