//! An application's menu (doc_launcher.md, LA7): Open, New window when the entry declares one,
//! the entry's own desktop actions, Add to dock favourites, and Add to group. Details in
//! Software is not offered: `athanor-software` does not exist, and an action with nothing
//! behind it is a facade.

/// The desktop action that opens a new window, as GNOME Shell reads it.
pub const NEW_WINDOW: &str = "new-window";

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Choice {
    Open,
    /// A desktop action the entry declares, `new-window` included.
    Action(String),
    /// Add to dock favourites.
    Pin,
    /// Add to the group of this name.
    AddTo(String),
    /// Add to a new group.
    NewGroup,
}

/// The choices for an application whose entry declares `actions`; `pinnable` when the
/// favourites are available and do not hold it yet; `groups` the names of the groups that do
/// not hold it yet.
pub fn choices(actions: &[String], pinnable: bool, groups: &[String]) -> Vec<Choice> {
    let mut out = vec![Choice::Open];
    if actions.iter().any(|action| action == NEW_WINDOW) {
        out.push(Choice::Action(NEW_WINDOW.to_owned()));
    }
    out.extend(
        actions
            .iter()
            .filter(|action| *action != NEW_WINDOW)
            .map(|action| Choice::Action(action.clone())),
    );
    if pinnable {
        out.push(Choice::Pin);
    }
    out.extend(groups.iter().map(|name| Choice::AddTo(name.clone())));
    out.push(Choice::NewGroup);
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|item| (*item).to_owned()).collect()
    }

    #[test]
    fn new_window_comes_second_and_the_other_actions_after_it() {
        let choices = choices(
            &strings(&["private", NEW_WINDOW]),
            true,
            &strings(&["Work"]),
        );
        assert_eq!(
            choices,
            vec![
                Choice::Open,
                Choice::Action(NEW_WINDOW.into()),
                Choice::Action("private".into()),
                Choice::Pin,
                Choice::AddTo("Work".into()),
                Choice::NewGroup,
            ]
        );
    }

    #[test]
    fn an_entry_without_actions_or_favourites_has_open_and_the_groups() {
        assert_eq!(
            choices(&[], false, &[]),
            vec![Choice::Open, Choice::NewGroup]
        );
    }
}
