//! The name and the initial the lock shows for its user (doc_lock_and_prompts.md, LP6, amended
//! 2026-11-28): the first comma-separated field of the GECOS field of the user's passwd entry,
//! trimmed, or the user name when that field is empty, with its first character upper-cased
//! in place of an avatar, as the greeter draws an account
//! (`athanor-greeter-ui`'s `accounts.rs#Account`). Nothing is read from AccountsService, and no
//! account image is decoded.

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
        let full = gecos.split(',').next().unwrap_or_default().trim();
        let name = if full.is_empty() { user } else { full };
        let initial = name
            .chars()
            .next()
            .map(|first| first.to_uppercase().collect())
            .unwrap_or_default();
        Account {
            name: name.to_owned(),
            initial,
        }
    }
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
}
