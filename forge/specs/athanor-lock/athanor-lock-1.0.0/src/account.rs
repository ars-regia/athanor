//! The name and the initial the lock shows for its user (doc_lock_and_prompts.md, LP6, amended
//! 2026-11-28): the first comma-separated field of the GECOS field of the user's passwd entry,
//! trimmed, or the user name when that field is empty, with its first character upper-cased
//! in place of an avatar, as the greeter draws an account
//! (`athanor-greeter-ui`'s `accounts.rs#Account`). Nothing is read from AccountsService, and no
//! account image is decoded.

use athanor_sal::is_invisible_format;

/// The most characters of the name the card shows: wider would push the lock's surface past a
/// 640-pixel output, which ends the run (`athanor-sal`'s `driver.rs`).
pub const NAME_CHARS: usize = 32;

/// The name and initial of one account.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Account {
    pub name: String,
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

/// `text` on one line, trimmed, with no control or invisible format character, and cut to
/// `most` characters, the last an ellipsis when it was longer.
pub fn one_line(text: &str, most: usize) -> String {
    let clean: String = text
        .chars()
        .map(|c| if c.is_whitespace() { ' ' } else { c })
        .filter(|&c| !(c.is_control() || is_invisible_format(c)))
        .collect();
    let clean = clean.trim();
    if clean.chars().count() <= most {
        return clean.to_owned();
    }
    let mut cut: String = clean.chars().take(most.saturating_sub(1)).collect();
    cut.truncate(cut.trim_end().len());
    cut.push('\u{2026}');
    cut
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
    fn controls_and_bidirectional_marks_are_not_shown() {
        let account = Account::new("\u{202E}Ada\u{200F}\nLove\u{2066}lace\u{7}", "ada");
        assert_eq!(account.name, "Ada Lovelace");
        assert_eq!(Account::new("\u{202E}\u{2067}", "ada").name, "ada", "nothing left to show");
        assert_eq!(Account::new("\u{202E}evil", "ada").initial, "E");
    }
}
