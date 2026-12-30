//! The XKB registry: which layouts, variants and options are installed.
//!
//! A layout name is a file name to libxkbcommon, `../` included, so only
//! names the registry has are ever let through.

use std::collections::BTreeSet;

use roxmltree::{Document, Node, ParsingOptions};

/// The names in one or more registry files, `evdev.xml` and its extras.
#[derive(Clone, Debug, Default)]
pub struct Xkb {
    /// `us`, and `us+dvorak` for a variant, as GNOME writes them.
    layouts: BTreeSet<String>,
    options: BTreeSet<String>,
}

impl Xkb {
    /// Adds the names of a registry file, which is this computer's own and
    /// trusted. Returns whether it could be read.
    pub fn add(&mut self, xml: &str) -> bool {
        let options = ParsingOptions {
            // The files name their DTD.
            allow_dtd: true,
            ..ParsingOptions::default()
        };
        let Ok(document) = Document::parse_with_options(xml, options) else {
            return false;
        };
        for node in document.descendants() {
            match node.tag_name().name() {
                "layout" => {
                    let Some(layout) = name(node) else { continue };
                    for variant in node.descendants().filter(|n| n.has_tag_name("variant")) {
                        if let Some(variant) = name(variant) {
                            self.layouts.insert(format!("{layout}+{variant}"));
                        }
                    }
                    self.layouts.insert(layout.to_owned());
                }
                "option" => {
                    self.options.extend(name(node).map(str::to_owned));
                }
                _ => {}
            }
        }
        true
    }

    pub(crate) fn has_layout(&self, name: &str) -> bool {
        self.layouts.contains(name)
    }

    pub(crate) fn has_option(&self, name: &str) -> bool {
        self.options.contains(name)
    }
}

/// The item's name, unless it could be a path or an include: a registry with
/// such a name would undo the check.
fn name<'a>(item: Node<'a, '_>) -> Option<&'a str> {
    item.children()
        .find(|n| n.has_tag_name("configItem"))?
        .children()
        .find(|n| n.has_tag_name("name"))?
        .text()
        .filter(|name| {
            !name.is_empty()
                && name
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '-' | ':' | '.'))
                && !name.contains("..")
        })
}
