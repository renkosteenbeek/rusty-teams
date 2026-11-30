use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use app_base::accounts::account_dir;
use store::Store;

use crate::scope::{AccountId, ScopeKey, Tenant};

pub const HOME_DATABASE: &str = "cache.sqlite3";
const OPEN_ATTEMPTS: u32 = 20;
const OPEN_INTERVAL: Duration = Duration::from_millis(500);

/// The one cache per scope, shared by the window and the backend of that scope.
pub struct StoreSet {
    primary_home: Option<PathBuf>,
    open: Mutex<HashMap<ScopeKey, Arc<Store>>>,
}

impl StoreSet {
    /// Caches on disk, with the primary account's home cache at `primary_home` and every other
    /// cache beside it.
    pub fn on_disk(primary_home: PathBuf) -> StoreSet {
        StoreSet {
            primary_home: Some(primary_home),
            open: Mutex::new(HashMap::new()),
        }
    }

    /// Caches that live as long as the process, for the demo and tests.
    pub fn in_memory() -> StoreSet {
        StoreSet {
            primary_home: None,
            open: Mutex::new(HashMap::new()),
        }
    }

    /// The cache of `key`, opened on first use. Opening waits a while for a cache that the
    /// previous process still holds while it exits.
    pub fn open(&self, key: &ScopeKey) -> store::Result<Arc<Store>> {
        let mut open = self
            .open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        if let Some(store) = open.get(key) {
            return Ok(store.clone());
        }
        let store = match &self.primary_home {
            Some(primary_home) => open_file(&store_path(primary_home, key))?,
            None => Store::open_in_memory()?,
        };
        let store = Arc::new(store);
        open.insert(key.clone(), store.clone());
        Ok(store)
    }

    /// The folder of `account`'s caches; `None` for the data folder itself, which holds the
    /// primary account's caches, and for caches in memory.
    pub fn account_dir(&self, account: AccountId) -> Option<PathBuf> {
        let root = self.primary_home.as_ref()?.parent()?;
        Some(account_dir(root, account)).filter(|directory| directory != root)
    }

    /// Closes the caches of `account` and deletes its folder.
    pub fn remove_account(&self, account: AccountId) -> std::io::Result<()> {
        self.open
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .retain(|key, _| key.account != account);
        let Some(directory) = self.account_dir(account) else {
            return Ok(());
        };
        match std::fs::remove_dir_all(directory) {
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(()),
            other => other,
        }
    }
}

/// Where the cache of `key` lives. The primary account keeps its caches beside `primary_home`,
/// every other account in `accounts/<n>/` there, with the same file names.
pub fn store_path(primary_home: &Path, key: &ScopeKey) -> PathBuf {
    let file = match &key.tenant {
        Tenant::Home if key.account.is_primary() => return primary_home.to_path_buf(),
        Tenant::Home => HOME_DATABASE.to_owned(),
        Tenant::Guest(tenant) => format!("cache-{tenant}.sqlite3"),
    };
    let root = primary_home.parent().unwrap_or(Path::new(""));
    account_dir(root, key.account).join(file)
}

fn open_file(path: &Path) -> store::Result<Store> {
    if let Some(directory) = path.parent() {
        let _ = std::fs::create_dir_all(directory);
    }
    for _ in 1..OPEN_ATTEMPTS {
        match Store::open(path) {
            Ok(store) => return Ok(store),
            Err(_) => std::thread::sleep(OPEN_INTERVAL),
        }
    }
    Store::open(path)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn home() -> PathBuf {
        PathBuf::from("/data/rusty-teams/cache.sqlite3")
    }

    #[test]
    fn the_primary_home_cache_is_the_given_path_and_guests_sit_beside_it() {
        assert_eq!(
            store_path(&home(), &ScopeKey::home(AccountId::PRIMARY)),
            home()
        );
        assert_eq!(
            store_path(&home(), &ScopeKey::guest(AccountId::PRIMARY, "AB-12")),
            PathBuf::from("/data/rusty-teams/cache-ab-12.sqlite3")
        );
        let database = PathBuf::from("/tmp/other/test.sqlite3");
        assert_eq!(
            store_path(&database, &ScopeKey::guest(AccountId::PRIMARY, "ab-12")),
            PathBuf::from("/tmp/other/cache-ab-12.sqlite3")
        );
    }

    #[test]
    fn other_accounts_keep_the_same_file_names_in_their_own_folder() {
        assert_eq!(
            store_path(&home(), &ScopeKey::home(AccountId(2))),
            PathBuf::from("/data/rusty-teams/accounts/2/cache.sqlite3")
        );
        assert_eq!(
            store_path(&home(), &ScopeKey::guest(AccountId(3), "ab-12")),
            PathBuf::from("/data/rusty-teams/accounts/3/cache-ab-12.sqlite3")
        );
    }

    #[test]
    fn a_scope_gets_one_store_and_two_scopes_get_two() {
        let stores = StoreSet::in_memory();
        let home = ScopeKey::home(AccountId::PRIMARY);
        let guest = ScopeKey::guest(AccountId::PRIMARY, "ab-12");
        let first = stores.open(&home).unwrap();
        assert!(Arc::ptr_eq(&first, &stores.open(&home).unwrap()));
        assert!(!Arc::ptr_eq(&first, &stores.open(&guest).unwrap()));
    }

    #[test]
    fn removing_an_account_deletes_only_its_own_folder() {
        let directory = tempfile::tempdir().unwrap();
        let stores = StoreSet::on_disk(directory.path().join("cache.sqlite3"));
        let primary = ScopeKey::home(AccountId::PRIMARY);
        let second = ScopeKey::home(AccountId(2));
        let first_store = stores.open(&second).unwrap();
        stores
            .open(&ScopeKey::guest(AccountId(2), "ab-12"))
            .unwrap();
        stores.open(&primary).unwrap();
        stores.open(&ScopeKey::home(AccountId(3))).unwrap();
        assert_eq!(stores.account_dir(AccountId::PRIMARY), None);
        assert_eq!(
            stores.account_dir(AccountId(2)),
            Some(directory.path().join("accounts/2"))
        );
        stores.remove_account(AccountId(2)).unwrap();
        assert!(!directory.path().join("accounts/2").exists());
        assert!(directory.path().join("accounts/3/cache.sqlite3").exists());
        assert!(directory.path().join("cache.sqlite3").exists());
        assert!(!Arc::ptr_eq(&first_store, &stores.open(&second).unwrap()));
        stores.remove_account(AccountId::PRIMARY).unwrap();
        assert!(directory.path().join("cache.sqlite3").exists());
        assert_eq!(
            stores.account_dir(AccountId(0)),
            Some(directory.path().join("accounts/0"))
        );
        stores.remove_account(AccountId(0)).unwrap();
        assert!(directory.path().join("cache.sqlite3").exists());
        assert!(directory.path().join("accounts/3/cache.sqlite3").exists());
        assert_eq!(StoreSet::in_memory().account_dir(AccountId(2)), None);
    }

    #[test]
    fn caches_on_disk_open_in_their_own_files() {
        let directory = tempfile::tempdir().unwrap();
        let stores = StoreSet::on_disk(directory.path().join("cache.sqlite3"));
        let guest = ScopeKey::guest(AccountId(2), "ab-12");
        stores.open(&guest).unwrap();
        assert!(
            directory
                .path()
                .join("accounts/2/cache-ab-12.sqlite3")
                .exists()
        );
    }
}
