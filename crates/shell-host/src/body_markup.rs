//! The freedesktop `body-markup` subset, made safe for Pango.
//!
//! A `Notify` body comes from any process on the session bus. Only
//! `<b>`, `<i>`, `<u>` and `<a href="...">` are interpreted, `<img>` is
//! taken out (its source is never read or fetched), and everything else,
//! known tags that are malformed or unbalanced included, is shown as
//! literal text. Every byte of the result is either a tag
//! written here or escaped text, so it is always valid Pango markup.

/// Deepest nesting interpreted; tags opened beyond it are literal text.
pub const MAX_DEPTH: usize = 16;

/// The tags interpreted.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Tag {
    B,
    I,
    U,
    A,
}

impl Tag {
    fn name(self) -> &'static str {
        match self {
            Self::B => "b",
            Self::I => "i",
            Self::U => "u",
            Self::A => "a",
        }
    }
}

/// One `<...>` that parses as something known.
enum Element {
    /// Its link target for [`Tag::A`], empty for the rest.
    Open(Tag, String),
    Close(Tag),
    Image,
}

/// A body cut into what is drawn, in order.
enum Piece<'a> {
    /// Text to show, entities decoded.
    Text(String),
    /// A tag: interpreted once `paired`, else its source is shown.
    Tag {
        source: &'a str,
        element: Element,
        paired: bool,
    },
}

/// `body` as Pango markup.
pub fn to_pango(body: &str) -> String {
    let mut out = String::with_capacity(body.len());
    for piece in parse(body) {
        match piece {
            Piece::Text(text) => out.push_str(&escape(&text)),
            Piece::Tag {
                source,
                paired: false,
                ..
            } => out.push_str(&escape(source)),
            Piece::Tag { element, .. } => match element {
                Element::Open(Tag::A, href) => {
                    out.push_str(&format!("<a href=\"{}\">", escape(&href)));
                }
                Element::Open(tag, _) => out.push_str(&format!("<{}>", tag.name())),
                Element::Close(tag) => out.push_str(&format!("</{}>", tag.name())),
                Element::Image => {}
            },
        }
    }
    out
}

/// `body` as the plain text its markup shows (accessible descriptions,
/// the lock screen).
pub fn to_text(body: &str) -> String {
    parse(body)
        .iter()
        .map(|piece| match piece {
            Piece::Text(text) => text.as_str(),
            Piece::Tag {
                source,
                paired: false,
                ..
            } => source,
            Piece::Tag { .. } => "",
        })
        .collect()
}

/// Cut `body` into pieces and pair its tags.
fn parse(body: &str) -> Vec<Piece<'_>> {
    let mut pieces: Vec<Piece> = Vec::new();
    // The tags open here, with their places in `pieces`.
    let mut open: Vec<(Tag, usize)> = Vec::new();
    let mut text = String::new();
    let mut rest = body;
    while let Some(at) = rest.find(['<', '&', '\0']) {
        text.push_str(&rest[..at]);
        rest = &rest[at..];
        if rest.starts_with('\0') {
            rest = &rest[1..];
            continue;
        }
        if rest.starts_with('&') {
            let (c, len) = entity(rest).unwrap_or(('&', 1));
            text.push(c);
            rest = &rest[len..];
            continue;
        }
        let Some((element, len)) = element(rest) else {
            text.push('<');
            rest = &rest[1..];
            continue;
        };
        let (source, after) = rest.split_at(len);
        rest = after;
        pieces.push(Piece::Text(std::mem::take(&mut text)));
        let mut paired = false;
        match &element {
            Element::Image => paired = true,
            Element::Open(tag, _) => {
                let nested_link = *tag == Tag::A && open.iter().any(|(t, _)| *t == Tag::A);
                if open.len() < MAX_DEPTH && !nested_link {
                    open.push((*tag, pieces.len()));
                }
            }
            Element::Close(tag) => {
                // Tags opened since and never closed stay unpaired.
                if let Some(depth) = open.iter().rposition(|(t, _)| t == tag) {
                    if let Piece::Tag { paired, .. } = &mut pieces[open[depth].1] {
                        *paired = true;
                    }
                    open.truncate(depth);
                    paired = true;
                }
            }
        }
        pieces.push(Piece::Tag {
            source,
            element,
            paired,
        });
    }
    text.push_str(rest);
    pieces.push(Piece::Text(text));
    pieces
}

/// The tag `text` starts with and its length. A `<` inside a tag ends
/// the attempt, so a body is scanned in linear time.
fn element(text: &str) -> Option<(Element, usize)> {
    let inner = text.strip_prefix('<')?;
    let (closing, inner) = match inner.strip_prefix('/') {
        Some(inner) => (true, inner),
        None => (false, inner),
    };
    let name_len = inner
        .find(|c: char| !c.is_ascii_alphanumeric())
        .unwrap_or(inner.len());
    let (name, inner) = inner.split_at(name_len);
    let mut quote = None;
    let end = inner.find(|c: char| {
        match (quote, c) {
            (Some(q), c) if c == q => quote = None,
            (None, '"' | '\'') => quote = Some(c),
            (None, '>') | (_, '<') => return true,
            _ => {}
        }
        false
    })?;
    if !inner[end..].starts_with('>') {
        return None;
    }
    let attributes = &inner[..end];
    let len = text.len() - inner.len() + end + 1;
    let tag = match name.to_ascii_lowercase().as_str() {
        "b" => Tag::B,
        "i" => Tag::I,
        "u" => Tag::U,
        "a" => Tag::A,
        "img" if attributes.is_empty() || attributes.starts_with(is_space) || attributes == "/" => {
            return Some((Element::Image, len));
        }
        _ => return None,
    };
    let element = match tag {
        _ if closing => attributes
            .trim_matches(is_space)
            .is_empty()
            .then_some(Element::Close(tag)),
        Tag::A => href(attributes).map(|href| Element::Open(tag, href)),
        _ => attributes
            .trim_matches(is_space)
            .is_empty()
            .then(|| Element::Open(tag, String::new())),
    };
    Some((element?, len))
}

fn is_space(c: char) -> bool {
    matches!(c, ' ' | '\t' | '\r' | '\n')
}

/// The link target of an `<a>` whose only attribute is a quoted `href`
/// naming a web page or a mail address. Other schemes could start any
/// handler installed, on text the sender chose.
fn href(attributes: &str) -> Option<String> {
    let value = attributes
        .strip_prefix(is_space)?
        .trim_matches(is_space)
        .strip_prefix("href")?
        .trim_start_matches(is_space)
        .strip_prefix('=')?
        .trim_start_matches(is_space);
    let quote = value.chars().next().filter(|c| matches!(c, '"' | '\''))?;
    let value = value[1..].strip_suffix(quote)?;
    if value.contains(quote) {
        return None;
    }
    let mut href = String::with_capacity(value.len());
    let mut rest = value;
    while let Some(at) = rest.find('&') {
        href.push_str(&rest[..at]);
        let (c, len) = entity(&rest[at..]).unwrap_or(('&', 1));
        href.push(c);
        rest = &rest[at + len..];
    }
    href.push_str(rest);
    let web = ["https://", "http://", "mailto:"].iter().any(|scheme| {
        href.len() > scheme.len()
            && href
                .get(..scheme.len())
                .is_some_and(|start| start.eq_ignore_ascii_case(scheme))
    });
    (web && !href.contains(|c: char| c.is_whitespace() || c.is_control())).then_some(href)
}

/// The character an entity at the start of `text` stands for, and the
/// entity's length: XML's five and numeric references to anything but
/// control characters.
fn entity(text: &str) -> Option<(char, usize)> {
    // The longest is `&#1114111;`.
    let end = text.bytes().take(10).position(|b| b == b';')?;
    let name = &text[1..end];
    let c = match name {
        "amp" => '&',
        "lt" => '<',
        "gt" => '>',
        "quot" => '"',
        "apos" => '\'',
        _ => {
            let digits = name.strip_prefix('#')?;
            let (digits, radix) = match digits.strip_prefix(['x', 'X']) {
                Some(hex) => (hex, 16),
                None => (digits, 10),
            };
            // `from_str_radix` also takes a sign.
            if !digits.chars().all(|c| c.is_digit(radix)) {
                return None;
            }
            char::from_u32(u32::from_str_radix(digits, radix).ok()?)
                .filter(|c| !c.is_control() || matches!(c, '\n' | '\t'))?
        }
    };
    Some((c, end + 1))
}

/// `text` as Pango markup showing exactly it (less NUL, which GTK's C
/// strings cannot carry).
pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\0' => {}
            c => out.push(c),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[track_caller]
    fn check(body: &str, pango: &str, text: &str) {
        assert_eq!(to_pango(body), pango, "markup of {body:?}");
        assert_eq!(to_text(body), text, "text of {body:?}");
    }

    /// Shown exactly as sent.
    #[track_caller]
    fn literal(body: &str) {
        check(body, &escape(body), body);
    }

    #[test]
    fn the_subset_is_kept() {
        check(
            "<b>Ada</b> <i>wrote</i> <U>now</U>\nbye",
            "<b>Ada</b> <i>wrote</i> <u>now</u>\nbye",
            "Ada wrote now\nbye",
        );
        check("<b><i>x</i></b >", "<b><i>x</i></b>", "x");
        for href in ["https://a.example/?q=1", "HTTP://a.example", "mailto:a@b.c"] {
            check(
                &format!("<a href='{href}'>x</a>"),
                &format!("<a href=\"{href}\">x</a>"),
                "x",
            );
        }
        check(
            "<a href = \"https://a.example/?q=1&amp;r='2'&s\">x</a>",
            "<a href=\"https://a.example/?q=1&amp;r='2'&amp;s\">x</a>",
            "x",
        );
    }

    #[test]
    fn unbalanced_tags_are_literal() {
        literal("<b>open");
        literal("closed</b>");
        literal("</b><b>");
        check("<b><i>x</b></i>", "<b>&lt;i&gt;x</b>&lt;/i&gt;", "<i>x</i>");
        check("<b>x</b></b>", "<b>x</b>&lt;/b&gt;", "x</b>");
    }

    #[test]
    fn malformed_and_unknown_tags_are_literal() {
        for body in [
            "1 < 2 > 0",
            "<",
            "<b",
            "< b>x</ b>",
            "<b/>",
            "<b onclick=\"x\">y",
            "<script>alert(1)</script>",
            "<span size='999999'>x</span>",
            "<bold>x</bold>",
            "<!-- x --><![CDATA[y]]><?z?>",
            "<é>",
        ] {
            literal(body);
        }
        check("<<b>x</b>>", "&lt;<b>x</b>&gt;", "<x>");
        check("<b <b>x</b>", "&lt;b <b>x</b>", "<b x");
    }

    #[test]
    fn only_web_and_mail_links_are_links() {
        for href in [
            "javascript:alert(1)",
            " javascript:alert(1)",
            "file:///etc/passwd",
            "data:text/html,x",
            "settings://",
            "//a.example",
            "https:a",
            "https://",
            "https://a.example/\n",
            "",
        ] {
            literal(&format!("<a href=\"{href}\">"));
            let body = format!("<a href=\"{href}\">x</a>");
            assert!(!to_pango(&body).contains("<a"), "{body:?}");
            assert_eq!(to_text(&body), body);
        }
        // Entities are read before the scheme and the spaces are checked,
        // and in a rejected tag they are text like any other.
        for (href, shown) in [
            ("java&#115;cript:alert(1)", "javascript:alert(1)"),
            ("https://a.example/&#10;x", "https://a.example/\nx"),
        ] {
            let text = format!("<a href='{shown}'>x</a>");
            check(&format!("<a href='{href}'>x</a>"), &escape(&text), &text);
        }
        literal("<a>x</a>");
        literal("<a href=https://a.example>x</a>");
        literal("<a href=\"https://a.example\" onclick=\"x\">y</a>");
        literal("<a href=\"https://a.example\"href=\"https://b.example\">y</a>");
        // The attribute cannot be broken out of.
        check(
            "<a href='https://a.example/\"><b>'>x</a>",
            "&lt;a href='https://a.example/&quot;&gt;&lt;b&gt;'&gt;x&lt;/a&gt;",
            "<a href='https://a.example/\"><b>'>x</a>",
        );
        check(
            "<a href='https://a.example/\" class=\"y'>x</a>",
            "&lt;a href='https://a.example/&quot; class=&quot;y'&gt;x&lt;/a&gt;",
            "<a href='https://a.example/\" class=\"y'>x</a>",
        );
        // A link inside a link is not one.
        check(
            "<a href='https://a.example'><a href='https://b.example'>x</a>",
            "<a href=\"https://a.example\">&lt;a href='https://b.example'&gt;x</a>",
            "<a href='https://b.example'>x",
        );
    }

    #[test]
    fn images_are_stripped() {
        for img in [
            "<img src=\"file:///etc/passwd\" alt=\"x > y\"/>",
            "<img src=x onerror=alert(1)>",
            "<IMG>",
            "<img/>",
            "</img>",
        ] {
            check(&format!("a{img}b"), "ab", "ab");
            check(img, "", "");
        }
        literal("<img src=\"x");
        literal("<imgx>");
    }

    #[test]
    fn entities_decode_once() {
        check(
            "&lt;b&gt; &amp;amp; &quot;&apos; &#65;&#x42;&#X43;",
            "&lt;b&gt; &amp;amp; &quot;' ABC",
            "<b> &amp; \"' ABC",
        );
        for body in [
            "R&D",
            "&",
            "&;",
            "&nbsp;",
            "&#0;",
            "&#x1b;",
            "&#xD800;",
            "&#x110000;",
            "&#99999999999;",
            "&#+65;",
            "&#;",
            "&#x;",
            "&é;",
        ] {
            literal(body);
        }
        check("a\0b", "ab", "ab");
    }

    #[test]
    fn nesting_is_bounded() {
        let deep = "<b>".repeat(MAX_DEPTH + 1) + "x" + &"</b>".repeat(MAX_DEPTH + 1);
        let out = to_pango(&deep);
        assert_eq!(out.matches("<b>").count(), MAX_DEPTH);
        assert_eq!(out.matches("</b>").count(), MAX_DEPTH);
        assert_eq!(to_text(&deep), "<b>x</b>");
    }
}
