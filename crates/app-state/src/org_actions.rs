use app_base::accounts::{Account, Accounts, Org};
use gpui_kit::Context;
use url::Url;

use crate::account_actions::account_title;
use crate::app_state::{AppEvent, AppState, Selection, selection_for};
use crate::backend::ConnectionState;
use crate::scope::{AccountId, Scope, ScopeKey, View};
use crate::sidebar_model::{any_unread_channel, unread_chat_count};

const LINK_HOSTS: [&str; 2] = ["teams.microsoft.com", "teams.cloud.microsoft"];
const LINK_KINDS: [&str; 3] = ["chat", "message", "channel"];

/// One organization in the account menu.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OrgRow {
    pub key: ScopeKey,
    pub name: String,
    pub guest: bool,
    pub shown: bool,
    /// Chats with unread messages in an org the window does not show.
    pub unread: usize,
    pub needs_sign_in: bool,
}

/// A Teams link to a chat, channel or message, with the tenant it names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TeamsLink {
    pub conversation_id: String,
    pub message_id: Option<String>,
    pub tenant: Option<String>,
}

impl std::str::FromStr for TeamsLink {
    type Err = ();

    fn from_str(raw: &str) -> Result<Self, Self::Err> {
        let url = Url::parse(raw.trim()).map_err(|_| ())?;
        let known_host = match url.scheme() {
            "msteams" => url.host().is_none(),
            "https" => url
                .host_str()
                .is_some_and(|host| LINK_HOSTS.contains(&host)),
            _ => false,
        };
        if !known_host {
            return Err(());
        }
        let segments: Vec<String> = url
            .path()
            .trim_start_matches('/')
            .split('/')
            .map(|segment| {
                percent_encoding::percent_decode_str(segment)
                    .decode_utf8_lossy()
                    .into_owned()
            })
            .collect();
        let [l, kind, conversation_id, rest @ ..] = segments.as_slice() else {
            return Err(());
        };
        if l != "l" || !LINK_KINDS.contains(&kind.as_str()) || conversation_id.is_empty() {
            return Err(());
        }
        let message_id = match kind.as_str() {
            "message" => rest.first().filter(|id| !id.is_empty()).cloned(),
            _ => None,
        };
        Ok(TeamsLink {
            conversation_id: conversation_id.clone(),
            message_id,
            tenant: link_tenant(&url),
        })
    }
}

/// `tenantId` of the query, else `Tid` of the `context` JSON that meeting and chat links carry.
fn link_tenant(url: &Url) -> Option<String> {
    let mut context_tenant = None;
    for (name, value) in url.query_pairs() {
        match name.as_ref() {
            "tenantId" if !value.is_empty() => return Some(value.to_ascii_lowercase()),
            "context" => {
                context_tenant = serde_json::from_str::<serde_json::Value>(&value)
                    .ok()
                    .and_then(|context| context["Tid"].as_str().map(str::to_ascii_lowercase))
                    .filter(|tenant| !tenant.is_empty());
            }
            _ => {}
        }
    }
    context_tenant
}

impl AppState {
    /// Takes an account's org list and opens a scope for every org that has none yet.
    pub(crate) fn take_org_list(
        &mut self,
        account: AccountId,
        list: Vec<Org>,
        cx: &mut Context<Self>,
    ) {
        if self.accounts.replace_orgs(account, list) {
            self.save_accounts();
        }
        let Some(keys) = self.accounts.get(account).map(Account::scope_keys) else {
            return;
        };
        self.open_scopes(&keys);
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }

    /// Opens the scopes of every account and org saved from the last run, so the menu and the
    /// shown org are there before the backends list them again.
    pub fn adopt_accounts(&mut self, accounts: Accounts) {
        let shown = accounts.shown();
        let all = accounts.view().is_all();
        for account in &accounts.list {
            self.open_scopes(&account.scope_keys());
        }
        self.accounts = accounts;
        if all {
            self.view = View::All;
            self.shown = self.primary().key.clone();
        } else if self.scope(&shown).is_some() {
            self.shown = shown.clone();
            self.view = View::Scope(shown);
        }
    }

    /// The account menu offers the All accounts view while the window holds more than one org.
    pub fn offers_all_view(&self) -> bool {
        self.scopes.len() > 1
    }

    /// The scopes the window shows, in account and org order.
    pub fn scopes_in_view(&self) -> impl Iterator<Item = &Scope> {
        self.scopes
            .iter()
            .filter(move |scope| self.view.shows(&scope.key))
    }

    /// Shows every org of every account together. Teams has no such view; it only adds to the
    /// per-org view, which stays as Teams shows it.
    pub fn show_all(&mut self, cx: &mut Context<Self>) {
        if self.view.is_all() {
            return;
        }
        self.view = View::All;
        self.accounts.show_all();
        self.save_accounts();
        self.send_view();
        if std::mem::take(&mut self.new_chat) {
            cx.emit(AppEvent::Selection);
        }
        self.follow_selection(cx);
        self.refresh_connection_banner(cx);
        for event in [
            AppEvent::Sidebar,
            AppEvent::Directory,
            AppEvent::Activity,
            AppEvent::ChatSettings,
            AppEvent::Status,
        ] {
            cx.emit(event);
        }
        cx.notify();
    }

    /// In the All accounts view, makes `key` the scope of the window chrome.
    pub(crate) fn follow(&mut self, key: ScopeKey, cx: &mut Context<Self>) {
        if self.shown == key || self.scope(&key).is_none() {
            return;
        }
        self.shown = key;
        self.refresh_connection_banner(cx);
        for event in [
            AppEvent::Directory,
            AppEvent::ChatSettings,
            AppEvent::Status,
        ] {
            cx.emit(event);
        }
    }

    /// In the All accounts view, gives the window chrome to the primary account, whose calls and
    /// calendar the Calls and Calendar pages show.
    pub fn follow_primary(&mut self, cx: &mut Context<Self>) {
        if self.view.is_all() {
            let primary = self.primary().key.clone();
            self.follow(primary, cx);
        }
    }

    /// In the All accounts view, gives the window chrome the scope of the open conversation, or
    /// the primary account's home while none is open.
    pub(crate) fn follow_selection(&mut self, cx: &mut Context<Self>) {
        if !self.view.is_all() {
            return;
        }
        let key = self
            .selection
            .as_ref()
            .map(|selection| selection.scope.clone())
            .unwrap_or_else(|| self.primary().key.clone());
        self.follow(key, cx);
    }

    fn send_view(&self) {
        if let Some(backend) = &self.view_to_backend {
            let _ = backend.send(self.view.clone());
        }
    }

    /// The rail's Chat badge: chats with unread messages in the scopes the window shows.
    pub fn unread_chats_in_view(&self) -> usize {
        self.scopes_in_view()
            .map(|scope| unread_chat_count(&scope.sidebar.chats) as usize)
            .sum()
    }

    /// The rail's Teams dot: an unread channel in a scope the window shows.
    pub fn unread_channel_in_view(&self) -> bool {
        self.scopes_in_view()
            .any(|scope| any_unread_channel(&scope.sidebar))
    }

    /// The org of `key` as rows of the All accounts view name it.
    pub fn org_label(&self, key: &ScopeKey) -> String {
        self.org_name(key)
            .or_else(|| self.accounts.get(key.account).map(account_title))
            .unwrap_or_default()
    }

    /// Opens a scope for each of `keys` not open yet, from its cache, and keeps the scopes of an
    /// account in the order of `keys`.
    pub(crate) fn open_scopes(&mut self, keys: &[ScopeKey]) {
        for key in keys {
            self.load_speed_dial(key.account);
            if self.scope(key).is_some() {
                continue;
            }
            match self.stores.open(key) {
                Ok(store) => self.scopes.push(Scope::open(key.clone(), store, self.mode)),
                Err(error) => {
                    crate::diagnostics::record(format!("orgs: cache of an org not opened: {error}"))
                }
            }
        }
        self.scopes.sort_by_key(|scope| {
            (
                scope.key.account,
                keys.iter()
                    .position(|key| *key == scope.key)
                    .unwrap_or(usize::MAX),
            )
        });
    }

    /// Shows `key` in the window in place: its chat list, its last open chat and its connection.
    pub fn show_scope(&mut self, key: &ScopeKey, cx: &mut Context<Self>) {
        if self.view == View::Scope(key.clone()) {
            return;
        }
        let Some(last_target) = self.scope(key).map(|scope| scope.last_target.clone()) else {
            return;
        };
        self.shown = key.clone();
        self.view = View::Scope(key.clone());
        self.accounts.show(key);
        self.save_accounts();
        self.send_view();
        self.quick_view = None;
        self.manage_team = None;
        self.new_chat = false;
        match last_target {
            Some(target) => self.select(
                Selection {
                    scope: key.clone(),
                    target,
                },
                cx,
            ),
            None => {
                self.selection = None;
                cx.emit(AppEvent::Selection);
            }
        }
        self.refresh_connection_banner(cx);
        for event in [
            AppEvent::Sidebar,
            AppEvent::Directory,
            AppEvent::Activity,
            AppEvent::ChatSettings,
            AppEvent::Status,
        ] {
            cx.emit(event);
        }
        cx.notify();
    }

    /// The calendar is the primary account's Outlook, so it shows in that account's home org
    /// only; a guest org has no calendar for the account, like in Teams. The All accounts view
    /// holds the primary home, so it has the calendar too.
    pub fn calendar_available(&self) -> bool {
        self.view.is_all() || self.shown == ScopeKey::home(AccountId::PRIMARY)
    }

    /// The Calls page of the shown org's account; the All accounts view merges every account's.
    pub fn calls_tab_available(&self) -> bool {
        self.view.is_all() || self.calls_available(&self.shown)
    }

    /// The orgs of `account` in the account menu. A single org of a single account needs no
    /// switcher, like Teams; with several accounts every account has at least its home row.
    pub(crate) fn org_rows(&self, account: &Account, several: bool) -> Vec<OrgRow> {
        let mut rows: Vec<OrgRow> = account
            .orgs
            .iter()
            .filter_map(|org| {
                let key = org.scope_key(account.id)?;
                Some(self.org_row(key, org.name.clone(), org.guest))
            })
            .collect();
        if !several && rows.len() < 2 {
            return Vec::new();
        }
        if rows.is_empty() {
            rows.push(self.org_row(ScopeKey::home(account.id), account_title(account), false));
        }
        rows
    }

    fn org_row(&self, key: ScopeKey, name: String, guest: bool) -> OrgRow {
        let scope = self.scope(&key);
        let shown = self.view == View::Scope(key.clone());
        OrgRow {
            unread: scope
                .filter(|_| !self.view.shows(&key))
                .map_or(0, |scope| unread_chat_count(&scope.sidebar.chats) as usize),
            needs_sign_in: scope
                .is_some_and(|scope| scope.connection == ConnectionState::LoginRequired),
            name,
            guest,
            shown,
            key,
        }
    }

    /// The name of the org of `key`, for toasts from an org the window does not show.
    pub fn org_name(&self, key: &ScopeKey) -> Option<String> {
        self.accounts.org_of(key).map(|org| org.name.clone())
    }

    /// The open scope of `tenant`, of the shown account first; the shown scope when no open
    /// scope has it.
    pub fn scope_for_tenant(&self, tenant: &str) -> ScopeKey {
        let in_tenant = |key: &&ScopeKey| match key.tenant_id() {
            Some(id) => id.eq_ignore_ascii_case(tenant),
            None => self
                .accounts
                .get(key.account)
                .is_some_and(|account| account.is_home_tenant(tenant)),
        };
        let keys = || self.scopes.iter().map(|scope| &scope.key);
        keys()
            .filter(|key| key.account == self.shown.account)
            .find(in_tenant)
            .or_else(|| keys().find(in_tenant))
            .cloned()
            .unwrap_or_else(|| self.shown.clone())
    }

    /// Opens the chat, channel or message of `link` in the scope of its tenant. False while that
    /// scope does not know the conversation yet.
    pub fn open_teams_link(&mut self, link: &TeamsLink, cx: &mut Context<Self>) -> bool {
        let key = match &link.tenant {
            Some(tenant) => self.scope_for_tenant(tenant),
            None => self.shown.clone(),
        };
        self.open_in_scope(&key, &link.conversation_id, link.message_id.clone(), cx)
    }

    /// Shows `key` and opens its chat or channel `conversation_id`, at `message_id` when given,
    /// as a click on a toast does. False while the scope does not know the conversation.
    pub fn open_in_scope(
        &mut self,
        key: &ScopeKey,
        conversation_id: &str,
        message_id: Option<String>,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(selection) = self
            .scope(key)
            .and_then(|scope| selection_for(scope, conversation_id))
        else {
            return false;
        };
        if !self.view.is_all() {
            self.show_scope(key, cx);
        }
        match message_id {
            Some(message_id) => self.jump_to_message(selection, message_id, cx),
            None => self.select(selection, cx),
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::{AppContext as _, TestAppContext};
    use store::{ChatRecord, Store};

    use super::*;
    use crate::app_state::Mode;
    use crate::backend::{BackendEvent, ScopeEvent};
    use crate::store_set::StoreSet;

    const GUEST: &str = "bbbb-0002";

    fn org(id: &str, name: &str, guest: bool) -> Org {
        Org {
            id: id.into(),
            name: name.into(),
            guest,
        }
    }

    fn home() -> ScopeKey {
        ScopeKey::home(AccountId::PRIMARY)
    }

    fn guest() -> ScopeKey {
        ScopeKey::guest(AccountId::PRIMARY, GUEST)
    }

    fn chat(id: &str, unread: bool) -> ChatRecord {
        ChatRecord {
            id: id.into(),
            kind: "group".into(),
            title: id.into(),
            unread,
            ..Default::default()
        }
    }

    fn app(cx: &mut TestAppContext) -> gpui_kit::Entity<AppState> {
        cx.update(gpui_kit::init);
        let stores = Arc::new(StoreSet::in_memory());
        let home_store = stores.open(&home()).unwrap();
        home_store
            .upsert_chats(&[chat("home-chat", false), chat("48:notes", false)])
            .unwrap();
        stores
            .open(&guest())
            .unwrap()
            .upsert_chats(&[chat("guest-chat", true), chat("48:notes", true)])
            .unwrap();
        let settings = Arc::new(Store::open_in_memory().unwrap());
        cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(
                    Scope::open(home(), home_store, Mode::default()),
                    settings,
                    Mode::default(),
                );
                state.stores = stores;
                state
            })
        })
    }

    fn take_list(app: &gpui_kit::Entity<AppState>, cx: &mut TestAppContext) {
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.apply(
                    BackendEvent::Orgs(
                        AccountId::PRIMARY,
                        vec![
                            org(GUEST, "Northwind", true),
                            org("aaaa-0001", "Contoso", false),
                            org("../x", "Unsafe", true),
                        ],
                    ),
                    cx,
                )
            })
        });
    }

    #[gpui_kit::test]
    fn the_org_list_opens_a_scope_per_org_home_first(cx: &mut TestAppContext) {
        let app = app(cx);
        take_list(&app, cx);
        cx.update(|cx| {
            let state = app.read(cx);
            let keys: Vec<ScopeKey> = state.scopes.iter().map(|scope| scope.key.clone()).collect();
            assert_eq!(keys, vec![home(), guest()]);
            assert_eq!(state.shown, home());
            assert_eq!(
                state.scope(&guest()).unwrap().sidebar.chats.len(),
                2,
                "the guest scope reads its own cache"
            );
        });
        take_list(&app, cx);
        assert_eq!(cx.update(|cx| app.read(cx).scopes.len()), 2);
    }

    #[gpui_kit::test]
    fn showing_an_org_restores_its_last_selection(cx: &mut TestAppContext) {
        let app = app(cx);
        take_list(&app, cx);
        let directory = tempfile::tempdir().unwrap();
        let accounts_file = directory.path().join(app_base::accounts::ACCOUNTS_FILE);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.accounts_file = Some(accounts_file.clone());
                state.select(Selection::chat(home(), "home-chat"), cx);
                state.show_scope(&guest(), cx);
                assert_eq!(state.shown, guest());
                assert_eq!(state.selection, None);
                state.select(Selection::chat(guest(), "guest-chat"), cx);
                state.show_scope(&home(), cx);
                assert_eq!(state.selection, Some(Selection::chat(home(), "home-chat")));
                state.show_scope(&guest(), cx);
                assert_eq!(
                    state.selection,
                    Some(Selection::chat(guest(), "guest-chat"))
                );
                assert_eq!(state.accounts.shown, guest());
                assert!(!state.calendar_available());
            })
        });
        assert_eq!(
            Accounts::load(&accounts_file).shown,
            guest(),
            "a restart opens the org shown last"
        );
    }

    #[gpui_kit::test]
    fn menu_rows_count_unread_chats_of_other_orgs_and_name_sign_in(cx: &mut TestAppContext) {
        let app = app(cx);
        take_list(&app, cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.apply(
                    BackendEvent::Scope(
                        guest(),
                        ScopeEvent::Connection(ConnectionState::LoginRequired),
                    ),
                    cx,
                );
                let rows = state.account_sections().remove(0).orgs;
                assert_eq!(rows.len(), 2);
                let northwind = rows.iter().find(|row| row.key == guest()).unwrap();
                assert_eq!(northwind.unread, 2);
                assert!(northwind.needs_sign_in && northwind.guest && !northwind.shown);
                let contoso = rows.iter().find(|row| row.key == home()).unwrap();
                assert!(contoso.shown && !contoso.needs_sign_in);
                state.show_scope(&guest(), cx);
                let rows = state.account_sections().remove(0).orgs;
                assert_eq!(
                    rows.iter().find(|row| row.key == guest()).unwrap().unread,
                    0
                );
            })
        });
    }

    #[gpui_kit::test]
    fn a_toast_click_shows_its_scope_and_selects_its_chat(cx: &mut TestAppContext) {
        let app = app(cx);
        take_list(&app, cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.select(Selection::chat(home(), "48:notes"), cx);
                assert!(state.open_in_scope(&guest(), "48:notes", None, cx));
                assert_eq!(state.shown, guest());
                assert_eq!(state.selection, Some(Selection::chat(guest(), "48:notes")));
                assert!(state.open_in_scope(&home(), "home-chat", Some("m1".into()), cx));
                assert_eq!(state.shown, home());
                assert_eq!(state.selection, Some(Selection::chat(home(), "home-chat")));
                assert_eq!(
                    state.shown().pending_jump,
                    Some(("home-chat".to_owned(), "m1".to_owned()))
                );
                assert!(!state.open_in_scope(&guest(), "home-chat", None, cx));
                assert_eq!(state.shown, home());
            })
        });
    }

    #[gpui_kit::test]
    fn a_link_opens_in_the_scope_of_its_tenant(cx: &mut TestAppContext) {
        let app = app(cx);
        take_list(&app, cx);
        let link: TeamsLink = format!(
            "https://teams.microsoft.com/l/chat/48%3Anotes/conversations?tenantId={}",
            GUEST.to_uppercase()
        )
        .parse()
        .unwrap();
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(state.open_teams_link(&link, cx));
                assert_eq!(state.shown, guest());
                assert_eq!(state.selection, Some(Selection::chat(guest(), "48:notes")));
                let elsewhere = TeamsLink {
                    tenant: Some("cccc-0003".into()),
                    ..link.clone()
                };
                assert_eq!(state.scope_for_tenant("cccc-0003"), guest());
                assert_eq!(state.scope_for_tenant("AAAA-0001"), home());
                assert!(state.open_teams_link(&elsewhere, cx));
                assert_eq!(state.shown, guest());
            })
        });
    }

    fn notes_rows(state: &AppState) -> Vec<Selection> {
        crate::sidebar_model::visible_chats(&state.chat_sections())
            .into_iter()
            .filter(|row| row.conversation_id() == "48:notes")
            .collect()
    }

    #[gpui_kit::test]
    fn the_all_accounts_view_lists_every_org_and_rows_open_in_their_own(cx: &mut TestAppContext) {
        let app = app(cx);
        take_list(&app, cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                assert!(state.offers_all_view());
                assert_eq!(notes_rows(state), vec![Selection::chat(home(), "48:notes")]);
                state.select(Selection::chat(home(), "home-chat"), cx);
                state.show_all(cx);
                assert_eq!(state.view, View::All);
                assert_eq!(state.shown, home(), "the open chat keeps its scope");
                assert_eq!(
                    state.selection,
                    Some(Selection::chat(home(), "home-chat")),
                    "the open chat stays open"
                );
                let notes = notes_rows(state);
                assert_eq!(notes.len(), 2);
                assert!(notes.contains(&Selection::chat(home(), "48:notes")));
                assert!(notes.contains(&Selection::chat(guest(), "48:notes")));
                let guest_notes = Selection::chat(guest(), "48:notes");
                state.select(guest_notes.clone(), cx);
                assert_eq!(state.selection, Some(guest_notes));
                assert_eq!(state.shown, guest(), "the chrome follows the open chat");
                assert_eq!(state.view, View::All, "a row does not leave the view");
                assert!(state.calendar_available() && state.calls_tab_available());
                let rows = state.org_rows(&state.accounts.list[0].clone(), false);
                assert!(rows.iter().all(|row| !row.shown && row.unread == 0));
                state.show_scope(&home(), cx);
                assert_eq!(state.view, View::Scope(home()));
                assert_eq!(state.shown, home());
                assert_eq!(state.selection, Some(Selection::chat(home(), "home-chat")));
                assert_eq!(notes_rows(state), vec![Selection::chat(home(), "48:notes")]);
            })
        });
    }

    #[gpui_kit::test]
    fn the_all_accounts_view_is_saved_and_picking_an_org_ends_it(cx: &mut TestAppContext) {
        let app = app(cx);
        take_list(&app, cx);
        let directory = tempfile::tempdir().unwrap();
        let accounts_file = directory.path().join(app_base::accounts::ACCOUNTS_FILE);
        let (view_to_backend, view) = tokio::sync::watch::channel(View::Scope(home()));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.accounts_file = Some(accounts_file.clone());
                state.view_to_backend = Some(view_to_backend);
                state.show_all(cx);
            })
        });
        assert_eq!(*view.borrow(), View::All, "guest orgs report presence");
        let saved = Accounts::load(&accounts_file);
        assert_eq!(saved.view(), View::All);
        let restored = cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(
                    Scope::open(
                        home(),
                        Arc::new(Store::open_in_memory().unwrap()),
                        Mode::default(),
                    ),
                    Arc::new(Store::open_in_memory().unwrap()),
                    Mode::default(),
                );
                state.stores = Arc::new(StoreSet::in_memory());
                state.adopt_accounts(saved);
                state
            })
        });
        cx.update(|cx| {
            let state = restored.read(cx);
            assert_eq!(state.view, View::All, "a restart keeps the view");
            assert_eq!(state.shown, home());
            assert_eq!(state.scopes.len(), 2);
        });
        cx.update(|cx| app.update(cx, |state, cx| state.show_scope(&guest(), cx)));
        assert_eq!(*view.borrow(), View::Scope(guest()));
        assert_eq!(
            Accounts::load(&accounts_file).view(),
            View::Scope(guest()),
            "picking an org returns to the per-org view"
        );
    }

    #[gpui_kit::test]
    fn the_rail_counts_the_orgs_in_view(cx: &mut TestAppContext) {
        let app = app(cx);
        take_list(&app, cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                let store = state.store_for(&home()).unwrap();
                store.upsert_chats(&[chat("home-unread", true)]).unwrap();
                state.reload_sidebar(&home(), cx);
                assert_eq!(state.unread_chats_in_view(), 1);
                state.show_scope(&guest(), cx);
                assert_eq!(state.unread_chats_in_view(), 2);
                state.show_all(cx);
                assert_eq!(state.unread_chats_in_view(), 3);
                assert!(!state.unread_channel_in_view());
            })
        });
    }

    #[gpui_kit::test]
    fn filters_and_keyboard_steps_cross_orgs_in_the_all_accounts_view(cx: &mut TestAppContext) {
        let app = app(cx);
        take_list(&app, cx);
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.show_all(cx);
                let unread = crate::chat_filter::ChatFilter {
                    text: String::new(),
                    pills: vec![crate::chat_filter::ChatFilterPill::Unread],
                };
                let rows = crate::sidebar_model::visible_chats(&state.filtered_chat_sections(
                    &unread,
                    &Default::default(),
                    None,
                ));
                assert_eq!(rows.len(), 2);
                assert!(rows.iter().all(|row| row.scope == guest()));
                let named = crate::chat_filter::ChatFilter {
                    text: "notes".into(),
                    pills: Vec::new(),
                };
                let notes = state.filtered_chat_sections(&named, &Default::default(), None);
                assert_eq!(crate::sidebar_model::visible_chats(&notes).len(), 2);
                let first = state
                    .adjacent_chat(crate::sidebar_model::Step::Next)
                    .unwrap();
                state.select(first.clone(), cx);
                let second = state
                    .adjacent_chat(crate::sidebar_model::Step::Next)
                    .unwrap();
                assert_ne!(first, second);
                let unread_step = state
                    .adjacent_unread_chat(crate::sidebar_model::Step::Next)
                    .unwrap();
                assert_eq!(unread_step.scope, guest());
            })
        });
    }

    #[test]
    fn teams_links_name_their_conversation_message_and_tenant() {
        let chat: TeamsLink =
            "https://teams.microsoft.com/l/chat/19:abc@thread.v2/conversations?context=%7B%22contextType%22%3A%22chat%22%7D"
                .parse()
                .unwrap();
        assert_eq!(
            chat,
            TeamsLink {
                conversation_id: "19:abc@thread.v2".into(),
                message_id: None,
                tenant: None,
            }
        );
        let message: TeamsLink = "https://teams.cloud.microsoft/l/message/19%3Achan%40thread.tacv2/1791368000555?tenantId=Tenant-1&groupId=g"
            .parse()
            .unwrap();
        assert_eq!(message.conversation_id, "19:chan@thread.tacv2");
        assert_eq!(message.message_id.as_deref(), Some("1791368000555"));
        assert_eq!(message.tenant.as_deref(), Some("tenant-1"));
        let context: TeamsLink = "msteams:/l/chat/0/0?context=%7B%22Tid%22%3A%22T-2%22%7D"
            .parse()
            .unwrap();
        assert_eq!(context.tenant.as_deref(), Some("t-2"));
        assert!(
            "https://example.com/l/chat/1/x"
                .parse::<TeamsLink>()
                .is_err()
        );
        assert!(
            "https://teams.microsoft.com/l/meetup-join/x/0"
                .parse::<TeamsLink>()
                .is_err()
        );
        assert!("3".parse::<TeamsLink>().is_err());
    }
}
