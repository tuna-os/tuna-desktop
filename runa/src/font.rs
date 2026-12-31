//! The user's font for interfaces (`org.gnome.desktop.interface font-name`), a description of
//! Pango's such as `Adwaita Sans Bold 11`. Its weight is for ordinary text: titles and the
//! like have weights of their own, as in GNOME's style. [`Rendering`] is how its glyphs are
//! drawn.

use rune::{FontSmoothing, SubpixelOrder};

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

/// The weights among them, without their dashes, as Pango has them.
#[rustfmt::skip]
const WEIGHTS: [(&str, f32); 21] = [
    ("thin", 100.0), ("ultralight", 200.0), ("extralight", 200.0), ("light", 300.0),
    ("semilight", 350.0), ("demilight", 350.0), ("book", 380.0), ("normal", 400.0),
    ("regular", 400.0), ("medium", 500.0), ("semibold", 600.0), ("demibold", 600.0),
    ("bold", 700.0), ("ultrabold", 800.0), ("extrabold", 800.0), ("heavy", 900.0),
    ("black", 900.0), ("ultraheavy", 1000.0), ("extraheavy", 1000.0), ("ultrablack", 1000.0),
    ("extrablack", 1000.0),
];

/// How text is rasterised, from GNOME's `font-hinting`, `font-antialiasing` and
/// `font-rgba-order` keys of the same schema. An empty value is GNOME's default for its key.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rendering {
    smoothing: FontSmoothing,
    /// Of the screen's subpixels, for subpixel smoothing.
    order: Option<SubpixelOrder>,
}

impl Rendering {
    /// Rune has one hinting strength, FreeType's light one, which GNOME calls slight: medium and
    /// full draw as it does. It hints no subpixel text, and always smooths: "none" for
    /// `antialiasing` draws in grayscale.
    pub fn read(hinting: &str, antialiasing: &str, rgba_order: &str) -> Self {
        let order = match (antialiasing, rgba_order) {
            ("rgba", "" | "rgb") => Some(SubpixelOrder::Rgb),
            ("rgba", "bgr") => Some(SubpixelOrder::Bgr),
            // Rune has no subpixel text for screens whose stripes lie flat.
            _ => None,
        };
        let smoothing = match (order, hinting) {
            (Some(_), _) => FontSmoothing::WindfoilRgb,
            (None, "none") => FontSmoothing::WindfoilChromium,
            (None, _) => FontSmoothing::Hinted,
        };
        Self { smoothing, order }
    }

    /// For every surface, from its next frame. Wakes none: update them after it.
    pub fn apply(self) {
        rune::runtime::text_rendering::choose(self.smoothing, self.order);
    }
}

impl Default for Rendering {
    fn default() -> Self {
        Self::read("", "", "")
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Font {
    /// Empty for GNOME's own.
    family: String,
    size: Size,
    /// Of ordinary text.
    pub weight: f32,
    pub italic: bool,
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
        let (mut weight, mut italic) = (400.0, false);
        while let Some(style) = words.last().and_then(|word| style(word)) {
            words.pop();
            italic |= matches!(style.as_str(), "italic" | "oblique");
            if let Some((_, w)) = WEIGHTS.iter().find(|(name, _)| *name == style) {
                weight = *w;
            }
        }
        let family = words.join(" ").trim_end_matches(',').to_owned();
        Self {
            family,
            size: size.unwrap_or(Size::Points(POINTS)),
            weight,
            italic,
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

/// The style that a word is, without its dashes.
fn style(word: &str) -> Option<String> {
    let plain = |word: &str| word.replace('-', "").to_ascii_lowercase();
    let word = plain(word);
    STYLES.iter().any(|s| plain(s) == word).then_some(word)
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
    fn a_description_says_how_heavy_and_slanted_it_is() {
        let style = |description| {
            let font = Font::read(description);
            (font.weight, font.italic)
        };
        assert_eq!(style("Adwaita Sans 11"), (400.0, false));
        assert_eq!(style("Adwaita Sans Regular 11"), (400.0, false));
        assert_eq!(style("Adwaita Sans Bold 11"), (700.0, false));
        assert_eq!(style("Inter Semi-Bold Italic 11"), (600.0, true));
        assert_eq!(style("Inter ExtraLight Oblique"), (200.0, true));
        assert_eq!(style("Archivo Black, 11"), (400.0, false));
        assert_eq!(style(""), (400.0, false));
    }

    #[test]
    fn the_text_scale_is_for_points() {
        assert_eq!(Font::read("Inter 11").scale(1.25), 1.25);
        assert_eq!(Font::read("Inter 22px").scale(1.25), 1.5);
    }

    #[test]
    fn the_rendering_keys_choose_how_glyphs_are_drawn() {
        use FontSmoothing::{Hinted, WindfoilChromium, WindfoilRgb};
        let read = |hinting, antialiasing, order| {
            let rendering = Rendering::read(hinting, antialiasing, order);
            (rendering.smoothing, rendering.order)
        };
        assert_eq!(read("slight", "grayscale", "rgb"), (Hinted, None));
        assert_eq!(read("", "", ""), (Hinted, None));
        assert_eq!(read("full", "grayscale", "rgb"), (Hinted, None));
        assert_eq!(read("none", "grayscale", "rgb"), (WindfoilChromium, None));
        assert_eq!(read("slight", "none", "rgb"), (Hinted, None));
        let rgb = Some(SubpixelOrder::Rgb);
        assert_eq!(read("slight", "rgba", "rgb"), (WindfoilRgb, rgb));
        let bgr = Some(SubpixelOrder::Bgr);
        assert_eq!(read("none", "rgba", "bgr"), (WindfoilRgb, bgr));
        assert_eq!(read("slight", "rgba", "vrgb"), (Hinted, None));
    }

    #[test]
    fn gnomes_font_stands_in() {
        assert_eq!(Font::read("").families(), adw::FONTS.0);
        assert_eq!(
            Font::read("Inter 11").families(),
            format!("Inter, {}", adw::FONTS.0)
        );
    }

    /// Tuna Settings and other apps take the font through rune-adwaita (patches/adwaita-*.patch):
    /// they have to draw in the families that the shell does.
    #[test]
    fn apps_look_for_the_families_that_the_shell_does() {
        for description in [
            "",
            "11",
            "Inter 11",
            "Inter 0",
            "Inter 22px",
            "Inter 11pt",
            "DejaVu Sans Bold Italic 22",
            "Inter Semi-Bold 11",
            "Inter SemiBold",
            "Noto Sans, Bold 11",
            "Archivo Black, 11",
            "Inter, Cantarell 11",
        ] {
            let shell = Font::read(description).families();
            assert_eq!(adw::font_families(description), shell, "{description:?}");
        }
    }
}
