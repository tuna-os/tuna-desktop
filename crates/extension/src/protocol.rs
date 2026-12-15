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

/// One row of a declarative menu.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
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
}

fn yes() -> bool {
    true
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
        }
    }

    pub fn check(id: &str, label: &str, checked: bool) -> Self {
        Self {
            kind: MenuItemKind::Check,
            checked,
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
    #[default]
    Action,
    Check,
    Radio,
    Header,
    Separator,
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

/// A notification button (GNOME's `Notification.addAction`). Added
/// within v1 (append-only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct NotificationAction {
    /// Reported back in [`Event::NotificationAction`]; a valid key, not
    /// `default`.
    pub id: String,
    /// The button's text: plain, one line, at most
    /// [`crate::limits::MAX_TEXT`] bytes.
    pub label: String,
}

impl NotificationAction {
    pub fn new(id: &str, label: &str) -> Self {
        Self {
            id: id.to_owned(),
            label: label.to_owned(),
        }
    }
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
    },
    /// Drop a contribution.
    Remove { key: String },
    /// Needs [`Capability::SendNotification`].
    Notify {
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        icon: String,
    },
    /// The same wire request as [`Request::Notify`] (`type` `notify`),
    /// with its optional `id` and `actions` (added within v1,
    /// append-only): the shell shows the actions as buttons and reports
    /// a press as [`Event::NotificationAction`]. A separate variant so
    /// code that builds a plain `Notify` keeps compiling.
    /// [`decode_request`] returns this variant for a `notify` that
    /// carries an id or actions, and [`Request::Notify`] otherwise; an
    /// older shell ignores the two fields and shows a plain
    /// notification. Sending the same `id` again replaces the
    /// notification. Needs [`Capability::SendNotification`].
    #[serde(rename = "notify", skip_deserializing)]
    NotifyWithActions {
        title: String,
        #[serde(default)]
        body: String,
        #[serde(default)]
        icon: String,
        /// Names the notification in [`Event::NotificationAction`]; a
        /// valid key. Required with `actions`.
        #[serde(default, skip_serializing_if = "String::is_empty")]
        id: String,
        /// At most [`crate::limits::MAX_NOTIFICATION_ACTIONS`].
        #[serde(default, skip_serializing_if = "Vec::is_empty")]
        actions: Vec<NotificationAction>,
    },
    /// The answer to [`Event::Ping`].
    Pong { serial: u64 },
}

impl Request {
    /// The capability the request needs, if any.
    pub fn capability(&self) -> Option<Capability> {
        match self {
            Request::SetIndicator { .. } => Some(Capability::AddIndicator),
            Request::SetPanelMenu { .. } => Some(Capability::AddPanelMenu),
            Request::SetToggle { .. } => Some(Capability::AddQuickSettingsToggle),
            Request::Notify { .. } | Request::NotifyWithActions { .. } => {
                Some(Capability::SendNotification)
            }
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
            Request::Notify { .. } | Request::NotifyWithActions { .. } => "notify",
            Request::Pong { .. } => "pong",
        }
    }
}

/// Shell to extension.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "kebab-case")]
pub enum Event {
    /// The answer to hello: the capabilities granted right now.
    Welcome { api: u32, granted: Vec<Capability> },
    /// An indicator or panel menu button was pressed, or a toggle's
    /// main button clicked (`active` is the state the user asked for).
    Activate {
        key: String,
        #[serde(default)]
        active: bool,
    },
    /// A menu row was chosen.
    MenuItem { key: String, item: String },
    /// A notification's button was pressed: `id` and `action` as the
    /// extension sent them in [`Request::NotifyWithActions`]. Only
    /// actions the extension sent are reported, at most once per
    /// notification; a dismissal reports nothing. Added within v1
    /// (append-only): only an extension that sent actions receives it.
    NotificationAction { id: String, action: String },
    /// Heartbeat; answer with [`Request::Pong`] (the SDK does).
    Ping { serial: u64 },
    /// A request was refused; the extension keeps running.
    Denied { request: String, reason: String },
    /// The extension is being disabled: exit promptly.
    Shutdown,
}

/// Write one frame.
pub fn write_frame<T: Serialize>(out: &mut impl Write, message: &T) -> io::Result<()> {
    let body = serde_json::to_vec(message).map_err(io::Error::other)?;
    if body.len() > MAX_FRAME {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("frame of {} bytes exceeds {MAX_FRAME}", body.len()),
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
    /// A length prefix over [`MAX_FRAME`].
    TooLarge(usize),
    Io(io::Error),
}

impl std::fmt::Display for FrameError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameError::Closed => f.write_str("connection closed"),
            FrameError::TooLarge(n) => write!(f, "frame of {n} bytes exceeds {MAX_FRAME}"),
            FrameError::Io(e) => write!(f, "{e}"),
        }
    }
}

/// Incremental frame reader: keeps a partial frame across read
/// timeouts, so a reader with a timeout never loses its place.
#[derive(Debug, Default)]
pub struct FrameReader {
    buf: Vec<u8>,
}

impl FrameReader {
    pub fn new() -> Self {
        Self::default()
    }

    /// A complete frame already buffered, if any.
    pub fn take_buffered(&mut self) -> Result<Option<Vec<u8>>, FrameError> {
        if self.buf.len() < 4 {
            return Ok(None);
        }
        let len = u32::from_be_bytes([self.buf[0], self.buf[1], self.buf[2], self.buf[3]]) as usize;
        if len > MAX_FRAME {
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
    if kind == "notify" {
        return decode_notify(value);
    }
    serde_json::from_value(value).map_err(|e| DecodeError::Malformed(e.to_string()))
}

/// Every field a `notify` can carry.
#[derive(Deserialize)]
struct NotifyFields {
    title: String,
    #[serde(default)]
    body: String,
    #[serde(default)]
    icon: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    actions: Vec<NotificationAction>,
}

/// A `notify` without an id or actions is a plain [`Request::Notify`].
fn decode_notify(value: serde_json::Value) -> Result<Request, DecodeError> {
    let n: NotifyFields =
        serde_json::from_value(value).map_err(|e| DecodeError::Malformed(e.to_string()))?;
    Ok(if n.id.is_empty() && n.actions.is_empty() {
        Request::Notify {
            title: n.title,
            body: n.body,
            icon: n.icon,
        }
    } else {
        Request::NotifyWithActions {
            title: n.title,
            body: n.body,
            icon: n.icon,
            id: n.id,
            actions: n.actions,
        }
    })
}

const KNOWN_REQUESTS: [&str; 7] = [
    "hello",
    "set-indicator",
    "set-panel-menu",
    "set-toggle",
    "remove",
    "notify",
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
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &request).unwrap();
        let mut reader = FrameReader::new();
        let frame = reader.read_frame(&mut wire.as_slice()).unwrap().unwrap();
        assert_eq!(decode_request(&frame).unwrap(), request);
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
    fn notification_actions_are_optional_and_round_trip() {
        // A notify from before actions existed is still a plain one.
        let plain = decode_request(br#"{"type":"notify","title":"Hi"}"#).unwrap();
        assert_eq!(
            plain,
            Request::Notify {
                title: "Hi".into(),
                body: String::new(),
                icon: String::new(),
            }
        );
        let with = Request::NotifyWithActions {
            title: "Received a file".into(),
            body: "notes.txt".into(),
            icon: String::new(),
            id: "taildrop:1".into(),
            actions: vec![
                NotificationAction::new("open", "Open"),
                NotificationAction::new("show", "Show in Files"),
            ],
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &with).unwrap();
        let json: serde_json::Value = serde_json::from_slice(&wire[4..]).unwrap();
        assert_eq!(json["type"], "notify", "the same wire request: {json}");
        assert_eq!(json["actions"][1]["label"], "Show in Files");
        assert_eq!(decode_request(&wire[4..]).unwrap(), with);
        // Without an id or actions nothing new goes on the wire, so it
        // reads as the plain request an older shell knows.
        let bare = Request::NotifyWithActions {
            title: "Hi".into(),
            body: String::new(),
            icon: String::new(),
            id: String::new(),
            actions: Vec::new(),
        };
        let mut wire = Vec::new();
        write_frame(&mut wire, &bare).unwrap();
        let text = String::from_utf8_lossy(&wire[4..]).into_owned();
        assert!(
            !text.contains("actions") && !text.contains("\"id\""),
            "{text}"
        );
        assert_eq!(decode_request(&wire[4..]).unwrap(), plain);
        // An id alone is kept: it names the notification to replace.
        assert!(matches!(
            decode_request(br#"{"type":"notify","title":"Hi","id":"n"}"#).unwrap(),
            Request::NotifyWithActions { ref id, ref actions, .. } if id == "n" && actions.is_empty()
        ));
        // A malformed action is a malformed request.
        assert!(matches!(
            decode_request(br#"{"type":"notify","title":"Hi","actions":[{"id":"a"}]}"#),
            Err(DecodeError::Malformed(_))
        ));
        assert!(matches!(
            decode_request(br#"{"type":"notify","title":"Hi","actions":"open"}"#),
            Err(DecodeError::Malformed(_))
        ));
        assert_eq!(with.kind(), "notify");
        assert_eq!(with.capability(), Some(Capability::SendNotification));
    }

    #[test]
    fn notification_action_event_round_trips() {
        let event = Event::NotificationAction {
            id: "taildrop:1".into(),
            action: "open".into(),
        };
        let json = serde_json::to_string(&event).unwrap();
        assert_eq!(
            json,
            r#"{"type":"notification-action","id":"taildrop:1","action":"open"}"#
        );
        assert_eq!(decode_event(json.as_bytes()).unwrap(), event);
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
