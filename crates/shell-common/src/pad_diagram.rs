//! gnome-shell 51's pad OSD without its widgets: a drawing tablet pad's
//! libwacom layout, where its labels go and which settings an edition writes
//! (`js/ui/padOsd.js` `PadDiagram`, `ActionEditor`). No GTK in here: Runa has
//! this file too, and each shell draws the overlay itself (`pad_osd.rs` here).
//!
//! The diagram renders through resvg instead of librsvg. gnome-shell wraps
//! the layout in an SVG that XIncludes it under a `<style>` element; here
//! the same stylesheet is spliced into the layout's root element, which
//! styles the same elements. Label anchors come from the layout's
//! `#LabelX`/`#LeaderX` elements as `_getItemLabelCoords` reads them.

use resvg::{tiny_skia, usvg};
use tuna_shell_control::PadOsdLabels;

/// The relocatable schema edition writes (`_startActionEdition`).
pub const PAD_BUTTON_SCHEMA: &str = "org.gnome.desktop.peripherals.tablet.pad-button";

/// gnome-shell 51 `data/theme/pad-osd.css`, the diagram's stylesheet.
pub const PAD_OSD_CSS: &str = ".Leader {
    stroke-width: .5 !important;
    stroke: #535353;
    fill: none !important;
}

.Button {
    stroke-width: .25;
    stroke: #ededed;
    fill: #ededed;
}

.Ring {
    stroke-width: .5 !important;
    stroke: #535353 !important;
    fill: none !important;
}

.Label {
    stroke: none !important;
    stroke-width: .1 !important;
    fill: transparent !important;
}

.TouchStrip, .TouchRing {
    stroke-width: .1 !important;
    stroke: #ededed !important;
    fill: #535353 !important;
}
";

/// `GDesktopPadButtonAction` values and `ActionComboBox`'s labels, in
/// its menu order.
pub const ACTION_NONE: i32 = 0;
pub const ACTION_HELP: i32 = 1;
pub const ACTION_SWITCH_MONITOR: i32 = 2;
pub const ACTION_KEYBINDING: i32 = 3;
pub const ACTIONS: [(i32, &str); 4] = [
    (ACTION_NONE, "App defined"),
    (ACTION_HELP, "Show on-screen help"),
    (ACTION_SWITCH_MONITOR, "Switch monitor"),
    (ACTION_KEYBINDING, "Assign keystroke"),
];

/// One labelled pad feature (`Meta.PadFeatureType` plus direction; a
/// button has neither).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    Button(u32),
    /// `ccw` false is `Meta.PadDirection.CW`.
    Ring {
        ring: u32,
        ccw: bool,
    },
    /// `down` false is `Meta.PadDirection.UP`.
    Strip {
        strip: u32,
        down: bool,
    },
}

/// `String.fromCharCode('A'.charCodeAt() + n)`.
fn letter(n: u32) -> char {
    char::from_u32(u32::from(b'A') + n).unwrap_or('?')
}

/// `number > 0 ? (number + 1).toString() : ''`.
fn number_suffix(n: u32) -> String {
    if n > 0 {
        (n + 1).to_string()
    } else {
        String::new()
    }
}

impl Item {
    /// `_getButtonLabels`, `_getRingLabels`, `_getStripLabels`: the
    /// layout's label and leader element ids.
    pub fn element_ids(self) -> (String, String) {
        let suffix = match self {
            Item::Button(button) => letter(button).to_string(),
            Item::Ring { ring, ccw } => {
                format!(
                    "Ring{}{}",
                    number_suffix(ring),
                    if ccw { "CCW" } else { "CW" }
                )
            }
            Item::Strip { strip, down } => format!(
                "Strip{}{}",
                number_suffix(strip),
                if down { "Down" } else { "Up" }
            ),
        };
        (format!("Label{suffix}"), format!("Leader{suffix}"))
    }

    /// The pad-button settings key of `_start*ActionEdition` (`mode` is
    /// ignored for buttons).
    pub fn settings_key(self, mode: u32) -> String {
        match self {
            Item::Button(button) => format!("button{}", letter(button)),
            Item::Ring { ring, ccw } => format!(
                "ring{}-{}-mode-{mode}",
                letter(ring),
                if ccw { "ccw" } else { "cw" }
            ),
            Item::Strip { strip, down } => format!(
                "strip{}-{}-mode-{mode}",
                letter(strip),
                if down { "down" } else { "up" }
            ),
        }
    }

    /// `_endActionEdition`'s follow-up: ring CCW then CW, strip Up then
    /// Down.
    pub fn next_direction(self) -> Option<Item> {
        match self {
            Item::Ring { ring, ccw: true } => Some(Item::Ring { ring, ccw: false }),
            Item::Strip { strip, down: false } => Some(Item::Strip { strip, down: true }),
            _ => None,
        }
    }
}

/// `${settings.path}${key}/`, the edited action's settings path.
pub fn edition_settings_path(settings_path: &str, item: Item, mode: u32) -> String {
    format!("{settings_path}{}/", item.settings_key(mode))
}

/// `_getActionText`: the compositor's label, else "None".
pub fn action_text(labels: &PadOsdLabels, item: Item) -> String {
    let label = match item {
        Item::Button(button) => labels
            .buttons
            .get(button as usize)
            .and_then(|b| b.label.clone()),
        Item::Ring { ring, ccw } => labels
            .rings
            .get(ring as usize)
            .and_then(|r| r[usize::from(ccw)].clone()),
        Item::Strip { strip, down } => labels
            .strips
            .get(strip as usize)
            .and_then(|s| s[usize::from(down)].clone()),
    };
    label.unwrap_or_else(|| "None".to_owned())
}

/// Whether `button` switches between modes, and so cannot be edited.
pub fn is_mode_switch(labels: &PadOsdLabels, button: u32) -> bool {
    labels
        .buttons
        .get(button as usize)
        .is_some_and(|b| b.mode_switch_group.is_some())
}

/// An element's extents in layout coordinates.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Rect {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

/// Which side of its anchor a label grows to (padOsd.js `LTR`/`RTL`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arrangement {
    Ltr,
    Rtl,
}

/// `_getItemLabelCoords` once both elements are found: left to right when
/// the label starts past the leader's end, anchored at the label's
/// bottom-left; a left-handed (180° rotated) diagram mirrors both.
pub fn label_coords(
    label: Rect,
    leader: Rect,
    left_handed: bool,
    image: (f64, f64),
) -> (f64, f64, Arrangement) {
    let mut arrangement = if label.x > leader.x + leader.width {
        Arrangement::Ltr
    } else {
        Arrangement::Rtl
    };
    let (mut x, mut y) = (label.x, label.y + label.height);
    if left_handed {
        arrangement = match arrangement {
            Arrangement::Ltr => Arrangement::Rtl,
            Arrangement::Rtl => Arrangement::Ltr,
        };
        x = image.0 - x;
        y = image.1 - y;
    }
    (x, y, arrangement)
}

/// One label of the diagram (`PadDiagram._labels`).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Spot {
    pub item: Item,
    pub x: f64,
    pub y: f64,
    pub arrangement: Arrangement,
}

/// A parsed libwacom layout: its source, size, and label spots.
pub struct Diagram {
    source: String,
    pub width: f64,
    pub height: f64,
    pub spots: Vec<Spot>,
}

impl Diagram {
    /// Load a layout (`set image`): `None` when it does not parse, as
    /// gnome-shell's handle is then null and nothing draws.
    pub fn parse(source: String, left_handed: bool) -> Option<Self> {
        let tree = usvg::Tree::from_str(
            &source,
            &usvg::Options::default(),
            &usvg::Resolvers::default(),
        )
        .ok()?;
        let doc = roxmltree::Document::parse_with_options(
            &source,
            roxmltree::ParsingOptions {
                allow_dtd: true,
                ..Default::default()
            },
        )
        .ok()?;
        let (width, height) = (
            f64::from(tree.size().width()),
            f64::from(tree.size().height()),
        );
        let root = view_box_transform(&doc, &tree);
        let coords = |item: Item| {
            let (label, leader) = item.element_ids();
            let label = element_bounds(&tree, &doc, root, &label)?;
            let leader = element_bounds(&tree, &doc, root, &leader)?;
            let (x, y, arrangement) = label_coords(label, leader, left_handed, (width, height));
            Some(Spot {
                item,
                x,
                y,
                arrangement,
            })
        };
        let mut spots = Vec::new();
        let mut add = |item: Item| match coords(item) {
            Some(spot) => {
                spots.push(spot);
                true
            }
            None => false,
        };
        // `_initLabels`: each kind stops at its first missing label.
        let mut i = 0;
        while add(Item::Button(i)) {
            i += 1;
        }
        let mut i = 0;
        while add(Item::Ring {
            ring: i,
            ccw: false,
        }) && add(Item::Ring { ring: i, ccw: true })
        {
            i += 1;
        }
        let mut i = 0;
        while add(Item::Strip {
            strip: i,
            down: false,
        }) && add(Item::Strip {
            strip: i,
            down: true,
        }) {
            i += 1;
        }
        // The parsed document borrows `source`; release it to keep it.
        drop(doc);
        Some(Self {
            source,
            width,
            height,
            spots,
        })
    }

    /// The layout under `css` (`_composeStyledDiagram`).
    pub fn styled_tree(&self, css: &str) -> Option<usvg::Tree> {
        let styled = styled_source(&self.source, css)?;
        usvg::Tree::from_str(
            &styled,
            &usvg::Options::default(),
            &usvg::Resolvers::default(),
        )
        .ok()
    }
}

/// `_cssString`: the stylesheet plus the pressed buttons' highlight.
pub fn diagram_css(active_buttons: &[u32], active_color: &str) -> String {
    let mut css = PAD_OSD_CSS.to_owned();
    for &button in active_buttons {
        let ch = letter(button);
        css += &format!(".{ch}.Leader {{ stroke: {active_color} !important; }}");
        css += &format!(
            ".{ch}.Button {{ stroke: {active_color} !important; fill: {active_color} !important; }}"
        );
    }
    css
}

/// padOsd.js `ACTIVE_COLOR`, `st-lighten(-st-accent-color, 15%)`, resolved
/// so the SVG renderer gets a plain color. `accent` is `#rrggbb`.
pub fn active_color(accent: &str) -> String {
    crate::logic::lighten(accent, 0.15)
}

/// Splice `<style>` in as the root element's first child.
fn styled_source(source: &str, css: &str) -> Option<String> {
    let doc = roxmltree::Document::parse_with_options(
        source,
        roxmltree::ParsingOptions {
            allow_dtd: true,
            ..Default::default()
        },
    )
    .ok()?;
    let start = doc.root_element().range().start;
    // The end of the root start tag: the first `>` outside a quoted value.
    let mut quote = None;
    let mut end = None;
    for (i, c) in source[start..].char_indices() {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (Some(_), _) => {}
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') => {
                end = Some(start + i);
                break;
            }
            _ => {}
        }
    }
    let end = end?;
    // A self-closing root has no children to style.
    if source[..end].ends_with('/') {
        return None;
    }
    let mut out = String::with_capacity(source.len() + css.len() + 64);
    out.push_str(&source[..=end]);
    out.push_str("<style type=\"text/css\"><![CDATA[");
    out.push_str(css);
    out.push_str("]]></style>");
    out.push_str(&source[end + 1..]);
    Some(out)
}

/// The root viewBox mapping (uniform `xMidYMid meet`), as usvg applies it
/// to the canvas.
fn view_box_transform(doc: &roxmltree::Document, tree: &usvg::Tree) -> tiny_skia::Transform {
    let Some(vb) = doc
        .root_element()
        .attribute("viewBox")
        .and_then(|v| v.parse::<svgtypes::ViewBox>().ok())
    else {
        return tiny_skia::Transform::identity();
    };
    if vb.w <= 0.0 || vb.h <= 0.0 {
        return tiny_skia::Transform::identity();
    }
    let (w, h) = (
        f64::from(tree.size().width()),
        f64::from(tree.size().height()),
    );
    let s = (w / vb.w).min(h / vb.h);
    let tx = (w - vb.w * s) / 2.0 - vb.x * s;
    let ty = (h - vb.h * s) / 2.0 - vb.y * s;
    tiny_skia::Transform::from_row(s as f32, 0.0, 0.0, s as f32, tx as f32, ty as f32)
}

/// An element's canvas extents (`get_position_sub`/`get_dimensions_sub`):
/// drawn elements from the rendered tree, stroke included; `<text>` from
/// its anchor, font size and length (resvg is built without text shaping).
fn element_bounds(
    tree: &usvg::Tree,
    doc: &roxmltree::Document,
    root: tiny_skia::Transform,
    id: &str,
) -> Option<Rect> {
    if let Some(node) = tree.node_by_id(id) {
        // usvg 0.50: an element that draws nothing has no extents.
        let r = node.abs_stroke_bounding_box()?;
        return Some(Rect {
            x: f64::from(r.x()),
            y: f64::from(r.y()),
            width: f64::from(r.width()),
            height: f64::from(r.height()),
        });
    }
    let element = doc
        .descendants()
        .find(|n| n.is_element() && n.attribute("id") == Some(id))?;
    if element.tag_name().name() != "text" {
        return None;
    }
    text_bounds(element, root)
}

/// One property from an element or its ancestors: `style` wins over the
/// presentation attribute.
fn inherited<'a>(node: roxmltree::Node<'a, 'a>, property: &str) -> Option<&'a str> {
    node.ancestors().filter(|n| n.is_element()).find_map(|n| {
        n.attribute("style")
            .and_then(|style| {
                style.split(';').find_map(|decl| {
                    let (name, value) = decl.split_once(':')?;
                    (name.trim() == property).then(|| value.trim())
                })
            })
            .or_else(|| n.attribute(property))
    })
}

/// The first number of a coordinate or length list (`52`, `8px`).
fn first_number(value: &str) -> Option<f64> {
    let first = value
        .split(|c: char| c == ',' || c.is_whitespace())
        .find(|s| !s.is_empty())?;
    let digits = first.trim_end_matches(|c: char| c.is_ascii_alphabetic() || c == '%');
    digits.parse().ok()
}

/// A text label's ink box estimate: capitals 0.7em tall standing on the
/// baseline, 0.6em per character, placed by `text-anchor`, then every
/// transform up to the canvas.
fn text_bounds(text: roxmltree::Node, root: tiny_skia::Transform) -> Option<Rect> {
    let positioned = std::iter::once(text)
        .chain(text.descendants().filter(|n| n.has_tag_name("tspan")))
        .find(|n| n.attribute("x").is_some() || n.attribute("y").is_some())
        .unwrap_or(text);
    let coord = |name| {
        positioned
            .attribute(name)
            .and_then(first_number)
            .unwrap_or(0.0)
    };
    let (x, y) = (coord("x"), coord("y"));
    let font_size = inherited(text, "font-size")
        .and_then(first_number)
        .unwrap_or(16.0);
    let chars: String = text.descendants().filter_map(|n| n.text()).collect();
    let width = chars.trim().chars().count() as f64 * 0.6 * font_size;
    let ascent = 0.7 * font_size;
    let left = match inherited(positioned, "text-anchor") {
        Some("middle") => x - width / 2.0,
        Some("end") => x - width,
        _ => x,
    };
    let mut ts = root;
    let chain: Vec<_> = text.ancestors().filter(|n| n.is_element()).collect();
    for node in chain.iter().rev() {
        if let Some(t) = node
            .attribute("transform")
            .and_then(|t| t.parse::<svgtypes::Transform>().ok())
        {
            ts = ts.pre_concat(tiny_skia::Transform::from_row(
                t.a as f32, t.b as f32, t.c as f32, t.d as f32, t.e as f32, t.f as f32,
            ));
        }
    }
    let mut corners = [
        tiny_skia::Point::from_xy(left as f32, (y - ascent) as f32),
        tiny_skia::Point::from_xy((left + width) as f32, (y - ascent) as f32),
        tiny_skia::Point::from_xy(left as f32, y as f32),
        tiny_skia::Point::from_xy((left + width) as f32, y as f32),
    ];
    ts.map_points(&mut corners);
    let xs = corners.iter().map(|p| f64::from(p.x));
    let ys = corners.iter().map(|p| f64::from(p.y));
    let (x0, x1) = (
        xs.clone().fold(f64::MAX, f64::min),
        xs.fold(f64::MIN, f64::max),
    );
    let (y0, y1) = (
        ys.clone().fold(f64::MAX, f64::min),
        ys.fold(f64::MIN, f64::max),
    );
    Some(Rect {
        x: x0,
        y: y0,
        width: x1 - x0,
        height: y1 - y0,
    })
}

/// `_updateDiagramScale` plus `_allocateChild`: where a child of natural
/// size `natural` goes for `spot` in an `area`-sized diagram: x, y, width and
/// height.
pub fn place(
    spot: (f64, f64, Arrangement),
    natural: (i32, i32),
    area: (f64, f64),
    image: (f64, f64),
) -> (i32, i32, i32, i32) {
    let scale = (area.0 / image.0).min(area.1 / image.1);
    let x = spot.0 * scale + area.0 / 2.0 - image.0 / 2.0 * scale;
    let y = spot.1 * scale + area.1 / 2.0 - image.1 / 2.0 * scale;
    let x1 = match spot.2 {
        Arrangement::Ltr => x,
        Arrangement::Rtl => x - f64::from(natural.0),
    };
    let y1 = y - f64::from(natural.1) / 2.0;
    (x1.round() as i32, y1.round() as i32, natural.0, natural.1)
}

/// `vfunc_repaint`: the layout scaled to fit `size` pixels, centered, and
/// turned 180° for left-handed use.
pub fn render(tree: &usvg::Tree, size: (u32, u32), left_handed: bool) -> Option<tiny_skia::Pixmap> {
    let mut pixmap = tiny_skia::Pixmap::new(size.0, size.1)?;
    let (iw, ih) = (tree.size().width(), tree.size().height());
    let (w, h) = (size.0 as f32, size.1 as f32);
    let scale = (w / iw).min(h / ih);
    let mut ts = tiny_skia::Transform::from_translate(w / 2.0, h / 2.0).pre_scale(scale, scale);
    if left_handed {
        ts = ts.pre_rotate(180.0);
    }
    let ts = ts.pre_translate(-iw / 2.0, -ih / 2.0);
    resvg::render(tree, ts, &mut pixmap.as_mut());
    Some(pixmap)
}

/// Whether the pad-button schema is installed: without it there is no
/// edition (the Edit button stays insensitive).
pub fn edition_available() -> bool {
    gio::SettingsSchemaSource::default()
        .and_then(|source| source.lookup(PAD_BUTTON_SCHEMA, true))
        .is_some()
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Button A reads left to right (its label right of the leader),
    /// button B right to left (label left of the leader, end-anchored);
    /// one ring with both directions; one strip with only its Up label.
    const FIXTURE: &str = r#"<?xml version="1.0" encoding="UTF-8"?>
<svg xmlns="http://www.w3.org/2000/svg" width="200" height="100" style="font-size:8">
  <g id="GroupA">
    <rect id="ButtonA" class="A Button" x="10" y="10" width="20" height="10"/>
    <path id="LeaderA" class="A Leader" d="M 32 15 L 40 15"/>
    <text id="LabelA" class="A Label" x="42" y="18" style="text-anchor:start">A</text>
  </g>
  <g transform="translate(0,-2)">
    <rect id="ButtonB" class="B Button" x="170" y="40" width="20" height="10"/>
    <path id="LeaderB" class="B Leader" d="M 160 45 L 168 45"/>
    <text id="LabelB" class="B Label" x="158" y="48" style="text-anchor:end">B</text>
  </g>
  <path id="LeaderRingCW" class="Leader" d="M 100 60 L 110 60"/>
  <rect id="LabelRingCW" class="Label" x="112" y="56" width="10" height="6"/>
  <path id="LeaderRingCCW" class="Leader" d="M 100 70 L 110 70"/>
  <rect id="LabelRingCCW" class="Label" x="112" y="66" width="10" height="6"/>
  <path id="LeaderStripUp" class="Leader" d="M 50 80 L 60 80"/>
  <rect id="LabelStripUp" class="Label" x="62" y="76" width="10" height="6"/>
</svg>"#;

    fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
        Rect {
            x,
            y,
            width,
            height,
        }
    }

    #[test]
    fn label_coords_follow_get_item_label_coords() {
        let leader = rect(30.0, 14.0, 10.0, 1.0);
        // Past the leader's end: left to right from the label's bottom-left.
        assert_eq!(
            label_coords(rect(42.0, 12.0, 6.0, 6.0), leader, false, (200.0, 100.0)),
            (42.0, 18.0, Arrangement::Ltr)
        );
        // Starting at the leader's end exactly is not past it.
        assert_eq!(
            label_coords(rect(40.0, 12.0, 6.0, 6.0), leader, false, (200.0, 100.0)).2,
            Arrangement::Rtl
        );
        assert_eq!(
            label_coords(rect(20.0, 12.0, 6.0, 6.0), leader, false, (200.0, 100.0)),
            (20.0, 18.0, Arrangement::Rtl)
        );
        // Left-handed: mirrored through the center, direction flipped.
        assert_eq!(
            label_coords(rect(42.0, 12.0, 6.0, 6.0), leader, true, (200.0, 100.0)),
            (158.0, 82.0, Arrangement::Rtl)
        );
        assert_eq!(
            label_coords(rect(20.0, 12.0, 6.0, 6.0), leader, true, (200.0, 100.0)),
            (180.0, 82.0, Arrangement::Ltr)
        );
    }

    #[test]
    fn diagram_reads_labels_from_the_layout_like_init_labels() {
        let diagram = Diagram::parse(FIXTURE.to_owned(), false).expect("fixture parses");
        assert_eq!((diagram.width, diagram.height), (200.0, 100.0));
        let items: Vec<Item> = diagram.spots.iter().map(|s| s.item).collect();
        // The strip's Down label is missing: Up stays, the strips stop.
        assert_eq!(
            items,
            [
                Item::Button(0),
                Item::Button(1),
                Item::Ring {
                    ring: 0,
                    ccw: false
                },
                Item::Ring { ring: 0, ccw: true },
                Item::Strip {
                    strip: 0,
                    down: false
                },
            ]
        );
        let a = diagram.spots[0];
        // A start-anchored text label sits on its baseline at its x.
        assert_eq!(a.arrangement, Arrangement::Ltr);
        assert!(
            (a.x - 42.0).abs() < 1e-3 && (a.y - 18.0).abs() < 1e-3,
            "{a:?}"
        );
        let b = diagram.spots[1];
        // End-anchored, left of its leader, under the group's translate.
        assert_eq!(b.arrangement, Arrangement::Rtl);
        assert!(b.x < 158.0, "{b:?}");
        assert!((b.y - 46.0).abs() < 1e-3, "{b:?}");
        let ring_cw = diagram.spots[2];
        assert_eq!(ring_cw.arrangement, Arrangement::Ltr);
        assert!((ring_cw.x - 112.0).abs() < 1e-3 && (ring_cw.y - 62.0).abs() < 1e-3);

        let mirrored = Diagram::parse(FIXTURE.to_owned(), true).expect("fixture parses");
        let a = mirrored.spots[0];
        assert_eq!(a.arrangement, Arrangement::Rtl);
        assert!(
            (a.x - 158.0).abs() < 1e-3 && (a.y - 82.0).abs() < 1e-3,
            "{a:?}"
        );
        assert_eq!(mirrored.spots[1].arrangement, Arrangement::Ltr);
    }

    #[test]
    fn element_ids_follow_pad_diagram_names() {
        assert_eq!(
            Item::Button(2).element_ids(),
            ("LabelC".to_owned(), "LeaderC".to_owned())
        );
        assert_eq!(
            Item::Ring { ring: 0, ccw: true }.element_ids(),
            ("LabelRingCCW".to_owned(), "LeaderRingCCW".to_owned())
        );
        assert_eq!(
            Item::Ring {
                ring: 1,
                ccw: false
            }
            .element_ids(),
            ("LabelRing2CW".to_owned(), "LeaderRing2CW".to_owned())
        );
        assert_eq!(
            Item::Strip {
                strip: 1,
                down: true
            }
            .element_ids(),
            ("LabelStrip2Down".to_owned(), "LeaderStrip2Down".to_owned())
        );
    }

    #[test]
    fn edition_settings_paths_follow_start_action_edition() {
        let base = "/org/gnome/desktop/peripherals/tablets/056a:0357/";
        assert_eq!(
            edition_settings_path(base, Item::Button(0), 3),
            format!("{base}buttonA/")
        );
        assert_eq!(
            edition_settings_path(base, Item::Ring { ring: 1, ccw: true }, 2),
            format!("{base}ringB-ccw-mode-2/")
        );
        assert_eq!(
            edition_settings_path(
                base,
                Item::Ring {
                    ring: 0,
                    ccw: false
                },
                0
            ),
            format!("{base}ringA-cw-mode-0/")
        );
        assert_eq!(
            edition_settings_path(
                base,
                Item::Strip {
                    strip: 0,
                    down: false
                },
                1
            ),
            format!("{base}stripA-up-mode-1/")
        );
        assert_eq!(
            edition_settings_path(
                base,
                Item::Strip {
                    strip: 1,
                    down: true
                },
                0
            ),
            format!("{base}stripB-down-mode-0/")
        );
    }

    #[test]
    fn edition_follows_up_on_the_next_direction() {
        assert_eq!(
            Item::Ring { ring: 0, ccw: true }.next_direction(),
            Some(Item::Ring {
                ring: 0,
                ccw: false
            })
        );
        assert_eq!(
            Item::Ring {
                ring: 0,
                ccw: false
            }
            .next_direction(),
            None
        );
        assert_eq!(
            Item::Strip {
                strip: 1,
                down: false
            }
            .next_direction(),
            Some(Item::Strip {
                strip: 1,
                down: true
            })
        );
        assert_eq!(
            Item::Strip {
                strip: 1,
                down: true
            }
            .next_direction(),
            None
        );
        assert_eq!(Item::Button(0).next_direction(), None);
    }

    #[test]
    fn action_text_falls_back_to_none() {
        let labels = PadOsdLabels {
            buttons: vec![tuna_shell_control::PadOsdButton {
                label: Some("Undo".into()),
                mode_switch_group: None,
            }],
            rings: vec![[Some("Zoom in".into()), None]],
            strips: vec![],
            ring_modes: vec![0],
            strip_modes: vec![],
        };
        assert_eq!(action_text(&labels, Item::Button(0)), "Undo");
        assert_eq!(action_text(&labels, Item::Button(1)), "None");
        assert_eq!(
            action_text(
                &labels,
                Item::Ring {
                    ring: 0,
                    ccw: false
                }
            ),
            "Zoom in"
        );
        assert_eq!(
            action_text(&labels, Item::Ring { ring: 0, ccw: true }),
            "None"
        );
        assert_eq!(
            action_text(
                &labels,
                Item::Strip {
                    strip: 0,
                    down: false
                }
            ),
            "None"
        );
    }

    #[test]
    fn active_buttons_restyle_leader_and_button() {
        assert_eq!(diagram_css(&[], "#78aded"), PAD_OSD_CSS);
        let css = diagram_css(&[0, 2], "#78aded");
        let extra = css
            .strip_prefix(PAD_OSD_CSS)
            .expect("base stylesheet first");
        assert_eq!(
            extra,
            ".A.Leader { stroke: #78aded !important; }\
             .A.Button { stroke: #78aded !important; fill: #78aded !important; }\
             .C.Leader { stroke: #78aded !important; }\
             .C.Button { stroke: #78aded !important; fill: #78aded !important; }"
        );
    }

    #[test]
    fn active_color_lightens_the_accent_like_st() {
        // Adwaita blue #3584e4 at HSL luminance + 15%.
        assert_eq!(active_color("#3584e4"), "#78aded");
        // Grey stays grey.
        assert_eq!(active_color("#808080"), "#a6a6a6");
        assert_eq!(active_color("#ffffff"), "#ffffff");
    }

    /// The highlight reaches the rendered pixels: button A turns from the
    /// stylesheet's #ededed to the active color.
    #[test]
    fn active_button_renders_in_the_active_color() {
        let diagram = Diagram::parse(FIXTURE.to_owned(), false).expect("fixture parses");
        let pixel = |css: &str| {
            let tree = diagram.styled_tree(css).expect("styled");
            let pixmap = render(&tree, (200, 100), false).expect("pixmap");
            let p = pixmap.pixel(20, 15).expect("in bounds");
            (p.red(), p.green(), p.blue(), p.alpha())
        };
        assert_eq!(pixel(&diagram_css(&[], "#ff0000")), (0xed, 0xed, 0xed, 255));
        assert_eq!(pixel(&diagram_css(&[0], "#ff0000")), (255, 0, 0, 255));
        // Left-handed turns the diagram 180°: button A lands bottom right.
        let tree = diagram.styled_tree(&diagram_css(&[0], "#ff0000")).unwrap();
        let turned = render(&tree, (200, 100), true).unwrap();
        let p = turned.pixel(180, 85).unwrap();
        assert_eq!((p.red(), p.green(), p.blue()), (255, 0, 0));
    }

    #[test]
    fn children_are_placed_like_allocate_child() {
        // A 400x100 area over a 200x100 layout: scale 1, centered by 100.
        let ltr = place(
            (42.0, 18.0, Arrangement::Ltr),
            (30, 10),
            (400.0, 100.0),
            (200.0, 100.0),
        );
        assert_eq!(ltr, (142, 13, 30, 10));
        let rtl = place(
            (42.0, 18.0, Arrangement::Rtl),
            (30, 10),
            (400.0, 100.0),
            (200.0, 100.0),
        );
        assert_eq!(rtl, (112, 13, 30, 10));
        // Twice the size: scale 2.
        let big = place(
            (42.0, 18.0, Arrangement::Ltr),
            (30, 10),
            (400.0, 200.0),
            (200.0, 100.0),
        );
        assert_eq!(big, (84, 31, 30, 10));
    }
}
