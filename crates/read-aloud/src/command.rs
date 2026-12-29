#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    SpeakSelection,
    ReadWindow,
    TogglePause,
    Stop,
    Faster,
    Slower,
    SkipSentence,
}

impl Command {
    pub const ALL: [Command; 7] = [
        Command::SpeakSelection,
        Command::ReadWindow,
        Command::TogglePause,
        Command::Stop,
        Command::Faster,
        Command::Slower,
        Command::SkipSentence,
    ];

    pub fn name(self) -> &'static str {
        match self {
            Command::SpeakSelection => "speak-selection",
            Command::ReadWindow => "read-window",
            Command::TogglePause => "toggle-pause",
            Command::Stop => "stop",
            Command::Faster => "faster",
            Command::Slower => "slower",
            Command::SkipSentence => "skip-sentence",
        }
    }

    pub fn parse(name: &str) -> Option<Command> {
        Command::ALL.into_iter().find(|c| c.name() == name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_command_round_trips_through_its_name() {
        for command in Command::ALL {
            assert_eq!(Command::parse(command.name()), Some(command));
        }
        assert_eq!(Command::parse("rm-rf"), None);
    }
}
