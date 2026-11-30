//! Names the account and org a piece of data belongs to.
//!
//! Conversation ids are not unique across accounts and orgs (`48:notes`, a chat between two of the
//! user's own accounts, a group chat shared by two orgs), so data and engine calls carry a scope.
use std::sync::Arc;

use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct AccountId(pub u8);

impl AccountId {
    pub const PRIMARY: AccountId = AccountId(1);

    pub fn is_primary(self) -> bool {
        self == AccountId::PRIMARY
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub enum Tenant {
    Home,
    /// Lowercase tenant id of an org the account is a guest in.
    Guest(Arc<str>),
}

#[derive(Clone, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
pub struct ScopeKey {
    pub account: AccountId,
    pub tenant: Tenant,
}

impl ScopeKey {
    pub fn home(account: AccountId) -> ScopeKey {
        ScopeKey {
            account,
            tenant: Tenant::Home,
        }
    }

    pub fn guest(account: AccountId, tenant_id: &str) -> ScopeKey {
        ScopeKey {
            account,
            tenant: Tenant::Guest(tenant_id.to_ascii_lowercase().into()),
        }
    }

    /// The guest tenant id; `None` for the account's home tenant.
    pub fn tenant_id(&self) -> Option<&str> {
        match &self.tenant {
            Tenant::Home => None,
            Tenant::Guest(id) => Some(id),
        }
    }

    pub fn is_home(&self) -> bool {
        self.tenant == Tenant::Home
    }
}

/// The primary account's home org.
impl Default for ScopeKey {
    fn default() -> Self {
        ScopeKey::home(AccountId::PRIMARY)
    }
}

/// What the window shows: one org as Teams shows it, or every org of every account together.
#[derive(Clone, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum View {
    All,
    Scope(ScopeKey),
}

impl View {
    pub fn is_all(&self) -> bool {
        *self == View::All
    }

    /// True when the window shows the chats of `key`.
    pub fn shows(&self, key: &ScopeKey) -> bool {
        match self {
            View::All => true,
            View::Scope(shown) => shown == key,
        }
    }
}

/// `1` for the home org of account 1, `1/<tenant id>` for one of its guest orgs.
impl std::fmt::Display for ScopeKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match &self.tenant {
            Tenant::Home => write!(formatter, "{}", self.account.0),
            Tenant::Guest(tenant) => write!(formatter, "{}/{tenant}", self.account.0),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn home_has_no_tenant_id() {
        let key = ScopeKey::home(AccountId::PRIMARY);
        assert_eq!(key.account, AccountId(1));
        assert_eq!(key.tenant_id(), None);
        assert!(key.is_home());
    }

    #[test]
    fn guest_keeps_the_tenant_id_in_lowercase() {
        let key = ScopeKey::guest(AccountId(2), "AB12-CD34");
        assert_eq!(key.tenant_id(), Some("ab12-cd34"));
        assert!(!key.is_home());
        assert_eq!(key, ScopeKey::guest(AccountId(2), "ab12-cd34"));
    }

    #[test]
    fn scopes_of_two_accounts_differ() {
        assert_ne!(
            ScopeKey::home(AccountId::PRIMARY),
            ScopeKey::home(AccountId(2))
        );
        assert_ne!(
            ScopeKey::home(AccountId::PRIMARY),
            ScopeKey::guest(AccountId::PRIMARY, "t")
        );
    }

    #[test]
    fn keys_print_the_account_and_the_guest_tenant() {
        assert_eq!(ScopeKey::home(AccountId::PRIMARY).to_string(), "1");
        assert_eq!(ScopeKey::guest(AccountId(2), "AB-1").to_string(), "2/ab-1");
    }

    #[test]
    fn keys_round_trip_through_json() {
        let key = ScopeKey::guest(AccountId(3), "tenant");
        let json = serde_json::to_string(&key).unwrap();
        assert_eq!(serde_json::from_str::<ScopeKey>(&json).unwrap(), key);
    }

    #[test]
    fn the_all_view_shows_every_scope_and_a_scope_view_only_its_own() {
        let home = ScopeKey::home(AccountId::PRIMARY);
        let second = ScopeKey::home(AccountId(2));
        assert!(View::All.is_all());
        assert!(View::All.shows(&home) && View::All.shows(&second));
        let one = View::Scope(home.clone());
        assert!(!one.is_all());
        assert!(one.shows(&home));
        assert!(!one.shows(&second));
        assert_eq!(ScopeKey::default(), home);
    }

    #[test]
    fn home_sorts_before_guests_of_the_same_account() {
        let mut keys = vec![
            ScopeKey::guest(AccountId::PRIMARY, "b"),
            ScopeKey::home(AccountId(2)),
            ScopeKey::home(AccountId::PRIMARY),
        ];
        keys.sort();
        assert_eq!(
            keys,
            vec![
                ScopeKey::home(AccountId::PRIMARY),
                ScopeKey::guest(AccountId::PRIMARY, "b"),
                ScopeKey::home(AccountId(2)),
            ]
        );
    }
}
