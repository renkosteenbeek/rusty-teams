use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;

use app_base::accounts::{Account, FIRST_EXTRA_PORT, Identity, IdentityVerdict, port_listening};
use gpui_kit::Context;
use session::Transport;
use store::Store;
use tokio::sync::{oneshot, watch};

use crate::app_state::{AppEvent, AppState};
use crate::backend::{AccountStart, AccountTasks, EventSender, start_account};
use crate::org_actions::OrgRow;
use crate::scope::{AccountId, ScopeKey, View};
use crate::store_set::StoreSet;

/// The sign-in browsers of the accounts, each with its own profile and port.
pub trait AccountBrowsers: Send + Sync {
    /// Starts the browser of `account` and returns the transport its sessions go through. A
    /// profile that does not exist yet opens the visible sign-in window.
    fn start(&self, account: &Account) -> Arc<dyn Transport>;
    /// Stops the browser of `account` and deletes its profile.
    fn remove(&self, account: &Account);
    /// The profile folder the browser of `account` uses.
    fn profile_dir(&self, account: AccountId) -> Option<PathBuf>;
}

/// The running backend of every account, so accounts can be added and removed while the app runs.
pub struct Backends {
    events: EventSender,
    stores: Arc<StoreSet>,
    settings: Arc<Store>,
    activity: watch::Receiver<bool>,
    view: watch::Receiver<View>,
    ringable: bool,
    /// `None` where one account runs alone: on Windows and with an explicit DevTools endpoint.
    browsers: Option<Arc<dyn AccountBrowsers>>,
    running: HashMap<AccountId, AccountTasks>,
    first_port: u16,
    listening: fn(u16) -> bool,
}

impl Backends {
    pub fn new(
        events: EventSender,
        stores: Arc<StoreSet>,
        settings: Arc<Store>,
        activity: watch::Receiver<bool>,
        view: watch::Receiver<View>,
        ringable: bool,
        browsers: Option<Arc<dyn AccountBrowsers>>,
    ) -> Backends {
        Backends {
            events,
            stores,
            settings,
            activity,
            view,
            ringable,
            browsers,
            running: HashMap::new(),
            first_port: FIRST_EXTRA_PORT,
            listening: port_listening,
        }
    }

    /// Starts the backend of `account` on `transport`.
    pub fn start(&mut self, account: &Account, transport: Arc<dyn Transport>) {
        let tasks = start_account(
            AccountStart {
                account: account.id,
                stores: self.stores.clone(),
                settings: self.settings.clone(),
                transport,
                ringable: self.ringable,
                activity: self.activity.clone(),
                view: self.view.clone(),
            },
            self.events.clone(),
        );
        if let Some(previous) = self.running.insert(account.id, tasks) {
            previous.stop();
        }
    }

    /// Starts `account` in its own browser; false where one account runs alone.
    pub fn start_in_browser(&mut self, account: &Account) -> bool {
        let Some(browsers) = self.browsers.clone() else {
            return false;
        };
        let transport = browsers.start(account);
        self.start(account, transport);
        true
    }

    /// True when each account can run in a browser of its own.
    pub fn hosts_several(&self) -> bool {
        self.browsers.is_some()
    }

    /// The browser profile and data folder `account` would use, so a new account never takes
    /// folders a removed one is still deleting.
    fn folders(&self, account: AccountId) -> Vec<PathBuf> {
        self.browsers
            .iter()
            .filter_map(|browsers| browsers.profile_dir(account))
            .chain(self.stores.account_dir(account))
            .collect()
    }

    /// Stops the backend and the browser of `account` and deletes its browser profile.
    fn remove(&mut self, account: &Account) {
        if let Some(tasks) = self.running.remove(&account.id) {
            tasks.stop();
        }
        if let Some(browsers) = &self.browsers {
            browsers.remove(account);
        }
    }
}

/// One account in the account menu with its orgs.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccountSection {
    pub account: AccountId,
    /// The account's email or name; `None` while it is the only account, which the menu header
    /// shows already.
    pub title: Option<String>,
    /// The account's browser is signed in as another user than the one recorded.
    pub other_user: bool,
    pub removable: bool,
    pub orgs: Vec<OrgRow>,
}

/// The account as the menu names it.
pub fn account_title(account: &Account) -> String {
    account
        .label()
        .map(str::to_owned)
        .unwrap_or_else(|| app_base::ui_locale::tr("status_menu.new_account"))
}

impl AppState {
    /// The accounts of the account menu, each with its orgs.
    pub fn account_sections(&self) -> Vec<AccountSection> {
        let several = self.accounts.list.len() > 1;
        self.accounts
            .list
            .iter()
            .map(|account| AccountSection {
                account: account.id,
                title: several.then(|| account_title(account)),
                other_user: self.other_user.contains(&account.id),
                removable: !account.id.is_primary(),
                orgs: self.org_rows(account, several),
            })
            .collect()
    }

    /// Accounts are added on Linux and macOS, where each account gets a browser of its own.
    pub fn can_add_account(&self) -> bool {
        self.backends.as_ref().is_some_and(Backends::hosts_several)
    }

    /// Calls and new meetings of an org go through its account's call registration; until that
    /// has started, its chats and people offer none.
    pub fn calls_available(&self, key: &ScopeKey) -> bool {
        self.mode.demo || self.call_launchers.contains_key(&key.account)
    }

    /// Registers a new account and starts its browser with the sign-in window. Its orgs appear
    /// once it signed in, and the window shows it once it connects.
    pub fn add_account(&mut self, cx: &mut Context<Self>) {
        let Some(backends) = self
            .backends
            .as_ref()
            .filter(|backends| backends.hosts_several())
        else {
            return;
        };
        let Some(id) = self
            .accounts
            .add(backends.first_port, backends.listening, |id| {
                backends.folders(id)
            })
        else {
            return;
        };
        self.save_accounts();
        let Some(account) = self.accounts.get(id).cloned() else {
            return;
        };
        self.open_scopes(&account.scope_keys());
        self.pending_account = Some(id);
        if let Some(backends) = self.backends.as_mut() {
            backends.start_in_browser(&account);
        }
        cx.emit(AppEvent::Status);
        cx.notify();
    }

    /// Removes an account other than the primary one: stops its backend and browser, deletes
    /// its browser profile and caches and drops its scopes. A window that showed it shows the
    /// primary account again.
    pub fn remove_account(&mut self, id: AccountId, cx: &mut Context<Self>) {
        if id.is_primary() {
            return;
        }
        let Some(account) = self.accounts.get(id).cloned() else {
            return;
        };
        if self.view.is_all() {
            if self
                .selection
                .as_ref()
                .is_some_and(|selection| selection.scope.account == id)
            {
                self.selection = None;
                cx.emit(AppEvent::Selection);
            }
        } else if self.shown.account == id {
            self.show_scope(&ScopeKey::home(AccountId::PRIMARY), cx);
        }
        if self
            .call
            .as_ref()
            .is_some_and(|call| call.scope.account == id)
        {
            self.leave_call(cx);
        }
        self.call_launchers.remove(&id);
        self.rings.forget_account(id);
        if self
            .pending_answer
            .as_ref()
            .is_some_and(|answer| answer.key.account == id)
        {
            self.pending_answer = None;
        }
        crate::call::speed_dial::save(&self.settings, id, &[]);
        self.speed_dials.remove(&id);
        self.accounts.remove(id);
        self.save_accounts();
        if let Some(backends) = self.backends.as_mut() {
            backends.remove(&account);
        }
        self.scopes.retain(|scope| scope.key.account != id);
        self.follow_selection(cx);
        if let Err(error) = self.stores.remove_account(id) {
            crate::diagnostics::record(format!(
                "accounts: data of an account not removed: {error}"
            ));
        }
        self.browser_sign_in.forget(id);
        self.other_user.remove(&id);
        if self.pending_account == Some(id) {
            self.pending_account = None;
        }
        self.refresh_connection_banner(cx);
        for event in [
            AppEvent::Sidebar,
            AppEvent::Activity,
            AppEvent::Status,
            AppEvent::Ring,
        ] {
            cx.emit(event);
        }
        cx.notify();
    }

    /// Checks who an account's browser signed in as before its orgs start: the first user of an
    /// account is recorded, another user keeps them stopped, and a new account that signed in as
    /// the user of another account is removed again.
    pub(crate) fn take_identity(
        &mut self,
        id: AccountId,
        identity: Identity,
        reply: oneshot::Sender<bool>,
        cx: &mut Context<Self>,
    ) {
        if self.accounts.get(id).is_none() {
            return;
        }
        let verdict = self.accounts.verdict(id, &identity);
        match verdict {
            IdentityVerdict::Record | IdentityVerdict::Same => {
                let changed = verdict == IdentityVerdict::Record
                    || self.accounts.get(id).is_some_and(|account| {
                        account.email != identity.email || account.name != identity.name
                    });
                if changed {
                    self.accounts.record(id, &identity);
                    self.save_accounts();
                }
                self.other_user.remove(&id);
                let _ = reply.send(true);
            }
            IdentityVerdict::OtherUser => {
                if self.other_user.insert(id) {
                    crate::diagnostics::record(format!(
                        "accounts: account {} is signed in as another user",
                        id.0
                    ));
                }
                let _ = reply.send(false);
            }
            IdentityVerdict::Duplicate(existing) => {
                drop(reply);
                self.remove_account(id, cx);
                self.show_scope(&ScopeKey::home(existing), cx);
                self.raise_notice(app_base::ui_locale::tr("accounts.already_added"), None, cx);
            }
        }
        cx.emit(AppEvent::Status);
        cx.notify();
    }

    /// Shows the account added in this run once its home org is online.
    pub(crate) fn show_added_account(&mut self, key: &ScopeKey, cx: &mut Context<Self>) {
        if key.is_home() && self.pending_account == Some(key.account) {
            self.pending_account = None;
            self.show_scope(key, cx);
        }
    }

    pub(crate) fn save_accounts(&self) {
        if let Some(Err(error)) = self
            .accounts_file
            .as_ref()
            .map(|path| self.accounts.save(path))
        {
            crate::diagnostics::record(format!(
                "accounts: {} not saved: {error}",
                app_base::accounts::ACCOUNTS_FILE
            ));
        }
    }
}

#[cfg(test)]
mod tests {
    use std::path::Path;
    use std::sync::Mutex;

    use app_base::accounts::{ACCOUNTS_FILE, Accounts, Org};
    use gpui_kit::{AppContext as _, Entity, TestAppContext};
    use session::{App, BoxFuture, Diagnosis, OpenedTab};
    use tokio::sync::mpsc;

    use super::*;
    use crate::app_state::Mode;
    use crate::backend::{BackendEvent, ConnectionState, ScopeEvent};
    use crate::browser_sign_in::BrowserSignInState;
    use crate::call::CallLauncher;
    use crate::scope::Scope;
    use crate::store_set::HOME_DATABASE;

    const FREE_PORT: u16 = 41000;
    const GUEST: &str = "cccc-0003";

    struct NoBrowser;

    impl Transport for NoBrowser {
        fn check(&self) -> BoxFuture<'_, session::Result<()>> {
            Box::pin(async { Err(session::Error::NoAppTab) })
        }

        fn open(&self, _: App, _: bool) -> BoxFuture<'_, session::Result<Option<OpenedTab>>> {
            Box::pin(async { Ok(None) })
        }

        fn wake(&self, _: App) -> BoxFuture<'_, session::Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn diagnose(&self) -> BoxFuture<'_, session::Result<Diagnosis>> {
            Box::pin(async { Err(session::Error::NoAppTab) })
        }
    }

    #[derive(Default)]
    struct Browsers {
        started: Mutex<Vec<AccountId>>,
        removed: Mutex<Vec<AccountId>>,
        profiles: Option<PathBuf>,
    }

    impl AccountBrowsers for Browsers {
        fn start(&self, account: &Account) -> Arc<dyn Transport> {
            self.started.lock().unwrap().push(account.id);
            Arc::new(NoBrowser)
        }

        fn remove(&self, account: &Account) {
            self.removed.lock().unwrap().push(account.id);
        }

        fn profile_dir(&self, account: AccountId) -> Option<PathBuf> {
            self.profiles
                .as_ref()
                .map(|root| root.join(format!("profile-{}", account.0)))
        }
    }

    fn primary() -> ScopeKey {
        ScopeKey::home(AccountId::PRIMARY)
    }

    fn identity(user_id: &str) -> Identity {
        Identity {
            user_id: user_id.into(),
            email: Some(format!("{user_id}@contoso.example")),
            name: Some(user_id.to_uppercase()),
        }
    }

    fn app(cx: &mut TestAppContext, directory: &Path, browsers: Arc<Browsers>) -> Entity<AppState> {
        cx.update(gpui_kit::init);
        let stores = Arc::new(StoreSet::on_disk(directory.join(HOME_DATABASE)));
        let home_store = stores.open(&primary()).unwrap();
        let settings = Arc::new(Store::open_in_memory().unwrap());
        let (events, _) = mpsc::unbounded_channel();
        let (_, activity) = watch::channel(true);
        let (view_to_backend, view) = watch::channel(View::Scope(primary()));
        let browsers: Arc<dyn AccountBrowsers> = browsers;
        let mut backends = Backends::new(
            events,
            stores.clone(),
            settings.clone(),
            activity,
            view,
            false,
            Some(browsers),
        );
        backends.first_port = FREE_PORT;
        backends.listening = |port| port == FREE_PORT;
        let accounts_file = directory.join(ACCOUNTS_FILE);
        cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(
                    Scope::open(primary(), home_store, Mode::default()),
                    settings,
                    Mode::default(),
                );
                state.stores = stores;
                state.accounts_file = Some(accounts_file);
                state.view_to_backend = Some(view_to_backend);
                state.backends = Some(backends);
                state
            })
        })
    }

    /// Adds an account and lets it sign in as `user_id`; true when its orgs may start.
    fn sign_in_new(state: &mut AppState, user_id: &str, cx: &mut Context<AppState>) -> bool {
        state.add_account(cx);
        let id = state.accounts.list.last().unwrap().id;
        let (reply, mut verdict) = oneshot::channel();
        state.apply(BackendEvent::Identity(id, identity(user_id), reply), cx);
        verdict.try_recv() == Ok(true)
    }

    fn online(state: &mut AppState, key: ScopeKey, cx: &mut Context<AppState>) {
        state.apply(
            BackendEvent::Scope(key, ScopeEvent::Connection(ConnectionState::Online)),
            cx,
        );
    }

    #[gpui_kit::test]
    fn an_added_account_signs_in_in_its_own_browser_and_shows_once_it_connects(
        cx: &mut TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let browsers = Arc::new(Browsers::default());
        let app = app(cx, directory.path(), browsers.clone());
        let second = AccountId(2);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(state.can_add_account());
                assert_eq!(state.account_sections()[0].title, None);
                state.add_account(cx);
                assert_eq!(state.accounts.get(second).unwrap().port, FREE_PORT + 1);
                assert_eq!(*browsers.started.lock().unwrap(), vec![second]);
                assert!(state.scope(&ScopeKey::home(second)).is_some());
                state.apply(
                    BackendEvent::BrowserSignIn(second, BrowserSignInState::AwaitingSignIn),
                    cx,
                );
                assert_eq!(state.shown, primary());
                assert_eq!(state.shown_sign_in(), &BrowserSignInState::Idle);
                let (reply, mut verdict) = oneshot::channel();
                state.apply(BackendEvent::Identity(second, identity("u2"), reply), cx);
                assert_eq!(verdict.try_recv(), Ok(true));
                assert_eq!(state.shown, primary(), "shown once it connects");
                online(state, ScopeKey::home(second), cx);
                assert_eq!(state.shown, ScopeKey::home(second));
                assert_eq!(state.shown_sign_in(), &BrowserSignInState::AwaitingSignIn);
                let sections = state.account_sections();
                assert_eq!(sections.len(), 2);
                assert_eq!(sections[1].title.as_deref(), Some("u2@contoso.example"));
                assert!(sections[1].removable && !sections[0].removable);
                assert!(sections[1].orgs[0].shown && !sections[0].orgs[0].shown);
                assert_eq!(sections[1].orgs[0].key, ScopeKey::home(second));
            })
        });
        let saved = Accounts::load(&directory.path().join(ACCOUNTS_FILE));
        let account = saved.get(second).unwrap();
        assert_eq!(account.user_id.as_deref(), Some("u2"));
        assert_eq!(account.name.as_deref(), Some("U2"));
        assert_eq!(saved.shown, ScopeKey::home(second));
    }

    #[gpui_kit::test]
    fn removing_an_account_stops_it_and_deletes_its_profile_and_data(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let browsers = Arc::new(Browsers::default());
        let app = app(cx, directory.path(), browsers.clone());
        let second = AccountId(2);
        let guest = ScopeKey::guest(second, GUEST);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(sign_in_new(state, "u2", cx));
                state.apply(
                    BackendEvent::Orgs(
                        second,
                        vec![
                            Org {
                                id: "bbbb-0002".into(),
                                name: "Fabrikam".into(),
                                guest: false,
                            },
                            Org {
                                id: GUEST.into(),
                                name: "Northwind".into(),
                                guest: true,
                            },
                        ],
                    ),
                    cx,
                );
                assert!(state.scope(&guest).is_some());
                state.show_scope(&guest, cx);
                state.remove_account(AccountId::PRIMARY, cx);
                assert_eq!(state.accounts.list.len(), 2);
                state.remove_account(second, cx);
                assert_eq!(state.shown, primary());
                assert!(state.scopes.iter().all(|scope| scope.key.account != second));
                assert!(state.accounts.get(second).is_none());
                assert_eq!(*browsers.removed.lock().unwrap(), vec![second]);
                assert_eq!(state.account_sections().len(), 1);
            })
        });
        assert!(!directory.path().join("accounts/2").exists());
        assert!(directory.path().join(HOME_DATABASE).exists());
        let saved = Accounts::load(&directory.path().join(ACCOUNTS_FILE));
        assert_eq!(saved, Accounts::default());
    }

    #[gpui_kit::test]
    fn the_user_of_another_account_is_removed_again_with_a_notice(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let browsers = Arc::new(Browsers::default());
        let app = app(cx, directory.path(), browsers.clone());
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(sign_in_new(state, "u2", cx));
                online(state, ScopeKey::home(AccountId(2)), cx);
                state.show_scope(&primary(), cx);
                assert!(!sign_in_new(state, "U2", cx));
                assert!(state.accounts.get(AccountId(3)).is_none());
                assert!(
                    state
                        .scopes
                        .iter()
                        .all(|scope| scope.key.account != AccountId(3))
                );
                assert_eq!(*browsers.removed.lock().unwrap(), vec![AccountId(3)]);
                assert_eq!(state.shown, ScopeKey::home(AccountId(2)));
                assert!(state.notice.is_some());
                assert_eq!(state.pending_account, None);
            })
        });
        assert!(!directory.path().join("accounts/3").exists());
        assert!(directory.path().join("accounts/2").exists());
    }

    #[gpui_kit::test]
    fn an_account_with_its_own_user_is_kept_when_it_signs_in_as_another_account(
        cx: &mut TestAppContext,
    ) {
        let directory = tempfile::tempdir().unwrap();
        let browsers = Arc::new(Browsers::default());
        let app = app(cx, directory.path(), browsers.clone());
        let second = AccountId(2);
        let verdict = |state: &mut AppState, id, user_id: &str, cx: &mut Context<AppState>| {
            let (reply, mut verdict) = oneshot::channel();
            state.apply(BackendEvent::Identity(id, identity(user_id), reply), cx);
            verdict.try_recv().ok()
        };
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert_eq!(verdict(state, AccountId::PRIMARY, "u1", cx), Some(true));
                assert!(sign_in_new(state, "u2", cx));
                online(state, ScopeKey::home(second), cx);
                assert_eq!(verdict(state, second, "U1", cx), Some(false));
                assert!(state.accounts.get(second).is_some());
                assert!(state.scope(&ScopeKey::home(second)).is_some());
                assert!(browsers.removed.lock().unwrap().is_empty());
                assert!(state.other_user.contains(&second));
                assert!(state.notice.is_none());
                assert_eq!(
                    state.accounts.get(second).unwrap().user_id.as_deref(),
                    Some("u2")
                );
                assert_eq!(verdict(state, second, "u2", cx), Some(true));
                assert!(!state.other_user.contains(&second));
            })
        });
        assert!(directory.path().join("accounts/2").exists());
    }

    #[gpui_kit::test]
    fn a_new_account_skips_the_folders_a_removed_one_still_deletes(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let profiles = directory.path().join("profiles");
        let browsers = Arc::new(Browsers {
            profiles: Some(profiles.clone()),
            ..Browsers::default()
        });
        let app = app(cx, directory.path(), browsers.clone());
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(sign_in_new(state, "u2", cx));
                std::fs::create_dir_all(profiles.join("profile-2")).unwrap();
                state.remove_account(AccountId(2), cx);
                state.add_account(cx);
                assert!(state.accounts.get(AccountId(2)).is_none());
                assert!(state.accounts.get(AccountId(3)).is_some());
                std::fs::remove_dir_all(profiles.join("profile-2")).unwrap();
                state.add_account(cx);
                assert!(state.accounts.get(AccountId(2)).is_some());
                assert_eq!(
                    *browsers.started.lock().unwrap(),
                    vec![AccountId(2), AccountId(3), AccountId(2)]
                );
            })
        });
    }

    #[gpui_kit::test]
    fn another_user_keeps_the_account_stopped_and_marks_it_in_the_menu(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let app = app(cx, directory.path(), Arc::new(Browsers::default()));
        let verdict = |state: &mut AppState, user_id: &str, cx: &mut Context<AppState>| {
            let (reply, mut verdict) = oneshot::channel();
            state.apply(
                BackendEvent::Identity(AccountId::PRIMARY, identity(user_id), reply),
                cx,
            );
            verdict.try_recv().ok()
        };
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert_eq!(verdict(state, "u1", cx), Some(true));
                assert_eq!(verdict(state, "u9", cx), Some(false));
                assert!(state.other_user.contains(&AccountId::PRIMARY));
                assert!(state.account_sections()[0].other_user);
                assert_eq!(
                    state
                        .accounts
                        .get(AccountId::PRIMARY)
                        .unwrap()
                        .user_id
                        .as_deref(),
                    Some("u1")
                );
                assert_eq!(verdict(state, "u1", cx), Some(true));
                assert!(!state.account_sections()[0].other_user);
            })
        });
    }

    #[gpui_kit::test]
    fn every_account_calls_through_its_own_launcher_once_it_has_one(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let app = app(cx, directory.path(), Arc::new(Browsers::default()));
        let second = ScopeKey::home(AccountId(2));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(!state.calls_available(&primary()), "no registration yet");
                state.apply(
                    BackendEvent::Calls(AccountId::PRIMARY, CallLauncher::stopped()),
                    cx,
                );
                assert!(state.calls_available(&primary()));
                assert!(state.calls_available(&ScopeKey::guest(AccountId::PRIMARY, GUEST)));
                assert!(state.calendar_available());
                assert!(sign_in_new(state, "u2", cx));
                online(state, second.clone(), cx);
                assert!(!state.calls_available(&second));
                assert!(!state.calls_tab_available(), "no dead Calls tab");
                state.start_chat_call(&second, "unknown-chat", cx);
                assert!(state.notice.is_none(), "nothing tried without a launcher");
                state.apply(
                    BackendEvent::Calls(AccountId(2), CallLauncher::stopped()),
                    cx,
                );
                assert!(state.calls_available(&second));
                assert!(state.calls_tab_available());
                assert!(!state.calendar_available(), "the calendar stays primary");
                state.start_chat_call(&second, "unknown-chat", cx);
                assert!(state.notice.is_some(), "account 2 tries the call itself");
                state.remove_account(AccountId(2), cx);
                assert!(!state.call_launchers.contains_key(&AccountId(2)));
                assert!(state.call_launchers.contains_key(&AccountId::PRIMARY));
                state.apply(
                    BackendEvent::Calls(AccountId(2), CallLauncher::stopped()),
                    cx,
                );
                assert!(
                    !state.call_launchers.contains_key(&AccountId(2)),
                    "a late registration of a removed account is dropped"
                );
            })
        });
    }

    #[gpui_kit::test]
    fn without_own_browsers_no_account_can_be_added(cx: &mut TestAppContext) {
        let directory = tempfile::tempdir().unwrap();
        let app = app(cx, directory.path(), Arc::new(Browsers::default()));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.backends = None;
                assert!(!state.can_add_account());
                state.add_account(cx);
                assert_eq!(state.accounts.list.len(), 1);
            })
        });
    }
}
