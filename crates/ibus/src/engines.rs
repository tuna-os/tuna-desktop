//! Bounded IBusEngineDesc values, as `GetEnginesByNames`, `ActiveEngines` and
//! `GlobalEngine` carry them.
//! Wire: ibus 1.5.32 ibusenginedesc.c `ibus_engine_desc_serialize`: name,
//! longname, description, language, license, author, icon, layout, rank (u),
//! hotkeys, symbol, setup, then the versioned additions layout_variant and
//! layout_option (together), version, textdomain, icon_prop_key.
use crate::ibus_properties::{MAX_BYTES, MAX_NODES, MAX_TEXT};
use gio::glib;

/// What the shell uses of an engine's description.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct EngineDesc {
    pub name: String,
    pub longname: String,
    pub language: String,
    pub layout: String,
    pub layout_variant: String,
    pub symbol: String,
}

impl EngineDesc {
    /// keyboard.js `InputSource._getXkbId`: the engine's XKB layout as an
    /// `xkb` source's id. `None` for an engine that keeps whatever layout
    /// is set (`default`, or none named).
    pub fn xkb_id(&self) -> Option<String> {
        match (self.layout.as_str(), self.layout_variant.as_str()) {
            ("" | "default", _) => None,
            (layout, "") => Some(layout.to_owned()),
            (layout, variant) => Some(format!("{layout}+{variant}")),
        }
    }

    /// The engine's display name.
    pub fn display_name(&self) -> &str {
        if self.longname.is_empty() {
            &self.name
        } else {
            &self.longname
        }
    }

    /// keyboard.js `_makeEngineShortName`: the symbol, else a two- or
    /// three-letter language code, else a keyboard glyph.
    pub fn short_name(&self) -> String {
        if !self.symbol.is_empty() {
            return self.symbol.clone();
        }
        let code = self.language.split('_').next().unwrap_or_default();
        if matches!(code.chars().count(), 2 | 3) {
            code.to_lowercase()
        } else {
            "\u{2328}".to_owned()
        }
    }
}

/// One serialized IBusEngineDesc, boxed in up to four `v`; `None` for
/// anything else, an empty name or an oversized consumed text.
pub fn parse_engine(value: &glib::Variant) -> Option<EngineDesc> {
    if value.size() > MAX_BYTES {
        return None;
    }
    let mut value = value.clone();
    for _ in 0..4 {
        if !value.is_type(glib::VariantTy::VARIANT) {
            break;
        }
        value = value.as_variant()?;
    }
    if !value.type_().as_str().starts_with("(sa{sv}") {
        return None;
    }
    let count = value.n_children();
    if !matches!(count, 14 | 16..=19)
        || value.child_value(0).str() != Some("IBusEngineDesc")
        || value.child_value(10).get::<u32>().is_none()
        || (2..count)
            .filter(|i| *i != 10)
            .any(|i| value.child_value(i).str().is_none())
    {
        return None;
    }
    let text = |index: usize| {
        if index >= count {
            return Some(String::new());
        }
        let field = value.child_value(index);
        let text = field.str()?;
        (text.len() <= MAX_TEXT).then(|| text.to_owned())
    };
    let engine = EngineDesc {
        name: text(2)?,
        longname: text(3)?,
        language: text(5)?,
        layout: text(9)?,
        symbol: text(12)?,
        layout_variant: text(14)?,
    };
    (!engine.name.is_empty()).then_some(engine)
}

/// An `av` of engine descriptions. A malformed or oversized entry is left
/// out; `None` when the value is no such list or lists too many.
pub fn parse_engines(value: &glib::Variant) -> Option<Vec<EngineDesc>> {
    if value.type_().as_str() != "av" || value.n_children() > MAX_NODES {
        return None;
    }
    Some(
        (0..value.n_children())
            .filter_map(|i| parse_engine(&value.child_value(i)))
            .collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use glib::variant::ToVariant;

    /// A description with its first `count` fields, each naming itself.
    fn desc(count: usize, change: &[(usize, glib::Variant)]) -> glib::Variant {
        let names = [
            "name",
            "longname",
            "description",
            "language",
            "license",
            "author",
            "icon",
            "layout",
            "rank",
            "hotkeys",
            "symbol",
            "setup",
            "variant",
            "option",
            "version",
            "domain",
            "key",
        ];
        let mut fields = vec![
            "IBusEngineDesc".to_variant(),
            glib::VariantDict::new(None).end(),
        ];
        fields.extend(names.iter().map(|name| match *name {
            "rank" => 7u32.to_variant(),
            name => name.to_variant(),
        }));
        for (index, value) in change {
            fields[*index] = value.clone();
        }
        fields.truncate(count);
        glib::Variant::from_variant(&glib::Variant::tuple_from_iter(fields))
    }

    fn list(items: Vec<glib::Variant>) -> glib::Variant {
        glib::Variant::array_from_iter_with_type(glib::VariantTy::VARIANT, items)
    }

    #[test]
    fn engine_descriptions_decode_in_libibus_field_order() {
        let full = EngineDesc {
            name: "name".into(),
            longname: "longname".into(),
            language: "language".into(),
            layout: "layout".into(),
            layout_variant: "variant".into(),
            symbol: "symbol".into(),
        };
        for count in 16..=19 {
            assert_eq!(parse_engine(&desc(count, &[])), Some(full.clone()));
        }
        // Before layout variants.
        let old = parse_engine(&desc(14, &[])).unwrap();
        assert_eq!(old.layout_variant, "");
        assert_eq!(old.symbol, "symbol");
        // GetEnginesByNames boxes each entry of its list once more.
        assert_eq!(
            parse_engines(&list(vec![glib::Variant::from_variant(&desc(19, &[]))])),
            Some(vec![full])
        );
    }

    #[test]
    fn malformed_engine_descriptions_are_left_out() {
        let long = "x".repeat(MAX_TEXT + 1);
        let bad = [
            desc(15, &[]),
            desc(13, &[]),
            desc(2, &[]),
            desc(19, &[(0, "IBusText".to_variant())]),
            desc(19, &[(2, "".to_variant())]),
            desc(19, &[(9, 1u32.to_variant())]),
            desc(19, &[(10, "7".to_variant())]),
            desc(19, &[(3, long.to_variant())]),
            desc(19, &[(4, "x".repeat(MAX_BYTES).to_variant())]),
            crate::text_variant("bad"),
            glib::Variant::from_variant(&42u32.to_variant()),
        ];
        for value in &bad {
            assert_eq!(parse_engine(value), None, "{}", value.type_());
        }
        let mut items = bad.to_vec();
        items.push(desc(19, &[]));
        assert_eq!(parse_engines(&list(items)).map(|e| e.len()), Some(1));
        assert_eq!(parse_engines(&"no list".to_variant()), None);
        assert_eq!(
            parse_engines(&list(vec![desc(19, &[]); MAX_NODES + 1])),
            None
        );
        assert_eq!(parse_engines(&list(vec![])), Some(vec![]));
    }

    #[test]
    fn engine_names_and_layouts_follow_keyboard_js() {
        let engine = |symbol: &str, language: &str| EngineDesc {
            name: "id".into(),
            symbol: symbol.into(),
            language: language.into(),
            ..EngineDesc::default()
        };
        assert_eq!(engine("あ", "ja").short_name(), "あ");
        assert_eq!(engine("", "zh_CN").short_name(), "zh");
        assert_eq!(engine("", "other").short_name(), "\u{2328}");
        assert_eq!(engine("", "").display_name(), "id");
        let xkb = |layout: &str, variant: &str| {
            EngineDesc {
                layout: layout.into(),
                layout_variant: variant.into(),
                ..EngineDesc::default()
            }
            .xkb_id()
        };
        assert_eq!(xkb("jp", "").as_deref(), Some("jp"));
        assert_eq!(xkb("us", "dvorak").as_deref(), Some("us+dvorak"));
        assert_eq!(xkb("default", ""), None);
        assert_eq!(xkb("", ""), None);
    }
}
