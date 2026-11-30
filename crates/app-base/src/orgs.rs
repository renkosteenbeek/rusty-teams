//! The organizations of the signed-in account and which one the window shows.
//!
//! Lives in its own file beside the caches, so a restart opens the org the window showed last.
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::scope::{AccountId, ScopeKey};

pub const ORGS_FILE: &str = "orgs.json";

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Org {
    pub id: String,
    pub name: String,
    pub guest: bool,
}

impl Org {
    /// The scope of this org for `account`; `None` for a guest id that is not a tenant id.
    pub fn scope_key(&self, account: AccountId) -> Option<ScopeKey> {
        if !self.guest {
            return Some(ScopeKey::home(account));
        }
        is_tenant_id(&self.id).then(|| ScopeKey::guest(account, &self.id))
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Orgs {
    /// Tenant id of the org the window shows; `None` is the home tenant.
    pub active: Option<String>,
    pub list: Vec<Org>,
}

impl Orgs {
    pub fn path() -> Option<PathBuf> {
        crate::support::local_data_dir().map(|root| root.join(ORGS_FILE))
    }

    /// A missing or unreadable file is the home tenant with no known orgs.
    pub fn load(path: &Path) -> Orgs {
        std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, bytes)
    }

    /// The scope the window shows: the active guest org when it is still listed, else home.
    pub fn shown(&self, account: AccountId) -> ScopeKey {
        self.active
            .as_deref()
            .and_then(|active| {
                self.list
                    .iter()
                    .find(|org| org.guest && org.id.eq_ignore_ascii_case(active))
            })
            .and_then(|org| org.scope_key(account))
            .unwrap_or_else(|| ScopeKey::home(account))
    }

    /// The listed org of `key`, matched on the tenant id for a guest.
    pub fn org_of(&self, key: &ScopeKey) -> Option<&Org> {
        match key.tenant_id() {
            Some(tenant) => self
                .list
                .iter()
                .find(|org| org.guest && org.id.eq_ignore_ascii_case(tenant)),
            None => self.list.iter().find(|org| !org.guest),
        }
    }

    /// Takes the account's current org list; an active org that is gone falls back to home.
    pub fn replace_list(&mut self, list: Vec<Org>) {
        self.list = list;
        if self.shown(AccountId::PRIMARY).is_home() {
            self.active = None;
        }
    }

    pub fn show(&mut self, key: &ScopeKey) {
        self.active = key.tenant_id().map(str::to_owned);
    }
}

/// The scopes of `list` for `account`, home first, then the guests in list order.
pub fn scope_keys(account: AccountId, list: &[Org]) -> Vec<ScopeKey> {
    let mut keys = vec![ScopeKey::home(account)];
    keys.extend(
        list.iter()
            .filter(|org| org.guest)
            .filter_map(|org| org.scope_key(account)),
    );
    keys
}

/// Tenant ids are GUIDs; anything else must not end up in a file name.
pub fn is_tenant_id(id: &str) -> bool {
    !id.is_empty()
        && id
            .chars()
            .all(|character| character.is_ascii_hexdigit() || character == '-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn org(id: &str, guest: bool) -> Org {
        Org {
            id: id.into(),
            name: id.into(),
            guest,
        }
    }

    #[test]
    fn the_shown_org_is_the_active_guest_or_home() {
        let mut orgs = Orgs {
            active: None,
            list: vec![org("aaaa-01", false), org("BBBB-02", true)],
        };
        let home = ScopeKey::home(AccountId::PRIMARY);
        let guest = ScopeKey::guest(AccountId::PRIMARY, "bbbb-02");
        assert_eq!(orgs.shown(AccountId::PRIMARY), home);
        orgs.show(&guest);
        assert_eq!(orgs.active.as_deref(), Some("bbbb-02"));
        assert_eq!(orgs.shown(AccountId::PRIMARY), guest);
        assert_eq!(
            orgs.org_of(&guest).map(|org| org.name.as_str()),
            Some("BBBB-02")
        );
        assert_eq!(
            orgs.org_of(&home).map(|org| org.name.as_str()),
            Some("aaaa-01")
        );
        orgs.show(&home);
        assert_eq!(orgs.active, None);
    }

    #[test]
    fn an_unknown_or_unsafe_active_org_is_the_home_tenant() {
        let mut orgs = Orgs {
            active: Some("../evil".into()),
            list: vec![org("../evil", true)],
        };
        assert!(orgs.shown(AccountId::PRIMARY).is_home());
        assert_eq!(scope_keys(AccountId::PRIMARY, &orgs.list).len(), 1);
        orgs.active = Some("bbbb-02".into());
        orgs.replace_list(vec![org("aaaa-01", false)]);
        assert_eq!(orgs.active, None);
    }

    #[test]
    fn scope_keys_put_home_first_and_keep_the_guest_order() {
        let list = vec![
            org("cccc-03", true),
            org("aaaa-01", false),
            org("bbbb-02", true),
        ];
        assert_eq!(
            scope_keys(AccountId(2), &list),
            vec![
                ScopeKey::home(AccountId(2)),
                ScopeKey::guest(AccountId(2), "cccc-03"),
                ScopeKey::guest(AccountId(2), "bbbb-02"),
            ]
        );
    }
}
