use std::time::{Duration, Instant};

use zbus::OwnedObjectPath;

use crate::sources;

const TIMEOUT: Duration = Duration::from_millis(500);
const WALK_BUDGET: Duration = Duration::from_millis(2500);
const MAX_NODES: usize = 3000;
const MAX_DEPTH: usize = 40;
const ACCESSIBLE: &str = "org.a11y.atspi.Accessible";
const TEXT: &str = "org.a11y.atspi.Text";
const REGISTRY: &str = "org.a11y.atspi.Registry";
const REGISTRY_ROOT: &str = "/org/a11y/atspi/accessible/root";

const STATE_ACTIVE: u32 = 1;
const STATE_FOCUSED: u32 = 12;
const ROLE_LABEL: u32 = 29;
const ROLE_HEADING: u32 = 50;

#[derive(Clone)]
struct Node {
    conn: zbus::Connection,
    name: String,
    path: String,
}

fn connect() -> zbus::Result<zbus::Connection> {
    zbus::block_on(async {
        let session = zbus::Connection::session().await?;
        let address: String = session
            .call_method(
                Some("org.a11y.Bus"),
                "/org/a11y/bus",
                Some("org.a11y.Bus"),
                "GetAddress",
                &(),
            )
            .await?
            .body()
            .deserialize()?;
        zbus::connection::Builder::address(address.as_str())
            .method_timeout(TIMEOUT)
            .build()
            .await
    })
}

impl Node {
    fn call<B>(&self, interface: &str, method: &str, body: &B) -> Option<zbus::Message>
    where
        B: serde::ser::Serialize + zbus::DynamicType,
    {
        zbus::block_on(self.conn.call_method(
            Some(self.name.as_str()),
            self.path.as_str(),
            Some(interface),
            method,
            body,
        ))
        .ok()
    }

    fn children(&self) -> Vec<Node> {
        let Some(reply) = self.call(ACCESSIBLE, "GetChildren", &()) else {
            return Vec::new();
        };
        let children: Vec<(String, OwnedObjectPath)> =
            reply.body().deserialize().unwrap_or_default();
        children
            .into_iter()
            .map(|(name, path)| Node {
                conn: self.conn.clone(),
                name,
                path: path.to_string(),
            })
            .collect()
    }

    fn role(&self) -> Option<u32> {
        self.call(ACCESSIBLE, "GetRole", &())?
            .body()
            .deserialize()
            .ok()
    }

    fn accessible_name(&self) -> Option<String> {
        let reply = self.call(
            "org.freedesktop.DBus.Properties",
            "Get",
            &(ACCESSIBLE, "Name"),
        )?;
        let value: zbus::OwnedVariant = reply.body().deserialize().ok()?;
        String::try_from(value).ok()
    }

    fn has_state(&self, state: u32) -> bool {
        self.call(ACCESSIBLE, "GetState", &())
            .and_then(|reply| reply.body().deserialize::<Vec<u32>>().ok())
            .and_then(|words| words.get((state / 32) as usize).copied())
            .is_some_and(|word| word & (1 << (state % 32)) != 0)
    }

    fn has_text(&self) -> bool {
        self.call(ACCESSIBLE, "GetInterfaces", &())
            .and_then(|reply| reply.body().deserialize::<Vec<String>>().ok())
            .is_some_and(|interfaces| interfaces.iter().any(|i| i == TEXT))
    }

    fn character_count(&self) -> Option<i32> {
        let reply = self.call(
            "org.freedesktop.DBus.Properties",
            "Get",
            &(TEXT, "CharacterCount"),
        )?;
        let value: zbus::OwnedVariant = reply.body().deserialize().ok()?;
        i32::try_from(value).ok()
    }

    fn text(&self, start: i32, end: i32) -> Option<String> {
        self.call(TEXT, "GetText", &(start, end))?
            .body()
            .deserialize()
            .ok()
    }

    fn selected_text(&self) -> Option<String> {
        if !self.has_text() {
            return None;
        }
        let count: i32 = self
            .call(TEXT, "GetNSelections", &())?
            .body()
            .deserialize()
            .ok()?;
        let selections = (0..count).filter_map(|i| {
            let (start, end): (i32, i32) = self
                .call(TEXT, "GetSelection", &(i,))?
                .body()
                .deserialize()
                .ok()?;
            self.text(start, end)
        });
        sources::join_paragraphs(selections)
    }

    fn whole_text(&self) -> Option<String> {
        self.text(0, self.character_count()?)
    }
}

struct Walk {
    started: Instant,
    visited: usize,
}

impl Walk {
    fn new() -> Walk {
        Walk {
            started: Instant::now(),
            visited: 0,
        }
    }

    fn spend(&mut self) -> bool {
        self.visited += 1;
        self.visited <= MAX_NODES && self.started.elapsed() < WALK_BUDGET
    }
}

fn windows_active_first(conn: &zbus::Connection) -> Vec<Node> {
    let root = Node {
        conn: conn.clone(),
        name: REGISTRY.into(),
        path: REGISTRY_ROOT.into(),
    };
    let (mut active, others): (Vec<Node>, Vec<Node>) = root
        .children()
        .into_iter()
        .flat_map(|application| application.children())
        .partition(|window| window.has_state(STATE_ACTIVE));
    active.extend(others);
    active
}

fn active_window(conn: &zbus::Connection) -> Option<Node> {
    windows_active_first(conn)
        .into_iter()
        .find(|window| window.has_state(STATE_ACTIVE))
}

fn find_selection(node: &Node, walk: &mut Walk, depth: usize) -> Option<String> {
    if depth > MAX_DEPTH || !walk.spend() {
        return None;
    }
    node.selected_text().or_else(|| {
        node.children()
            .iter()
            .find_map(|child| find_selection(child, walk, depth + 1))
    })
}

fn find_focused(node: &Node, walk: &mut Walk, depth: usize) -> Option<Node> {
    if depth > MAX_DEPTH || !walk.spend() {
        return None;
    }
    if node.has_state(STATE_FOCUSED) && node.has_text() {
        return Some(node.clone());
    }
    node.children()
        .iter()
        .find_map(|child| find_focused(child, walk, depth + 1))
}

fn collect_text(node: &Node, walk: &mut Walk, depth: usize, out: &mut Vec<String>) {
    if depth > MAX_DEPTH || !walk.spend() {
        return;
    }
    if node.has_text() {
        out.extend(node.whole_text());
    } else if matches!(node.role(), Some(ROLE_LABEL | ROLE_HEADING)) {
        out.extend(node.accessible_name());
    }
    for child in node.children() {
        collect_text(&child, walk, depth + 1, out);
    }
}

/// Wayland gives the primary selection only to the focused client, so the selection is looked
/// for in the accessibles: the active window's first, then every other window's.
pub fn selected_text() -> Option<String> {
    let conn = connect().ok()?;
    let mut walk = Walk::new();
    windows_active_first(&conn)
        .iter()
        .find_map(|window| find_selection(window, &mut walk, 0))
}

pub fn focused_text() -> Option<String> {
    let conn = connect().ok()?;
    let focused = find_focused(&active_window(&conn)?, &mut Walk::new(), 0)?;
    sources::clean(focused.whole_text()?)
}

pub fn window_text() -> Option<String> {
    let conn = connect().ok()?;
    let window = active_window(&conn)?;
    let mut parts = Vec::new();
    collect_text(&window, &mut Walk::new(), 0, &mut parts);
    sources::join_paragraphs(parts)
}
