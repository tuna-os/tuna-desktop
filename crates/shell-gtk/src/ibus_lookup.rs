//! What GNOME Shell's IBus candidate popup (`js/ui/ibusCandidatePopup.js`)
//! shows of a lookup table and where, and the interface IBus calls its panel
//! through. No toolkit is used here: the GTK shell's `ibus_panel` and Runa
//! both include this file.

use gio::glib;
use tuna_ibus::text as ibus_text;

pub const PANEL_NAME: &str = "org.freedesktop.IBus.Panel";
pub const PANEL_PATH: &str = "/org/freedesktop/IBus/Panel";
/// IBUS_BUS_NAME_FLAG_ALLOW_REPLACEMENT | IBUS_BUS_NAME_FLAG_REPLACE_EXISTING,
/// as `IBus.PanelService` requests the name.
pub const NAME_FLAGS: u32 = 1 | 2;
/// ibusCandidatePopup.js MAX_CANDIDATES_PER_PAGE.
pub const MAX_CANDIDATES_PER_PAGE: usize = 16;
/// ibusCandidatePopup.js DEFAULT_INDEX_LABELS.
const DEFAULT_INDEX_LABELS: [&str; MAX_CANDIDATES_PER_PAGE] = [
    "1", "2", "3", "4", "5", "6", "7", "8", "9", "0", "a", "b", "c", "d", "e", "f",
];
/// IBUS_ORIENTATION_HORIZONTAL (VERTICAL and SYSTEM draw vertically).
const HORIZONTAL: i32 = 0;
/// `.popup-menu-boxpointer { -arrow-rise: $base_padding }`: the gap
/// between the cursor rectangle and the popup.
pub const ARROW_RISE: i32 = 6;

/// org.freedesktop.IBus.Panel, as ibus's `ibuspanelservice.c` declares it.
pub const XML: &str = r#"<node>
  <interface name="org.freedesktop.IBus.Panel">
    <method name="UpdatePreeditText"><arg direction="in" type="v"/><arg direction="in" type="u"/><arg direction="in" type="b"/></method>
    <method name="ShowPreeditText"/>
    <method name="HidePreeditText"/>
    <method name="UpdateAuxiliaryText"><arg direction="in" type="v"/><arg direction="in" type="b"/></method>
    <method name="ShowAuxiliaryText"/>
    <method name="HideAuxiliaryText"/>
    <method name="UpdateLookupTable"><arg direction="in" type="v"/><arg direction="in" type="b"/></method>
    <method name="ShowLookupTable"/>
    <method name="HideLookupTable"/>
    <method name="CursorUpLookupTable"/>
    <method name="CursorDownLookupTable"/>
    <method name="PageUpLookupTable"/>
    <method name="PageDownLookupTable"/>
    <method name="CandidateClickedLookupTable"><arg direction="in" type="u"/><arg direction="in" type="u"/><arg direction="in" type="u"/></method>
    <method name="RegisterProperties"><arg direction="in" type="v"/></method>
    <method name="UpdateProperty"><arg direction="in" type="v"/></method>
    <method name="FocusIn"><arg direction="in" type="o"/></method>
    <method name="FocusOut"><arg direction="in" type="o"/></method>
    <method name="DestroyContext"><arg direction="in" type="o"/></method>
    <method name="SetCursorLocation"><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="i"/></method>
    <method name="SetCursorLocationRelative"><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="i"/><arg direction="in" type="i"/></method>
    <method name="Reset"/>
    <method name="StartSetup"/>
    <method name="StateChanged"/>
    <method name="HideLanguageBar"/>
    <method name="ShowLanguageBar"/>
    <method name="ContentType"><arg direction="in" type="u"/><arg direction="in" type="u"/></method>
    <method name="PanelExtensionReceived"><arg direction="in" type="v"/></method>
    <method name="ProcessKeyEvent"><arg direction="in" type="u"/><arg direction="in" type="u"/><arg direction="in" type="u"/><arg direction="out" type="b"/></method>
    <method name="CommitTextReceived"><arg direction="in" type="v"/></method>
    <signal name="CursorUp"/>
    <signal name="CursorDown"/>
    <signal name="PageUp"/>
    <signal name="PageDown"/>
    <signal name="PropertyActivate"><arg type="s"/><arg type="u"/></signal>
    <signal name="PropertyShow"><arg type="s"/></signal>
    <signal name="PropertyHide"><arg type="s"/></signal>
    <signal name="CandidateClicked"><arg type="u"/><arg type="u"/><arg type="u"/></signal>
  </interface>
</node>"#;

/// An IBusLookupTable as the panel receives it.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct LookupTable {
    pub page_size: u32,
    pub cursor_pos: u32,
    pub cursor_visible: bool,
    pub round: bool,
    pub orientation: i32,
    /// Every candidate, not just the page's.
    pub candidates: Vec<String>,
    /// Index labels for the page's rows (often none).
    pub labels: Vec<String>,
}

/// A serialized IBusLookupTable: `v` holding `("IBusLookupTable",
/// a{sv}, u page_size, u cursor_pos, b cursor_visible, b round,
/// i orientation, av candidates, av labels)` (ibuslookuptable.c).
pub fn lookup_table(value: &glib::Variant) -> Option<LookupTable> {
    let mut table = value.clone();
    while table.is_type(glib::VariantTy::VARIANT) {
        table = table.as_variant()?;
    }
    if table.try_child_value(0)?.str()? != "IBusLookupTable" {
        return None;
    }
    let texts = |list: glib::Variant| -> Vec<String> {
        (0..list.n_children())
            .map(|i| ibus_text(&list.child_value(i)).unwrap_or_default())
            .collect()
    };
    Some(LookupTable {
        page_size: table.try_child_value(2)?.get()?,
        cursor_pos: table.try_child_value(3)?.get()?,
        cursor_visible: table.try_child_value(4)?.get()?,
        round: table.try_child_value(5)?.get()?,
        orientation: table.try_child_value(6)?.get()?,
        candidates: texts(table.try_child_value(7)?),
        labels: texts(table.try_child_value(8)?),
    })
}

/// What the candidate area shows of a table: its current page.
#[derive(Debug, Clone, PartialEq)]
pub struct Page {
    pub indexes: Vec<String>,
    pub candidates: Vec<String>,
    /// The highlighted row on this page.
    pub cursor: Option<usize>,
    pub vertical: bool,
    /// Previous and next enabled, when there is more than one page.
    pub buttons: Option<(bool, bool)>,
}

impl LookupTable {
    /// ibusCandidatePopup.js's update-lookup-table handler.
    pub fn page(&self) -> Page {
        let n = self.candidates.len();
        let page_size = (self.page_size as usize).max(1);
        let pages = n.div_ceil(page_size);
        let page = self.cursor_pos as usize / page_size;
        let start = (page * page_size).min(n);
        let end = ((page + 1) * page_size).min(n);
        let candidates: Vec<String> = self.candidates[start..end]
            .iter()
            .take(MAX_CANDIDATES_PER_PAGE)
            .cloned()
            .collect();
        let indexes = (0..candidates.len())
            .map(|i| {
                self.labels
                    .get(i)
                    .filter(|l| !l.is_empty())
                    .cloned()
                    .unwrap_or_else(|| DEFAULT_INDEX_LABELS[i].to_owned())
            })
            .collect();
        let row = self.cursor_pos as usize % page_size;
        Page {
            indexes,
            cursor: (self.cursor_visible && row < candidates.len()).then_some(row),
            candidates,
            vertical: self.orientation != HORIZONTAL,
            buttons: (pages >= 2)
                .then_some((self.round || page > 0, self.round || page + 1 < pages)),
        }
    }
}

/// Where the content's top-left goes, in the monitor's coordinates:
/// `ARROW_RISE` under the cursor rectangle, left edges aligned (the
/// boxpointer on St.Side.TOP, alignment 0), flipped above the cursor
/// when it would leave the monitor's bottom and kept on the monitor.
pub fn place(
    cursor: (i32, i32, i32, i32),
    monitor: (i32, i32, i32, i32),
    size: (i32, i32),
) -> (i32, i32) {
    let (cx, cy, _, ch) = cursor;
    let (mx, my, mw, mh) = monitor;
    let (w, h) = size;
    let x = (cx - mx).min(mw - w).max(0);
    let below = cy - my + ch + ARROW_RISE;
    let y = if below + h <= mh {
        below
    } else {
        (cy - my - ARROW_RISE - h).max(0)
    };
    (x, y)
}

/// Whether there is an IBus to be the panel of.
pub fn ibus_installed() -> bool {
    std::env::var_os("IBUS_ADDRESS").is_some()
        || std::env::var_os("PATH")
            .is_some_and(|path| std::env::split_paths(&path).any(|dir| dir.join("ibus").is_file()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use gio::prelude::*;
    use tuna_ibus::text_variant as text;

    fn texts(items: &[&str]) -> glib::Variant {
        glib::Variant::array_from_iter_with_type(
            glib::VariantTy::VARIANT,
            items.iter().copied().map(text),
        )
    }

    /// A table as libibus serializes one.
    fn serialized(
        page_size: u32,
        cursor: u32,
        orientation: i32,
        items: &[&str],
        labels: &[&str],
    ) -> glib::Variant {
        glib::Variant::from_variant(&glib::Variant::tuple_from_iter([
            "IBusLookupTable".to_variant(),
            glib::VariantDict::new(None).end(),
            page_size.to_variant(),
            cursor.to_variant(),
            true.to_variant(),
            false.to_variant(),
            orientation.to_variant(),
            texts(items),
            texts(labels),
        ]))
    }

    #[test]
    fn a_serialized_lookup_table_is_read_like_libibus() {
        let v = serialized(5, 1, 2, &["你", "尼", "泥"], &[]);
        assert_eq!(
            v.as_variant().unwrap().type_().as_str(),
            "(sa{sv}uubbiavav)"
        );
        let table = lookup_table(&v).unwrap();
        assert_eq!(table.page_size, 5);
        assert_eq!(table.cursor_pos, 1);
        assert!(table.cursor_visible);
        assert!(!table.round);
        assert_eq!(table.orientation, 2);
        assert_eq!(table.candidates, ["你", "尼", "泥"]);
        assert!(table.labels.is_empty());
        // Not a table.
        assert_eq!(lookup_table(&text("ni")), None);
    }

    #[test]
    fn raw_and_nested_lookup_variants_decode_without_native_type_assertions() {
        let boxed = serialized(5, 1, 2, &["你", "尼"], &[]);
        let expected = lookup_table(&boxed);
        assert_eq!(lookup_table(&boxed.as_variant().unwrap()), expected);
        assert_eq!(lookup_table(&glib::Variant::from_variant(&boxed)), expected);
        for value in ["not a container".to_variant(), 42u32.to_variant()] {
            assert_eq!(lookup_table(&value), None);
        }
    }

    #[test]
    fn the_page_holds_the_cursor_with_gnome_index_labels() {
        let table = lookup_table(&serialized(5, 1, 2, &["你", "尼", "泥"], &[])).unwrap();
        let page = table.page();
        assert_eq!(page.candidates, ["你", "尼", "泥"]);
        assert_eq!(page.indexes, ["1", "2", "3"]);
        assert_eq!(page.cursor, Some(1));
        // SYSTEM draws vertically, as in GNOME.
        assert!(page.vertical);
        assert_eq!(page.buttons, None);
    }

    #[test]
    fn later_pages_and_labels_and_horizontal_tables() {
        let items = ["a", "b", "c", "d", "e", "f", "g"];
        let table = LookupTable {
            page_size: 3,
            cursor_pos: 4,
            cursor_visible: true,
            round: false,
            orientation: HORIZONTAL,
            candidates: items.iter().map(|s| s.to_string()).collect(),
            labels: vec!["x".into(), String::new()],
        };
        let page = table.page();
        assert_eq!(page.candidates, ["d", "e", "f"]);
        assert_eq!(page.indexes, ["x", "2", "3"]);
        assert_eq!(page.cursor, Some(1));
        assert!(!page.vertical);
        assert_eq!(page.buttons, Some((true, true)));
        // The last page: no next unless the table wraps around.
        let last = LookupTable {
            cursor_pos: 6,
            ..table.clone()
        }
        .page();
        assert_eq!(last.candidates, ["g"]);
        assert_eq!(last.buttons, Some((true, false)));
        let round = LookupTable {
            cursor_pos: 0,
            round: true,
            ..table.clone()
        }
        .page();
        assert_eq!(round.buttons, Some((true, true)));
        // A hidden cursor highlights nothing.
        let hidden = LookupTable {
            cursor_visible: false,
            ..table
        }
        .page();
        assert_eq!(hidden.cursor, None);
    }

    #[test]
    fn the_popup_sits_under_the_cursor_and_stays_on_the_monitor() {
        let monitor = (0, 0, 1280, 800);
        // 6px under a 20px-tall cursor, left edges aligned.
        assert_eq!(place((100, 200, 2, 20), monitor, (120, 110)), (100, 226));
        // Near the right edge: pulled back onto the monitor.
        assert_eq!(place((1250, 200, 2, 20), monitor, (120, 110)), (1160, 226));
        // Near the bottom: flipped above the cursor.
        assert_eq!(place((100, 750, 2, 20), monitor, (120, 110)), (100, 634));
        // A second monitor's coordinates are its own.
        assert_eq!(
            place((1380, 200, 2, 20), (1280, 0, 1280, 800), (120, 110)),
            (100, 226)
        );
    }
}
