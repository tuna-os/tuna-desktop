//! The user's font for interfaces (`org.gnome.desktop.interface font-name`), a description of
//! Pango's such as `Adwaita Sans Bold 11`. Its family and size are used: Runa's texts have weights
//! of their own.

/// The size that GNOME's look is made for.
const POINTS: f32 = 11.0;

/// What Pango takes for style and not for the name of a font, at the end of a description.
#[rustfmt::skip]
const STYLES: [&str; 46] = [
    "normal", "roman", "oblique", "italic", "small-caps", "all-small-caps", "petite-caps",
    "all-petite-caps", "unicase", "title-caps", "thin", "ultra-light", "extra-light", "light",
    "semi-light", "demi-light", "book", "regular", "medium", "semi-bold", "demi-bold", "bold",
    "ultra-bold", "extra-bold", "heavy", "black", "ultra-heavy", "extra-heavy", "ultra-black",
    "extra-black", "ultra-condensed", "extra-condensed", "condensed", "semi-condensed",
    "semi-expanded", "expanded", "extra-expanded", "ultra-expanded", "not-rotated", "south",
    "upside-down", "north", "rotated-left", "east", "rotated-right", "west",
];

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    /// Empty for GNOME's own.
    family: String,
    size: Size,
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Size {
    Points(f32),
    /// Which the text scale doesn't change.
    Pixels(f32),
}

impl Font {
    pub fn read(description: &str) -> Self {
        let mut words: Vec<&str> = description.split_whitespace().collect();
        let size = words.last().and_then(|word| size(word));
        if size.is_some() {
            words.pop();
        }
        // A comma ends the families: what is before it is no style.
        while words.last().is_some_and(|word| is_style(word)) {
            words.pop();
        }
        let family = words.join(" ").trim_end_matches(',').to_owned();
        Self {
            family,
            size: size.unwrap_or(Size::Points(POINTS)),
        }
    }

    /// The families to look for, with GNOME's own for when they aren't there.
    pub fn families(&self) -> String {
        match self.family.as_str() {
            "" => adw::FONTS.0.to_owned(),
            family => format!("{family}, {}", adw::FONTS.0),
        }
    }

    /// How large texts are for the user's `text_scale`.
    pub fn scale(&self, text_scale: f32) -> f32 {
        match self.size {
            Size::Points(points) => points / POINTS * text_scale,
            Size::Pixels(pixels) => pixels * 0.75 / POINTS,
        }
    }
}

fn size(word: &str) -> Option<Size> {
    let (number, size): (_, fn(f32) -> Size) = match word.strip_suffix("px") {
        Some(number) => (number, Size::Pixels),
        None => (word.strip_suffix("pt").unwrap_or(word), Size::Points),
    };
    let number = number.parse().ok()?;
    (number > 0.0 && f32::is_finite(number)).then(|| size(number))
}

fn is_style(word: &str) -> bool {
    let plain = |word: &str| word.replace('-', "").to_ascii_lowercase();
    STYLES.iter().any(|style| plain(style) == plain(word))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(description: &str) -> (String, f32) {
        let font = Font::read(description);
        (font.family.clone(), font.scale(1.0))
    }

    #[test]
    fn descriptions_are_read_as_pango_reads_them() {
        assert_eq!(read("Adwaita Sans 11"), ("Adwaita Sans".into(), 1.0));
        assert_eq!(
            read("DejaVu Sans Bold Italic 22"),
            ("DejaVu Sans".into(), 2.0)
        );
        assert_eq!(read("Inter Semi-Bold 11").0, "Inter");
        assert_eq!(read("Inter SemiBold").0, "Inter");
        assert_eq!(read("Noto Sans, Bold 11").0, "Noto Sans");
        assert_eq!(read("Archivo Black, 11").0, "Archivo Black");
        assert_eq!(read("Inter, Cantarell 11").0, "Inter, Cantarell");
        assert_eq!(read(""), (String::new(), 1.0));
        assert_eq!(read("Inter 0"), ("Inter 0".into(), 1.0));
    }

    #[test]
    fn the_text_scale_is_for_points() {
        assert_eq!(Font::read("Inter 11").scale(1.25), 1.25);
        assert_eq!(Font::read("Inter 22px").scale(1.25), 1.5);
    }

    #[test]
    fn gnomes_font_stands_in() {
        assert_eq!(Font::read("").families(), adw::FONTS.0);
        assert_eq!(
            Font::read("Inter 11").families(),
            format!("Inter, {}", adw::FONTS.0)
        );
    }
}
