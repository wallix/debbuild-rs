//! The accounts whose names data.tar records: those sysusers.d files declare with a
//! fixed ID.
//!
//! The build host has no such account, so a file the rules give to one of these IDs
//! would be recorded by number alone, or under the name the host has for that number.
//! With the names, dpkg and `debbuild-rs install` give the file to the account of that
//! name on the target, whatever its ID there, and to the declared ID where the account
//! does not exist yet.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};

use crate::{Error, Result};

/// The IDs chown takes as "leave unchanged", as 16 and 32 bits: no account has them.
const NO_ID: [u32; 2] = [0xffff, u32::MAX];

/// Names by ID.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct Owners {
    users: BTreeMap<u32, String>,
    /// The groups of `g` lines.
    groups: BTreeMap<u32, String>,
    /// The users whose line also asks for a group of their name and ID. sysusers gives
    /// that group the ID only when a `g` line does not say otherwise.
    user_groups: BTreeSet<u32>,
}

fn err(path: &Path, line: usize, msg: impl std::fmt::Display) -> Error {
    Error::msg(format!("debbuild-rs: {}:{line}: {msg}", path.display()))
}

/// Record `name` for `id`: an ID has one name and a name one ID.
fn add(
    map: &mut BTreeMap<u32, String>,
    id: u32,
    name: &str,
    kind: &str,
    path: &Path,
    line: usize,
) -> Result<()> {
    if let Some(other) = map.get(&id).filter(|n| *n != name) {
        return Err(err(
            path,
            line,
            format_args!("{kind} ID {id} of {name} is already the one of {other}"),
        ));
    }
    if let Some((other, _)) = map.iter().find(|(i, n)| **i != id && *n == name) {
        return Err(err(
            path,
            line,
            format_args!("{kind} {name} has ID {id} here and {other} elsewhere"),
        ));
    }
    map.insert(id, name.to_owned());
    Ok(())
}

/// A field as written, without its quotes.
fn unquote(field: &str) -> &str {
    for q in ['"', '\''] {
        if let Some(inner) = field.strip_prefix(q).and_then(|rest| rest.strip_suffix(q)) {
            return inner;
        }
    }
    field
}

/// A fixed ID: decimal digits, without a sign or a leading zero. The other values of the
/// field (`-`, a path) are `None`.
fn fixed_id(field: &str) -> Option<u32> {
    let canonical =
        field.bytes().all(|b| b.is_ascii_digit()) && (field.len() == 1 || !field.starts_with('0'));
    if canonical { field.parse().ok() } else { None }
}

/// The names sysusers.d(5) takes, which also fit a tar header and tar's map syntax:
/// 1 to 31 of `a-z A-Z 0-9 _ -`, the first one a letter or `_`.
fn valid_name(name: &str) -> bool {
    let mut bytes = name.bytes();
    bytes
        .next()
        .is_some_and(|b| b.is_ascii_alphabetic() || b == b'_')
        && bytes.all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-')
        && name.len() <= 31
}

/// Check what a line gives a fixed ID to.
fn check(name: &str, id: u32, path: &Path, line: usize) -> Result<()> {
    if !valid_name(name) {
        return Err(err(
            path,
            line,
            format_args!("{name} is not an account name"),
        ));
    }
    if NO_ID.contains(&id) {
        return Err(err(
            path,
            line,
            format_args!("{id} is not an ID an account can have"),
        ));
    }
    Ok(())
}

impl Owners {
    /// Add the fixed IDs of sysusers.d text `text` (read from `path`): `u NAME UID`
    /// names the user and, unless a `g` line names that group or that ID, the group
    /// UID; `u NAME UID:GID` and `u NAME UID:GROUP` the user alone; `g NAME GID` the
    /// group. Lines giving no number (`-`, a path) declare accounts whose ID the target
    /// allocates: nothing to record.
    ///
    /// # Errors
    /// An ID declared with two names, a name with two IDs, a fixed ID given to an invalid
    /// name, or a fixed ID no account can have.
    pub fn add_sysusers(&mut self, text: &str, path: &Path) -> Result<()> {
        for (line, text) in (1..).zip(text.lines()) {
            let mut fields = text.split_whitespace();
            let (Some(kind), Some(name), Some(id)) = (fields.next(), fields.next(), fields.next())
            else {
                continue;
            };
            let (name, id) = (unquote(name), unquote(id));
            match unquote(kind) {
                "u" | "u!" => {
                    let (uid, group) = match id.split_once(':') {
                        Some((uid, _)) => (uid, false),
                        None => (id, true),
                    };
                    let Some(uid) = fixed_id(uid) else {
                        continue;
                    };
                    check(name, uid, path, line)?;
                    add(&mut self.users, uid, name, "user", path, line)?;
                    if group {
                        self.user_groups.insert(uid);
                    }
                }
                "g" => {
                    if let Some(gid) = fixed_id(id) {
                        check(name, gid, path, line)?;
                        add(&mut self.groups, gid, name, "group", path, line)?;
                    }
                }
                _ => {}
            }
        }
        Ok(())
    }

    /// The fixed IDs of sysusers.d files.
    ///
    /// # Errors
    /// An unreadable file, or what [`Owners::add_sysusers`] rejects.
    pub fn from_sysusers(files: &[PathBuf]) -> Result<Self> {
        let mut owners = Self::default();
        for path in files {
            let text = fs::read(path)
                .map_err(|e| Error::msg(format!("debbuild-rs: {}: {e}", path.display())))?;
            // Not always UTF-8 (a comment in another encoding): a name or an ID that is
            // not becomes an invalid one.
            owners.add_sysusers(&String::from_utf8_lossy(&text), path)?;
        }
        Ok(owners)
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.users.is_empty() && self.groups.is_empty()
    }

    /// The group names by ID: those of the `g` lines, then those of the users, where no
    /// `g` line gives the name another ID or the ID another name.
    fn group_names(&self) -> BTreeMap<u32, &str> {
        let mut names: BTreeMap<u32, &str> = self
            .groups
            .iter()
            .map(|(id, name)| (*id, name.as_str()))
            .collect();
        for (id, name) in &self.users {
            if self.user_groups.contains(id)
                && !self.groups.contains_key(id)
                && !self.groups.values().any(|n| n == name)
            {
                names.insert(*id, name);
            }
        }
        names
    }

    /// The files of GNU tar's --owner-map and --group-map: `+ID NAME:ID`.
    #[must_use]
    pub fn tar_maps(&self) -> (String, String) {
        fn map<'a>(names: impl Iterator<Item = (u32, &'a str)>) -> String {
            names.fold(String::new(), |mut s, (id, name)| {
                // Writing to a String does not fail.
                let _ = writeln!(s, "+{id} {name}:{id}");
                s
            })
        }
        (
            map(self.users.iter().map(|(id, name)| (*id, name.as_str()))),
            map(self.group_names().into_iter()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn maps(text: &str) -> (String, String) {
        let mut o = Owners::default();
        o.add_sysusers(text, Path::new("a.conf")).unwrap();
        o.tar_maps()
    }

    #[test]
    fn sysusers() {
        let mut o = Owners::default();
        let text = "# comment\n\
                    u app 1001 \"App account\" /opt/app /bin/false\n\
                    u! locked 1004\n\
                    g team 1002\n\
                    u up 12000:2000 - /home/up\n\
                    u named 705:team\n\
                    u dyn - - /nonexistent\n\
                    g dyngroup -\n\
                    g bypath /usr/bin/app\n\
                    m app team\n\
                    r - 500-900\n\
                    \"quoted\" \"q\" \"706\"\n\
                    g \"q\" \"706\"\n\
                    'u' single 707:707\n";
        o.add_sysusers(text, Path::new("a.conf")).unwrap();
        // the same declaration again, from another package
        o.add_sysusers("g team 1002\n", Path::new("b.conf"))
            .unwrap();
        assert_eq!(
            o.tar_maps(),
            (
                "+705 named:705\n+707 single:707\n+1001 app:1001\n+1004 locked:1004\n+12000 up:12000\n"
                    .to_owned(),
                "+706 q:706\n+1001 app:1001\n+1002 team:1002\n+1004 locked:1004\n".to_owned()
            )
        );
    }

    /// A `g` line decides for the group a `u` line would name, in either order.
    #[test]
    fn user_groups() {
        for text in ["u app 1001\ng app 2000\n", "g app 2000\nu app 1001\n"] {
            assert_eq!(
                maps(text),
                ("+1001 app:1001\n".to_owned(), "+2000 app:2000\n".to_owned()),
                "{text}"
            );
        }
        // the ID is another group's: the target allocates the one of the user's group
        assert_eq!(
            maps("u app 1001\ng other 1001\n"),
            (
                "+1001 app:1001\n".to_owned(),
                "+1001 other:1001\n".to_owned()
            )
        );
        // only users, only groups
        assert_eq!(
            maps("u app 1001:1002\n"),
            ("+1001 app:1001\n".to_owned(), String::new())
        );
        assert_eq!(
            maps("g team 1002\n"),
            (String::new(), "+1002 team:1002\n".to_owned())
        );
    }

    /// What is not a canonical decimal number is not a fixed ID.
    #[test]
    fn ids() {
        let mut o = Owners::default();
        o.add_sysusers(
            "u a +1001\nu b 007\nu c 1e3\ng d -7\ng e 0x10\nu f 4294967296\n",
            Path::new("a.conf"),
        )
        .unwrap();
        assert!(o.is_empty());
        assert_eq!(
            maps("u root 0\ng wheel 10\n"),
            (
                "+0 root:0\n".to_owned(),
                "+0 root:0\n+10 wheel:10\n".to_owned()
            )
        );
    }

    #[test]
    fn conflicts() {
        let mut o = Owners::default();
        o.add_sysusers("u app 1001\ng team 1002\n", Path::new("a.conf"))
            .unwrap();
        for (text, msg) in [
            (
                "\nu other 1001\n",
                "debbuild-rs: b.conf:2: user ID 1001 of other is already the one of app",
            ),
            (
                "u app 1002\n",
                "debbuild-rs: b.conf:1: user app has ID 1002 here and 1001 elsewhere",
            ),
            (
                "g other 1002\n",
                "debbuild-rs: b.conf:1: group ID 1002 of other is already the one of team",
            ),
            (
                "g team 1003\n",
                "debbuild-rs: b.conf:1: group team has ID 1003 here and 1002 elsewhere",
            ),
            (
                "u a:b 7\n",
                "debbuild-rs: b.conf:1: a:b is not an account name",
            ),
            (
                "u \"App 1001\n",
                "debbuild-rs: b.conf:1: \"App is not an account name",
            ),
            (
                "g 9lives 7\n",
                "debbuild-rs: b.conf:1: 9lives is not an account name",
            ),
            (
                "g a234567890123456789012345678901x 7\n",
                "debbuild-rs: b.conf:1: a234567890123456789012345678901x is not an account name",
            ),
            (
                "u nobody 65535\n",
                "debbuild-rs: b.conf:1: 65535 is not an ID an account can have",
            ),
            (
                "g nogroup 4294967295\n",
                "debbuild-rs: b.conf:1: 4294967295 is not an ID an account can have",
            ),
        ] {
            assert_eq!(
                o.add_sysusers(text, Path::new("b.conf")),
                Err(Error::msg(msg)),
                "{text}"
            );
        }
        // an invalid name without a fixed ID is not recorded: not this tool's to judge
        o.add_sysusers("u a:b -\n", Path::new("b.conf")).unwrap();
        assert!(Owners::default().is_empty());
        assert!(!o.is_empty());
    }

    /// A file that is not UTF-8 outside the names and IDs it declares.
    #[test]
    fn encodings() {
        let dir = tempfile::tempdir().unwrap();
        let conf = dir.path().join("a.conf");
        fs::write(&conf, b"# caf\xe9\nu app 1001 \"Caf\xe9\"\n").unwrap();
        let o = Owners::from_sysusers(std::slice::from_ref(&conf)).unwrap();
        assert_eq!(o.tar_maps().0, "+1001 app:1001\n");
        fs::write(&conf, b"u caf\xe9 1001\n").unwrap();
        assert!(Owners::from_sysusers(&[conf]).is_err());
    }

    #[test]
    fn unreadable() {
        let missing = PathBuf::from("/nonexistent/a.conf");
        let Err(Error::Message(msg)) = Owners::from_sysusers(std::slice::from_ref(&missing)) else {
            panic!("read {}", missing.display());
        };
        assert!(
            msg.starts_with("debbuild-rs: /nonexistent/a.conf: "),
            "{msg}"
        );
    }
}
