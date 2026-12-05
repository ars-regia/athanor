//! The user's groups of applications (doc_launcher.md, LA7): `groups.toml` under
//! `$XDG_CONFIG_HOME/athanor/library/`, a schema and a list of named groups of desktop ids.
//! The file is the user's and untrusted: it is read bounded, and a file that does not parse is
//! reported and never replaced.

use std::fs;
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use athanor_layout::atomic::write_atomically;
use athanor_layout::favorites::is_desktop_id;
use athanor_unit::text;
use toml::{Table, Value};

pub const SCHEMA: i64 = 1;
/// More than a sidebar shows; a longer list is a broken or hostile file.
pub const MAX_GROUPS: usize = 64;
pub const MAX_APPS: usize = 256;
pub const MAX_FILE_BYTES: u64 = 256 * 1024;
/// A group's name, as long as an application's (`athanor_unit::text::NAME_CHARS`).
pub const NAME_CHARS: usize = text::NAME_CHARS;

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Group {
    pub name: String,
    pub apps: Vec<String>,
}

pub fn file(config_home: &Path) -> PathBuf {
    config_home.join("athanor/library/groups.toml")
}

/// The groups in `path`; none when the file is absent.
pub fn read(path: &Path) -> Result<Vec<Group>, String> {
    let mut text = String::new();
    match fs::File::open(path) {
        Ok(file) => file
            .take(MAX_FILE_BYTES + 1)
            .read_to_string(&mut text)
            .map_err(|err| err.to_string())?,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(err) => return Err(err.to_string()),
    };
    if text.len() as u64 > MAX_FILE_BYTES {
        return Err(format!("larger than {MAX_FILE_BYTES} bytes"));
    }
    parse(&text)
}

pub fn parse(text: &str) -> Result<Vec<Group>, String> {
    let table: Table = text
        .parse()
        .map_err(|err: toml::de::Error| err.to_string())?;
    match table.get("schema") {
        Some(Value::Integer(SCHEMA)) => {}
        Some(Value::Integer(newer)) => return Err(format!("schema {newer}, not {SCHEMA}")),
        _ => return Err("no schema".to_owned()),
    }
    if let Some(key) = table
        .keys()
        .find(|key| !matches!(key.as_str(), "schema" | "group"))
    {
        return Err(format!("unknown key `{key}`"));
    }
    let entries = match table.get("group") {
        None => return Ok(Vec::new()),
        Some(Value::Array(entries)) => entries,
        Some(_) => return Err("`group` is not a list of tables".to_owned()),
    };
    if entries.len() > MAX_GROUPS {
        return Err(format!("{} groups, more than {MAX_GROUPS}", entries.len()));
    }
    let mut groups: Vec<Group> = Vec::with_capacity(entries.len());
    for entry in entries {
        let Value::Table(entry) = entry else {
            return Err("a group is not a table".to_owned());
        };
        let name = match entry.get("name") {
            Some(Value::String(name)) => text::line(name, NAME_CHARS),
            _ => return Err("a group has no name".to_owned()),
        };
        if name.trim().is_empty() || groups.iter().any(|group| group.name == name) {
            return Err(format!("the group name `{name}` is empty or taken"));
        }
        let ids = match entry.get("apps") {
            Some(Value::Array(ids)) if ids.len() <= MAX_APPS => ids,
            Some(Value::Array(ids)) => {
                return Err(format!(
                    "{} applications in a group, more than {MAX_APPS}",
                    ids.len()
                ))
            }
            _ => return Err(format!("the group `{name}` has no list of applications")),
        };
        let mut apps: Vec<String> = Vec::with_capacity(ids.len());
        for id in ids {
            match id {
                Value::String(id) if is_desktop_id(id) => {
                    if !apps.contains(id) {
                        apps.push(id.clone());
                    }
                }
                _ => {
                    return Err(format!(
                        "the group `{name}` holds something that is not a desktop id"
                    ))
                }
            }
        }
        groups.push(Group { name, apps });
    }
    Ok(groups)
}

pub fn to_toml(groups: &[Group]) -> String {
    let mut table = Table::new();
    table.insert("schema".to_owned(), Value::Integer(SCHEMA));
    let entries = groups
        .iter()
        .map(|group| {
            let mut entry = Table::new();
            entry.insert("name".to_owned(), Value::String(group.name.clone()));
            let apps = group.apps.iter().cloned().map(Value::String).collect();
            entry.insert("apps".to_owned(), Value::Array(apps));
            Value::Table(entry)
        })
        .collect();
    table.insert("group".to_owned(), Value::Array(entries));
    table.to_string()
}

pub fn save(path: &Path, groups: &[Group]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        fs::create_dir_all(dir)?;
    }
    write_atomically(path, &to_toml(groups))
}

/// Why the groups file was left as it was.
#[derive(Debug, PartialEq, Eq)]
pub enum Unchanged {
    /// The change itself is refused: an empty or taken name, a full group, too many groups.
    Refused(String),
    /// The file could not be read, parsed or written.
    Unsaved(String),
}

/// Adds `id` to the group `name` of the file at `path`, read as it is now so that a change made
/// since is kept, and saves it: the groups saved.
pub fn add_in(path: &Path, name: &str, id: &str) -> Result<Vec<Group>, Unchanged> {
    let current = read(path).map_err(Unchanged::Unsaved)?;
    let next = added(&current, name, id).map_err(Unchanged::Refused)?;
    save(path, &next).map_err(|err| Unchanged::Unsaved(err.to_string()))?;
    Ok(next)
}

/// Renames the group `old` of the file at `path` to `new`, as [`renamed`] does, and saves it:
/// the groups saved and the group's name in them, which keeps its place in the file.
pub fn rename_in(path: &Path, old: &str, new: &str) -> Result<(Vec<Group>, String), Unchanged> {
    let current = read(path).map_err(Unchanged::Unsaved)?;
    let next = renamed(&current, old, new).map_err(Unchanged::Refused)?;
    save(path, &next).map_err(|err| Unchanged::Unsaved(err.to_string()))?;
    let name = current
        .iter()
        .position(|group| group.name == old)
        .and_then(|at| next.get(at))
        .map(|group| group.name.clone())
        .ok_or_else(|| Unchanged::Refused(format!("no group `{old}`")))?;
    Ok((next, name))
}

/// `groups` with `id` added to the group named `name`, which is created at the end when there
/// is none. Unchanged when the group already holds it.
pub fn added(groups: &[Group], name: &str, id: &str) -> Result<Vec<Group>, String> {
    if !is_desktop_id(id) {
        return Err(format!("`{}` is not a desktop id", id.escape_debug()));
    }
    let mut out = groups.to_vec();
    let full = out.len() >= MAX_GROUPS;
    match out.iter_mut().find(|group| group.name == name) {
        Some(group) if group.apps.iter().any(|known| known == id) => {}
        Some(group) if group.apps.len() >= MAX_APPS => {
            return Err(format!("the group `{name}` is full"))
        }
        Some(group) => group.apps.push(id.to_owned()),
        None if full => return Err(format!("{MAX_GROUPS} groups already")),
        None => out.push(Group {
            name: text::line(name, NAME_CHARS),
            apps: vec![id.to_owned()],
        }),
    }
    Ok(out)
}

/// `groups` with the group `old` named `new`, cleaned as a name read from the file is. Refused
/// when no group is named `old`, or when `new` is empty or another group's name. Unchanged when
/// the name is the same.
pub fn renamed(groups: &[Group], old: &str, new: &str) -> Result<Vec<Group>, String> {
    let new = text::line(new, NAME_CHARS).trim().to_owned();
    if new.is_empty() {
        return Err("a group name cannot be empty".to_owned());
    }
    if new != old && groups.iter().any(|group| group.name == new) {
        return Err(format!("the group name `{new}` is taken"));
    }
    let mut out = groups.to_vec();
    let group = out
        .iter_mut()
        .find(|group| group.name == old)
        .ok_or_else(|| format!("no group `{old}`"))?;
    group.name = new;
    Ok(out)
}

/// A name no group of `groups` has: `base`, or `base` and the first free number from 2.
// ponytail: a new group takes a numbered name, which the user changes from the group's menu
// (`renamed`, LA7 as amended on 2026-12-04); a prompt for the name at creation comes if users
// ask for one.
pub fn free_name(groups: &[Group], base: &str) -> String {
    let taken = |name: &str| groups.iter().any(|group| group.name == name);
    if !taken(base) {
        return base.to_owned();
    }
    (2..)
        .map(|n| format!("{base} {n}"))
        .find(|name| !taken(name))
        .unwrap_or_else(|| base.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    const A: &str = "org.example.A.desktop";
    const B: &str = "org.example.B.desktop";

    #[test]
    fn groups_survive_a_round_trip() {
        let groups = added(&[], "Work", A).and_then(|groups| added(&groups, "Work", B));
        let groups = groups
            .and_then(|groups| added(&groups, "Play", A))
            .expect("added");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].apps, vec![A.to_owned(), B.to_owned()]);
        assert_eq!(parse(&to_toml(&groups)), Ok(groups.clone()));
        assert_eq!(added(&groups, "Work", A), Ok(groups), "once each");
    }

    #[test]
    fn a_hostile_or_newer_file_is_refused() {
        for text in [
            "",
            "schema = 2",
            "schema = 1\nextra = 1",
            "schema = 1\n[[group]]\nname = \"x\"\napps = [\"../../etc/passwd\"]",
            "schema = 1\n[[group]]\nname = \"\"\napps = []",
            "schema = 1\n[[group]]\nname = \"a\"\napps = []\n[[group]]\nname = \"a\"\napps = []",
            "schema = 1\n[[group]]\napps = []",
        ] {
            assert!(parse(text).is_err(), "{text:?}");
        }
        assert_eq!(parse("schema = 1"), Ok(Vec::new()));
        assert!(added(&[], "Work", "not-an-id").is_err());
    }

    #[test]
    fn a_new_group_takes_the_first_free_name() {
        let groups = added(&[], "New group", A).and_then(|g| added(&g, "New group 2", A));
        let groups = groups.expect("added");
        assert_eq!(free_name(&groups, "New group"), "New group 3");
        assert_eq!(free_name(&[], "New group"), "New group");
    }

    #[test]
    fn a_group_is_renamed_only_to_a_free_clean_name() {
        let groups = vec![
            Group {
                name: "Work".into(),
                apps: vec!["a.desktop".into()],
            },
            Group {
                name: "Games".into(),
                apps: Vec::new(),
            },
        ];
        let renamed = renamed(&groups, "Work", "  Office\u{202e}\n").expect("renamed");
        assert_eq!(renamed[0].name, "Office");
        assert_eq!(renamed[0].apps, groups[0].apps, "the applications stay");
        assert!(super::renamed(&groups, "Work", "Games").is_err(), "taken");
        assert!(super::renamed(&groups, "Work", " ").is_err(), "empty");
        assert!(super::renamed(&groups, "Nope", "New").is_err(), "absent");
        assert_eq!(
            super::renamed(&groups, "Work", "Work").expect("same"),
            groups
        );
    }

    #[test]
    fn an_absent_file_holds_no_group_and_a_saved_one_reads_back() {
        let dir =
            std::env::temp_dir().join(format!("athanor-library-groups-{}", std::process::id()));
        let path = file(&dir);
        assert_eq!(read(&path), Ok(Vec::new()));
        let groups = added(&[], "Work", A).expect("added");
        save(&path, &groups).expect("saved");
        assert_eq!(read(&path), Ok(groups));
        fs::remove_file(&path).expect("cleanup");
    }

    /// A scratch directory of its own for test `name`.
    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("athanor-library-{name}-{}", std::process::id()));
        fs::create_dir_all(&dir).expect("scratch");
        dir
    }

    #[test]
    fn a_rename_tells_a_refused_name_from_a_file_it_cannot_read_or_write() {
        let dir = scratch("rename");
        let path = dir.join("groups.toml");
        save(&path, &added(&[], "Work", A).expect("added")).expect("saved");
        let (saved, name) = rename_in(&path, "Work", " Office ").expect("renamed");
        assert_eq!(
            (saved[0].name.as_str(), name.as_str()),
            ("Office", "Office")
        );
        assert_eq!(read(&path), Ok(saved));
        assert!(matches!(
            rename_in(&path, "Office", " "),
            Err(Unchanged::Refused(_))
        ));
        // A newer schema is left as it is, and the failure is not the name's.
        fs::write(&path, "schema = 99\n").expect("written");
        assert!(matches!(
            rename_in(&path, "Office", "Home"),
            Err(Unchanged::Unsaved(_))
        ));
        assert_eq!(fs::read_to_string(&path).expect("read"), "schema = 99\n");
        // A directory where the file should be: read fails, and nothing is written.
        let blocked = dir.join("blocked");
        fs::create_dir_all(blocked.join("groups.toml")).expect("blocked");
        assert!(matches!(
            rename_in(&blocked.join("groups.toml"), "Office", "Home"),
            Err(Unchanged::Unsaved(_))
        ));
        fs::remove_dir_all(&dir).expect("cleanup");
    }

    #[test]
    fn adding_tells_a_full_group_list_from_a_file_it_cannot_save() {
        let dir = scratch("add");
        let path = dir.join("groups.toml");
        let full: Vec<Group> = (0..MAX_GROUPS)
            .map(|n| Group {
                name: format!("G{n}"),
                apps: Vec::new(),
            })
            .collect();
        save(&path, &full).expect("saved");
        assert!(matches!(
            add_in(&path, "New", A),
            Err(Unchanged::Refused(_))
        ));
        assert_eq!(
            add_in(&path, "G0", A).map(|g| g[0].apps.clone()),
            Ok(vec![A.to_owned()])
        );
        // A file where the directory should be: the groups can be neither read nor saved.
        let file_as_dir = dir.join("plain");
        fs::write(&file_as_dir, "").expect("written");
        assert!(matches!(
            add_in(&file_as_dir.join("groups.toml"), "Work", A),
            Err(Unchanged::Unsaved(_))
        ));
        fs::remove_dir_all(&dir).expect("cleanup");
    }
}
