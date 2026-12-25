//! Runa's own texts in the user's language. They are GNOME Shell's words where it has them, so its
//! translations say them, as in the GTK shell ([`i18n`]).

use std::collections::BTreeMap;
use std::ffi::CStr;
use std::sync::Mutex;

use crate::i18n::{dntr, dtr};

pub use crate::i18n::tr;

const DOMAIN: &str = "gnome-shell";

/// Takes the user's language. Before any other thread starts.
pub fn start() {
    // SAFETY: nothing else runs yet that could read the locale.
    unsafe { libc::setlocale(libc::LC_ALL, c"".as_ptr()) };
}

/// The text of GNOME's `msgid` in the user's language. Where there is none, or it is English, it is
/// `ours`: the GTK shell's words, which differ a little.
pub fn tr_or(msgid: &str, ours: &str) -> String {
    let text = tr(msgid);
    if text == msgid { ours.into() } else { text }
}

/// A text that comes from [`tr`] where it is used: it marks it, as gettext's `N_()` does.
pub const fn later(msgid: &'static str) -> &'static str {
    msgid
}

/// [`tr`], [`ptr`] and [`tr_or`] for as long as the program runs. A text is kept once only.
pub fn trs(msgid: &'static str) -> &'static str {
    kept(("", msgid, msgid))
}

pub fn ptrs(context: &'static str, msgid: &'static str) -> &'static str {
    kept((context, msgid, msgid))
}

pub fn trs_or(msgid: &'static str, ours: &'static str) -> &'static str {
    kept(("", msgid, ours))
}

/// A context, GNOME's text and Runa's.
type Words = (&'static str, &'static str, &'static str);

fn kept(words: Words) -> &'static str {
    static KEPT: Mutex<BTreeMap<Words, &str>> = Mutex::new(BTreeMap::new());
    let mut kept = KEPT.lock().unwrap_or_else(|e| e.into_inner());
    kept.entry(words).or_insert_with(|| match words {
        ("", msgid, ours) => tr_or(msgid, ours).leak(),
        (context, msgid, _) => ptr(context, msgid).leak(),
    })
}

/// GNOME's `format` with `parts` where its `%s` are. The parts may have a `%s` of their own.
pub fn fill(format: &str, parts: &[&str]) -> String {
    let format = tr(format);
    let mut parts = parts.iter();
    let mut pieces = format.split("%s");
    let mut text = pieces.next().unwrap_or_default().to_owned();
    for piece in pieces {
        text.push_str(parts.next().unwrap_or(&""));
        text.push_str(piece);
    }
    text
}

/// A text with a number `n` in it, which stands where `%d` is.
pub fn ntr(one: &str, many: &str, n: u64) -> String {
    let text = dntr(DOMAIN, one, many, n.try_into().unwrap_or(u32::MAX));
    text.replacen("%d", &n.to_string(), 1)
}

/// A text that means different things in different places, such as the letter of a weekday.
pub fn ptr(context: &str, text: &str) -> String {
    glib::dpgettext2(Some(DOMAIN), context, text).into()
}

/// The format of a date or time in the language that dates are in, which may be another than that
/// of the texts (GNOME Shell's `util_translate_time_string`). It may have a context before it, as in
/// [`HEADING`].
pub fn dated(domain: &str, format: &str) -> String {
    let text = in_time_language(domain, format);
    match text.rsplit_once(CONTEXT) {
        // It isn't translated.
        Some((_, format)) => format.to_owned(),
        None => text,
    }
}

/// What gettext puts between a context and its text.
const CONTEXT: char = '\u{4}';
/// Days in the calendar's headings.
pub const HEADING: [&str; 2] = [
    "calendar heading\u{4}%B %-d",
    "calendar heading\u{4}%B %-d %Y",
];

fn in_time_language(domain: &str, format: &str) -> String {
    // SAFETY: the names are C strings, and what is switched to is switched back and freed.
    unsafe {
        let name = libc::setlocale(libc::LC_TIME, std::ptr::null());
        if name.is_null() {
            return dtr(domain, format);
        }
        let name = CStr::from_ptr(name).to_owned();
        let current = libc::uselocale(std::ptr::null_mut());
        let base = libc::duplocale(current);
        if base.is_null() {
            return dtr(domain, format);
        }
        let locale = libc::newlocale(libc::LC_MESSAGES_MASK, name.as_ptr(), base);
        if locale.is_null() {
            libc::freelocale(base);
            return dtr(domain, format);
        }
        libc::uselocale(locale);
        let text = dtr(domain, format);
        libc::uselocale(current);
        libc::freelocale(locale);
        text
    }
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::path::Path;

    use super::*;
    use crate::audio_selection_service::Device;
    use crate::kbd_backlight::LEVELS;
    use crate::{
        end_session, input_aid_rules, kbd_backlight, logic, monitor_switch_rules,
        remote_access_rules, rfkill, screen_time, user_switch,
    };
    use tuna_shell_control::KeyboardAid;

    /// What GNOME Shell 51 has translations of: a text, its plural and its context.
    const MSGIDS: &str = include_str!("../data/gnome-shell-msgids.tsv");
    /// The files whose texts stay in English until their security review.
    const REVIEWED: [&str; 6] = [
        "lock.rs",
        "auth.rs",
        "prompt.rs",
        "prompts.rs",
        "guard.rs",
        "secret.rs",
    ];

    type Msgid = (String, String, String);

    fn msgid(text: &str, plural: &str, context: &str) -> Msgid {
        (text.into(), plural.into(), context.into())
    }

    fn msgids() -> BTreeSet<Msgid> {
        let read = |line: &str| {
            let mut parts = line.split('\t').map(|part| part.replace("\\n", "\n"));
            let mut next = || parts.next().unwrap_or_default();
            (next(), next(), next())
        };
        MSGIDS.lines().map(read).collect()
    }

    /// The Rust files of Runa, without their tests.
    fn sources() -> Vec<(String, String)> {
        let folder = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let files = std::fs::read_dir(folder)
            .unwrap()
            .map(|f| f.unwrap().path());
        files
            .filter_map(|path| {
                let name = path.file_name()?.to_str()?.to_owned();
                let ours = name.ends_with(".rs") && !name.contains("tests") && name != "words.rs";
                ours.then_some(())?;
                let text = std::fs::read_to_string(&path).unwrap();
                let code = text.split("#[cfg(test)]\n").collect::<Vec<_>>();
                let tests = |part: &&&str| {
                    !["mod tests", "pub mod tests"]
                        .iter()
                        .any(|m| part.starts_with(m))
                };
                let code: String = code.iter().take_while(tests).copied().collect();
                let code = code.lines().filter(|l| !l.trim_start().starts_with("//"));
                Some((name, code.collect::<Vec<_>>().join("\n")))
            })
            .collect()
    }

    /// The texts right after `call`: as many as follow each other with commas between.
    fn texts_after(code: &str, call: &str) -> Vec<Vec<String>> {
        let starts = code.match_indices(call).filter(|(at, _)| {
            let before = code[..*at].chars().next_back();
            !before.is_some_and(|c| c.is_alphanumeric() || c == '_')
        });
        starts
            .map(|(at, _)| {
                let mut rest = code[at + call.len()..].trim_start();
                let mut texts = Vec::new();
                while let Some(open) = rest.strip_prefix('"') {
                    let end = open.find('"').unwrap();
                    texts.push(open[..end].to_owned());
                    rest = open[end + 1..].trim_start();
                    rest = rest.strip_prefix(',').unwrap_or("").trim_start();
                }
                texts
            })
            .collect()
    }

    #[test]
    fn every_text_is_one_of_gnomes() {
        let known = msgids();
        let mut used = BTreeSet::new();
        for (file, code) in sources() {
            let one = ["tr(", "trs(", "later(", "tr_or(", "trs_or(", "fill("];
            let one = one.iter().flat_map(|call| texts_after(&code, call));
            let one = one.filter_map(|t| Some(msgid(t.first()?, "", "")));
            let counted = ["ntr(", "spans("].iter();
            let counted = counted.flat_map(|call| texts_after(&code, call));
            let counted = counted
                .filter(|t| t.len() == 2)
                .map(|t| msgid(&t[0], &t[1], ""));
            let placed = ["ptr(", "ptrs("].iter().flat_map(|c| texts_after(&code, c));
            let placed = placed
                .filter(|t| t.len() == 2)
                .map(|t| msgid(&t[1], "", &t[0]));
            for id in one.chain(counted).chain(placed) {
                assert!(known.contains(&id), "{file}: GNOME doesn't say {id:?}");
                used.insert(id);
            }
        }
        assert!(used.len() > 120, "only {} texts were found", used.len());
    }

    /// The other way round: whoever writes one of GNOME's texts has it translated.
    #[test]
    fn no_text_of_gnomes_is_left_in_english() {
        // Names of others, not texts, and words that are the start of something GNOME doesn't say.
        const NAMES: [(&str, &str); 8] = [
            ("services.rs", "Connect"),
            ("services.rs", "Disconnect"),
            ("a11y.rs", "High Contrast"),
            ("a11y.rs", "Screen Reader"),
            ("capture.rs", "Screenshots"),
            ("extras.rs", "Brightness"),
            ("power.rs", "Suspend"),
            ("power.rs", "Close"),
        ];
        let known: BTreeSet<_> = msgids().into_iter().map(|(text, ..)| text).collect();
        let calls = [
            "tr(", "trs(", "later(", "tr_or(", "trs_or(", "ptr(", "ptrs(", "ntr(", "fill(",
            "spans(",
        ];
        for (file, code) in sources() {
            if REVIEWED.contains(&&*file) {
                continue;
            }
            for text in &known {
                // `dates.rs` has the English formats, and asks for them by variables too.
                let format = text.contains('%') && file == "dates.rs";
                if NAMES.contains(&(&*file, &**text)) || text.len() < 4 || format {
                    continue;
                }
                let written = code.matches(&format!("\"{text}\"")).count();
                let asked = calls.iter().flat_map(|call| texts_after(&code, call));
                let asked = asked.flatten().filter(|t| t == text).count();
                // A context constant stands before its text.
                let placed = code.matches(&format!("POWER_TITLE, \"{text}\"")).count();
                assert_eq!(
                    written,
                    asked + placed,
                    "{file}: \"{text}\" stays in English"
                );
            }
        }
    }

    #[test]
    fn what_the_shared_files_say_is_gnomes() {
        let known = msgids();
        let says = |text: &str| assert!(known.contains(&msgid(text, "", "")), "{text}");
        let devices = [Device::Headphones, Device::Headset, Device::Microphone];
        devices.iter().for_each(|d| says(d.label()));
        LEVELS.iter().for_each(|l| says(l.label()));
        let own = [
            kbd_backlight::TITLE,
            kbd_backlight::SLIDER_NAME,
            rfkill::TITLE,
            remote_access_rules::STOP_SHARING,
            user_switch::LABEL,
            user_switch::OTHER_USER_LABEL,
            end_session::OTHER_USERS,
            end_session::LOW_BATTERY_WARNING,
            "%s (remote)",
            "%s (console)",
            "Unnamed Folder",
            "Unknown artist",
            "Unknown title",
            "%s Pinned to Dash",
            "%s Unpinned From Dash",
        ];
        own.into_iter().for_each(says);
        for (_, label, _) in input_aid_rules::CLICK_MODES {
            says(label);
        }
        for aid in [KeyboardAid::StickyKeys, KeyboardAid::SlowKeys] {
            for on in [true, false] {
                let (title, body, keep, drop) = input_aid_rules::dialog_text(aid, on);
                [title, body, keep, drop].into_iter().for_each(says);
            }
        }
        for (one, many) in screen_time::tests::msgids() {
            let id = msgid(&one, &many, "");
            assert!(known.contains(&id), "{id:?}");
        }
        let monitors = monitor_switch_rules::items(true);
        monitors.iter().for_each(|item| says(item.label));
        for profile in ["performance", "balanced", "power-saver", "mine"] {
            let id = msgid(logic::power_mode_label(profile), "", "Power profile");
            assert!(known.contains(&id), "{id:?}");
        }
        assert!(known.contains(&msgid("Power Mode", "", "Quick settings button title")));
        for (one, many) in [("%d hour", "%d hours"), ("%d minute", "%d minutes")] {
            assert!(known.contains(&msgid(one, many, "")));
        }
    }

    #[test]
    fn formats_are_gnomes() {
        let known = msgids();
        for format in HEADING {
            let (context, format) = format.split_once(CONTEXT).unwrap();
            assert!(known.contains(&msgid(format, "", context)), "{format}");
        }
        for format in ["%OB", "%OB %Y", "%H:%M", "%l:%M %p", "%m/%d", "Week %V"] {
            assert!(known.contains(&msgid(format, "", "")), "{format}");
        }
    }

    #[test]
    fn untranslated_texts_are_english() {
        assert_eq!(tr("Clear"), "Clear");
        assert_eq!(ntr("%d hour ago", "%d hours ago", 1), "1 hour ago");
        assert_eq!(ntr("%d hour ago", "%d hours ago", 5), "5 hours ago");
        assert_eq!(ptr("grid sunday", "S"), "S");
        assert_eq!(dated("gnome-shell", "%B %-d %Y"), "%B %-d %Y");
        assert_eq!(dated("gnome-shell", HEADING[0]), "%B %-d");
        assert_eq!(tr_or("No results", "No Results"), "No Results");
        assert_eq!(ptrs("button", "Restart"), "Restart");
    }

    #[test]
    fn a_text_is_kept_once() {
        assert!(std::ptr::eq(trs("Volume"), trs("Volume")));
        assert_eq!(trs_or("Wi–Fi", "Wi-Fi"), "Wi-Fi");
        assert_eq!(trs("Wi–Fi"), "Wi–Fi");
    }

    #[test]
    fn what_is_filled_in_is_not_a_format() {
        let said = fill("%s, %s, %s", &["100%s", "Secure", "50%"]);
        assert_eq!(said, "100%s, Secure, 50%");
    }
}
