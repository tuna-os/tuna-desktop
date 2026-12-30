//! The built-in recogniser: tinyasr (<https://github.com/dkaraush/tinyasr>)
//! runs a small speech model inside the engine, so dictation works with no
//! server and no network. docs/dictation.md.
//!
//! The library carries no model. The packages install one (and Silero VAD)
//! in `tuna-dictation/models` under a data directory;
//! `scripts/tuna-dictation-model` fetches them.

use std::path::{Path, PathBuf};

/// Below each data directory.
pub const MODEL_DIR: &str = "tuna-dictation/models";
/// The voice activity detector every recogniser model needs beside it.
pub const VAD_FILE: &str = "silero_vad.onnx";
/// The model the packages install: English, Spanish, Italian, Portuguese.
pub const DEFAULT_MODEL_FILE: &str = "en-es-it-pt.tzf";

/// What to recognise in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Language {
    /// The person set it: a model must have it.
    Set(String),
    /// From the session's locale: a model must have it, so that speech in
    /// one language is never typed as words of another.
    Locale(String),
    /// Let the model pick among its own.
    Any,
}

impl Language {
    /// The `language` setting, else the locale (`de_DE.UTF-8` is `de`).
    /// The setting `auto` lets the model pick.
    pub fn choose(setting: &str, locale: Option<&str>) -> Self {
        let setting = setting.trim();
        if setting.eq_ignore_ascii_case("auto") {
            return Language::Any;
        }
        if let Some(code) = primary(setting) {
            return Language::Set(code);
        }
        match locale.and_then(primary) {
            Some(code) => Language::Locale(code),
            None => Language::Any,
        }
    }

    fn code(&self) -> Option<&str> {
        match self {
            Language::Set(code) | Language::Locale(code) => Some(code),
            Language::Any => None,
        }
    }
}

/// The language part of a tag or locale name; `None` for none (`C`,
/// `POSIX`, empty). Norwegian Bokmål and Nynorsk are `no` in model names.
fn primary(tag: &str) -> Option<String> {
    let code = tag
        .split(['_', '-', '.', '@'])
        .next()
        .unwrap_or_default()
        .to_ascii_lowercase();
    match code.as_str() {
        "" | "c" | "posix" => None,
        "nb" | "nn" => Some("no".into()),
        _ => Some(code),
    }
}

/// The locale messages are in, as GNU gettext reads it.
pub fn session_locale() -> Option<String> {
    ["LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
}

/// The data directories, the person's own first.
pub fn data_dirs() -> Vec<PathBuf> {
    std::iter::once(gio::glib::user_data_dir())
        .chain(gio::glib::system_data_dirs())
        .collect()
}

/// The model files to load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ModelFiles {
    pub asr: PathBuf,
    pub vad: PathBuf,
    /// Empty: the model picks.
    pub language: Option<String>,
}

/// Why there is nothing to load.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Missing {
    /// No recogniser model (or no VAD) is installed.
    Model,
    /// Models are installed, but none has this language.
    Language(String),
}

impl std::fmt::Display for Missing {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Missing::Model => write!(f, "no speech model is installed in {MODEL_DIR}"),
            Missing::Language(code) => write!(
                f,
                "no installed speech model has the language '{code}' (set org.tuna.dictation language)"
            ),
        }
    }
}

/// The recogniser models in `dirs`, in order: in each directory the
/// packaged one first, then by name.
fn models(dirs: &[PathBuf]) -> Vec<PathBuf> {
    dirs.iter()
        .flat_map(|dir| {
            let mut found: Vec<PathBuf> = std::fs::read_dir(dir.join(MODEL_DIR))
                .into_iter()
                .flatten()
                .filter_map(|entry| Some(entry.ok()?.path()))
                .filter(|path| path.extension().is_some_and(|e| e == "tzf") && path.is_file())
                .collect();
            found.sort_by_key(|path| {
                (
                    path.file_name() != Some(DEFAULT_MODEL_FILE.as_ref()),
                    path.clone(),
                )
            });
            found
        })
        .collect()
}

/// A model's languages are in its file name: `en-es-it-pt.tzf`.
fn named_for(model: &Path, code: &str) -> bool {
    model
        .file_stem()
        .and_then(|stem| stem.to_str())
        .is_some_and(|stem| stem.split('-').any(|part| part == code))
}

/// The model for `language` from the data directories.
pub fn find(dirs: &[PathBuf], language: &Language) -> Result<ModelFiles, Missing> {
    let vad = dirs
        .iter()
        .map(|dir| dir.join(MODEL_DIR).join(VAD_FILE))
        .find(|path| path.is_file())
        .ok_or(Missing::Model)?;
    let models = models(dirs);
    let asr = match language.code() {
        None => models.first().ok_or(Missing::Model)?,
        Some(code) => models
            .iter()
            .find(|model| named_for(model, code))
            .ok_or_else(|| {
                if models.is_empty() {
                    Missing::Model
                } else {
                    Missing::Language(code.to_owned())
                }
            })?,
    };
    Ok(ModelFiles {
        asr: asr.clone(),
        vad,
        language: language.code().map(str::to_owned),
    })
}

/// The samples of a 16 kHz mono s16 WAV file, as `pw-record` writes it,
/// scaled to [-1, 1]. A data chunk cut short (or whose length was never
/// filled in) gives what is there.
pub fn samples(wav: &[u8]) -> Result<Vec<f32>, &'static str> {
    const BAD: &str = "the recording is not a 16 kHz mono 16-bit WAV file";
    if wav.len() < 12 || &wav[..4] != b"RIFF" || &wav[8..12] != b"WAVE" {
        return Err(BAD);
    }
    let mut at = 12;
    let mut format_ok = false;
    while let Some(header) = wav.get(at..at + 8) {
        let size = u32::from_le_bytes([header[4], header[5], header[6], header[7]]) as usize;
        let rest = &wav[at + 8..];
        match &header[..4] {
            b"fmt " => {
                let fmt = rest.get(..16).ok_or(BAD)?;
                let half = |i: usize| u16::from_le_bytes([fmt[i], fmt[i + 1]]);
                let rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
                // PCM, or WAVE_FORMAT_EXTENSIBLE around it.
                format_ok = matches!(half(0), 1 | 0xfffe)
                    && half(2) == 1
                    && rate == tinyasr::SAMPLE_RATE
                    && half(14) == 16;
                if !format_ok {
                    return Err(BAD);
                }
            }
            b"data" if format_ok => {
                let data = if size == 0 || size > rest.len() {
                    rest
                } else {
                    &rest[..size]
                };
                return Ok(data
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&s| f32::from(i16::from_le_bytes(s)) / 32768.0)
                    .collect());
            }
            _ => {}
        }
        // Chunks are padded to an even length.
        at = at.saturating_add(8 + size + (size & 1));
    }
    Err(BAD)
}

/// Words as text: a space between them unless the next one joins (Chinese
/// characters, Khmer syllables).
fn text<'a>(words: impl Iterator<Item = (&'a str, bool)>) -> String {
    let mut out = String::new();
    for (word, join) in words {
        if !out.is_empty() && !join {
            out.push(' ');
        }
        out.push_str(word);
    }
    out
}

/// Threads for one recognition: more than four gains little.
fn threads() -> usize {
    std::thread::available_parallelism().map_or(1, |n| n.get().min(4))
}

/// Recognise a recording. Blocking: call it off the main loop. The model is
/// loaded for each recording (about 0.2 s), so an idle engine holds none.
pub fn transcribe(files: &ModelFiles, wav: &[u8]) -> Result<String, String> {
    let pcm = samples(wav)?;
    let read = |path: &Path| {
        std::fs::read(path).map_err(|e| format!("could not read {}: {e}", path.display()))
    };
    let (asr, vad) = (read(&files.asr)?, read(&files.vad)?);
    let mut models = tinyasr::Models::load(tinyasr::Files {
        asr: &asr,
        vad: &vad,
    })
    .map_err(|e| format!("could not load {}: {e}", files.asr.display()))?;
    drop(asr);
    models.set_threads(threads());
    // No language, or one the model names differently: it picks its own.
    let language: Vec<&str> = files.language.as_deref().into_iter().collect();
    let words: Vec<tinyasr::Word> =
        tinyasr::Transcription::new(&models, &pcm, &language, tinyasr::DEFAULT_BEAM)
            .flatten()
            .collect();
    Ok(text(words.iter().map(|w| (w.text.as_str(), w.join))))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn wav(rate: u32, channels: u16, data: &[u8], size: u32, extra: &[u8]) -> Vec<u8> {
        let mut out = b"RIFF\0\0\0\0WAVE".to_vec();
        out.extend_from_slice(extra);
        out.extend_from_slice(b"fmt \x10\0\0\0\x01\0");
        out.extend_from_slice(&channels.to_le_bytes());
        out.extend_from_slice(&rate.to_le_bytes());
        out.extend_from_slice(&(rate * 2).to_le_bytes());
        out.extend_from_slice(b"\x02\0\x10\0data");
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(data);
        out
    }

    #[test]
    fn the_wav_samples_are_read_past_other_chunks() {
        // An odd-length chunk before fmt, padded.
        let file = wav(16000, 1, &[0, 0x40, 0, 0xc0], 4, b"LIST\x03\0\0\0abc\0");
        assert_eq!(samples(&file).unwrap(), [0.5, -0.5]);
    }

    #[test]
    fn a_data_length_never_filled_in_gives_what_is_there() {
        for size in [0, 1000] {
            let file = wav(16000, 1, &[0, 0x40, 7], size, b"");
            assert_eq!(samples(&file).unwrap(), [0.5], "{size}");
        }
    }

    #[test]
    fn other_audio_is_refused() {
        assert!(samples(&wav(44100, 1, &[0, 0], 2, b"")).is_err());
        assert!(samples(&wav(16000, 2, &[0, 0], 2, b"")).is_err());
        assert!(samples(b"RIFF").is_err());
        assert!(samples(b"not a wav file at all").is_err());
        assert!(samples(b"RIFF\0\0\0\0WAVEfmt \xff\xff\xff\xff").is_err());
    }

    #[test]
    fn the_setting_wins_then_the_locale() {
        use Language::*;
        let choose = Language::choose;
        assert_eq!(choose("de", Some("en_US.UTF-8")), Set("de".into()));
        assert_eq!(choose("", Some("de_DE.UTF-8")), Locale("de".into()));
        assert_eq!(choose(" ", Some("pt_BR")), Locale("pt".into()));
        assert_eq!(choose("", Some("nb_NO.UTF-8")), Locale("no".into()));
        assert_eq!(choose("auto", Some("de_DE")), Any);
        for locale in [None, Some("C"), Some("C.UTF-8"), Some("POSIX"), Some("")] {
            assert_eq!(choose("", locale), Any, "{locale:?}");
        }
    }

    fn install(root: &Path, names: &[&str]) {
        let dir = root.join(MODEL_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        for name in names {
            std::fs::write(dir.join(name), b"x").unwrap();
        }
    }

    #[test]
    fn the_model_is_the_one_named_for_the_language() {
        let (user, system) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
        install(
            system.path(),
            &[VAD_FILE, "en-ru-uk.tzf", DEFAULT_MODEL_FILE],
        );
        install(user.path(), &["fr-de.tzf", "notes.txt"]);
        let dirs = [user.path().to_owned(), system.path().to_owned()];
        let model = |language| {
            find(&dirs, &language).map(|m| {
                (
                    m.asr.file_name().unwrap().to_str().unwrap().to_owned(),
                    m.language,
                )
            })
        };
        let set = |code: &str| Language::Set(code.into());
        // The packaged model wins over another that has the language.
        assert_eq!(
            model(set("en")),
            Ok((DEFAULT_MODEL_FILE.into(), Some("en".into())))
        );
        assert_eq!(
            model(set("uk")),
            Ok(("en-ru-uk.tzf".into(), Some("uk".into())))
        );
        assert_eq!(
            model(set("de")),
            Ok(("fr-de.tzf".into(), Some("de".into())))
        );
        assert_eq!(model(set("ja")), Err(Missing::Language("ja".into())));
        // Nothing asked: the person's own directory comes first.
        assert_eq!(model(Language::Any), Ok(("fr-de.tzf".into(), None)));
    }

    #[test]
    fn nothing_installed_is_missing_a_model_not_a_language() {
        let root = tempfile::tempdir().unwrap();
        let dirs = [root.path().to_owned()];
        let en = Language::Locale("en".into());
        assert_eq!(find(&dirs, &en), Err(Missing::Model));
        // A model without the VAD, and the VAD without a model.
        install(root.path(), &[DEFAULT_MODEL_FILE]);
        assert_eq!(find(&dirs, &en), Err(Missing::Model));
        std::fs::remove_file(root.path().join(MODEL_DIR).join(DEFAULT_MODEL_FILE)).unwrap();
        install(root.path(), &[VAD_FILE]);
        assert_eq!(find(&dirs, &en), Err(Missing::Model));
    }

    #[test]
    fn words_are_spaced_unless_they_join() {
        let words = [
            ("Hello,", false),
            ("world", false),
            ("中", false),
            ("文", true),
        ];
        assert_eq!(text(words.into_iter()), "Hello, world 中文");
    }

    #[test]
    fn a_broken_model_is_an_error_not_a_crash() {
        let root = tempfile::tempdir().unwrap();
        install(root.path(), &[VAD_FILE, DEFAULT_MODEL_FILE]);
        let files = find(&[root.path().to_owned()], &Language::Any).unwrap();
        let file = wav(16000, 1, &[0, 0], 2, b"");
        let error = transcribe(&files, &file).unwrap_err();
        assert!(error.starts_with("could not load "), "{error}");
    }
}
