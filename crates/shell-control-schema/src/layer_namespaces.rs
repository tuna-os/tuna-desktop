//! Stable layer-shell names used by the compositor and both shell frontends.
//!
//! A namespace identifies a surface role; it never authenticates its owner.
//! Keep existing frontend-specific names stable for diagnostics and clients.

/// Layer-shell namespace for the overview surface (compositor ↔ shell contract).
/// The compositor matches on this to identify the overview; the shell advertises it
/// when creating the overview layer.
pub const OVERVIEW_NAMESPACE: &str = "tuna-shell-overview";

/// Layer-shell namespace for the panel surface (compositor ↔ shell contract).
/// The shell advertises this when creating the main panel layer.
pub const PANEL_NAMESPACE: &str = "tuna-shell-panel";

/// Layer-shell namespace for the banner/notifications surface (compositor ↔ shell contract).
/// The shell advertises this when creating the banner/notification layer.
pub const BANNER_NAMESPACE: &str = "tuna-shell-banner";

/// GTK dock edge strip: a 1 px surface along the screen edge of a hidden
/// Dash to Dock dock, which reveals it under the pointer.
pub const DOCK_EDGE_NAMESPACE: &str = "tuna-shell-dock-edge";
/// Layer-shell namespace for the legacy shell's dock.
pub const DOCK_NAMESPACE: &str = "tuna-shell-dock";
/// Layer-shell namespace shared by both switcher frontends.
pub const SWITCHER_NAMESPACE: &str = "tuna-shell-switcher";
/// Existing GTK top-bar namespace, distinct from the legacy panel.
pub const GTK_PANEL_NAMESPACE: &str = "tuna-panel";
/// GNOME Initial Setup's panel namespace (the greeter's, in that
/// session). That panel is its session's top bar, so the compositor
/// treats its exclusive zone like the shell panels': the strip the
/// work area already keeps for the bar, not a further reservation.
pub const INITIAL_SETUP_PANEL_NAMESPACE: &str = "tuna-initial-setup-panel";
/// The login screen's only surface (`tuna-greeter`): its dialog, its panel
/// and the buttons its menus hang off.
pub const GREETER_NAMESPACE: &str = "tuna-greeter";
/// Existing GTK notification-stack namespace, distinct from a legacy banner.
pub const GTK_BANNERS_NAMESPACE: &str = "tuna-shell-banners";
/// GTK Ctrl+Alt+Tab focus-group popup (gnome-shell's CtrlAltTabPopup).
/// It holds the keyboard while open, in the overview too.
pub const CTRL_ALT_TAB_NAMESPACE: &str = "tuna-ctrl-alt-tab";
/// GTK switcher thumbnail surface.
pub const SWITCHER_THUMBNAILS_NAMESPACE: &str = "tuna-shell-switcher-thumbnails";
/// GTK window switcher's app icons. The compositor draws this surface
/// over the switcher's window images (altTab.js `WindowIcon` stacks the
/// app icon on the window's clone), not in its layer.
pub const SWITCHER_ICONS_NAMESPACE: &str = "tuna-shell-switcher-icons";
/// GTK folder-name dialog surface.
pub const FOLDER_DIALOG_NAMESPACE: &str = "tuna-folder-dialog";
/// GTK IBus candidate surface.
pub const IBUS_CANDIDATES_NAMESPACE: &str = "tuna-ibus-candidates";
/// GTK screenshot selection surface.
pub const SCREENSHOT_NAMESPACE: &str = "tuna-screenshot-ui";
/// GTK shortcut consent surface.
pub const SHORTCUT_CONSENT_NAMESPACE: &str = "tuna-shortcut-consent";
/// GTK clipboard-history access consent surface (#1651).
pub const CLIPBOARD_CONSENT_NAMESPACE: &str = "tuna-clipboard-consent";
/// GTK `list-windows` grant prompt for Compass's window contract (#1687).
pub const WINDOWS_CONSENT_NAMESPACE: &str = "tuna-windows-consent";
/// GTK window-menu surface.
pub const WINDOW_MENU_NAMESPACE: &str = "tuna-window-menu";
/// GTK workspace popup surface.
pub const WORKSPACE_POPUP_NAMESPACE: &str = "tuna-workspace-popup";
/// GTK minimap of scroll mode's strip, shown while Super is held (#2010).
pub const STRIP_MINIMAP_NAMESPACE: &str = "tuna-strip-minimap";
/// GTK card of the scroll-mode tour (#2015), beside the windows the user
/// tries each step on.
pub const LAYOUT_TOUR_NAMESPACE: &str = "tuna-layout-tour";
/// GTK network-agent prompt surface.
pub const NETWORK_AGENT_NAMESPACE: &str = "tuna-network-agent";
/// GTK on-screen display surface.
pub const OSD_NAMESPACE: &str = "tuna-osd";
/// GTK PolicyKit authentication surface.
pub const POLKIT_NAMESPACE: &str = "tuna-polkit";
/// GTK mount-operation prompt surface (volume passphrases and questions).
pub const MOUNT_OPERATION_NAMESPACE: &str = "tuna-mount-operation";
/// GTK keyring prompt surface (gnome-shell's KeyringDialog: the system
/// prompter's passwords and confirmations for gnome-keyring and gcr clients).
pub const KEYRING_PROMPT_NAMESPACE: &str = "tuna-keyring-prompt";
/// GTK share confirmation surface (ADR 0020, `org.tuna.Shell.SharePrompter1`).
pub const SHARE_PROMPT_NAMESPACE: &str = "tuna-share-prompt";
/// GTK end-session dialog surface.
pub const END_SESSION_NAMESPACE: &str = "tuna-shell-end-session";
/// GTK welcome dialog surface (gnome-shell's WelcomeDialog). A login opens
/// it over the overview, whose keyboard it takes until it closes.
pub const WELCOME_NAMESPACE: &str = "tuna-welcome";
/// GTK overview preview chrome surface. Like the app grid, it takes the
/// keyboard from the search surface while it asks for it exclusively
/// (keyboard navigation of GNOME's window picker).
pub const PREVIEW_CHROME_NAMESPACE: &str = "tuna-shell-preview-chrome";
/// GTK overview app-grid surface. While the overview is open and it asks
/// for the keyboard exclusively, the compositor moves the keyboard from
/// the search surface to it (GNOME's keyboard navigation into the grid).
pub const APP_GRID_NAMESPACE: &str = "tuna-shell-appgrid";
/// GTK overview dash surface. Like the app grid, it takes the keyboard
/// from the search surface while it asks for it exclusively (keyboard
/// navigation into GNOME's dash, its Ctrl+Alt+Tab group included). It
/// stays on screen as a dock outside the overview while Dash to Dock's
/// dock is on.
pub const DASH_NAMESPACE: &str = "tuna-shell-dash";
/// GTK keyboard-accessibility confirmation surface (Sticky/Slow Keys).
pub const KBD_A11Y_NAMESPACE: &str = "tuna-kbd-a11y";
/// GTK pointer-accessibility pie timer surface (hover and secondary click).
pub const POINTER_A11Y_NAMESPACE: &str = "tuna-pointer-a11y";
/// GTK display-change confirmation surface ("Keep these display settings?").
pub const DISPLAY_CHANGE_NAMESPACE: &str = "tuna-display-change";
/// GTK pad on-screen help surface (gnome-shell's PadOsd).
pub const PAD_OSD_NAMESPACE: &str = "tuna-pad-osd";
/// GTK on-screen keyboard surface (#349); never takes keyboard focus.
pub const OSK_NAMESPACE: &str = "tuna-osk";
/// GTK close dialog over a window that stopped answering pings
/// (gnome-shell's CloseDialog, "“%s” Is Not Responding").
pub const CLOSE_DIALOG_NAMESPACE: &str = "tuna-close-dialog";
/// GTK popup with the size of a window being resized (gnome-shell's
/// ResizePopup); click-through, never takes the keyboard.
pub const RESIZE_POPUP_NAMESPACE: &str = "tuna-resize-popup";

/// Separates [`CLOSE_DIALOG_NAMESPACE`] from the window id after it.
const CLOSE_DIALOG_WINDOW_SEPARATOR: char = ':';

/// The namespace the shell gives the close dialog of window `window`: the
/// role, then the window the compositor stacks and focuses it with.
pub fn close_dialog_namespace(window: u64) -> String {
    format!("{CLOSE_DIALOG_NAMESPACE}{CLOSE_DIALOG_WINDOW_SEPARATOR}{window}")
}

/// The window a [`close_dialog_namespace`] names; `None` for any other.
pub fn close_dialog_window(namespace: &str) -> Option<u64> {
    namespace
        .strip_prefix(CLOSE_DIALOG_NAMESPACE)?
        .strip_prefix(CLOSE_DIALOG_WINDOW_SEPARATOR)?
        .parse()
        .ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_close_dialog_namespace_names_its_window() {
        for window in [0, 7, u64::MAX] {
            let namespace = close_dialog_namespace(window);
            assert_eq!(close_dialog_window(&namespace), Some(window));
        }
        for other in [
            CLOSE_DIALOG_NAMESPACE,
            "tuna-close-dialog:",
            "tuna-close-dialog:x",
            "tuna-close-dialogs:7",
            "tuna-panel:7",
        ] {
            assert_eq!(close_dialog_window(other), None, "{other}");
        }
    }
}
