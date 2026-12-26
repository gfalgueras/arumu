//! The accounts of a server and what they may do.
//!
//! A privilege is held at a scope: the empty one is the whole server (MySQL) or the role itself
//! (PostgreSQL, where those are attributes like `LOGIN`), any other is the name of a database.

use std::collections::BTreeSet;

use crate::{Error, Result};

#[derive(Debug, Clone, Default, PartialEq, Eq, PartialOrd, Ord)]
pub struct Account {
    pub name: String,
    /// Where the account may connect from (MySQL); empty on engines without it.
    pub host: String,
}

impl Account {
    pub fn label(&self) -> String {
        if self.host.is_empty() {
            self.name.clone()
        } else {
            format!("{}@{}", self.name, self.host)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AccountChange {
    Create {
        account: Account,
        password: String,
    },
    Drop(Account),
    Password {
        account: Account,
        password: String,
    },
    Grant {
        account: Account,
        scope: String,
        privileges: Vec<String>,
    },
    Revoke {
        account: Account,
        scope: String,
        privileges: Vec<String>,
    },
}

/// The changes that take the privileges held from `held` to `wanted`.
pub fn privilege_changes(
    account: &Account,
    scope: &str,
    held: &[String],
    wanted: &[String],
) -> Vec<AccountChange> {
    let held: BTreeSet<&String> = held.iter().collect();
    let wanted: BTreeSet<&String> = wanted.iter().collect();
    let grant: Vec<String> = wanted.difference(&held).map(|p| (*p).clone()).collect();
    let revoke: Vec<String> = held.difference(&wanted).map(|p| (*p).clone()).collect();
    let mut changes = Vec::new();
    if !revoke.is_empty() {
        changes.push(AccountChange::Revoke {
            account: account.clone(),
            scope: scope.to_owned(),
            privileges: revoke,
        });
    }
    if !grant.is_empty() {
        changes.push(AccountChange::Grant {
            account: account.clone(),
            scope: scope.to_owned(),
            privileges: grant,
        });
    }
    changes
}

/// `privileges` as written in a statement, refusing any that is not one the scope offers, so
/// that nothing but known words reaches the SQL.
pub(crate) fn checked(privileges: &[String], offered: &[&str]) -> Result<Vec<String>> {
    if privileges.is_empty() {
        return Err(Error::Invalid("no privileges".into()));
    }
    privileges
        .iter()
        .map(|p| {
            offered
                .iter()
                .find(|o| o.eq_ignore_ascii_case(p))
                .map(|o| (*o).to_owned())
                .ok_or_else(|| Error::Invalid(format!("not a privilege here: {p}")))
        })
        .collect()
}

/// What `GRANT` statements as `SHOW GRANTS` writes them give at `scope`.
pub fn held_in_grants(grants: &[String], scope: &str, offered: &[&str]) -> Vec<String> {
    let mut held = BTreeSet::new();
    for grant in grants {
        let Some(rest) = grant.strip_prefix("GRANT ") else {
            continue;
        };
        let Some((list, rest)) = rest.split_once(" ON ") else {
            continue;
        };
        let Some((target, tail)) = rest.split_once(" TO ") else {
            continue;
        };
        if target_scope(target).as_deref() != Some(scope) {
            continue;
        }
        let list = list.trim();
        if list.eq_ignore_ascii_case("ALL PRIVILEGES") || list.eq_ignore_ascii_case("ALL") {
            held.extend(
                offered
                    .iter()
                    .filter(|p| **p != "GRANT OPTION")
                    .map(|p| (*p).to_owned()),
            );
        } else {
            for privilege in split_privileges(list) {
                if let Some(known) = offered.iter().find(|o| o.eq_ignore_ascii_case(&privilege)) {
                    held.insert((*known).to_owned());
                }
            }
        }
        if tail.trim_end().ends_with("WITH GRANT OPTION") {
            held.insert("GRANT OPTION".to_owned());
        }
    }
    held.into_iter().collect()
}

/// The privileges of a list, whose own columns (`SELECT (a, b)`) are left out.
fn split_privileges(list: &str) -> Vec<String> {
    let mut depth = 0;
    let mut parts = vec![String::new()];
    for c in list.chars() {
        match c {
            '(' => {
                depth += 1;
                continue;
            }
            ')' => {
                depth -= 1;
                continue;
            }
            ',' if depth == 0 => {
                parts.push(String::new());
                continue;
            }
            _ if depth > 0 => continue,
            _ => {}
        }
        if let Some(last) = parts.last_mut() {
            last.push(c);
        }
    }
    parts.into_iter().map(|p| p.trim().to_owned()).collect()
}

/// The scope a `db.*` target stands for: `""` for `*.*`, the database for `` `db`.* ``, and
/// `None` for anything narrower.
fn target_scope(target: &str) -> Option<String> {
    let target = target.trim();
    if target == "*.*" {
        return Some(String::new());
    }
    let database = target.strip_suffix(".*")?;
    let inner = database.strip_prefix('`')?.strip_suffix('`')?;
    if inner.replace("``", "").contains('`') {
        return None;
    }
    Some(
        inner
            .replace("``", "`")
            .replace("\\_", "_")
            .replace("\\%", "%"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const OFFERED: &[&str] = &["SELECT", "INSERT", "UPDATE", "GRANT OPTION"];

    fn lines(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn reads_the_privileges_of_a_scope() {
        let grants = lines(&[
            "GRANT USAGE ON *.* TO `u`@`h`",
            "GRANT SELECT, INSERT (a, b) ON `shop`.* TO `u`@`h` WITH GRANT OPTION",
            "GRANT UPDATE ON `shop`.`orders` TO `u`@`h`",
            "GRANT ALL PRIVILEGES ON `other\\_db`.* TO `u`@`h`",
        ]);
        assert_eq!(
            held_in_grants(&grants, "shop", OFFERED),
            ["GRANT OPTION", "INSERT", "SELECT"]
        );
        assert_eq!(held_in_grants(&grants, "", OFFERED), Vec::<String>::new());
        assert_eq!(
            held_in_grants(&grants, "other_db", OFFERED),
            ["INSERT", "SELECT", "UPDATE"]
        );
    }

    #[test]
    fn a_global_grant_is_the_empty_scope() {
        let grants = lines(&["GRANT SELECT ON *.* TO 'u'@'h'"]);
        assert_eq!(held_in_grants(&grants, "", OFFERED), ["SELECT"]);
    }

    #[test]
    fn only_known_privileges_reach_a_statement() {
        let ok = checked(&lines(&["select", "UPDATE"]), OFFERED).unwrap();
        assert_eq!(ok, ["SELECT", "UPDATE"]);
        assert!(checked(&lines(&["SELECT; DROP USER x"]), OFFERED).is_err());
        assert!(checked(&[], OFFERED).is_err());
    }

    #[test]
    fn what_differs_is_granted_and_revoked() {
        let account = Account {
            name: "u".into(),
            host: "h".into(),
        };
        let changes = privilege_changes(
            &account,
            "db",
            &lines(&["SELECT", "INSERT"]),
            &lines(&["INSERT", "UPDATE"]),
        );
        assert_eq!(changes.len(), 2);
        assert!(
            matches!(&changes[0], AccountChange::Revoke { privileges, .. } if privileges == &["SELECT"])
        );
        assert!(
            matches!(&changes[1], AccountChange::Grant { privileges, .. } if privileges == &["UPDATE"])
        );
        assert!(
            privilege_changes(&account, "", &lines(&["SELECT"]), &lines(&["SELECT"])).is_empty()
        );
        assert_eq!(account.label(), "u@h");
    }
}
