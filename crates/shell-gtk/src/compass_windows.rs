//! Compass's window contract (`org.tunaos.compass.Shell.Windows`, #1687) on
//! this shell: the lists built from the shell model, and where the
//! compositor names a caller. The D-Bus object, its access rules and the
//! grant are `tuna_shell_agents::window_list`.

use std::rc::Rc;

use gtk4::gio;
use gtk4::glib;

pub use tuna_shell_agents::window_list::{Backend, Relay, Window, Workspace};
use tuna_shell_control::introspect::{
    CALLER_APP_ID_FOR, FORWARDED_INTERFACE, NAME as IDENTITY_NAME, PATH as IDENTITY_PATH,
};

/// Export the contract on `connection`, the one owning `org.gnome.Shell`,
/// identifying callers through the compositor.
pub fn register(
    connection: &gio::DBusConnection,
    backend: Rc<dyn Backend>,
) -> Result<Relay, glib::Error> {
    tuna_shell_agents::window_list::register(
        connection,
        tuna_shell_agents::window_list::CallerIdentity {
            bus_name: IDENTITY_NAME,
            path: IDENTITY_PATH,
            interface: FORWARDED_INTERFACE,
            method: CALLER_APP_ID_FOR,
        },
        backend,
    )
}

/// The shell model's view as the contract's lists. Windows come most
/// recently used first (Mutter's tab list order), then any the history has
/// not seen; ids that do not fit the contract's `u` are left out. A
/// workspace's index is its position among the model's sorted ids, the one
/// the workspace keys use. `setting` (GNOME's `workspace-names`) names a
/// workspace the compositor sent no name for.
pub fn from_model(
    model: &tuna_shell_host::model::ShellModel,
    names: &[tuna_shell_control::WorkspaceInfo],
    setting: &[String],
) -> (Vec<Window>, Vec<Workspace>) {
    let ids = model.workspaces();
    let entries = model.windows();
    let mut order: Vec<&tuna_shell_host::model::WindowEntry> = model
        .mru_order()
        .iter()
        .filter_map(|id| entries.iter().find(|w| w.id == *id))
        .collect();
    for entry in entries {
        if !order.iter().any(|w| w.id == entry.id) {
            order.push(entry);
        }
    }
    let windows = order
        .into_iter()
        .filter_map(|w| {
            Some(Window {
                id: u32::try_from(w.id).ok()?,
                title: w.title.clone(),
                app_id: w.app_id.clone().unwrap_or_default(),
                focused: w.active,
                workspace: (!w.on_all_workspaces)
                    .then(|| ids.iter().position(|id| *id == w.workspace))
                    .flatten(),
            })
        })
        .collect();
    let workspaces = ids
        .iter()
        .enumerate()
        .map(|(position, id)| Workspace {
            name: names
                .iter()
                .find(|info| info.id == u64::from(*id))
                .and_then(|info| info.name.clone())
                .filter(|name| !name.is_empty())
                .or_else(|| crate::workspace_names::name_at(setting, position).map(str::to_owned)),
            active: *id == model.active_workspace(),
        })
        .collect();
    (windows, workspaces)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn model_lists_most_recent_first_with_workspace_indices() {
        use tuna_shell_host::model::{ShellModel, WindowEntry};
        let mut model = ShellModel::new();
        model.apply_window_list(
            vec![
                WindowEntry::new(1, "a", false).with_workspace(10),
                WindowEntry::new(2, "b", false)
                    .with_workspace(20)
                    .with_app_id(Some("org.example.B".into())),
                WindowEntry::new(3, "c", false).with_all_workspaces(true),
                WindowEntry::new(u64::from(u32::MAX) + 1, "too big", false),
            ],
            vec![20, 10],
        );
        model.select_window(1);
        model.select_window(2);
        model.set_active_workspace(20);
        let names = [tuna_shell_control::WorkspaceInfo {
            id: 20,
            name: Some("Two".into()),
            active: true,
        }];
        let (windows, workspaces) = from_model(&model, &names, &[]);
        let ids: Vec<u32> = windows.iter().map(|w| w.id).collect();
        assert_eq!(&ids[..2], &[2, 1], "most recently used first");
        assert!(ids.contains(&3));
        assert_eq!(windows.len(), 3, "ids beyond u32 are left out");
        let by_id = |id| windows.iter().find(|w| w.id == id).unwrap();
        assert!(by_id(2).focused);
        assert_eq!(by_id(2).app_id, "org.example.B");
        assert_eq!(by_id(1).workspace, Some(0));
        assert_eq!(by_id(2).workspace, Some(1));
        assert_eq!(by_id(3).workspace, None);
        assert_eq!(
            workspaces,
            [
                Workspace {
                    name: None,
                    active: false
                },
                Workspace {
                    name: Some("Two".into()),
                    active: true
                },
            ]
        );
    }

    #[test]
    fn workspace_names_setting_fills_in_for_the_compositor() {
        let mut model = tuna_shell_host::model::ShellModel::new();
        model.apply_window_list(Vec::new(), vec![0, 1, 2, 3]);
        let info = |id, name: Option<&str>| tuna_shell_control::WorkspaceInfo {
            id,
            name: name.map(str::to_owned),
            active: id == 0,
        };
        let sent = [
            info(0, None),
            info(1, Some("Sent")),
            info(2, Some("")),
            info(3, None),
        ];
        let setting = ["One", "Two", "Three", " "].map(str::to_owned);
        let names = |setting: &[String]| -> Vec<Option<String>> {
            let (_, workspaces) = from_model(&model, &sent, setting);
            workspaces.into_iter().map(|w| w.name).collect()
        };
        let some = |name: &str| Some(name.to_owned());
        assert_eq!(
            names(&setting),
            [some("One"), some("Sent"), some("Three"), None]
        );
        assert_eq!(
            names(&setting[..1]),
            [some("One"), some("Sent"), None, None]
        );
    }
}
