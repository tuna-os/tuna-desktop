//! What `Confirm` and `Warn` are asked to show. Their `a{sv}` keys are listed
//! in ADR 0020 and carry only values: every fixed text is written here.

use std::collections::HashMap;

use jiff::tz::TimeZone;
use zbus::OwnedVariant as OwnedValue;
pub use zbus::Variant as Value;

/// The `a{sv}` argument of `Confirm` and `Warn`.
pub type Values = HashMap<String, OwnedValue>;

/// Longest name, bytes. Ids have no limit, as they are never shortened: the
/// dialog refuses one that does not fit.
const MAX_NAME_LEN: usize = 1024;

/// Why a request is refused without a dialog. It is never `Busy`, and holds
/// no value of the request, as names are not logged.
#[derive(Debug, PartialEq, Eq)]
pub enum Invalid {
    Missing(&'static str),
    WrongType(&'static str),
    /// A value the text rules or the key's own rules refuse.
    Value(&'static str),
    /// A key that the request does not have.
    Unknown,
}

/// One labelled or fixed line of a dialog. Plain text, never markup.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Line {
    /// The shell's label and a value of the request, shown in full.
    Field(&'static str, String),
    /// The shell's own text.
    Text(&'static str),
}

/// A dialog as data. [`CANCEL`] has the focus and is what Escape does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DialogContent {
    pub title: &'static str,
    /// The confirming button's label; empty for a warning, which has none.
    pub confirm: &'static str,
    pub lines: Vec<Line>,
}

pub const CANCEL: &str = "Cancel";

/// Unicode format (Cf) and default-ignorable characters: those that reorder
/// text or are invisible.
fn is_invisible(c: char) -> bool {
    matches!(u32::from(c),
        0xAD | 0x34F | 0x600..=0x605 | 0x61C | 0x6DD | 0x70F | 0x890..=0x891 | 0x8E2
        | 0x115F..=0x1160 | 0x17B4..=0x17B5 | 0x180B..=0x180F | 0x200B..=0x200F
        | 0x202A..=0x202E | 0x2060..=0x206F | 0x3164 | 0xFE00..=0xFE0F | 0xFEFF
        | 0xFFA0 | 0xFFF0..=0xFFFB | 0x110BD | 0x110CD | 0x13430..=0x1343F
        | 0x1BCA0..=0x1BCA3 | 0x1D173..=0x1D17A | 0xE0000..=0xE0FFF)
}

/// A control character or a line or paragraph separator.
fn is_refused(c: char) -> bool {
    c.is_control() || matches!(c, '\u{2028}' | '\u{2029}')
}

/// The fields not yet read.
struct Fields<'a>(HashMap<&'a str, &'a Value<'a>>);

impl<'a> Fields<'a> {
    fn new(values: &'a Values) -> Self {
        let fields = values.iter().map(|(key, value)| (key.as_str(), &**value));
        Self(fields.collect())
    }

    fn take(&mut self, key: &'static str) -> Result<&'a Value<'a>, Invalid> {
        self.0.remove(key).ok_or(Invalid::Missing(key))
    }

    fn string(&mut self, key: &'static str) -> Result<&'a str, Invalid> {
        match self.take(key)? {
            Value::Str(value) => Ok(value.as_str()),
            _ => Err(Invalid::WrongType(key)),
        }
    }

    /// A string without control characters or separators, as shown.
    fn shown(&mut self, key: &'static str) -> Result<String, Invalid> {
        let value = self.string(key)?;
        if value.chars().any(is_refused) {
            return Err(Invalid::Value(key));
        }
        let visible = |c| if is_invisible(c) { '\u{fffd}' } else { c };
        Ok(value.chars().map(visible).collect())
    }

    fn name_or_empty(&mut self, key: &'static str) -> Result<String, Invalid> {
        if self
            .0
            .get(key)
            .is_some_and(|v| matches!(v, Value::Str(s) if s.len() > MAX_NAME_LEN))
        {
            return Err(Invalid::Value(key));
        }
        self.shown(key)
    }

    fn name(&mut self, key: &'static str) -> Result<String, Invalid> {
        non_empty(key, self.name_or_empty(key)?)
    }

    fn id(&mut self, key: &'static str) -> Result<String, Invalid> {
        let id = self.string(key)?;
        if id.chars().any(|c| is_refused(c) || is_invisible(c)) {
            return Err(Invalid::Value(key));
        }
        non_empty(key, id.to_owned())
    }

    fn access(&mut self, key: &'static str) -> Result<Access, Invalid> {
        match self.string(key)? {
            "view" => Ok(Access::View),
            "edit" => Ok(Access::Edit),
            _ => Err(Invalid::Value(key)),
        }
    }

    fn end(self) -> Result<(), Invalid> {
        self.0.is_empty().then_some(()).ok_or(Invalid::Unknown)
    }
}

fn non_empty(key: &'static str, value: String) -> Result<String, Invalid> {
    (!value.is_empty())
        .then_some(value)
        .ok_or(Invalid::Value(key))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Access {
    View,
    Edit,
}

impl Access {
    fn text(self, shared_on: &str) -> String {
        let access = match self {
            Access::View => "can view",
            Access::Edit => "can edit",
        };
        format!("{access}{shared_on}")
    }
}

/// A person or a group of the server.
#[derive(Debug, PartialEq, Eq)]
struct Party {
    name: String,
    id: String,
}

#[derive(Debug, PartialEq, Eq)]
enum Recipient {
    Person(Party),
    Group(Party),
    PublicLink,
}

/// A share that the server already has.
#[derive(Debug, PartialEq, Eq)]
struct Existing {
    access: Access,
    creator: Party,
    /// Whether those it is with may share the file on.
    can_share_on: bool,
    /// A public link's label (may be empty) and creation time.
    link: Option<(String, String)>,
}

#[derive(Debug, PartialEq, Eq)]
enum Operation {
    Share(Access),
    Change(Existing, Access),
    Remove(Existing),
}

/// A checked `Confirm` request.
#[derive(Debug, PartialEq, Eq)]
pub struct Request {
    file_name: String,
    path: String,
    drive: String,
    host: String,
    recipient: Recipient,
    operation: Operation,
}

/// `seconds` since the Unix epoch in `zone`, to the second.
fn time_text(seconds: i64, zone: TimeZone) -> Option<String> {
    let time = jiff::Timestamp::from_second(seconds).ok()?;
    let local = time.to_zoned_datetime(zone);
    Some(local.strftime("%Y-%m-%d %H:%M:%S %:z").to_string())
}

fn existing(fields: &mut Fields<'_>, recipient: &Recipient) -> Result<Existing, Invalid> {
    let access = fields.access("access")?;
    let creator = Party {
        name: fields.name("creator-name")?,
        id: fields.id("creator-id")?,
    };
    let (mut can_share_on, mut link) = (false, None);
    if *recipient == Recipient::PublicLink {
        let label = fields.name_or_empty("link-label")?;
        let created = match fields.take("created")? {
            Value::I64(seconds) => {
                time_text(*seconds, TimeZone::system()).ok_or(Invalid::Value("created"))?
            }
            _ => return Err(Invalid::WrongType("created")),
        };
        link = Some((label, created));
    } else {
        can_share_on = match fields.take("can-share-on")? {
            Value::Bool(value) => *value,
            _ => return Err(Invalid::WrongType("can-share-on")),
        };
    }
    Ok(Existing {
        access,
        creator,
        can_share_on,
        link,
    })
}

impl Request {
    pub fn parse(values: &Values) -> Result<Self, Invalid> {
        let mut fields = Fields::new(values);
        let operation = fields.string("operation")?;
        let kind = fields.string("recipient-kind")?;
        let file_name = fields.name("file-name")?;
        let path = fields.shown("path")?;
        let path = non_empty("path", path)?;
        let drive = fields.name("drive")?;
        let host = fields.string("host")?;
        // Punycode, with a port or an IPv6 address.
        let host_char = |c: char| c.is_ascii_alphanumeric() || "-._:[]".contains(c);
        if !host.chars().all(host_char) {
            return Err(Invalid::Value("host"));
        }
        let host = non_empty("host", host.to_owned())?;
        let recipient = match kind {
            "person" | "group" => {
                let party = Party {
                    name: fields.name("recipient-name")?,
                    id: fields.id("recipient-id")?,
                };
                if kind == "person" {
                    Recipient::Person(party)
                } else {
                    Recipient::Group(party)
                }
            }
            "public-link" => Recipient::PublicLink,
            _ => return Err(Invalid::Value("recipient-kind")),
        };
        let operation = match operation {
            "share" => Operation::Share(fields.access("new-access")?),
            "change" => {
                let share = existing(&mut fields, &recipient)?;
                Operation::Change(share, fields.access("new-access")?)
            }
            "remove" => Operation::Remove(existing(&mut fields, &recipient)?),
            _ => return Err(Invalid::Value("operation")),
        };
        fields.end()?;
        Ok(Self {
            file_name,
            path,
            drive,
            host,
            recipient,
            operation,
        })
    }

    /// The file's and the drive's names, if this makes a new public link.
    pub(super) fn new_link(&self) -> Option<(String, String)> {
        (self.recipient == Recipient::PublicLink && matches!(self.operation, Operation::Share(_)))
            .then(|| (self.file_name.clone(), self.drive.clone()))
    }

    /// The fixed text of a `Warn`, whose only key is `file-name`.
    pub fn warning(values: &Values) -> Result<DialogContent, Invalid> {
        let mut fields = Fields::new(values);
        let file_name = fields.name("file-name")?;
        fields.end()?;
        Ok(DialogContent {
            title: "Check Shares on the Server",
            confirm: "",
            lines: vec![
                Line::Field("File", file_name),
                Line::Text("Check the shares of this file on the server."),
            ],
        })
    }

    pub fn content(&self) -> DialogContent {
        use Line::{Field, Text};
        let (title, heading, share) = match &self.operation {
            Operation::Share(_) => ("Share", "Gets access:", None),
            Operation::Change(share, _) => ("Change Access", "Access changes for:", Some(share)),
            Operation::Remove(share) => ("Remove Access", "This share is with:", Some(share)),
        };
        let mut lines = vec![
            Field("File", self.file_name.clone()),
            Field("Path", self.path.clone()),
            Field("Drive", self.drive.clone()),
            Field("Server", self.host.clone()),
            Text(heading),
        ];
        match &self.recipient {
            Recipient::Person(person) => {
                lines.push(Field("Person", person.name.clone()));
                lines.push(Field("Person ID", person.id.clone()));
            }
            Recipient::Group(group) => {
                lines.push(Field("Group", group.name.clone()));
                lines.push(Field("Group ID", group.id.clone()));
            }
            Recipient::PublicLink => lines.push(Text("Anyone with the link")),
        }
        if let Some(share) = share {
            lines.push(Field("Shared by", share.creator.name.clone()));
            lines.push(Field("Shared by ID", share.creator.id.clone()));
            if let Some((label, created)) = &share.link {
                if label.is_empty() {
                    lines.push(Text("This link has no label."));
                } else {
                    lines.push(Field("Link label", label.clone()));
                }
                lines.push(Field("Created", created.clone()));
            }
        }
        let shared_on = |share: &Existing| {
            if share.can_share_on {
                ", and can share it on"
            } else {
                ""
            }
        };
        match &self.operation {
            Operation::Share(access) => lines.push(Field("Access", access.text(""))),
            Operation::Change(share, after) => {
                let lost = if share.can_share_on {
                    ", and can no longer share it on"
                } else {
                    ""
                };
                lines.push(Field("Access before", share.access.text(shared_on(share))));
                lines.push(Field("Access after", after.text(lost)));
            }
            Operation::Remove(share) => {
                lines.push(Field("Access", share.access.text(shared_on(share))));
                lines.push(Text("This share ends."));
            }
        }
        if share.is_some() {
            lines.push(Text(
                "Those named may still have access, or edit access, another way: a group, \
                 a link, a shared folder, another share, or a link or share they made.",
            ));
        }
        if matches!(self.operation, Operation::Remove(_)) && self.recipient != Recipient::PublicLink
        {
            lines.push(Text(
                "Links and shares they made of this file may stay or be removed, \
                 depending on the server.",
            ));
        }
        lines.push(Text(
            "The program asking is unknown. Confirm only what you just asked for.",
        ));
        DialogContent {
            title,
            confirm: title,
            lines,
        }
    }
}

#[cfg(test)]
pub(super) mod tests {
    use super::*;

    pub(in super::super) fn values(fields: &[(&str, Value<'_>)]) -> Values {
        fields
            .iter()
            .map(|(key, value)| (key.to_string(), value.try_to_owned().unwrap()))
            .collect()
    }

    /// A valid request for `operation` with `kind`.
    pub(in super::super) fn request(operation: &str, kind: &str) -> Values {
        let mut fields = vec![
            ("operation", Value::from(operation)),
            ("recipient-kind", kind.into()),
            ("file-name", "plan.odt".into()),
            ("path", "work/plan.odt".into()),
            ("drive", "Nextcloud".into()),
            ("host", "cloud.example".into()),
        ];
        if kind != "public-link" {
            fields.push(("recipient-name", "Sam".into()));
            fields.push(("recipient-id", "sam7".into()));
        }
        if operation != "remove" {
            fields.push(("new-access", "edit".into()));
        }
        if operation != "share" {
            fields.push(("access", "view".into()));
            fields.push(("creator-name", "Alex".into()));
            fields.push(("creator-id", "alex".into()));
            if kind == "public-link" {
                fields.push(("link-label", "".into()));
                fields.push(("created", 0i64.into()));
            } else {
                fields.push(("can-share-on", true.into()));
            }
        }
        values(&fields)
    }

    fn set(values: &mut Values, key: &str, value: impl Into<Value<'static>>) {
        values.insert(key.to_owned(), value.into().try_to_owned().unwrap());
    }

    fn content(values: &Values) -> DialogContent {
        Request::parse(values).unwrap().content()
    }

    fn field<'a>(content: &'a DialogContent, label: &str) -> Option<&'a str> {
        content.lines.iter().find_map(|line| match line {
            Line::Field(l, value) if *l == label => Some(value.as_str()),
            _ => None,
        })
    }

    fn texts(content: &DialogContent) -> String {
        let texts = content.lines.iter().filter_map(|line| match line {
            Line::Text(text) => Some(*text),
            Line::Field(..) => None,
        });
        texts.collect::<Vec<_>>().join("\n")
    }

    const OPERATIONS: [&str; 3] = ["share", "change", "remove"];
    const KINDS: [&str; 3] = ["person", "group", "public-link"];

    /// Every key of any request, and one of none.
    const KEYS: [&str; 16] = [
        "operation",
        "recipient-kind",
        "file-name",
        "path",
        "drive",
        "host",
        "recipient-name",
        "recipient-id",
        "new-access",
        "access",
        "creator-name",
        "creator-id",
        "can-share-on",
        "link-label",
        "created",
        "title",
    ];

    #[test]
    fn share_prompt_refuses_missing_unknown_and_wrongly_typed_fields() {
        for operation in OPERATIONS {
            for kind in KINDS {
                let good = request(operation, kind);
                assert!(Request::parse(&good).is_ok(), "{operation} {kind}");
                for key in good.keys() {
                    let mut bad = good.clone();
                    bad.remove(key);
                    assert!(Request::parse(&bad).is_err(), "no {key}");
                    let mut bad = good.clone();
                    set(&mut bad, key, 7u32);
                    assert!(Request::parse(&bad).is_err(), "typed {key}");
                }
                for key in KEYS {
                    if !good.contains_key(key) {
                        let mut bad = good.clone();
                        set(&mut bad, key, true);
                        assert_eq!(Request::parse(&bad), Err(Invalid::Unknown), "{key}");
                    }
                }
            }
        }
        for key in ["operation", "recipient-kind", "new-access", "access"] {
            let mut bad = request("change", "person");
            set(&mut bad, key, "other");
            assert!(Request::parse(&bad).is_err(), "{key}");
        }
    }

    #[test]
    fn share_prompt_refuses_empty_values_but_a_link_label() {
        for kind in ["person", "public-link"] {
            let good = request("change", kind);
            for key in good.keys() {
                let mut bad = good.clone();
                set(&mut bad, key, "");
                let labelled = key == "link-label";
                if good[key].downcast_ref::<&str>().is_ok() {
                    assert_eq!(Request::parse(&bad).is_ok(), labelled, "{key}");
                }
            }
        }
        let mut late = request("change", "public-link");
        set(&mut late, "created", i64::MAX);
        assert_eq!(Request::parse(&late), Err(Invalid::Value("created")));
    }

    #[test]
    fn share_prompt_refuses_control_characters_and_long_names() {
        let names = ["file-name", "drive", "recipient-name", "creator-name"];
        for key in names
            .into_iter()
            .chain(["path", "recipient-id", "creator-id"])
        {
            for c in ['\n', '\0', '\u{7f}', '\u{2028}', '\u{2029}'] {
                let mut bad = request("change", "person");
                set(&mut bad, key, format!("a{c}b"));
                assert!(Request::parse(&bad).is_err(), "{key} {c:?}");
            }
        }
        for key in names {
            let mut long = request("change", "person");
            set(&mut long, key, "é".repeat(512));
            assert!(Request::parse(&long).is_ok(), "1024 bytes: {key}");
            set(&mut long, key, "a".repeat(1025));
            assert!(Request::parse(&long).is_err(), "1025 bytes: {key}");
        }
        for label in ["a".repeat(1025), "a\nb".into(), "a\u{2028}b".into()] {
            let mut bad = request("change", "public-link");
            set(&mut bad, "link-label", label);
            assert!(Request::parse(&bad).is_err());
        }
        assert!(Request::warning(&values(&[("file-name", "a\nb".into())])).is_err());
    }

    #[test]
    fn share_prompt_shows_invisible_characters_and_refuses_them_in_ids() {
        for c in [
            '\u{ad}',
            '\u{200b}',
            '\u{202e}',
            '\u{2066}',
            '\u{feff}',
            '\u{e0041}',
        ] {
            let mut values_ = request("change", "person");
            for key in [
                "file-name",
                "path",
                "drive",
                "recipient-name",
                "creator-name",
            ] {
                set(&mut values_, key, format!("a{c}b"));
            }
            let shown = content(&values_);
            for label in ["File", "Path", "Drive", "Person", "Shared by"] {
                assert_eq!(field(&shown, label), Some("a\u{fffd}b"), "{label} {c:?}");
            }
            let mut link = request("remove", "public-link");
            set(&mut link, "link-label", format!("a{c}b"));
            assert_eq!(field(&content(&link), "Link label"), Some("a\u{fffd}b"));
            for key in ["recipient-id", "creator-id"] {
                let mut bad = values_.clone();
                set(&mut bad, key, format!("a{c}b"));
                assert!(Request::parse(&bad).is_err(), "{key} {c:?}");
            }
            let warning = Request::warning(&values(&[("file-name", format!("a{c}b").into())]));
            assert_eq!(field(&warning.unwrap(), "File"), Some("a\u{fffd}b"));
        }
        let mut long = request("share", "person");
        set(&mut long, "recipient-id", "i".repeat(2000));
        assert_eq!(
            field(&content(&long), "Person ID"),
            Some(&*"i".repeat(2000))
        );
    }

    #[test]
    fn share_prompt_takes_only_an_ascii_host() {
        for host in ["bücher.example", "a b", "a/b", "me@host", ""] {
            let mut bad = request("share", "person");
            set(&mut bad, "host", host);
            assert!(Request::parse(&bad).is_err(), "{host}");
        }
        let mut good = request("share", "person");
        for host in ["xn--bcher-kva.example:8443", "[::1]:443"] {
            set(&mut good, "host", host);
            assert!(Request::parse(&good).is_ok(), "{host}");
        }
    }

    #[test]
    fn share_prompt_shows_who_and_what_access_in_the_shells_words() {
        let share = content(&request("share", "person"));
        assert_eq!((share.title, share.confirm), ("Share", "Share"));
        assert_eq!(field(&share, "Person"), Some("Sam"));
        assert_eq!(field(&share, "Person ID"), Some("sam7"));
        assert_eq!(field(&share, "Drive"), Some("Nextcloud"));
        assert_eq!(field(&share, "Server"), Some("cloud.example"));
        assert_eq!(field(&share, "Access"), Some("can edit"));
        assert!(texts(&share).contains("program asking is unknown"));
        assert!(!texts(&share).contains("may still have access"));

        let change = content(&request("change", "group"));
        assert_eq!(change.confirm, "Change Access");
        assert_eq!(field(&change, "Group ID"), Some("sam7"));
        assert_eq!(field(&change, "Shared by"), Some("Alex"));
        assert_eq!(field(&change, "Shared by ID"), Some("alex"));
        assert_eq!(
            field(&change, "Access before"),
            Some("can view, and can share it on")
        );
        assert_eq!(
            field(&change, "Access after"),
            Some("can edit, and can no longer share it on")
        );
        assert!(texts(&change).contains("may still have access, or edit access"));

        let link = content(&request("change", "public-link"));
        assert!(texts(&link).contains("Anyone with the link"));
        assert!(texts(&link).contains("no label"));
        assert_eq!(field(&link, "Access after"), Some("can edit"));
    }

    #[test]
    fn share_prompt_words_a_removal_as_the_end_of_one_share() {
        for kind in KINDS {
            let removal = content(&request("remove", kind));
            assert_eq!(removal.confirm, "Remove Access");
            let text = texts(&removal);
            assert!(text.contains("This share ends."), "{kind}");
            assert!(text.contains("may still have access"), "{kind}");
            assert!(!text.to_lowercase().contains("access ends"), "{kind}");
            assert_eq!(
                text.contains("may stay or be removed, depending on the server"),
                kind != "public-link"
            );
        }
    }

    #[test]
    fn share_prompt_tells_links_apart_by_label_and_time_to_the_second() {
        assert_eq!(
            time_text(90_061, TimeZone::UTC).as_deref(),
            Some("1970-01-02 01:01:01 +00:00")
        );
        let mut link = request("remove", "public-link");
        set(&mut link, "link-label", "For Sam");
        set(&mut link, "created", 90_061i64);
        let shown = content(&link);
        assert_eq!(field(&shown, "Link label"), Some("For Sam"));
        assert!(!texts(&shown).contains("no label"));
        let local = time_text(90_061, TimeZone::system()).unwrap();
        assert_eq!(field(&shown, "Created"), Some(&*local));
    }

    /// The lines every dialog starts with, then `rest`, then the last one.
    fn lines(rest: Vec<Line>) -> Vec<Line> {
        let mut lines = vec![
            Line::Field("File", "plan.odt".into()),
            Line::Field("Path", "work/plan.odt".into()),
            Line::Field("Drive", "Nextcloud".into()),
            Line::Field("Server", "cloud.example".into()),
        ];
        lines.extend(rest);
        lines.push(Line::Text(
            "The program asking is unknown. Confirm only what you just asked for.",
        ));
        lines
    }

    const ANOTHER_WAY: Line = Line::Text(
        "Those named may still have access, or edit access, another way: a group, \
         a link, a shared folder, another share, or a link or share they made.",
    );
    const THEIR_SHARES: Line = Line::Text(
        "Links and shares they made of this file may stay or be removed, \
         depending on the server.",
    );

    fn party(kind: &'static str, id: &'static str) -> [Line; 2] {
        [
            Line::Field(kind, "Sam".into()),
            Line::Field(id, "sam7".into()),
        ]
    }

    fn creator() -> [Line; 2] {
        [
            Line::Field("Shared by", "Alex".into()),
            Line::Field("Shared by ID", "alex".into()),
        ]
    }

    #[test]
    fn share_prompt_writes_each_dialog_line_for_line() {
        use Line::{Field, Text};
        let person = || party("Person", "Person ID");
        let group = || party("Group", "Group ID");

        let mut view = request("share", "person");
        set(&mut view, "new-access", "view");
        let mut expected = vec![Text("Gets access:")];
        expected.extend(person());
        expected.push(Field("Access", "can view".into()));
        assert_eq!(content(&view).lines, lines(expected));

        for (can_share_on, before, after) in [
            (
                true,
                "can view, and can share it on",
                "can edit, and can no longer share it on",
            ),
            (false, "can view", "can edit"),
        ] {
            let mut change = request("change", "group");
            set(&mut change, "can-share-on", can_share_on);
            let shown = content(&change);
            assert_eq!(
                (shown.title, shown.confirm),
                ("Change Access", "Change Access")
            );
            let mut expected = vec![Text("Access changes for:")];
            expected.extend(group());
            expected.extend(creator());
            expected.push(Field("Access before", before.into()));
            expected.push(Field("Access after", after.into()));
            expected.push(ANOTHER_WAY);
            assert_eq!(shown.lines, lines(expected));
        }

        for (kind, who) in [("person", person()), ("group", group())] {
            for (can_share_on, access) in
                [(true, "can view, and can share it on"), (false, "can view")]
            {
                let mut removal = request("remove", kind);
                set(&mut removal, "can-share-on", can_share_on);
                let shown = content(&removal);
                assert_eq!(
                    (shown.title, shown.confirm),
                    ("Remove Access", "Remove Access")
                );
                let mut expected = vec![Text("This share is with:")];
                expected.extend(who.iter().map(|line| match line {
                    Field(label, value) => Field(label, value.clone()),
                    Text(text) => Text(text),
                }));
                expected.extend(creator());
                expected.push(Field("Access", access.into()));
                expected.push(Text("This share ends."));
                expected.push(ANOTHER_WAY);
                expected.push(THEIR_SHARES);
                assert_eq!(shown.lines, lines(expected), "{kind}");
            }
        }

        let mut expected = vec![Text("This share is with:"), Text("Anyone with the link")];
        expected.extend(creator());
        expected.push(Text("This link has no label."));
        let created = time_text(0, TimeZone::system()).unwrap();
        expected.push(Field("Created", created));
        expected.push(Field("Access", "can view".into()));
        expected.push(Text("This share ends."));
        expected.push(ANOTHER_WAY);
        assert_eq!(
            content(&request("remove", "public-link")).lines,
            lines(expected)
        );
    }

    #[test]
    fn share_prompt_warns_in_the_shells_words() {
        let warning = values(&[("file-name", "plan.odt".into())]);
        assert_eq!(
            Request::warning(&warning),
            Ok(DialogContent {
                title: "Check Shares on the Server",
                confirm: "",
                lines: vec![
                    Line::Field("File", "plan.odt".into()),
                    Line::Text("Check the shares of this file on the server."),
                ],
            })
        );
        for (bad, why) in [
            (values(&[]), Invalid::Missing("file-name")),
            (
                values(&[("file-name", 7u32.into())]),
                Invalid::WrongType("file-name"),
            ),
            (
                values(&[("file-name", "".into())]),
                Invalid::Value("file-name"),
            ),
            (
                values(&[("file-name", "a".into()), ("title", "b".into())]),
                Invalid::Unknown,
            ),
        ] {
            assert_eq!(Request::warning(&bad), Err(why));
        }
    }
}
