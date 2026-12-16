//! The command line: `watch` and `toggle screen-reader`, and nothing else until it is built.

/// The exit code of a command line this program refuses.
pub const USAGE: u8 = 2;

const SYNOPSIS: &str = "usage: athanor-a11y watch | athanor-a11y toggle screen-reader";

/// What the command line asks for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Command {
    /// Start and stop Orca as the key says, for as long as the session lasts.
    Watch,
    /// Flip the screen reader's key and exit, unless it would stop Orca while Orca starts.
    ToggleScreenReader,
}

/// The command `args` (without the program's name) asks for, or why it is refused.
pub fn parse(args: &[String]) -> Result<Command, String> {
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    match words.as_slice() {
        ["watch"] => Ok(Command::Watch),
        ["watch", ..] => Err(format!("watch takes no argument; {SYNOPSIS}")),
        ["toggle", "screen-reader"] => Ok(Command::ToggleScreenReader),
        ["toggle", ..] => Err(format!(
            "toggle takes one argument, screen-reader; {SYNOPSIS}"
        )),
        // The reader gate (AX5) and the greeter's settings (AX13) are not built: refused, never
        // a stand-in that would pass traffic or settings through.
        [name @ ("gate" | "apply-greeter"), ..] => Err(format!(
            "{name} is not built yet (doc_accessibility.md, AX18); {SYNOPSIS}"
        )),
        [other, ..] => Err(format!("unknown subcommand {other:?}; {SYNOPSIS}")),
        [] => Err(SYNOPSIS.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(words: &[&str]) -> Vec<String> {
        words.iter().map(|w| w.to_string()).collect()
    }

    #[test]
    fn accepts_watch_and_toggle_of_the_screen_reader() {
        assert_eq!(parse(&args(&["watch"])), Ok(Command::Watch));
        assert_eq!(
            parse(&args(&["toggle", "screen-reader"])),
            Ok(Command::ToggleScreenReader)
        );
    }

    #[test]
    fn refuses_an_unknown_subcommand() {
        for words in [&[][..], &["frobnicate"], &["WATCH"], &["watch", "now"]] {
            let refused = parse(&args(words)).expect_err("refused");
            assert!(refused.contains(SYNOPSIS), "{words:?}: {refused}");
        }
    }

    #[test]
    fn refuses_toggle_of_anything_but_screen_reader() {
        for words in [
            &["toggle"][..],
            &["toggle", "magnifier"],
            &["toggle", ""],
            &["toggle", "screen-reader", "screen-reader"],
        ] {
            let refused = parse(&args(words)).expect_err("refused");
            assert!(refused.starts_with("toggle takes"), "{words:?}: {refused}");
        }
    }

    #[test]
    fn refuses_gate_and_apply_greeter_until_built() {
        for words in [
            &["gate"][..],
            &["apply-greeter"],
            &["gate", "--readers", "x"],
        ] {
            let refused = parse(&args(words)).expect_err("refused");
            assert!(refused.contains("is not built yet"), "{words:?}: {refused}");
        }
    }
}
