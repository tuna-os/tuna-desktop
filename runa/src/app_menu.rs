//! The menu of an app's icon in the dash, the grid and the search results: which rows it has.
//! These are the rules of `crates/shell-gtk/src/app_menu.rs`, whose file needs GTK.

use crate::spot::Spot;
use crate::words::tr;
use crate::zoom::What;

/// What choosing a row does.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Command {
    /// Goes to this window.
    Raise(u64),
    NewWindow,
    /// One of the desktop entry's own actions.
    Action(String),
    /// Starts it on the other graphics card.
    OtherGpu {
        discrete: bool,
    },
    TogglePin,
    Details,
    /// Asks first.
    Uninstall,
    Quit,
}

impl Command {
    /// It starts the app or opens a window of it, which GNOME shows at its icon.
    pub fn starts(&self) -> bool {
        match self {
            Self::NewWindow | Self::OtherGpu { .. } => true,
            Self::Action(id) => id == "new-window",
            _ => false,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Row {
    /// A line with a name in front of it.
    Heading(String),
    Line,
    Item(String, Command),
}

/// An open menu.
#[derive(Clone, Debug, PartialEq)]
pub struct Menu {
    /// The app's id.
    pub app: String,
    pub rows: Vec<Row>,
    pub at: Anchor,
}

/// On which side of its icon a menu is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Side {
    Above,
    Below,
    /// At the right, or at the left without room there.
    Beside,
    Left,
}

/// Where a menu belongs.
#[derive(Clone, Debug, PartialEq)]
pub struct Anchor {
    pub on: Spot,
    /// The icon on that monitor: x, y, width and height.
    pub icon: [f32; 4],
    /// What of it grows when the menu starts the app.
    pub what: What,
    pub side: Side,
    /// It was asked for with a key: the first row gets the keyboard.
    pub keyboard: bool,
}

/// What the rows depend on.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// The app's windows and their titles.
    pub windows: Vec<(u64, String)>,
    pub installed: bool,
    pub can_open_new_window: bool,
    /// The desktop entry's actions: id and name.
    pub actions: Vec<(String, String)>,
    /// Whether it is pinned, when that can be changed.
    pub favorite: Option<bool>,
    pub dual_gpu: bool,
    pub prefers_other_gpu: bool,
    /// GNOME Software can show its page.
    pub software: bool,
    /// It is a Flatpak app, which the store can show and the user uninstall.
    pub store_page: bool,
}

pub fn rows(facts: &Facts) -> Vec<Row> {
    let item = |label: &str, command| Row::Item(label.to_owned(), command);
    let mut all = Vec::new();
    if !facts.windows.is_empty() {
        all.push(Row::Heading(tr("Open Windows")));
        let windows = facts.windows.iter();
        all.extend(windows.map(|(id, title)| item(title, Command::Raise(*id))));
    }
    all.push(Row::Line);
    // Some apps bring a row like this one themselves.
    let own = facts.actions.iter().any(|(id, _)| id == "new-window");
    if facts.can_open_new_window && !own {
        all.push(item(&tr("New Window"), Command::NewWindow));
    }
    let actions = facts.actions.iter();
    all.extend(actions.map(|(id, name)| item(name, Command::Action(id.clone()))));
    if facts.windows.is_empty() && facts.installed && facts.dual_gpu {
        let discrete = !facts.prefers_other_gpu;
        let label = match discrete {
            true => tr("Launch Using Discrete Graphics Card"),
            false => tr("Launch Using Integrated Graphics Card"),
        };
        all.push(item(&label, Command::OtherGpu { discrete }));
    }
    all.push(Row::Line);
    if let Some(pinned) = facts.favorite {
        let label = if pinned {
            tr("Unpin")
        } else {
            tr("Pin to Dash")
        };
        all.push(item(&label, Command::TogglePin));
    }
    all.push(Row::Line);
    if facts.installed && (facts.software || facts.store_page) {
        all.push(item(&tr("App Details"), Command::Details));
    }
    if facts.installed && facts.store_page {
        all.push(item("Uninstall…", Command::Uninstall));
    }
    all.push(Row::Line);
    if !facts.windows.is_empty() {
        all.push(item(&tr("Quit"), Command::Quit));
    }
    // A line only goes between two rows.
    let mut rows: Vec<Row> = Vec::with_capacity(all.len());
    for row in all {
        if row != Row::Line || rows.last().is_some_and(|last| *last != Row::Line) {
            rows.push(row);
        }
    }
    if rows.last() == Some(&Row::Line) {
        rows.pop();
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn labels(facts: &Facts) -> Vec<String> {
        let label = |row| match row {
            Row::Heading(text) => format!("# {text}"),
            Row::Line => "---".to_owned(),
            Row::Item(label, _) => label,
        };
        rows(facts).into_iter().map(label).collect()
    }

    fn app() -> Facts {
        Facts {
            installed: true,
            can_open_new_window: true,
            favorite: Some(false),
            software: true,
            ..Default::default()
        }
    }

    #[test]
    fn a_stopped_app() {
        let want = ["New Window", "---", "Pin to Dash", "---", "App Details"];
        assert_eq!(labels(&app()), want);
        let other = Facts {
            dual_gpu: true,
            software: false,
            ..app()
        };
        let gpu = "Launch Using Discrete Graphics Card";
        assert_eq!(labels(&other), ["New Window", gpu, "---", "Pin to Dash"]);
    }

    #[test]
    fn a_running_app_with_its_own_new_window() {
        let facts = Facts {
            windows: vec![(3, "Notes".into())],
            actions: vec![("new-window".into(), "New Page".into())],
            favorite: Some(true),
            dual_gpu: true,
            ..app()
        };
        let want = [
            "# Open Windows",
            "Notes",
            "---",
            "New Page",
            "---",
            "Unpin",
            "---",
            "App Details",
            "---",
            "Quit",
        ];
        assert_eq!(labels(&facts), want);
    }

    #[test]
    fn a_flatpak_app_has_its_store_page_and_can_go() {
        let facts = Facts {
            software: false,
            store_page: true,
            ..app()
        };
        let want = ["New Window", "---", "Pin to Dash", "---"];
        assert_eq!(labels(&facts)[..4], want);
        assert_eq!(labels(&facts)[4..], ["App Details", "Uninstall…"]);
    }

    #[test]
    fn a_window_without_an_app_can_only_be_raised_and_closed() {
        let facts = Facts {
            windows: vec![(3, "xterm".into())],
            ..Default::default()
        };
        assert_eq!(labels(&facts), ["# Open Windows", "xterm", "---", "Quit"]);
    }
}
