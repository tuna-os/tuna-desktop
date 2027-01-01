//! The broker wire protocol, `tuna-extension` v1.
//!
//! Transport: the extension's standard input is one end of a
//! `socketpair(AF_UNIX, SOCK_STREAM)` the shell made, so there is no
//! socket path to connect to or spoof. Framing: a 4-byte big-endian
//! length, then that many bytes of UTF-8 JSON. A frame longer than
//! [`MAX_FRAME`] is a protocol violation and closes the connection.
//!
//! The first request must be [`Request::Hello`] with [`API_VERSION`]
//! and the manifest's id; the shell answers [`Event::Welcome`] with the
//! granted capabilities. Every message is an object tagged by `type`.
//! Unknown fields are ignored (append-only evolution within a major);
//! an unknown request `type` is refused with [`Event::Denied`].

use std::io::{self, Read, Write};

use serde::{Deserialize, Serialize};

use crate::capability::Capability;
use crate::limits::MAX_FRAME;
#[cfg(doc)]
use crate::API_VERSION;

/// [`MenuItem::detail`] and [`MenuItem::detail_icon`].
pub const FEATURE_MENU_ITEM_DETAIL: &str = "menu-item-detail";
/// `placement` on [`Request::SetPanelMenu`].
pub const FEATURE_PANEL_MENU_PLACEMENT: &str = "panel-menu-placement";
/// `area` on [`Request::SetIndicator`].
pub const FEATURE_INDICATOR_AREA: &str = "indicator-area";
/// `id` and `actions` on [`Request::Notify`], and
/// [`Event::NotificationAction`].
pub const FEATURE_NOTIFICATION_ACTIONS: &str = "notification-actions";
/// [`MenuItemKind::Submenu`], `Slider`, `Segment` and `Gauge`, with
/// [`MenuItem::parent`] and [`MenuItem::value`].
pub const FEATURE_MENU_CONTROLS: &str = "menu-controls";
/// [`MenuItem::copy`].
pub const FEATURE_MENU_ITEM_COPY: &str = "menu-item-copy";
/// [`MenuItem::show_applications`].
pub const FEATURE_MENU_ITEM_SHOW_APPLICATIONS: &str = "menu-item-show-applications";
/// [`Request::SetDecoration`].
pub const FEATURE_DECORATIONS: &str = "decorations";
/// [`MenuItem::subtitle`], [`MenuItemKind::Switch`] and
/// [`MenuItemKind::Progress`].
pub const FEATURE_MENU_ITEM_KINDS: &str = "menu-item-kinds";
/// [`Request::Subscribe`], [`Request::Unsubscribe`] and [`Event::Status`].
pub const FEATURE_SYSTEM_STATUS: &str = "system-status";
/// [`Event::Search`], [`Request::SearchResults`] and
/// [`Event::ActivateResult`].
pub const FEATURE_SEARCH_PROVIDER: &str = "search-provider";
/// [`IconTone`] as `tone` on indicators, panel menus and toggles.
pub const FEATURE_TONE: &str = "tone";
/// [`Request::CopySecret`].
pub const FEATURE_COPY_SECRET: &str = "copy-secret";

/// Every API 1 addition this shell names in [`Event::Welcome`], oldest
/// first. Names are stable: append one per addition, with its row in
/// docs/extensions.md's features table, and never rename or drop one.
pub const FEATURES: &[&str] = &[
    FEATURE_MENU_ITEM_DETAIL,
    FEATURE_PANEL_MENU_PLACEMENT,
    FEATURE_INDICATOR_AREA,
    FEATURE_NOTIFICATION_ACTIONS,
    FEATURE_MENU_CONTROLS,
    FEATURE_MENU_ITEM_COPY,
    FEATURE_MENU_ITEM_SHOW_APPLICATIONS,
    FEATURE_DECORATIONS,
    FEATURE_MENU_ITEM_KINDS,
    FEATURE_SYSTEM_STATUS,
    FEATURE_SEARCH_PROVIDER,
    FEATURE_TONE,
    FEATURE_COPY_SECRET,
];

/// A password or the like on its way to the clipboard. `Debug` never shows
/// it, so no log of a request can.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct SecretText(pub String);

impl std::fmt::Debug for SecretText {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("SecretText(<redacted>)")
    }
}

/// One row of the answer to a search.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct SearchResult {
    /// Reported back in [`Event::ActivateResult`]; a valid key.
    pub id: String,
    pub label: String,
    /// A second, smaller line under the label.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    /// A themed icon name.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
}

/// One row of a declarative menu.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct MenuItem {
    /// Reported back in [`Event::MenuItem`]. Empty for separators and
    /// headers.
    #[serde(default)]
    pub id: String,
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub icon: String,
    #[serde(default)]
    pub kind: MenuItemKind,
    /// A check ornament (for [`MenuItemKind::Check`] and `Radio`).
    #[serde(default)]
    pub checked: bool,
    /// Greyed out and not activatable when false.
    #[serde(default = "yes")]
    pub sensitive: bool,
    /// Trailing text, dimmed (a device's battery level or "Disconnected").
    /// Optional; added within v1 (append-only).
    #[serde(default)]
    pub detail: String,
    /// Trailing icon before `detail` (a battery level icon). Optional.
    #[serde(default)]
    pub detail_icon: String,
    /// The `id` of the [`MenuItemKind::Submenu`] row this one is inside;
    /// empty for a top-level row. A submenu may hold one more level of
    /// submenus. Added within v1.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub parent: String,
    /// A slider's position or a gauge's level, 0 to 100. Added within v1.
    #[serde(default, skip_serializing_if = "is_zero")]
    pub value: u8,
    /// Text the shell puts on the clipboard when the user chooses this
    /// row; needs [`Capability::SetClipboard`]. The extension never
    /// reads the clipboard. Added within v1.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub copy: String,
    /// Choosing this row opens the app grid. Added within v1.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub show_applications: bool,
    /// A second, smaller line under `label`, on every row that shows its
    /// label as a line of text (action, check, radio, submenu, switch and
    /// progress). Added within v1 ([`FEATURE_MENU_ITEM_KINDS`]).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub subtitle: String,
    /// How far a [`MenuItemKind::Progress`] row is, 0 to 1; without one it
    /// is indeterminate. Added within v1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
}

fn is_zero(value: &u8) -> bool {
    *value == 0
}

fn yes() -> bool {
    true
}

/// One button on a notification.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotifyAction {
    /// Reported back in [`Event::NotificationAction`]; a valid key.
    pub id: String,
    /// The button text: plain, bounded, one line.
    pub label: String,
}

impl MenuItem {
    pub fn action(id: &str, label: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
            icon: String::new(),
            kind: MenuItemKind::Action,
            checked: false,
            sensitive: true,
            detail: String::new(),
            detail_icon: String::new(),
            parent: String::new(),
            value: 0,
            copy: String::new(),
            show_applications: false,
            subtitle: String::new(),
            fraction: None,
        }
    }

    /// A row that opens to show the rows whose `parent` is `id`.
    pub fn submenu(id: &str, label: &str) -> Self {
        Self {
            kind: MenuItemKind::Submenu,
            ..Self::action(id, label)
        }
    }

    /// Put the row inside the submenu `id`.
    pub fn inside(mut self, id: &str) -> Self {
        self.parent = id.to_owned();
        self
    }

    pub fn check(id: &str, label: &str, checked: bool) -> Self {
        Self {
            kind: MenuItemKind::Check,
            checked,
            ..Self::action(id, label)
        }
    }

    /// An on/off row. Choosing it reports the item; send the menu again
    /// with the new state.
    pub fn switch(id: &str, label: &str, on: bool) -> Self {
        Self {
            kind: MenuItemKind::Switch,
            checked: on,
            ..Self::action(id, label)
        }
    }

    /// A progress bar at `fraction` (0 to 1), or an indeterminate one.
    /// It reports nothing.
    pub fn progress(id: &str, label: &str, fraction: Option<f64>) -> Self {
        Self {
            kind: MenuItemKind::Progress,
            fraction,
            ..Self::action(id, label)
        }
    }

    pub fn header(label: &str) -> Self {
        Self {
            kind: MenuItemKind::Header,
            ..Self::action("", label)
        }
    }

    pub fn separator() -> Self {
        Self {
            kind: MenuItemKind::Separator,
            ..Self::action("", "")
        }
    }

    pub fn with_icon(mut self, icon: &str) -> Self {
        self.icon = icon.to_owned();
        self
    }

    /// A second line under the label.
    pub fn with_subtitle(mut self, subtitle: &str) -> Self {
        self.subtitle = subtitle.to_owned();
        self
    }

    /// Trailing detail text and icon.
    pub fn with_detail(mut self, detail: &str, icon: &str) -> Self {
        self.detail = detail.to_owned();
        self.detail_icon = icon.to_owned();
        self
    }

    pub fn insensitive(mut self) -> Self {
        self.sensitive = false;
        self
    }
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum MenuItemKind {
    Check,
    Radio,
    Header,
    Separator,
    /// Opens in place to show its children. Added within v1.
    Submenu,
    /// A 0..=100 slider; a change is reported with its value.
    Slider,
    /// An icon button; consecutive segments are one linked row, the
    /// checked one pressed in.
    Segment,
    /// A ring showing `value`; consecutive gauges share a row.
    Gauge,
    /// An on/off row; `checked` is on.
    Switch,
    /// A progress bar at [`MenuItem::fraction`]; it reports nothing.
    Progress,
    /// A row to choose. Also what a kind this shell does not know
    /// becomes, so its label is never lost.
    #[default]
    #[serde(other)]
    Action,
}

/// One of the top bar's three boxes (GNOME's `Main.panel._leftBox`,
/// `_centerBox` and `_rightBox`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum PanelBox {
    Left,
    Center,
    Right,
}

/// Where a panel menu goes: GNOME's
/// `Main.panel.addToStatusArea(role, indicator, position, box)`.
/// Added within v1 (append-only).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct PanelPlacement {
    #[serde(rename = "box")]
    pub panel_box: PanelBox,
    /// The index among the box's children when the menu is added, as
    /// Clutter's `insert_child_at_index`: past the end appends. The
    /// left box starts with Activities, the center box with the clock.
    #[serde(default)]
    pub position: u32,
}

/// Where an indicator sits in the top bar.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IndicatorArea {
    /// A status icon inside the Quick Settings button, among the system
    /// indicators (GNOME's `QuickSettingsMenu.addExternalIndicator`).
    /// Pressing it opens Quick Settings and reports nothing. Added
    /// within v1 (append-only); an older shell ignores it and draws a
    /// panel button.
    QuickSettings,
    /// Its own button in the status area that reports presses (GNOME's
    /// `Main.panel.addToStatusArea`). Also what an area this shell does
    /// not know becomes.
    #[default]
    #[serde(other)]
    Panel,
}

/// How much attention a contribution's icon asks for. The extension names
/// a tone; the shell chooses the colour and speaks the tone in the
/// accessible description. Added within v1 ([`FEATURE_TONE`]).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum IconTone {
    Accent,
    Warning,
    Error,
    /// The icon's own colour. Also what a tone this shell does not know
    /// becomes.
    #[default]
    #[serde(other)]
    Normal,
}

impl IconTone {
    /// Every tone but [`IconTone::Normal`].
    pub const MARKED: [IconTone; 3] = [IconTone::Accent, IconTone::Warning, IconTone::Error];

    /// The tone's name, or `None` for [`IconTone::Normal`].
    pub fn name(self) -> Option<&'static str> {
        match self {
            IconTone::Normal => None,
            IconTone::Accent => Some("accent"),
            IconTone::Warning => Some("warning"),
            IconTone::Error => Some("error"),
        }
    }

    fn is_normal(&self) -> bool {
        *self == IconTone::Normal
    }
}

/// Extension to shell. Each contribution has a `key` chosen by the
/// extension; sending the same kind with the same key again updates
/// it in place.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Request {
    /// Must come first.
    Hello { api: u32, id: String },
    /// Needs [`Capability::AddIndicator`].
    SetIndicator {
        key: String,
        icon: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        tooltip: String,
        /// Optional; see [`IndicatorArea`].
        #[serde(default)]
        area: IndicatorArea,
        /// Optional; see [`IconTone`].
        #[serde(default, skip_serializing_if = "IconTone::is_normal")]
        tone: IconTone,
    },
    /// Needs [`Capability::AddPanelMenu`].
    SetPanelMenu {
        key: String,
        icon: String,
        #[serde(default)]
        label: String,
        #[serde(default)]
        tooltip: String,
        #[serde(default)]
        items: Vec<MenuItem>,
        /// Without one, the menu sits with the other extension items
        /// left of the tray. Changing it moves the menu, as GNOME
        /// extensions re-add theirs.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        placement: Option<PanelPlacement>,
        /// Optional; see [`IconTone`].
        #[serde(default, skip_serializing_if = "IconTone::is_normal")]
        tone: IconTone,
    },
    /// Needs [`Capability::AddQuickSettingsToggle`]. With `items` the
    /// toggle gets a menu arrow (GNOME's QuickMenuToggle).
    SetToggle {
        key: String,
        title: String,
        #[serde(default)]
        subtitle: String,
        icon: String,
        active: bool,
        #[serde(default)]
        menu_title: String,
        #[serde(default)]
        items: Vec<MenuItem>,
        /// Optional; see [`IconTone`].
        #[serde(default, skip_serializing_if = "IconTone::is_normal")]
        tone: IconTone,
    },
    /// Needs [`Capability::DecorateShell`]. Marks the shell-owned
    /// control `anchor` with a `tone` (`accent`, `warning` or `error`)
    /// and an optional `badge` (`"dot"` or a count of 1 to 99). The
    /// shell draws it; the control's label, icon and action stay the
    /// shell's. Added within v1 (append-only).
    SetDecoration {
        key: String,
        anchor: String,
        tone: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        badge: Option<serde_json::Value>,
    },
    /// Drop a contribution.
    Remove { key: String },
    /// Needs [`Capability::SendNotification`]. `id` keys the
    /// notification (a second one with the same `id` replaces it) and is
    /// required with `actions`: at most three buttons, reported back as
    /// [`Event::NotificationAction`]. Both are append-only additions to
    /// API 1; an older shell ignores them.
    Notify {
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        icon: String,
        #[serde(default, skip_serializing_if = "String::is_empty")]
        id: String,
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<NotifyAction>,
    },
    /// Needs [`Capability::ReadSystemStatus`]. Sends [`Event::Status`]
    /// for `topic` ([`crate::system_status::Topic`]) once and on every
    /// change; a topic this shell does not know is refused. Added within
    /// v1 ([`FEATURE_SYSTEM_STATUS`]).
    Subscribe { topic: String },
    /// Needs [`Capability::ReadSystemStatus`]. Ends a subscription.
    Unsubscribe { topic: String },
    /// Needs [`Capability::AddSearchProvider`]. The answer to
    /// [`Event::Search`] `serial`: at most
    /// [`crate::limits::MAX_SEARCH_RESULTS`] rows. Only the first answer
    /// to the newest search is shown; any other is dropped. Added within
    /// v1 ([`FEATURE_SEARCH_PROVIDER`]).
    SearchResults {
        serial: u64,
        #[serde(default)]
        results: Vec<SearchResult>,
    },
    /// Needs [`Capability::SetClipboard`]. Puts a secret the user asked
    /// for on the clipboard: marked as one, out of the clipboard history,
    /// and gone after [`crate::limits::SECRET_SECONDS`]. Accepted once for
    /// each choice the user makes of this extension's (a search result, a
    /// menu row or a notification button), within
    /// [`crate::limits::CHOICE_SECONDS`] of it. Added within v1
    /// ([`FEATURE_COPY_SECRET`]).
    CopySecret { text: SecretText },
    /// The answer to [`Event::Ping`].
    Pong { serial: u64 },
}

impl Request {
    /// Give an indicator, panel menu or toggle a tone. Other requests
    /// have none and are unchanged.
    pub fn with_tone(mut self, to: IconTone) -> Self {
        if let Request::SetIndicator { tone, .. }
        | Request::SetPanelMenu { tone, .. }
        | Request::SetToggle { tone, .. } = &mut self
        {
            *tone = to;
        }
        self
    }

    /// The capability the request needs, if any.
    pub fn capability(&self) -> Option<Capability> {
        match self {
            Request::SetIndicator { .. } => Some(Capability::AddIndicator),
            Request::SetPanelMenu { .. } => Some(Capability::AddPanelMenu),
            Request::SetToggle { .. } => Some(Capability::AddQuickSettingsToggle),
            Request::Notify { .. } => Some(Capability::SendNotification),
            Request::SetDecoration { .. } => Some(Capability::DecorateShell),
            Request::Subscribe { .. } | Request::Unsubscribe { .. } => {
                Some(Capability::ReadSystemStatus)
            }
            Request::SearchResults { .. } => Some(Capability::AddSearchProvider),
            Request::CopySecret { .. } => Some(Capability::SetClipboard),
            Request::Hello { .. } | Request::Remove { .. } | Request::Pong { .. } => None,
        }
    }

    /// The wire `type`, for diagnostics.
    pub fn kind(&self) -> &'static str {
        match self {
            Request::Hello { .. } => "hello",
            Request::SetIndicator { .. } => "set-indicator",
            Request::SetPanelMenu { .. } => "set-panel-menu",
            Request::SetToggle { .. } => "set-toggle",
            Request::Remove { .. } => "remove",
            Request::Notify { .. } => "notify",
            Request::SetDecoration { .. } => "set-decoration",
            Request::Subscribe { .. } => "subscribe",
            Request::Unsubscribe { .. } => "unsubscribe",
            Request::SearchResults { .. } => "search-results",
            Request::CopySecret { .. } => "copy-secret",
            Request::Pong { .. } => "pong",
        }
    }
}

/// Shell to extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    /// The answer to hello: the capabilities granted right now.
    /// `features` names the API 1 additions this shell draws
    /// ([`FEATURES`]); a shell that predates the list sends none.
    Welcome {
        api: u32,
        granted: Vec<Capability>,
        #[serde(default)]
        features: Vec<String>,
    },
    /// An indicator or panel menu button was pressed, or a toggle's
    /// main button clicked (`active` is the state the user asked for).
    Activate {
        key: String,
        #[serde(default)]
        active: bool,
    },
    /// A menu row was chosen.
    /// `value` is a slider's new position.
    MenuItem {
        key: String,
        item: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        value: Option<u8>,
    },
    /// A button of a notification the extension sent was pressed. Only
    /// actions the extension sent are reported; a dismissal reports
    /// nothing.
    NotificationAction { id: String, action: String },
    /// A subscribed topic's value: [`crate::system_status::RestartPending`]
    /// or [`crate::system_status::Uptime`].
    Status {
        topic: String,
        value: serde_json::Value,
    },
    /// The user typed the manifest's `search-prefix` in the overview and
    /// then `terms` (lowercase words, never empty and without the prefix).
    /// Answer with [`Request::SearchResults`] and the same `serial`.
    Search { serial: u64, terms: Vec<String> },
    /// A row of the extension's answer was chosen.
    ActivateResult { id: String },
    /// Heartbeat; answer with [`Request::Pong`] (the SDK does).
    Ping { serial: u64 },
    /// A request was refused; the extension keeps running.
    Denied { request: String, reason: String },
    /// The extension is being disabled: exit promptly.
    Shutdown,
}

/// Write one frame.
pub fn write_frame<T: Serialize>(out: &mut impl Write, message: &T) -> io::Result<()> {
    write_frame_within(out, message, MAX_FRAME)
}

/// [`write_frame`] with another limit than the extension protocol's.
pub(crate) fn write_frame_within<T: Serialize>(
    out: &mut impl Write,
    message: &T,
    limit: usize,
) -> io::Result<()> {
    let body = serde_json::to_vec(message).map_err(io::Error::other)?;
    if body.len() > limit {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("frame of {} bytes exceeds {limit}", body.len()),
        ));
    }
    let len = u32::try_from(body.len()).map_err(io::Error::other)?;
    let mut frame = Vec::with_capacity(4 + body.len());
    frame.extend_from_slice(&len.to_be_bytes());
    frame.extend_from_slice(&body);
    out.write_all(&frame)?;
    out.flush()
}

/// Why a stream of frames stopped.
#[derive(Debug)]
pub enum FrameError {
    /// The peer closed the connection between frames.
    Closed,
    /// A length prefix over the reader's limit.
    TooLarge(usize),
    Io(io::Error),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Closed => f.write_str("connection closed"),
            FrameError::TooLarge(n) => write!(f, "frame of {n} bytes exceeds the limit"),
            FrameError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// Incremental frame reader: keeps a partial frame across read
/// timeouts, so a reader with a timeout never loses its place.
#[derive(Debug)]
pub struct FrameReader {
    buf: Vec<u8>,
    limit: usize,
}

impl Default for FrameReader {
    fn default() -> Self {
        Self::with_limit(MAX_FRAME)
    }
}

impl FrameReader {
    pub fn new() -> Self {
        Self::default()
    }

    /// A reader with another limit than the extension protocol's.
    pub(crate) fn with_limit(limit: usize) -> Self {
        Self {
            buf: Vec::new(),
            limit,
        }
    }

    /// A complete frame already buffered, if any.
    pub fn take_buffered(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len > self.limit {
            return Err(FrameError::TooLarge(len));
        }
        if self.buf.len() < 4 + len {
            return Ok(None);
        }
        let frame = self.buf[4..4 + len].to_vec();
        self.buf.drain(..4 + len);
        Ok(Some(frame))
    }

    /// Read until one frame is complete. `Ok(None)` when the source
    /// timed out or would block first (the partial frame is kept).
    pub fn read_frame(&mut self, src: &mut impl Read) -> Result<Option<Vec<u8>>, FrameError> {
        loop {
            if let Some(frame) = self.take_buffered()? {
                return Ok(Some(frame));
            }
            let mut chunk = [0u8; 8192];
            match src.read(&mut chunk) {
                Ok(0) => return Err(FrameError::Closed),
                Ok(n) => self.buf.extend_from_slice(&chunk[..n]),
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    return Ok(None)
                }
                Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
                Err(e) => return Err(FrameError::Io(e)),
            }
        }
    }
}

/// Decode a request frame. `Err` carries why it was refused: not JSON,
/// not an object with a known `type`, or a field of the wrong shape.
pub fn decode_request(frame: &[u8]) -> Result<Request, DecodeError> {
    let value: serde_json::Value =
        serde_json::from_slice(frame).map_err(|e| DecodeError::Malformed(e.to_string()))?;
    let kind = value
        .get("type")
        .and_then(|t| t.as_str())
        .ok_or_else(|| DecodeError::Malformed("no `type`".into()))?
        .to_owned();
    if !KNOWN_REQUESTS.contains(&kind.as_str()) {
        return Err(DecodeError::Unknown(kind));
    }
    serde_json::from_value(value).map_err(|e| DecodeError::Malformed(e.to_string()))
}

const KNOWN_REQUESTS: [&str; 12] = [
    "hello",
    "set-indicator",
    "set-panel-menu",
    "set-toggle",
    "set-decoration",
    "remove",
    "notify",
    "subscribe",
    "unsubscribe",
    "search-results",
    "copy-secret",
    "pong",
];

/// Decode an event frame (the SDK side).
pub fn decode_event(frame: &[u8]) -> Result<Event, DecodeError> {
    serde_json::from_slice(frame).map_err(|e| DecodeError::Malformed(e.to_string()))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Not valid JSON or the wrong shape: a protocol violation.
    Malformed(String),
    /// A well-formed request of a type this shell does not know (a
    /// newer extension on an older shell): refused, not fatal.
    Unknown(String),
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn frames_round_trip() {
        let request = Request::SetToggle {
            key: "toggle".into(),
            title: "Tailscale".into(),
            subtitle: "Connected".into(),
            icon: "network-vpn-symbolic".into(),
            active: true,
            menu_title: String::new(),
            items: vec![MenuItem::check("exit", "Exit node", false)],
            tone: Default::default(),
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &request).unwrap();
        let mut reader = FrameReader::new();
        let frame = reader.read_frame(&mut wire.as_slice()).unwrap().unwrap();
        assert_eq!(decode_request(&frame).unwrap(), request);
    }

    #[test]
    fn notify_actions_round_trip_and_old_frames_still_decode() {
        let request = Request::Notify {
            title: "Received a file".into(),
            body: String::new(),
            icon: String::new(),
            id: "taildrop".into(),
            actions: vec![NotifyAction {
                id: "open".into(),
                label: "Open".into(),
            }],
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &request).unwrap();
        assert_eq!(decode_request(&wire[4..]).unwrap(), request);
        // No actions: the frame is what API 1 always sent.
        let plain = br#"{"type":"notify","title":"Hi"}"#;
        assert!(matches!(
            decode_request(plain),
            Ok(Request::Notify { ref id, ref actions, .. }) if id.is_empty() && actions.is_empty()
        ));
        let event = Event::NotificationAction {
            id: "taildrop".into(),
            action: "open".into(),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(
            json,
            r#"{"type":"notification-action","id":"taildrop","action":"open"}"#
        );
        assert_eq!(decode_event(json.as_bytes()).unwrap(), event);
    }

    #[test]
    fn partial_frames_survive_timeouts() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &Request::Pong { serial: 7 }).unwrap();
        let mut reader = FrameReader::new();
        // First half, then a "timeout".
        struct Chunks(Vec<Vec<u8>>);
        impl Read for Chunks {
            fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
                match self.0.first() {
                    None => Err(io::ErrorKind::WouldBlock.into()),
                    Some(_) => {
                        let chunk = self.0.remove(0);
                        if chunk.is_empty() {
                            return Err(io::ErrorKind::TimedOut.into());
                        }
                        out[..chunk.len()].copy_from_slice(&chunk);
                        Ok(chunk.len())
                    }
                }
            }
        }
        let (a, b) = wire.split_at(5);
        let mut src = Chunks(vec![a.to_vec(), Vec::new(), b.to_vec()]);
        assert!(reader.read_frame(&mut src).unwrap().is_none());
        let frame = reader.read_frame(&mut src).unwrap().unwrap();
        assert_eq!(decode_request(&frame).unwrap(), Request::Pong { serial: 7 });
    }

    #[test]
    fn oversized_length_prefix_is_refused_before_reading_the_body() {
        let mut wire = ((MAX_FRAME + 1) as u32).to_be_bytes().to_vec();
        wire.extend_from_slice(b"{}");
        let mut reader = FrameReader::new();
        assert!(matches!(
            reader.read_frame(&mut wire.as_slice()),
            Err(FrameError::TooLarge(_))
        ));
    }

    #[test]
    fn writer_refuses_oversized_frames() {
        let huge = Request::Notify {
            title: "x".into(),
            body: "y".repeat(MAX_FRAME),
            icon: String::new(),
            id: String::new(),
            actions: Vec::new(),
        };
        assert!(write_frame(&mut Vec::new(), &huge).is_err());
    }

    #[test]
    fn unknown_types_and_garbage_are_told_apart() {
        assert_eq!(
            decode_request(br#"{"type":"set-wallpaper","path":"/x"}"#),
            Err(DecodeError::Unknown("set-wallpaper".into()))
        );
        assert!(matches!(
            decode_request(b"not json"),
            Err(DecodeError::Malformed(_))
        ));
        assert!(matches!(
            decode_request(br#"{"type":"set-indicator"}"#),
            Err(DecodeError::Malformed(_))
        ));
        assert!(matches!(
            decode_request(br#"[1,2]"#),
            Err(DecodeError::Malformed(_))
        ));
    }

    #[test]
    fn unknown_fields_are_ignored_for_forward_compatibility() {
        let r = decode_request(br#"{"type":"remove","key":"a","future":1}"#).unwrap();
        assert_eq!(r, Request::Remove { key: "a".into() });
    }

    #[test]
    fn panel_menu_placement_is_optional_and_round_trips() {
        // A menu from before placement existed still decodes, unplaced.
        let r =
            decode_request(br#"{"type":"set-panel-menu","key":"m","icon":"face-smile-symbolic"}"#)
                .unwrap();
        assert!(matches!(
            r,
            Request::SetPanelMenu {
                placement: None,
                ..
            }
        ));
        let placed = decode_request(
            br#"{"type":"set-panel-menu","key":"m","icon":"face-smile-symbolic","placement":{"box":"left","position":0}}"#,
        )
        .unwrap();
        let Request::SetPanelMenu { placement, .. } = &placed else {
            panic!("not a panel menu: {placed:?}");
        };
        assert_eq!(
            *placement,
            Some(PanelPlacement {
                panel_box: PanelBox::Left,
                position: 0
            })
        );
        let mut wire = Vec::new();
        write_frame(&mut wire, &placed).unwrap();
        assert_eq!(decode_request(&wire[4..]).unwrap(), placed);
        // An unplaced menu says nothing about placement on the wire.
        let mut wire = Vec::new();
        write_frame(&mut wire, &r).unwrap();
        assert!(!String::from_utf8_lossy(&wire[4..]).contains("placement"));
        // Only GNOME's three boxes exist.
        assert!(matches!(
            decode_request(
                br#"{"type":"set-panel-menu","key":"m","icon":"x","placement":{"box":"dock"}}"#
            ),
            Err(DecodeError::Malformed(_))
        ));
    }

    #[test]
    fn menu_item_kinds_round_trip_and_say_nothing_when_unused() {
        let rows = [
            MenuItem::switch("s", "Share", true).with_subtitle("3 devices"),
            MenuItem::progress("p", "Copying", Some(0.25)),
            MenuItem::progress("b", "Waiting", None),
        ];
        for row in rows {
            let json = serde_json::to_string(&row).unwrap();
            assert_eq!(serde_json::from_str::<MenuItem>(&json).unwrap(), row);
        }
        // An older shell sees exactly the row it always did.
        let plain = serde_json::to_string(&MenuItem::action("a", "A")).unwrap();
        assert!(!plain.contains("subtitle") && !plain.contains("fraction"));
        // An older shell's welcome lists no features.
        assert_eq!(
            decode_event(br#"{"type":"welcome","api":1,"granted":[]}"#).unwrap(),
            Event::Welcome {
                api: 1,
                granted: vec![],
                features: vec![],
            }
        );
    }

    #[test]
    fn tones_round_trip_and_a_missing_or_unknown_one_is_normal() {
        let frames = [
            r#"{"type":"set-indicator","key":"k","icon":"x""#,
            r#"{"type":"set-panel-menu","key":"k","icon":"x""#,
            r#"{"type":"set-toggle","key":"k","title":"T","icon":"x","active":true"#,
        ];
        for frame in frames {
            let sent_back = |tone: &str| {
                let request = decode_request(format!("{frame}{tone}}}").as_bytes()).unwrap();
                let mut wire = Vec::new();
                write_frame(&mut wire, &request).unwrap();
                assert_eq!(decode_request(&wire[4..]).unwrap(), request);
                let json: serde_json::Value = serde_json::from_slice(&wire[4..]).unwrap();
                json.get("tone").cloned()
            };
            for tone in ["accent", "warning", "error"] {
                assert_eq!(
                    sent_back(&format!(r#","tone":"{tone}""#)),
                    Some(tone.into()),
                    "{frame}"
                );
            }
            // Normal says nothing, so an older shell sees the frame it
            // always did.
            for normal in ["", r#","tone":"normal""#, r#","tone":"success""#] {
                assert_eq!(sent_back(normal), None, "{frame} {normal}");
            }
        }
    }

    #[test]
    fn with_tone_marks_contributions_and_nothing_else() {
        let bare = br#"{"type":"set-toggle","key":"k","title":"T","icon":"x","active":true}"#;
        for tone in IconTone::MARKED {
            let marked = decode_request(bare).unwrap().with_tone(tone);
            let json = serde_json::to_value(&marked).unwrap();
            assert_eq!(json["tone"].as_str(), tone.name());
            assert_eq!(
                marked.with_tone(IconTone::Normal),
                decode_request(bare).unwrap()
            );
            let pong = Request::Pong { serial: 1 };
            assert_eq!(pong.clone().with_tone(tone), pong);
        }
    }

    #[test]
    fn welcome_features_round_trip() {
        let welcome = Event::Welcome {
            api: 1,
            granted: vec![Capability::AddIndicator],
            features: FEATURES.iter().map(|f| f.to_string()).collect(),
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &welcome).unwrap();
        assert_eq!(decode_event(&wire[4..]).unwrap(), welcome);
    }

    /// Every feature is a unique key with a row in docs/extensions.md.
    #[test]
    fn every_feature_is_documented() {
        let docs = concat!(env!("CARGO_MANIFEST_DIR"), "/../../docs/extensions.md");
        let docs = std::fs::read_to_string(docs).unwrap();
        let table = docs.split("#### Features\n").nth(1).expect("no table");
        let documented: Vec<&str> = table
            .lines()
            .skip_while(|l| !l.starts_with("|---"))
            .skip(1)
            .map_while(|l| l.strip_prefix("| `")?.split('`').next())
            .collect();
        assert_eq!(documented, FEATURES);
        let unique: std::collections::BTreeSet<_> = FEATURES.iter().collect();
        assert_eq!(unique.len(), FEATURES.len());
    }

    #[test]
    fn closed_stream_between_frames() {
        let mut reader = FrameReader::new();
        assert!(matches!(
            reader.read_frame(&mut [].as_slice()),
            Err(FrameError::Closed)
        ));
    }
}
