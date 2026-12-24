//! The `cosmic-osd` client name (doc_osd.md OD3, OD19): started under that name, the program
//! is a one-shot client of `os.athanor.Osd1` that accepts two subcommands of cosmic-osd and
//! refuses every other argument, cosmic-osd 1.11's `enter-bios` among them. It refuses
//! `confirm-headphones` too: from step 8 of the session-daemons construction athanor-sessiond
//! calls `ConfirmHeadset` itself (OD19; maintainer decision, 2026-12-04). The package
//! installs the name as a link to the program from the retirement step (OD17 step 5).

/// The call a command line makes.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Call {
    /// `identify-displays`.
    IdentifyOutputs,
    /// `dismiss-display-identifiers`.
    DismissOutputIdentifiers,
}

impl Call {
    /// The method of `os.athanor.Osd1` it calls.
    pub fn method(self) -> &'static str {
        match self {
            Call::IdentifyOutputs => "IdentifyOutputs",
            Call::DismissOutputIdentifiers => "DismissOutputIdentifiers",
        }
    }
}

/// The name the program answers as a client.
pub const NAME: &str = "cosmic-osd";

/// Parses the arguments after the program's name; the error is the line for standard error.
pub fn parse<I, S>(args: I) -> Result<Call, String>
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let args: Vec<S> = args.into_iter().collect();
    let words: Vec<&str> = args.iter().map(AsRef::as_ref).collect();
    match words.as_slice() {
        ["identify-displays"] => Ok(Call::IdentifyOutputs),
        ["dismiss-display-identifiers"] => Ok(Call::DismissOutputIdentifiers),
        // `confirm-headphones` among them: athanor-sessiond calls `ConfirmHeadset` itself (OD19).
        _ => Err(format!(
            "{NAME}: only identify-displays and dismiss-display-identifiers are accepted"
        )),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_two_subcommands_parse_and_anything_else_is_refused() {
        assert_eq!(parse(["identify-displays"]), Ok(Call::IdentifyOutputs));
        assert_eq!(
            parse(["dismiss-display-identifiers"]),
            Ok(Call::DismissOutputIdentifiers)
        );
        for refused in [
            &[][..],
            &["enter-bios"],
            // cosmic-osd's display toggle, which this program does not serve (OD14).
            &["display"],
            &["confirm-headphones", "--device", "42"],
            &["identify-displays", "extra"],
            &["--help"],
        ] {
            assert!(parse(refused.iter().copied()).is_err(), "{refused:?}");
        }
    }
}
