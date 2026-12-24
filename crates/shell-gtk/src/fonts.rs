//! Shell text sizes, as GNOME Shell 51 sizes them (#1481).
//!
//! GNOME Shell starts every St node from the theme context's font, the
//! user's `org.gnome.desktop.interface font-name`
//! (gnome-shell 51.0 `src/st/st-theme-context.c`
//! `get_interface_font_description`, live through `on_font_name_changed`),
//! and its stylesheet sizes text in `em` of it: `stage` is `1em` and the
//! `fontsize()` mixin (`data/theme/gnome-shell-sass/_drawing.scss`) turns
//! a design size in pt into `size × 1.091 / 16px` em, so 9pt is 0.818em,
//! 15pt 1.364em and 24px-ish clock text 1.818em at the default 11pt.
//! Points and font sizes resolve at Clutter's resolution, which Mutter
//! sets to 96 × `text-scaling-factor` dpi (`font-dpi`), so both keys
//! change every label live.
//!
//! The GTK shell does the same: [`shell_css`] puts the user's font on
//! every shell window (the stylesheet's `window` rule plays `stage`) and
//! the stylesheet sizes everything else in GNOME's em, while
//! [`xft_dpi`] gives GTK the scaled dpi that its CSS `pt` resolves at.
//! [`GNOME51`] is the per-surface table the tests hold the stylesheet to.

/// The family declaration the stylesheets carry for the interface font;
/// [`shell_css`] replaces it with the user's.
pub const FAMILY_DECL: &str = "font-family: \"Adwaita Sans\", \"Cantarell\", sans-serif;";
/// The base size declaration; [`shell_css`] replaces it with the user's.
pub const SIZE_DECL: &str = "font-size: 11pt;";
/// org.gnome.desktop.interface font-name's default.
pub const DEFAULT_FONT: &str = "Adwaita Sans 11";

/// The shell stylesheet (with the on-screen keyboard's) in the user's
/// interface font: family, size, weight, style and stretch from
/// `font_name` (a Pango font description string, as `font-name` holds).
pub fn shell_css(font_name: &str) -> String {
    let font = gtk4::pango::FontDescription::from_string(font_name);
    let family = font
        .family()
        .filter(|f| !f.is_empty())
        .unwrap_or_else(|| "Adwaita Sans".into())
        .replace('\\', "\\\\")
        .replace('"', "\\\"");
    let size = if font.size() > 0 {
        f64::from(font.size()) / f64::from(gtk4::pango::SCALE)
    } else {
        11.0
    };
    let unit = if font.is_size_absolute() { "px" } else { "pt" };
    let weight = gtk4::glib::translate::IntoGlib::into_glib(font.weight());
    let style = match font.style() {
        gtk4::pango::Style::Italic => "italic",
        gtk4::pango::Style::Oblique => "oblique",
        _ => "normal",
    };
    let stretch = match font.stretch() {
        gtk4::pango::Stretch::UltraCondensed => "ultra-condensed",
        gtk4::pango::Stretch::ExtraCondensed => "extra-condensed",
        gtk4::pango::Stretch::Condensed => "condensed",
        gtk4::pango::Stretch::SemiCondensed => "semi-condensed",
        gtk4::pango::Stretch::SemiExpanded => "semi-expanded",
        gtk4::pango::Stretch::Expanded => "expanded",
        gtk4::pango::Stretch::ExtraExpanded => "extra-expanded",
        gtk4::pango::Stretch::UltraExpanded => "ultra-expanded",
        _ => "normal",
    };
    [include_str!("style.css"), tuna_osk::STYLE]
        .concat()
        .replace(
            FAMILY_DECL,
            &format!(
                "font-family: \"{family}\", sans-serif; font-weight: {weight}; font-style: {style}; font-stretch: {stretch};"
            ),
        )
        .replace(SIZE_DECL, &format!("font-size: {size}{unit};"))
        .replace("font-weight: normal;", &format!("font-weight: {weight};"))
        .replace("font-weight: 400;", &format!("font-weight: {weight};"))
        // Preserve semantic emphasis without weakening a heavy user font.
        .replace("font-weight: bold;", &format!("font-weight: {};", weight.max(700)))
        .replace("font-weight: 700;", &format!("font-weight: {};", weight.max(700)))
        .replace("font-weight: 800;", &format!("font-weight: {};", weight.max(800)))
}

/// GTK's `gtk-xft-dpi` (1024 × dots per inch) for a text scaling
/// factor: Mutter's `font-dpi`, 96 dpi times the factor, which is the
/// resolution St resolves points and font sizes at.
pub fn xft_dpi(text_scaling_factor: f64) -> i32 {
    let factor = if text_scaling_factor.is_finite() && text_scaling_factor > 0.0 {
        text_scaling_factor
    } else {
        1.0
    };
    (96.0 * 1024.0 * factor).round() as i32
}

/// One shell label and the size GNOME Shell 51 gives its counterpart.
// The table is for the proofs (here and tests/shell_fonts.rs), not the shell.
#[cfg(test)]
#[derive(Debug, Clone, Copy)]
pub struct Surface {
    /// What the label is, for reports.
    pub name: &'static str,
    /// The Tuna widget path from its window to the measured widget:
    /// `kind.class.class` per node, kinds `window`, `box`, `button`,
    /// `label`, `entry` and `popover` (a popover's content box is
    /// GTK's own `contents` node).
    pub path: &'static [&'static str],
    /// The gnome-shell 51.0 selector the size comes from.
    pub gnome: &'static str,
    /// Its size: em of the interface font, or absolute points.
    pub size: Size,
}

/// A GNOME Shell 51 text size.
#[cfg(test)]
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Size {
    /// `font-size: <n>em`, relative to the interface font.
    Em(f64),
    /// `font-size: <n>pt`, absolute points (still scaled by the dpi).
    Pt(f64),
}

#[cfg(test)]
impl Size {
    /// Pixels at `font_pt` (the interface font's size in points) and a
    /// text scaling factor, as St computes them at scale 1.
    pub fn px(self, font_pt: f64, text_scaling_factor: f64) -> f64 {
        let px_per_pt = 96.0 * text_scaling_factor / 72.0;
        match self {
            Size::Em(em) => em * font_pt * px_per_pt,
            Size::Pt(pt) => pt * px_per_pt,
        }
    }
}

/// Every shell surface the #1481 audit covers, with GNOME Shell 51.0's
/// compiled `gnome-shell-dark.css` size for it. Labels GNOME leaves
/// unsized inherit `stage`'s 1em.
#[cfg(test)]
pub const GNOME51: &[Surface] = &[
    Surface {
        name: "top bar clock",
        path: &["window.tuna-panel", "box", "label"],
        gnome: "stage (#panel sets no size)",
        size: Size::Em(1.0),
    },
    Surface {
        name: "overview search entry",
        path: &["window.tuna-overview-search", "entry.search"],
        gnome: ".search-entry (stage)",
        size: Size::Em(1.0),
    },
    Surface {
        name: "search app result",
        path: &[
            "window.tuna-overview-search",
            "box.overview-results",
            "button.overview-app",
            "label",
        ],
        gnome: ".grid-search-result (stage)",
        size: Size::Em(1.0),
    },
    Surface {
        name: "app grid label",
        path: &["window.tuna-overview-grid", "button.grid-tile", "label"],
        gnome: ".overview-tile (stage)",
        size: Size::Em(1.0),
    },
    Surface {
        name: "dash label",
        path: &[
            "window.tuna-overview-dash",
            "box",
            "popover.dash-label-popover",
            "label.dash-label",
        ],
        gnome: ".dash-label (stage)",
        size: Size::Em(1.0),
    },
    Surface {
        name: "overview window title",
        path: &["window.tuna-overview-chrome", "label.window-caption"],
        gnome: ".window-caption (stage)",
        size: Size::Em(1.0),
    },
    Surface {
        name: "quick toggle title",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-qs",
            "label.qs-title",
        ],
        gnome: ".quick-toggle .quick-toggle-title",
        size: Size::Em(1.0),
    },
    Surface {
        name: "quick toggle subtitle",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-qs",
            "label.qs-subtitle",
        ],
        gnome: ".quick-toggle .quick-toggle-subtitle",
        size: Size::Em(0.818),
    },
    Surface {
        name: "quick settings menu title",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-qs",
            "label.qs-menu-title",
        ],
        gnome: ".quick-toggle-menu .header .title",
        size: Size::Em(1.364),
    },
    Surface {
        name: "date menu today",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "button.datemenu-today-button",
            "label.date-label",
        ],
        gnome: ".datemenu-today-button .date-label",
        size: Size::Em(1.364),
    },
    Surface {
        name: "calendar month",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "label.calendar-month-label",
        ],
        gnome: ".calendar .calendar-month-header .calendar-month-label",
        size: Size::Em(1.0),
    },
    Surface {
        name: "calendar day heading",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "label.calendar-day-heading",
        ],
        gnome: ".calendar .calendar-day-heading",
        size: Size::Em(0.818),
    },
    Surface {
        name: "calendar day",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "button.calendar-day",
            "label",
        ],
        gnome: ".calendar .calendar-day",
        size: Size::Em(0.818),
    },
    Surface {
        name: "events title",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "label.events-title",
        ],
        gnome: ".events-button .events-box .events-title",
        size: Size::Em(1.0),
    },
    Surface {
        name: "event time",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "label.event-time",
        ],
        gnome: ".events-button ... .event-time",
        size: Size::Em(0.818),
    },
    Surface {
        name: "world clock zone",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "label.world-clocks-timezone",
        ],
        gnome: ".world-clocks-button .world-clocks-grid .world-clocks-timezone",
        size: Size::Em(0.818),
    },
    Surface {
        name: "weather forecast time",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "label.weather-forecast-time",
        ],
        gnome: ".weather-button ... .weather-forecast-time",
        size: Size::Em(0.818),
    },
    Surface {
        name: "no notifications",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "box.message-list-placeholder",
            "label",
        ],
        gnome: ".message-list .message-list-placeholder",
        size: Size::Em(1.364),
    },
    Surface {
        name: "notification title",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "box.message",
            "label.message-title",
        ],
        gnome: ".message .message-title (stage)",
        size: Size::Em(1.0),
    },
    Surface {
        name: "notification time",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "box.message",
            "box.message-header",
            "label.event-time",
        ],
        gnome: ".message .message-header .message-header-content .event-time",
        size: Size::Em(0.818),
    },
    Surface {
        name: "notification group title",
        path: &[
            "window.tuna-panel",
            "box",
            "popover.tuna-shell-popover.tuna-cal",
            "label.message-group-title",
        ],
        gnome: ".message-notification-group ... .message-group-title",
        size: Size::Em(1.364),
    },
    Surface {
        name: "OSD label",
        path: &["window.tuna-osd", "box.osd-window", "label.osd-label"],
        gnome: ".osd-window",
        size: Size::Em(1.0),
    },
    Surface {
        name: "resize popup",
        path: &["window.tuna-resize-popup", "label.resize-popup"],
        gnome: ".resize-popup",
        size: Size::Em(1.0),
    },
    Surface {
        name: "lock clock time",
        path: &["window.tuna-lock", "label.unlock-dialog-clock-time"],
        gnome: ".unlock-dialog-clock .unlock-dialog-clock-time",
        size: Size::Em(6.546),
    },
    Surface {
        name: "lock clock date",
        path: &["window.tuna-lock", "label.unlock-dialog-clock-date"],
        gnome: ".unlock-dialog-clock .unlock-dialog-clock-date",
        size: Size::Em(1.818),
    },
    Surface {
        name: "lock user name",
        path: &["window.tuna-lock", "label.user-widget-label"],
        gnome: ".unlock-dialog .user-widget.vertical .user-widget-label",
        size: Size::Em(1.818),
    },
    Surface {
        name: "lock caps lock warning",
        path: &["window.tuna-lock", "label.caps-lock-warning-label"],
        gnome: ".caps-lock-warning-label",
        size: Size::Em(0.818),
    },
    Surface {
        name: "run dialog title",
        path: &[
            "window.tuna-end-session.tuna-run-dialog",
            "box.modal-dialog.run-dialog",
            "label.message-dialog-title",
        ],
        gnome: ".message-dialog-content .message-dialog-title",
        size: Size::Em(1.364),
    },
    Surface {
        name: "run dialog entry",
        path: &[
            "window.tuna-end-session.tuna-run-dialog",
            "box.modal-dialog.run-dialog",
            "entry.run-dialog-entry",
        ],
        gnome: ".run-dialog .run-dialog-entry (stage)",
        size: Size::Em(1.0),
    },
    Surface {
        name: "run dialog description",
        path: &[
            "window.tuna-end-session.tuna-run-dialog",
            "box.modal-dialog.run-dialog",
            "label.run-dialog-description",
        ],
        gnome: ".run-dialog .run-dialog-description",
        size: Size::Em(0.818),
    },
    Surface {
        name: "end session list description",
        path: &[
            "window.tuna-end-session",
            "box.modal-dialog",
            "label.dialog-list-item-description",
        ],
        gnome: ".dialog-list ... .dialog-list-item-description",
        size: Size::Em(0.818),
    },
    Surface {
        name: "polkit user",
        path: &["window.tuna-polkit", "label.polkit-dialog-user-label"],
        gnome: ".polkit-dialog-user-layout .polkit-dialog-user-label",
        size: Size::Em(1.182),
    },
    Surface {
        name: "polkit info",
        path: &["window.tuna-polkit", "label.prompt-dialog-info-label"],
        gnome: ".prompt-dialog .prompt-dialog-info-label",
        size: Size::Em(0.818),
    },
    Surface {
        name: "keyring caps lock warning",
        path: &[
            "window.tuna-keyring-prompt",
            "label.caps-lock-warning-label",
        ],
        gnome: ".caps-lock-warning-label",
        size: Size::Em(0.818),
    },
    Surface {
        name: "folder name",
        path: &["window.tuna-folder-dialog", "label.folder-name-label"],
        gnome: ".app-folder-dialog .folder-name-container .folder-name-label",
        size: Size::Em(1.818),
    },
    Surface {
        name: "screenshot type label",
        path: &[
            "window.tuna-screenshot-ui",
            "button.screenshot-ui-type-button",
            "label.screenshot-ui-type-label",
        ],
        gnome: ".screenshot-ui-type-button .icon-label-button-container",
        size: Size::Em(0.818),
    },
    Surface {
        name: "input source symbol",
        path: &["window.tuna-switcher", "label.input-source-switcher-symbol"],
        gnome: ".input-source-switcher-symbol",
        size: Size::Pt(34.0),
    },
    Surface {
        name: "on-screen keyboard key",
        path: &["window.tuna-osk", "box#keyboard", "button.keyboard-key"],
        gnome: ".keyboard-key",
        size: Size::Em(1.455),
    },
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn xft_dpi_is_mutters_font_dpi() {
        assert_eq!(xft_dpi(1.0), 98_304);
        assert_eq!(xft_dpi(1.25), 122_880);
        assert_eq!(xft_dpi(0.0), 98_304);
        assert_eq!(xft_dpi(f64::NAN), 98_304);
    }

    #[test]
    fn gnome51_sizes_resolve_like_st() {
        // The default 11pt font at 96 dpi: 14.67px, a 9pt caption 12px.
        assert!((Size::Em(1.0).px(11.0, 1.0) - 14.667).abs() < 0.01);
        assert!((Size::Em(0.818).px(11.0, 1.0) - 12.0).abs() < 0.01);
        assert!((Size::Em(6.546).px(11.0, 1.0) - 96.0).abs() < 0.05);
        assert!((Size::Pt(34.0).px(13.0, 1.25) - 56.667).abs() < 0.01);
    }

    /// Every surface cites its gnome-shell selector and a size within
    /// what St draws text at (8px to 96px at the default font).
    #[test]
    fn gnome51_table_cites_selectors_and_sane_sizes() {
        for surface in GNOME51 {
            assert!(!surface.gnome.trim().is_empty(), "{}", surface.name);
            let px = surface.size.px(11.0, 1.0);
            assert!((8.0..=96.5).contains(&px), "{}: {px}px", surface.name);
        }
    }

    /// Every class a surface path names is one the stylesheet styles or
    /// the shell sets, so the table cannot drift from the real widgets.
    #[test]
    fn gnome51_table_names_real_shell_classes() {
        let css = [include_str!("style.css"), tuna_osk::STYLE].concat();
        let mut names = std::collections::HashSet::new();
        for surface in GNOME51 {
            assert!(names.insert(surface.name), "duplicate {}", surface.name);
            for spec in surface.path {
                for class in spec.split(['.', '#']).skip(1) {
                    assert!(
                        css.contains(&format!(".{class}")) || css.contains(&format!("#{class}")),
                        "{}: .{class} is not in the shell stylesheet",
                        surface.name
                    );
                }
            }
        }
        assert!(GNOME51.len() >= 30);
    }

    #[test]
    fn user_font_replaces_every_base_declaration() {
        let css = shell_css("Cantarell Bold 13");
        assert!(
            !css.contains(FAMILY_DECL),
            "a stylesheet kept a hard-coded family"
        );
        assert!(
            !css.contains(SIZE_DECL),
            "a stylesheet kept a hard-coded 11pt"
        );
        assert!(css.contains("font-family: \"Cantarell\", sans-serif; font-weight: 700;"));
        assert!(css.contains("font-size: 13pt;"));
        let px = shell_css("Monospace 20px");
        assert!(px.contains("font-size: 20px;"));
    }

    /// Nothing but the base rules and GNOME's own absolute 34pt may size
    /// text absolutely: a fixed size would ignore the user's font.
    #[test]
    fn text_sizes_are_relative_to_the_interface_font() {
        let css = [include_str!("style.css"), tuna_osk::STYLE].concat();
        for line in css.lines() {
            let line = line.trim();
            let Some(value) = line.strip_prefix("font-size:") else {
                continue;
            };
            let value = value.trim().trim_end_matches(';');
            assert!(
                value == "11pt" || value == "34pt" || value.ends_with("em") || value.ends_with('%'),
                "absolute shell text size {value:?}: use GNOME 51's em"
            );
        }
    }
}
