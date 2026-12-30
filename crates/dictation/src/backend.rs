//! Which recogniser a dictation uses: the built-in one ([`crate::local`])
//! or a transcription server. Settled before anything is recorded.

use crate::config::Config;
use crate::endpoint::{self, Endpoint};
use crate::local::{self, Language, Missing, ModelFiles};
use std::path::PathBuf;

/// The `engine` setting's values.
pub const AUTO: &str = "auto";
pub const BUILTIN: &str = "builtin";
pub const SERVER: &str = "server";

/// Where the recording goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Builtin(ModelFiles),
    Server(Endpoint),
}

/// `auto`: the server of someone who set one up (`endpoint` or `model`
/// changed), else the built-in recogniser if a model is installed, else the
/// server at the default address.
pub fn choose(config: &Config, dirs: &[PathBuf], locale: Option<&str>) -> Result<Target, String> {
    let server = || {
        endpoint::resolve(&config.endpoint, config.allow_remote)
            .map(Target::Server)
            .map_err(|refusal| refusal.to_string())
    };
    let builtin = || local::find(dirs, &Language::choose(&config.language, locale));
    match config.engine.as_str() {
        SERVER => server(),
        BUILTIN => builtin()
            .map(Target::Builtin)
            .map_err(|missing| missing.to_string()),
        _ if config.server_set => server(),
        _ => match builtin() {
            Ok(files) => Ok(Target::Builtin(files)),
            Err(Missing::Model) => server(),
            Err(missing) => Err(missing.to_string()),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn installed() -> (tempfile::TempDir, [PathBuf; 1]) {
        let root = tempfile::tempdir().unwrap();
        let dir = root.path().join(local::MODEL_DIR);
        std::fs::create_dir_all(&dir).unwrap();
        std::fs::write(dir.join(local::VAD_FILE), b"x").unwrap();
        std::fs::write(dir.join(local::DEFAULT_MODEL_FILE), b"x").unwrap();
        let dirs = [root.path().to_owned()];
        (root, dirs)
    }

    fn config(engine: &str, server_set: bool) -> Config {
        Config {
            engine: engine.into(),
            server_set,
            ..Config::default()
        }
    }

    fn kind(target: Result<Target, String>) -> &'static str {
        match target {
            Ok(Target::Builtin(_)) => BUILTIN,
            Ok(Target::Server(_)) => SERVER,
            Err(_) => "error",
        }
    }

    #[test]
    fn auto_prefers_a_server_the_person_set_up_then_the_built_in_model() {
        let (_root, dirs) = installed();
        let en = Some("en_US.UTF-8");
        assert_eq!(kind(choose(&config(AUTO, false), &dirs, en)), BUILTIN);
        assert_eq!(kind(choose(&config(AUTO, true), &dirs, en)), SERVER);
        assert_eq!(kind(choose(&config(AUTO, false), &[], en)), SERVER);
    }

    #[test]
    fn an_engine_named_is_the_engine_used() {
        let (_root, dirs) = installed();
        let en = Some("en_US.UTF-8");
        assert_eq!(kind(choose(&config(SERVER, false), &dirs, en)), SERVER);
        assert_eq!(kind(choose(&config(BUILTIN, true), &dirs, en)), BUILTIN);
        let missing = choose(&config(BUILTIN, false), &[], en).unwrap_err();
        assert!(missing.contains("no speech model"), "{missing}");
    }

    #[test]
    fn a_language_no_model_has_is_said_not_sent_elsewhere() {
        let (_root, dirs) = installed();
        let error = choose(&config(AUTO, false), &dirs, Some("de_DE.UTF-8")).unwrap_err();
        assert!(error.contains("'de'"), "{error}");
    }

    #[test]
    fn the_built_in_recogniser_ignores_the_endpoint() {
        let (_root, dirs) = installed();
        let remote = Config {
            endpoint: "http://speech.example/v1".into(),
            ..config(BUILTIN, true)
        };
        assert_eq!(kind(choose(&remote, &dirs, Some("en_US"))), BUILTIN);
        let refused = Config {
            engine: SERVER.into(),
            ..remote
        };
        assert!(choose(&refused, &dirs, None)
            .unwrap_err()
            .contains("off this computer"));
    }
}
