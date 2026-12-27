//! The name and the initial the lock shows for its user (doc_lock_and_prompts.md, LP6, amended
//! 2026-11-28): the first comma-separated field of the GECOS field of the user's passwd entry,
//! trimmed, or the user name when that field is empty, with its first character upper-cased
//! in place of an avatar, as the greeter draws an account
//! (`athanor-greeter-ui`'s `accounts.rs#Account`). Nothing is read from AccountsService, and no
//! account image is decoded.

use athanor_sal::is_invisible_format;

/// The most cells of the name the card shows ([`one_line`]), a first bound before the card
/// measures it (`card.rs`'s `set_fitted`).
pub const NAME_CHARS: usize = 32;

/// The name and initial of one account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    /// The name the card shows.
    pub name: String,
    /// The initial the card shows above the name.
    pub initial: String,
}

impl Account {
    /// The account of this process's user, or `None` when its passwd entry cannot be read.
    pub fn of_this_user() -> Option<Account> {
        match nix::unistd::User::from_uid(nix::unistd::getuid()) {
            Ok(Some(user)) => Some(Account::new(&user.gecos.to_string_lossy(), &user.name)),
            Ok(None) => {
                eprintln!("<4>athanor-lock: no passwd entry for this user; no name is shown");
                None
            }
            Err(error) => {
                eprintln!("<4>athanor-lock: cannot read this user's passwd entry: {error}");
                None
            }
        }
    }

    /// The account whose GECOS field is `gecos` and whose user name is `user`.
    pub fn new(gecos: &str, user: &str) -> Account {
        // GECOS is written by administrators and directories: shown on a trusted surface, it
        // keeps no control or bidirectional character and no more than one line's width.
        let full = one_line(gecos.split(',').next().unwrap_or_default(), NAME_CHARS);
        let name = if full.is_empty() {
            one_line(user, NAME_CHARS)
        } else {
            full
        };
        let initial = name
            .chars()
            .next()
            .map(|first| first.to_uppercase().collect())
            .unwrap_or_default();
        Account { name, initial }
    }
}

/// `text` on one line, trimmed, with no control or invisible character, and cut to `most`
/// cells, the last an ellipsis when it was longer. A character before U+1100, the Latin, Greek,
/// Cyrillic and other narrow scripts, and the general punctuation take one cell; any later one,
/// ideographs and emoji included, two; the word ligatures of U+FDF0 to U+FDFF twelve, since
/// U+FDFD measures about eleven `W` on the card. The table is an estimate by block, which some
/// glyph will beat: the card measures what it shows (`card.rs`'s `set_fitted`).
pub fn one_line(text: &str, most: usize) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|&c| !(c.is_control() || is_invisible_format(c) || is_zero_width(c)))
        .collect();
    let clean = clean.trim();
    if clean.chars().map(cells).fold(0, usize::saturating_add) <= most {
        return clean.to_owned();
    }
    let room = most.saturating_sub(cells('\u{2026}'));
    let mut used = 0_usize;
    let mut cut: String = clean
        .chars()
        .take_while(|&c| {
            used = used.saturating_add(cells(c));
            used <= room
        })
        .collect();
    cut.truncate(cut.trim_end().len());
    cut.push('\u{2026}');
    cut
}

/// The cells `c` takes on the card ([`one_line`]).
fn cells(c: char) -> usize {
    match c {
        '\u{FDF0}'..='\u{FDFF}' => 12,
        '\u{2000}'..='\u{206F}' => 1,
        '\u{1100}'..='\u{10FFFF}' => 2,
        _ => 1,
    }
}

/// Characters drawn with no width or no ink that Sal's [`is_invisible_format`] leaves: the soft
/// hyphen, the grapheme joiner, the Hangul fillers, the Khmer inherent vowels, the Mongolian
/// vowel separator, the zero-width space and joiners, the word joiner, invisible operators and
/// deprecated format characters, the blank Braille pattern, the byte order mark, the object
/// replacement character and the tag characters.
fn is_zero_width(c: char) -> bool {
    matches!(
        c,
        '\u{00AD}'
            | '\u{034F}'
            | '\u{115F}'
            | '\u{1160}'
            | '\u{17B4}'
            | '\u{17B5}'
            | '\u{180E}'
            | '\u{200B}'..='\u{200D}'
            | '\u{2060}'..='\u{206F}'
            | '\u{2800}'
            | '\u{3164}'
            | '\u{FFA0}'
            | '\u{FEFF}'
            | '\u{FFFC}'
            | '\u{E0000}'..='\u{E007F}'
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_first_field_of_gecos_trimmed() {
        let account = Account::new("  Ada Lovelace ,Room 1,555,", "ada");
        assert_eq!(account.name, "Ada Lovelace");
        assert_eq!(account.initial, "A");
    }

    #[test]
    fn an_empty_gecos_or_first_field_gives_the_user_name() {
        for gecos in ["", "   ", ",Room 1", " ,555"] {
            let account = Account::new(gecos, "ada");
            assert_eq!(account.name, "ada", "{gecos:?}");
            assert_eq!(account.initial, "A", "{gecos:?}");
        }
    }

    #[test]
    fn a_multibyte_first_character_is_upper_cased_whole() {
        assert_eq!(Account::new("élodie", "e").initial, "É");
        assert_eq!(Account::new("ßeta", "b").initial, "SS");
        assert_eq!(Account::new("Ωmega", "o").initial, "Ω");
    }

    #[test]
    fn a_long_name_is_cut_with_an_ellipsis() {
        let account = Account::new(&"W".repeat(4096), "ada");
        assert_eq!(account.name.chars().count(), NAME_CHARS);
        assert!(account.name.ends_with('\u{2026}'));
        let exact = "x".repeat(NAME_CHARS);
        assert_eq!(Account::new(&exact, "ada").name, exact);
    }

    #[test]
    fn wide_characters_take_two_cells_and_word_ligatures_twelve() {
        for (wide, each) in [("\u{4E2D}", 2), ("\u{1F600}", 2), ("\u{FDFD}", 12)] {
            let name = Account::new(&wide.repeat(4096), "ada").name;
            let shown = name.chars().filter(|&c| c != '\u{2026}').count();
            assert_eq!(shown, (NAME_CHARS - 1) / each, "{wide}");
            assert!(name.ends_with('\u{2026}'));
        }
        let exact = "\u{4E2D}".repeat(NAME_CHARS / 2);
        assert_eq!(
            Account::new(&exact, "ada").name,
            exact,
            "a name that fits is whole"
        );
    }

    #[test]
    fn zero_width_characters_are_not_shown() {
        for blank in [
            "\u{200B}",
            "\u{3164}",
            "\u{2800}",
            "\u{FFA0}\u{180E}",
            "\u{206A}",
        ] {
            assert_eq!(
                Account::new(blank, "ada").name,
                "ada",
                "{blank:?}: nothing left to show"
            );
        }
        assert_eq!(
            Account::new("A\u{00AD}d\u{FEFF}a\u{E0041}", "x").name,
            "Ada"
        );
    }

    #[test]
    fn controls_and_bidirectional_marks_are_not_shown() {
        let account = Account::new("\u{202E}Ada\u{200F}\nLove\u{2066}lace\u{7}", "ada");
        assert_eq!(account.name, "Ada Lovelace");
        assert_eq!(
            Account::new("\u{202E}\u{2067}", "ada").name,
            "ada",
            "nothing left to show"
        );
        assert_eq!(Account::new("\u{202E}evil", "ada").initial, "E");
    }
}
