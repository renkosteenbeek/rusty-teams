//! The Microsoft accounts of the app, their organizations and the scope the window shows.
//!
//! Lives in `accounts.json` beside the caches. Each account has its own sign-in browser on its
//! own port; the primary account keeps the plain profile name and the root data folder.
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::Duration;

use serde::{Deserialize, Serialize};

use crate::scope::{AccountId, ScopeKey, View};

pub const ACCOUNTS_FILE: &str = "accounts.json";
pub const PRIMARY_PORT: u16 = 9222;
pub const FIRST_EXTRA_PORT: u16 = 9223;
const ACCOUNTS_DIRECTORY: &str = "accounts";
const PORT_PROBE_TIMEOUT: Duration = Duration::from_millis(200);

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Account {
    pub id: AccountId,
    pub port: u16,
    pub user_id: Option<String>,
    pub home_tenant: Option<String>,
    pub email: Option<String>,
    pub name: Option<String>,
    pub orgs: Vec<Org>,
}

impl Account {
    pub fn new(id: AccountId, port: u16) -> Account {
        Account {
            id,
            port,
            user_id: None,
            home_tenant: None,
            email: None,
            name: None,
            orgs: Vec::new(),
        }
    }

    pub fn primary() -> Account {
        Account::new(AccountId::PRIMARY, PRIMARY_PORT)
    }

    /// The scopes of this account, home first, then the guest orgs in list order.
    pub fn scope_keys(&self) -> Vec<ScopeKey> {
        let mut keys = vec![ScopeKey::home(self.id)];
        keys.extend(
            self.orgs
                .iter()
                .filter(|org| org.guest)
                .filter_map(|org| org.scope_key(self.id)),
        );
        keys
    }

    /// The listed org of `key`, matched on the tenant id for a guest.
    pub fn org_of(&self, key: &ScopeKey) -> Option<&Org> {
        if key.account != self.id {
            return None;
        }
        match key.tenant_id() {
            Some(tenant) => self
                .orgs
                .iter()
                .find(|org| org.guest && org.id.eq_ignore_ascii_case(tenant)),
            None => self.orgs.iter().find(|org| !org.guest),
        }
    }

    /// True when `tenant` is this account's home tenant.
    pub fn is_home_tenant(&self, tenant: &str) -> bool {
        self.home_tenant
            .as_deref()
            .or_else(|| {
                self.orgs
                    .iter()
                    .find(|org| !org.guest)
                    .map(|org| org.id.as_str())
            })
            .is_some_and(|home| home.eq_ignore_ascii_case(tenant))
    }

    /// The account as the menu names it: its email, else its name.
    pub fn label(&self) -> Option<&str> {
        self.email
            .as_deref()
            .or(self.name.as_deref())
            .filter(|label| !label.is_empty())
    }

    /// Where the caches of this account live under the data `root`.
    pub fn data_dir(&self, root: &Path) -> PathBuf {
        account_dir(root, self.id)
    }
}

/// The primary account's caches sit in `root`, every other account's in `accounts/<n>/`.
pub fn account_dir(root: &Path, account: AccountId) -> PathBuf {
    if account.is_primary() {
        root.to_path_buf()
    } else {
        root.join(ACCOUNTS_DIRECTORY).join(account.0.to_string())
    }
}

/// Who an account's browser is signed in as, read from Graph `me`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Identity {
    pub user_id: String,
    pub email: Option<String>,
    pub name: Option<String>,
}

/// What the registry says about the user an account's browser signed in as.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum IdentityVerdict {
    /// The account has no user yet: record this one.
    Record,
    /// The user recorded for the account.
    Same,
    /// Another user than the one recorded; the account's orgs stay stopped.
    OtherUser,
    /// The user of another registered account while this account has none yet: it is a second
    /// copy of that account.
    Duplicate(AccountId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Accounts {
    pub list: Vec<Account>,
    /// The org shown on its own, and the one the menu returns to from the All accounts view.
    pub shown: ScopeKey,
    /// The window shows every org of every account together.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub all: bool,
}

impl Default for Accounts {
    fn default() -> Self {
        Accounts {
            list: vec![Account::primary()],
            shown: ScopeKey::home(AccountId::PRIMARY),
            all: false,
        }
    }
}

impl Accounts {
    /// A missing or unreadable file is the primary account alone, showing its home org.
    pub fn load(path: &Path) -> Accounts {
        let mut accounts: Accounts = std::fs::read(path)
            .ok()
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default();
        accounts.list.retain(|account| account.id.0 != 0);
        if accounts.get(AccountId::PRIMARY).is_none() {
            accounts.list.insert(0, Account::primary());
        }
        accounts.shown = accounts.shown();
        accounts
    }

    pub fn save(&self, path: &Path) -> std::io::Result<()> {
        if let Some(directory) = path.parent() {
            std::fs::create_dir_all(directory)?;
        }
        let bytes = serde_json::to_vec_pretty(self).map_err(std::io::Error::other)?;
        std::fs::write(path, bytes)
    }

    pub fn get(&self, id: AccountId) -> Option<&Account> {
        self.list.iter().find(|account| account.id == id)
    }

    fn get_mut(&mut self, id: AccountId) -> Option<&mut Account> {
        self.list.iter_mut().find(|account| account.id == id)
    }

    /// The scope the window shows: the saved one while its account and org are listed, else the
    /// primary account's home.
    pub fn shown(&self) -> ScopeKey {
        let listed = self
            .get(self.shown.account)
            .is_some_and(|account| account.scope_keys().contains(&self.shown));
        if listed {
            self.shown.clone()
        } else {
            ScopeKey::home(AccountId::PRIMARY)
        }
    }

    pub fn show(&mut self, key: &ScopeKey) {
        self.shown = key.clone();
        self.all = false;
    }

    pub fn show_all(&mut self) {
        self.all = true;
    }

    /// The view the window opens with.
    pub fn view(&self) -> View {
        if self.all {
            View::All
        } else {
            View::Scope(self.shown())
        }
    }

    /// Every listed scope, accounts in list order and each account's home before its guests.
    pub fn scope_keys(&self) -> Vec<ScopeKey> {
        self.list.iter().flat_map(Account::scope_keys).collect()
    }

    /// The listed org of `key`.
    pub fn org_of(&self, key: &ScopeKey) -> Option<&Org> {
        self.get(key.account)?.org_of(key)
    }

    /// Takes an account's current org list and its home tenant; false when nothing changed.
    pub fn replace_orgs(&mut self, id: AccountId, orgs: Vec<Org>) -> bool {
        let Some(account) = self.get_mut(id) else {
            return false;
        };
        let home_tenant = orgs
            .iter()
            .find(|org| !org.guest)
            .map(|org| org.id.to_ascii_lowercase())
            .or_else(|| account.home_tenant.clone());
        if account.orgs == orgs && account.home_tenant == home_tenant {
            return false;
        }
        account.orgs = orgs;
        account.home_tenant = home_tenant;
        self.shown = self.shown();
        true
    }

    /// Registers a new account with the lowest free id and the lowest free port from
    /// `first_port` on; `listening` says whether something already listens on a port. An id
    /// whose `folders` (browser profile, data folder) still exist is skipped: a removed account
    /// may still be deleting them.
    pub fn add(
        &mut self,
        first_port: u16,
        listening: impl Fn(u16) -> bool,
        folders: impl Fn(AccountId) -> Vec<PathBuf>,
    ) -> Option<AccountId> {
        let id = (2..=u8::MAX).map(AccountId).find(|id| {
            self.get(*id).is_none() && !folders(*id).iter().any(|folder| folder.exists())
        })?;
        let used: Vec<u16> = self.list.iter().map(|account| account.port).collect();
        let port = free_port(first_port, &used, listening)?;
        self.list.push(Account::new(id, port));
        Some(id)
    }

    /// Unregisters `id`; the primary account stays. A shown scope of `id` falls back to the
    /// primary account's home.
    pub fn remove(&mut self, id: AccountId) -> Option<Account> {
        if id.is_primary() {
            return None;
        }
        let index = self.list.iter().position(|account| account.id == id)?;
        let account = self.list.remove(index);
        self.shown = self.shown();
        Some(account)
    }

    pub fn verdict(&self, id: AccountId, identity: &Identity) -> IdentityVerdict {
        let same_user = |account: &Account| {
            account
                .user_id
                .as_deref()
                .is_some_and(|user| user.eq_ignore_ascii_case(&identity.user_id))
        };
        let Some(account) = self.get(id) else {
            return IdentityVerdict::OtherUser;
        };
        if same_user(account) {
            return IdentityVerdict::Same;
        }
        if account.user_id.is_some() {
            return IdentityVerdict::OtherUser;
        }
        match self
            .list
            .iter()
            .find(|other| other.id != id && same_user(other))
        {
            Some(_) if id.is_primary() => IdentityVerdict::OtherUser,
            Some(other) => IdentityVerdict::Duplicate(other.id),
            None => IdentityVerdict::Record,
        }
    }

    /// Records who `id` signed in as.
    pub fn record(&mut self, id: AccountId, identity: &Identity) {
        if let Some(account) = self.get_mut(id) {
            account.user_id = Some(identity.user_id.clone());
            account.email = identity.email.clone();
            account.name = identity.name.clone();
        }
    }
}

/// The lowest port from `first` on that no account in `used` has and nothing listens on.
pub fn free_port(first: u16, used: &[u16], listening: impl Fn(u16) -> bool) -> Option<u16> {
    (first..=u16::MAX).find(|port| !used.contains(port) && !listening(*port))
}

/// True when something accepts connections on `port` of this machine.
pub fn port_listening(port: u16) -> bool {
    TcpStream::connect_timeout(
        &SocketAddr::from(([127, 0, 0, 1], port)),
        PORT_PROBE_TIMEOUT,
    )
    .is_ok()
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
    use std::net::TcpListener;

    use super::*;

    fn org(id: &str, guest: bool) -> Org {
        Org {
            id: id.into(),
            name: id.into(),
            guest,
        }
    }

    fn identity(user_id: &str) -> Identity {
        Identity {
            user_id: user_id.into(),
            email: Some(format!("{user_id}@contoso.example")),
            name: Some("Ada".into()),
        }
    }

    fn nothing_listens(_: u16) -> bool {
        false
    }

    fn no_folders(_: AccountId) -> Vec<PathBuf> {
        Vec::new()
    }

    #[test]
    fn a_missing_file_is_the_primary_account_alone() {
        let directory = tempfile::tempdir().unwrap();
        let accounts = Accounts::load(&directory.path().join(ACCOUNTS_FILE));
        assert_eq!(accounts, Accounts::default());
        assert_eq!(accounts.list.len(), 1);
        assert_eq!(accounts.list[0].id, AccountId::PRIMARY);
        assert_eq!(accounts.list[0].port, PRIMARY_PORT);
        assert!(accounts.list[0].orgs.is_empty());
        assert_eq!(accounts.shown, ScopeKey::home(AccountId::PRIMARY));
    }

    #[test]
    fn the_registry_round_trips_through_its_file() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join("nested").join(ACCOUNTS_FILE);
        let mut accounts = Accounts::default();
        let second = accounts
            .add(FIRST_EXTRA_PORT, nothing_listens, no_folders)
            .unwrap();
        accounts.replace_orgs(second, vec![org("aaaa-01", false), org("bbbb-02", true)]);
        accounts.record(second, &identity("u2"));
        accounts.show(&ScopeKey::guest(second, "bbbb-02"));
        accounts.save(&path).unwrap();
        let loaded = Accounts::load(&path);
        assert_eq!(loaded, accounts);
        assert_eq!(loaded.shown, ScopeKey::guest(AccountId(2), "bbbb-02"));
        assert_eq!(
            loaded.get(second).unwrap().home_tenant.as_deref(),
            Some("aaaa-01")
        );
    }

    #[test]
    fn the_all_accounts_view_is_saved_and_an_org_ends_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(ACCOUNTS_FILE);
        let mut accounts = Accounts::default();
        let second = accounts
            .add(FIRST_EXTRA_PORT, nothing_listens, no_folders)
            .unwrap();
        accounts.show(&ScopeKey::home(second));
        accounts.show_all();
        assert_eq!(accounts.view(), View::All);
        accounts.save(&path).unwrap();
        let loaded = Accounts::load(&path);
        assert_eq!(loaded.view(), View::All);
        assert_eq!(loaded.shown, ScopeKey::home(second));
        let mut loaded = loaded;
        loaded.show(&ScopeKey::home(AccountId::PRIMARY));
        assert_eq!(
            loaded.view(),
            View::Scope(ScopeKey::home(AccountId::PRIMARY))
        );
        loaded.save(&path).unwrap();
        assert!(
            !String::from_utf8(std::fs::read(&path).unwrap())
                .unwrap()
                .contains("\"all\"")
        );
        assert_eq!(
            Accounts::load(&path).view(),
            View::Scope(ScopeKey::home(AccountId::PRIMARY))
        );
        assert_eq!(
            loaded.scope_keys(),
            vec![ScopeKey::home(AccountId::PRIMARY), ScopeKey::home(second)]
        );
    }

    #[test]
    fn an_unreadable_file_or_one_without_the_primary_still_has_it() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(ACCOUNTS_FILE);
        std::fs::write(&path, b"not json").unwrap();
        assert_eq!(Accounts::load(&path), Accounts::default());
        let only_second = Accounts {
            list: vec![Account::new(AccountId(2), 9223)],
            shown: ScopeKey::home(AccountId(2)),
            all: false,
        };
        only_second.save(&path).unwrap();
        let loaded = Accounts::load(&path);
        assert_eq!(
            loaded
                .list
                .iter()
                .map(|account| account.id)
                .collect::<Vec<_>>(),
            vec![AccountId::PRIMARY, AccountId(2)]
        );
        assert_eq!(loaded.shown, ScopeKey::home(AccountId(2)));
    }

    #[test]
    fn a_shown_scope_that_is_not_listed_is_the_primary_home() {
        let mut accounts = Accounts::default();
        accounts.show(&ScopeKey::home(AccountId(3)));
        assert_eq!(accounts.shown(), ScopeKey::home(AccountId::PRIMARY));
        accounts.replace_orgs(
            AccountId::PRIMARY,
            vec![org("aaaa-01", false), org("../x", true)],
        );
        accounts.show(&ScopeKey::guest(AccountId::PRIMARY, "../x"));
        assert!(accounts.shown().is_home());
        accounts.replace_orgs(
            AccountId::PRIMARY,
            vec![org("aaaa-01", false), org("BBBB-02", true)],
        );
        accounts.show(&ScopeKey::guest(AccountId::PRIMARY, "bbbb-02"));
        assert_eq!(
            accounts.shown(),
            ScopeKey::guest(AccountId::PRIMARY, "bbbb-02")
        );
        accounts.replace_orgs(AccountId::PRIMARY, vec![org("aaaa-01", false)]);
        assert_eq!(accounts.shown, ScopeKey::home(AccountId::PRIMARY));
    }

    #[test]
    fn scope_keys_put_home_first_and_skip_unsafe_guests() {
        let mut account = Account::new(AccountId(2), 9223);
        account.orgs = vec![
            org("cccc-03", true),
            org("aaaa-01", false),
            org("../evil", true),
            org("bbbb-02", true),
        ];
        assert_eq!(
            account.scope_keys(),
            vec![
                ScopeKey::home(AccountId(2)),
                ScopeKey::guest(AccountId(2), "cccc-03"),
                ScopeKey::guest(AccountId(2), "bbbb-02"),
            ]
        );
        assert_eq!(
            account
                .org_of(&ScopeKey::home(AccountId(2)))
                .map(|org| org.id.as_str()),
            Some("aaaa-01")
        );
        assert!(account.org_of(&ScopeKey::home(AccountId(3))).is_none());
        assert!(account.is_home_tenant("AAAA-01"));
        assert!(!account.is_home_tenant("bbbb-02"));
    }

    #[test]
    fn a_new_account_takes_the_lowest_free_id_and_port() {
        let mut accounts = Accounts::default();
        assert_eq!(
            accounts.add(9223, |port| port == 9223, no_folders),
            Some(AccountId(2))
        );
        assert_eq!(accounts.get(AccountId(2)).unwrap().port, 9224);
        assert_eq!(
            accounts.add(9223, nothing_listens, no_folders),
            Some(AccountId(3))
        );
        assert_eq!(accounts.get(AccountId(3)).unwrap().port, 9223);
        accounts.remove(AccountId(2));
        assert_eq!(
            accounts.add(9223, nothing_listens, no_folders),
            Some(AccountId(2))
        );
        assert_eq!(accounts.get(AccountId(2)).unwrap().port, 9224);
    }

    #[test]
    fn a_new_account_skips_ids_whose_profile_or_data_folder_is_still_there() {
        let directory = tempfile::tempdir().unwrap();
        let profile = |id: AccountId| {
            directory
                .path()
                .join(format!("rusty-teams-chrome-{}", id.0))
        };
        let folders = |id: AccountId| vec![profile(id), account_dir(directory.path(), id)];
        let mut accounts = Accounts::default();
        std::fs::create_dir_all(profile(AccountId(2))).unwrap();
        std::fs::create_dir_all(account_dir(directory.path(), AccountId(3))).unwrap();
        assert_eq!(
            accounts.add(9223, nothing_listens, folders),
            Some(AccountId(4))
        );
        std::fs::remove_dir_all(profile(AccountId(2))).unwrap();
        assert_eq!(
            accounts.add(9223, nothing_listens, folders),
            Some(AccountId(2))
        );
        assert_eq!(
            accounts.add(9223, nothing_listens, folders),
            Some(AccountId(5)),
            "the data folder of account 3 is still being deleted"
        );
    }

    #[test]
    fn an_account_with_id_zero_is_dropped_on_load() {
        let directory = tempfile::tempdir().unwrap();
        let path = directory.path().join(ACCOUNTS_FILE);
        Accounts {
            list: vec![
                Account::primary(),
                Account::new(AccountId(0), 9223),
                Account::new(AccountId(2), 9224),
            ],
            shown: ScopeKey::home(AccountId(0)),
            all: false,
        }
        .save(&path)
        .unwrap();
        let loaded = Accounts::load(&path);
        assert_eq!(
            loaded
                .list
                .iter()
                .map(|account| account.id)
                .collect::<Vec<_>>(),
            vec![AccountId::PRIMARY, AccountId(2)]
        );
        assert_eq!(loaded.shown, ScopeKey::home(AccountId::PRIMARY));
    }

    #[test]
    fn port_allocation_skips_used_and_listening_ports() {
        let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
        let taken = listener.local_addr().unwrap().port();
        assert!(port_listening(taken));
        assert_ne!(free_port(taken, &[], port_listening), Some(taken));
        assert_eq!(
            free_port(40000, &[40000, 40001], |port| port == 40002),
            Some(40003)
        );
        assert_eq!(free_port(u16::MAX, &[u16::MAX], nothing_listens), None);
        drop(listener);
    }

    #[test]
    fn the_primary_account_cannot_be_removed() {
        let mut accounts = Accounts::default();
        assert_eq!(accounts.remove(AccountId::PRIMARY), None);
        let second = accounts.add(9223, nothing_listens, no_folders).unwrap();
        accounts.show(&ScopeKey::home(second));
        assert_eq!(
            accounts.remove(second).map(|account| account.id),
            Some(second)
        );
        assert_eq!(accounts.shown, ScopeKey::home(AccountId::PRIMARY));
        assert_eq!(accounts.list.len(), 1);
    }

    #[test]
    fn data_lives_in_the_root_for_the_primary_and_in_its_own_folder_else() {
        let root = Path::new("/data/rusty-teams");
        assert_eq!(Account::primary().data_dir(root), root);
        assert_eq!(
            Account::new(AccountId(2), 9223).data_dir(root),
            PathBuf::from("/data/rusty-teams/accounts/2")
        );
    }

    #[test]
    fn the_identity_guard_records_matches_and_finds_other_users_and_duplicates() {
        let mut accounts = Accounts::default();
        let second = accounts.add(9223, nothing_listens, no_folders).unwrap();
        assert_eq!(
            accounts.verdict(AccountId::PRIMARY, &identity("u1")),
            IdentityVerdict::Record
        );
        accounts.record(AccountId::PRIMARY, &identity("u1"));
        assert_eq!(
            accounts.get(AccountId::PRIMARY).unwrap().email.as_deref(),
            Some("u1@contoso.example")
        );
        assert_eq!(
            accounts.verdict(AccountId::PRIMARY, &identity("U1")),
            IdentityVerdict::Same
        );
        assert_eq!(
            accounts.verdict(AccountId::PRIMARY, &identity("u9")),
            IdentityVerdict::OtherUser
        );
        assert_eq!(
            accounts.verdict(second, &identity("u1")),
            IdentityVerdict::Duplicate(AccountId::PRIMARY)
        );
        assert_eq!(
            accounts.verdict(second, &identity("u2")),
            IdentityVerdict::Record
        );
        accounts.record(second, &identity("u2"));
        assert_eq!(
            accounts.verdict(AccountId::PRIMARY, &identity("u2")),
            IdentityVerdict::OtherUser,
            "the primary account is never removed as a duplicate"
        );
        assert_eq!(
            accounts.verdict(AccountId(9), &identity("u3")),
            IdentityVerdict::OtherUser
        );
    }

    #[test]
    fn only_a_new_account_is_a_duplicate_and_one_with_a_user_is_another_user() {
        let mut accounts = Accounts::default();
        accounts.record(AccountId::PRIMARY, &identity("u1"));
        let second = accounts.add(9223, nothing_listens, no_folders).unwrap();
        accounts.record(second, &identity("u2"));
        assert_eq!(
            accounts.verdict(second, &identity("u1")),
            IdentityVerdict::OtherUser,
            "an account with its own user is never removed as a duplicate"
        );
        let third = accounts.add(9223, nothing_listens, no_folders).unwrap();
        assert_eq!(
            accounts.verdict(third, &identity("U2")),
            IdentityVerdict::Duplicate(second)
        );
        assert_eq!(
            accounts.verdict(third, &identity("u3")),
            IdentityVerdict::Record
        );
    }

    #[test]
    fn the_label_is_the_email_else_the_name() {
        let mut account = Account::primary();
        assert_eq!(account.label(), None);
        account.name = Some("Ada".into());
        assert_eq!(account.label(), Some("Ada"));
        account.email = Some("ada@contoso.example".into());
        assert_eq!(account.label(), Some("ada@contoso.example"));
    }
}
