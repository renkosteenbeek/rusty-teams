use std::collections::HashSet;
use std::future::Future;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use app_base::accounts::{Identity, Org};
use calling::EngineEvent;
use chatsvc::{
    Calendar, CalendarEvent, EventKind, MessageEvent, Pins, Realtime, RealtimeConfig,
    RealtimeEvent, StatusKind, TypingEvent,
};
use chrono::{DateTime, Local, Offset, Utc};
use graph::Graph;
use session::{Session, SessionConfig, Transport};
use store::Store;
use teams_core::{ChatsvcFolderSource, CoreEvent, SyncEngine};
use tokio::sync::{Notify, mpsc, oneshot, watch};

use crate::browser_sign_in::BrowserSignInState;
use crate::call::{CallLauncher, fetch_window};
use crate::presence_link::{self, LinkSignal, PresenceLink};
use crate::scope::{AccountId, ScopeKey, View};
use crate::store_set::StoreSet;

pub type Engine = SyncEngine<Graph>;

const FORWARD_HEAL_PAUSE: Duration = Duration::from_secs(2);
const CONNECT_RETRY: Duration = Duration::from_secs(8);
const HOME_REFRESH_INTERVAL: Duration = Duration::from_secs(120);
const GUEST_REFRESH_INTERVAL: Duration = Duration::from_secs(300);
const REFRESH_SETTLE: Duration = Duration::from_secs(2);
const PINS_INTERVAL: Duration = Duration::from_secs(90);
const CALENDAR_INTERVAL: Duration = Duration::from_secs(5 * 60);
const CALENDAR_MIN_GAP: Duration = Duration::from_secs(30);
const ORG_LIST_ATTEMPTS: usize = 5;
const ORG_LIST_INTERVAL: Duration = Duration::from_secs(30 * 60);
const ORG_LIST_RETRY: Duration = Duration::from_secs(2 * 60);
const GUEST_START_WAIT: Duration = Duration::from_secs(60);
const IDENTITY_RETRY: Duration = Duration::from_secs(60);
const REALTIME_RETRY: Duration = Duration::from_secs(15);
const SIGN_IN_BACKOFF_FIRST: Duration = Duration::from_secs(30);
const SIGN_IN_BACKOFF_MAX: Duration = Duration::from_secs(30 * 60);
const SIGN_IN_MARKERS: [&str; 3] = ["invalid_grant", "interaction_required", "AADSTS"];
const ARRIVAL_RETRY_DELAYS: [Duration; 3] = [
    Duration::from_secs(1),
    Duration::from_secs(3),
    Duration::from_secs(8),
];
const PRESENCE_RESUBSCRIBE: Duration = Duration::from_secs(30 * 60);
const MAX_ERROR_CHARS: usize = 120;
const IMAGE_DIRECTORY: &str = "images";
const IMAGE_CACHE_MAX_BYTES: u64 = 200 * 1024 * 1024;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectionState {
    Connecting,
    Online,
    NoBrowser,
    NoAppTab,
    LoginRequired,
    Failed(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LiveState {
    Off,
    Connecting,
    Live,
    Reconnecting,
    MessageLoss,
    Failed,
}

pub enum BackendEvent {
    Scope(ScopeKey, ScopeEvent),
    /// The organizations of an account, so the window can open a scope for each.
    Orgs(AccountId, Vec<Org>),
    /// Who an account's browser signed in as; the reply says whether its orgs may start.
    Identity(AccountId, Identity, oneshot::Sender<bool>),
    BrowserSignIn(AccountId, BrowserSignInState),
    /// The call registration of an account, on its home session.
    Calls(AccountId, Arc<CallLauncher>),
    Calendar(Vec<CalendarEvent>),
    CalendarNudge(mpsc::UnboundedSender<()>),
    Ring(AccountId, EngineEvent),
}

/// What the backend of one scope reports about its account in its org.
pub enum ScopeEvent {
    Connection(ConnectionState),
    Engine(Arc<Engine>),
    ThreadChanged(String),
    Core(CoreEvent),
    Live(LiveState),
    Typing(TypingEvent),
    Favorites(Vec<String>),
    Synced(DateTime<Utc>),
    LiveRetry(Arc<Notify>),
}

impl BackendEvent {
    pub fn kind(&self) -> String {
        match self {
            BackendEvent::Scope(_, event) => event.kind(),
            BackendEvent::Orgs(..) => "Orgs".into(),
            BackendEvent::Identity(..) => "Identity".into(),
            BackendEvent::BrowserSignIn(..) => "BrowserSignIn".into(),
            BackendEvent::Calls(..) => "Calls".into(),
            BackendEvent::Calendar(_) => "Calendar".into(),
            BackendEvent::CalendarNudge(_) => "CalendarNudge".into(),
            BackendEvent::Ring(..) => "Ring".into(),
        }
    }
}

impl ScopeEvent {
    pub fn kind(&self) -> String {
        match self {
            ScopeEvent::Connection(_) => "Connection".into(),
            ScopeEvent::Engine(_) => "Engine".into(),
            ScopeEvent::ThreadChanged(_) => "ThreadChanged".into(),
            ScopeEvent::Core(event) => {
                let debug = format!("{event:?}");
                let name = debug.split(['{', '(', ' ']).next().unwrap_or_default();
                format!("Core::{name}")
            }
            ScopeEvent::Live(_) => "Live".into(),
            ScopeEvent::Typing(_) => "Typing".into(),
            ScopeEvent::Favorites(_) => "Favorites".into(),
            ScopeEvent::Synced(_) => "Synced".into(),
            ScopeEvent::LiveRetry(_) => "LiveRetry".into(),
        }
    }
}

pub type EventSender = mpsc::UnboundedSender<BackendEvent>;

/// Sends the events of one scope, each tagged with that scope.
#[derive(Clone)]
struct ScopeSender {
    key: ScopeKey,
    events: EventSender,
}

impl ScopeSender {
    fn send(&self, event: ScopeEvent) -> Result<(), mpsc::error::SendError<BackendEvent>> {
        self.events
            .send(BackendEvent::Scope(self.key.clone(), event))
    }
}

pub fn classify_session_error(error: &session::Error) -> ConnectionState {
    match error {
        session::Error::NoBrowser { .. } => ConnectionState::NoBrowser,
        session::Error::NoAppTab => ConnectionState::NoAppTab,
        session::Error::LoginRequired(_) | session::Error::NoFreshToken { .. } => {
            ConnectionState::LoginRequired
        }
        other => ConnectionState::Failed(shorten(&other.to_string())),
    }
}

pub fn classify_core_error(error: &teams_core::Error) -> ConnectionState {
    match error {
        teams_core::Error::Graph(graph::Error::Session(inner)) => classify_session_error(inner),
        other => ConnectionState::Failed(shorten(&other.to_string())),
    }
}

fn classify_graph_error(error: &graph::Error) -> ConnectionState {
    match error {
        graph::Error::Session(inner) => classify_session_error(inner),
        other => ConnectionState::Failed(shorten(&other.to_string())),
    }
}

/// True when only a sign-in in the account's browser fixes `error`: no fresh token, a pending
/// login, or a refresh Microsoft refused (`invalid_grant`, an AADSTS error such as MFA required).
fn needs_sign_in(error: &session::Error) -> bool {
    match error {
        session::Error::LoginRequired(_) | session::Error::NoFreshToken { .. } => true,
        other => {
            let text = other.to_string();
            SIGN_IN_MARKERS.iter().any(|marker| text.contains(marker))
        }
    }
}

fn sync_needs_sign_in(error: &teams_core::Error) -> bool {
    matches!(error, teams_core::Error::Graph(graph::Error::Session(inner)) if needs_sign_in(inner))
}

fn realtime_needs_sign_in(error: &chatsvc::Error) -> bool {
    matches!(error, chatsvc::Error::Session(inner) if needs_sign_in(inner))
}

/// How long one scope waits before it tries again after sign-in errors: 30 s, doubling up to
/// 30 minutes, so an org that waits for MFA does not keep asking for tokens. A success or a
/// finished sign-in starts over.
#[derive(Debug, Default)]
struct SignInBackoff {
    failures: u32,
}

impl SignInBackoff {
    /// The wait after one more sign-in error.
    fn next_wait(&mut self) -> Duration {
        let wait = SIGN_IN_BACKOFF_FIRST
            .saturating_mul(1u32 << self.failures.min(16))
            .min(SIGN_IN_BACKOFF_MAX);
        self.failures = self.failures.saturating_add(1);
        wait
    }

    fn reset(&mut self) {
        self.failures = 0;
    }
}

/// The one image file cache of the app, shared by every engine so one budget owns the folder.
fn image_files() -> Option<Arc<store::ImageFileCache>> {
    static FILES: std::sync::OnceLock<Option<Arc<store::ImageFileCache>>> =
        std::sync::OnceLock::new();
    FILES
        .get_or_init(|| {
            let directory = directories::ProjectDirs::from("", "", store::DATA_DIR_NAME)?
                .data_local_dir()
                .join(IMAGE_DIRECTORY);
            store::ImageFileCache::open(&directory, IMAGE_CACHE_MAX_BYTES)
                .ok()
                .map(Arc::new)
        })
        .clone()
}

fn shorten(text: &str) -> String {
    text.chars().take(MAX_ERROR_CHARS).collect()
}

pub fn live_state_for(kind: StatusKind) -> LiveState {
    match kind {
        StatusKind::Connected => LiveState::Live,
        StatusKind::Disconnected => LiveState::Reconnecting,
        StatusKind::MessageLoss => LiveState::MessageLoss,
        StatusKind::Error => LiveState::Failed,
    }
}

fn link_signal_for(kind: StatusKind) -> Option<LinkSignal> {
    match kind {
        StatusKind::Connected => Some(LinkSignal::Connected),
        StatusKind::Disconnected => Some(LinkSignal::Disconnected),
        StatusKind::MessageLoss | StatusKind::Error => None,
    }
}

/// The home org always reports presence; a guest org only while the window shows it, like Teams.
/// The All accounts view shows every org.
pub fn reports_presence(key: &ScopeKey, view: &View) -> bool {
    key.is_home() || view.shows(key)
}

/// How far the first sidebar refresh of a scope got; it only moves forward.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum FirstRefresh {
    Pending,
    Tried,
    Synced,
}

fn note_first_refresh(first: &watch::Sender<FirstRefresh>, reached: FirstRefresh) {
    first.send_if_modified(|current| {
        let moved = reached > *current;
        if moved {
            *current = reached;
        }
        moved
    });
}

/// The tasks of one account's backend, so removing the account stops all of them.
#[derive(Clone, Default)]
pub struct AccountTasks(Arc<Mutex<TaskSet>>);

#[derive(Default)]
struct TaskSet {
    stopped: bool,
    tasks: Vec<tokio::task::AbortHandle>,
    presence: Vec<Arc<Mutex<PresenceGate>>>,
    calls: Option<Arc<CallLauncher>>,
}

impl AccountTasks {
    fn lock(&self) -> MutexGuard<'_, TaskSet> {
        self.0
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn spawn(&self, task: impl Future<Output = ()> + Send + 'static) {
        let handle = crate::runtime::handle().spawn(task).abort_handle();
        let mut set = self.lock();
        if set.stopped {
            handle.abort();
            return;
        }
        set.tasks.retain(|task| !task.is_finished());
        set.tasks.push(handle);
    }

    fn keep_presence(&self, gate: Arc<Mutex<PresenceGate>>) {
        self.lock().presence.push(gate);
    }

    fn keep_calls(&self, launcher: Arc<CallLauncher>) {
        let mut set = self.lock();
        if set.stopped {
            launcher.stop();
            return;
        }
        set.calls = Some(launcher);
    }

    /// Stops every task of the account, unregisters its presence endpoints and its calls.
    pub fn stop(&self) {
        let (tasks, presence, calls) = {
            let mut set = self.lock();
            set.stopped = true;
            (
                std::mem::take(&mut set.tasks),
                std::mem::take(&mut set.presence),
                set.calls.take(),
            )
        };
        for task in tasks {
            task.abort();
        }
        for gate in presence {
            gate.lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .set_running(false);
        }
        if let Some(calls) = calls {
            calls.stop();
        }
    }
}

/// What one signed-in account needs to run all of its orgs.
pub struct AccountStart {
    pub account: AccountId,
    pub stores: Arc<StoreSet>,
    pub settings: Arc<Store>,
    pub transport: Arc<dyn Transport>,
    pub ringable: bool,
    pub activity: watch::Receiver<bool>,
    /// What the window shows; a guest org reports presence only while it is shown.
    pub view: watch::Receiver<View>,
}

/// Connects the account's home session once and runs a scope for every org of the account.
pub fn start_account(start: AccountStart, events: EventSender) -> AccountTasks {
    let tasks = AccountTasks::default();
    tasks.spawn(run_account(start, events, tasks.clone()));
    tasks
}

async fn run_account(start: AccountStart, events: EventSender, tasks: AccountTasks) {
    let home_key = ScopeKey::home(start.account);
    let home_events = ScopeSender {
        key: home_key.clone(),
        events: events.clone(),
    };
    let _ = home_events.send(ScopeEvent::Connection(ConnectionState::Connecting));
    let home = loop {
        match Session::with_transport(start.transport.clone(), SessionConfig::for_app()).await {
            Ok(session) => break session,
            Err(error) => {
                let _ = home_events.send(ScopeEvent::Connection(classify_session_error(&error)));
                tokio::time::sleep(CONNECT_RETRY).await;
            }
        }
    };
    tasks.spawn(msal_key_loop(home.clone()));
    if !confirm_identity(start.account, &home, &home_events).await {
        return;
    }
    let account = start.account;
    let ring_events = events.clone();
    let launcher = CallLauncher::start(start.transport.clone(), start.ringable, move |event| {
        let _ = ring_events.send(BackendEvent::Ring(account, event));
    });
    tasks.keep_calls(launcher.clone());
    let _ = events.send(BackendEvent::Calls(account, launcher));
    if start.account.is_primary() {
        // A guest has no mailbox in the org it visits, so Outlook is read from the home tenant.
        tasks.spawn(calendar_loop(
            home.clone(),
            start.settings.clone(),
            events.clone(),
        ));
    }
    let scopes = ScopeStarter {
        home,
        stores: start.stores,
        activity: start.activity,
        view: start.view,
        events,
        tasks,
    };
    let Some(home_refresh) = scopes.start_scope(home_key) else {
        return;
    };
    org_list(start.account, scopes, home_refresh).await;
}

/// Asks the window whether the account's browser is signed in as the account's user, and asks
/// again a while later while it is another user. False once the window dropped the account.
async fn confirm_identity(account: AccountId, home: &Session, home_events: &ScopeSender) -> bool {
    let graph = Graph::new(home.clone());
    loop {
        let user = match graph.me().await {
            Ok(user) => user,
            Err(error) => {
                let _ = home_events.send(ScopeEvent::Connection(classify_graph_error(&error)));
                tokio::time::sleep(CONNECT_RETRY).await;
                continue;
            }
        };
        let identity = Identity {
            user_id: user.id,
            email: user.mail.or(user.user_principal_name),
            name: user.display_name,
        };
        let (reply, verdict) = oneshot::channel();
        if home_events
            .events
            .send(BackendEvent::Identity(account, identity, reply))
            .is_err()
        {
            return false;
        }
        match verdict.await {
            Ok(true) => return true,
            Ok(false) => tokio::time::sleep(IDENTITY_RETRY).await,
            Err(_) => return false,
        }
    }
}

/// Starts the scopes of one account, all on the account's home session.
struct ScopeStarter {
    home: Session,
    stores: Arc<StoreSet>,
    activity: watch::Receiver<bool>,
    view: watch::Receiver<View>,
    events: EventSender,
    tasks: AccountTasks,
}

impl ScopeStarter {
    /// Builds the engine of `key` and runs its sync, realtime, pins and presence. A guest org
    /// uses the home session in its tenant and files go to the home OneDrive: the guest tenant
    /// has none.
    fn start_scope(&self, key: ScopeKey) -> Option<watch::Receiver<FirstRefresh>> {
        let store = match self.stores.open(&key) {
            Ok(store) => store,
            Err(error) => {
                crate::diagnostics::record(format!("orgs: cache of an org not opened: {error}"));
                return None;
            }
        };
        let (session, home_drive, refresh_interval) = match key.tenant_id() {
            Some(tenant) => (
                self.home.in_tenant(tenant),
                Some(self.home.clone()),
                GUEST_REFRESH_INTERVAL,
            ),
            None => (self.home.clone(), None, HOME_REFRESH_INTERVAL),
        };
        let events = ScopeSender {
            key: key.clone(),
            events: self.events.clone(),
        };
        let engine = Arc::new(build_engine(&session, home_drive, store));
        let _ = events.send(ScopeEvent::Engine(engine.clone()));
        self.tasks
            .spawn(forward_core_events(engine.clone(), events.clone()));
        let (nudge, nudges) = mpsc::unbounded_channel();
        let resend = Arc::new(Notify::new());
        let presence = Arc::new(Mutex::new(PresenceGate::new(
            session.clone(),
            self.activity.clone(),
            resend.clone(),
        )));
        self.tasks.keep_presence(presence.clone());
        self.tasks
            .spawn(presence_gate_loop(presence.clone(), key, self.view.clone()));
        let live_retry = Arc::new(Notify::new());
        let _ = events.send(ScopeEvent::LiveRetry(live_retry.clone()));
        self.tasks.spawn(realtime_loop(
            session.clone(),
            engine.clone(),
            events.clone(),
            nudge,
            self.activity.clone(),
            resend,
            presence,
            live_retry,
        ));
        self.tasks.spawn(pins_loop(session, events.clone()));
        self.tasks.spawn(presence_resubscribe_loop(engine.clone()));
        let (first, first_refresh) = watch::channel(FirstRefresh::Pending);
        self.tasks.spawn(refresh_loop(
            engine,
            events,
            nudges,
            refresh_interval,
            first,
            self.tasks.clone(),
        ));
        Some(first_refresh)
    }
}

/// An engine on a browser that never answers, for tests that need a scope with an engine.
#[cfg(any(test, feature = "test-support"))]
pub fn offline_engine(store: Arc<Store>) -> Arc<Engine> {
    struct Offline;

    impl Transport for Offline {
        fn check(&self) -> session::BoxFuture<'_, session::Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn open(
            &self,
            _: session::App,
            _: bool,
        ) -> session::BoxFuture<'_, session::Result<Option<session::OpenedTab>>> {
            Box::pin(async { Ok(None) })
        }

        fn wake(&self, _: session::App) -> session::BoxFuture<'_, session::Result<()>> {
            Box::pin(async { Ok(()) })
        }

        fn diagnose(&self) -> session::BoxFuture<'_, session::Result<session::Diagnosis>> {
            Box::pin(async { Err(session::Error::NoAppTab) })
        }
    }

    let session = crate::runtime::handle()
        .block_on(Session::with_transport(
            Arc::new(Offline),
            SessionConfig::default(),
        ))
        .expect("an offline session");
    Arc::new(SyncEngine::new(Graph::new(session), store))
}

fn build_engine(session: &Session, home_drive: Option<Session>, store: Arc<Store>) -> Engine {
    let graph = Graph::new(session.clone());
    let graph = match home_drive {
        Some(home) => graph.with_home_drive(home),
        None => graph,
    };
    let engine = SyncEngine::new(graph, store)
        .with_folder_source(Arc::new(ChatsvcFolderSource::new(session)));
    match image_files() {
        Some(files) => engine.with_image_files(files),
        None => engine,
    }
}

/// The presence link of one scope's realtime socket. It runs only while the scope reports
/// presence and gets the socket's endpoint and connection when it starts later.
struct PresenceGate {
    session: Session,
    activity: watch::Receiver<bool>,
    resend: Arc<Notify>,
    link: Option<PresenceLink>,
    endpoint: Option<String>,
    connected: Option<bool>,
}

impl PresenceGate {
    fn new(session: Session, activity: watch::Receiver<bool>, resend: Arc<Notify>) -> Self {
        PresenceGate {
            session,
            activity,
            resend,
            link: None,
            endpoint: None,
            connected: None,
        }
    }

    fn signal(&mut self, signal: LinkSignal) {
        match &signal {
            LinkSignal::Endpoint(endpoint) => self.endpoint = Some(endpoint.clone()),
            LinkSignal::Connected => self.connected = Some(true),
            LinkSignal::Disconnected => self.connected = Some(false),
        }
        if let Some(link) = &self.link {
            link.send(signal);
        }
    }

    fn set_running(&mut self, running: bool) {
        match (running, self.link.take()) {
            (true, None) => self.link = Some(self.start_link()),
            (false, Some(link)) => link.stop(),
            (_, link) => self.link = link,
        }
    }

    fn start_link(&self) -> PresenceLink {
        let link = presence_link::start(&self.session, self.activity.clone(), self.resend.clone());
        if let Some(endpoint) = &self.endpoint {
            link.send(LinkSignal::Endpoint(endpoint.clone()));
        }
        match self.connected {
            Some(true) => link.send(LinkSignal::Connected),
            Some(false) => link.send(LinkSignal::Disconnected),
            None => {}
        }
        link
    }
}

fn link_signal(gate: &Mutex<PresenceGate>, signal: LinkSignal) {
    gate.lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .signal(signal);
}

async fn presence_gate_loop(
    gate: Arc<Mutex<PresenceGate>>,
    key: ScopeKey,
    mut view: watch::Receiver<View>,
) {
    loop {
        let running = reports_presence(&key, &view.borrow_and_update());
        gate.lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .set_running(running);
        if view.changed().await.is_err() {
            return;
        }
    }
}

/// Gives the MSAL cache key an expiry once the page is signed in, so the next start can read the
/// token cache. WebView2 drops session cookies with the process just like Chromium does. One
/// success is enough: the expiry is renewed on the next start, and repeated CDP calls would wake a
/// parked WebView2.
async fn msal_key_loop(session: Session) {
    if !session.can_persist_msal_key() {
        return;
    }
    let mut wait = Duration::from_secs(5);
    loop {
        tokio::time::sleep(wait).await;
        let outcome =
            tokio::time::timeout(Duration::from_secs(10), session.persist_msal_key()).await;
        match outcome {
            Ok(Ok(true)) => {
                crate::diagnostics::record("msal: key cookie persisted");
                return;
            }
            Ok(Ok(false)) => {
                wait = (wait * 2).min(Duration::from_secs(300));
            }
            Ok(Err(error)) => {
                crate::diagnostics::record(format!("msal: key cookie not persisted: {error}"));
                wait = (wait * 2).min(Duration::from_secs(300));
            }
            Err(_) => {
                crate::diagnostics::record("msal: key cookie persistence timed out");
                wait = (wait * 2).min(Duration::from_secs(300));
            }
        }
    }
}

/// Polls the account's organizations once the home org has synced and starts a scope for every
/// guest org, one after another so their first syncs do not run at once. The shown org goes first.
async fn org_list(
    account: AccountId,
    scopes: ScopeStarter,
    mut home_refresh: watch::Receiver<FirstRefresh>,
) {
    let mut started: HashSet<ScopeKey> = HashSet::new();
    loop {
        if home_refresh
            .wait_for(|first| *first == FirstRefresh::Synced)
            .await
            .is_err()
        {
            return;
        }
        let Some(orgs) = fetch_orgs(&scopes.home).await else {
            tokio::time::sleep(ORG_LIST_RETRY).await;
            continue;
        };
        if scopes
            .events
            .send(BackendEvent::Orgs(account, orgs.clone()))
            .is_err()
        {
            return;
        }
        let view = scopes.view.borrow().clone();
        let mut guests: Vec<ScopeKey> = orgs
            .iter()
            .filter(|org| org.guest)
            .filter_map(|org| org.scope_key(account))
            .filter(|key| !started.contains(key))
            .collect();
        guests.sort_by_key(|key| !view.shows(key));
        for key in guests {
            started.insert(key.clone());
            let Some(mut first) = scopes.start_scope(key) else {
                continue;
            };
            let _ = tokio::time::timeout(
                GUEST_START_WAIT,
                first.wait_for(|first| *first >= FirstRefresh::Tried),
            )
            .await;
        }
        tokio::time::sleep(ORG_LIST_INTERVAL).await;
    }
}

async fn fetch_orgs(home: &Session) -> Option<Vec<Org>> {
    for _ in 0..ORG_LIST_ATTEMPTS {
        match chatsvc::list_tenants(home).await {
            Ok(tenants) => {
                return Some(
                    tenants
                        .into_iter()
                        .map(|tenant| Org {
                            id: tenant.id,
                            name: tenant.name,
                            guest: tenant.guest,
                        })
                        .collect(),
                );
            }
            Err(error) => {
                crate::diagnostics::record(format!("orgs: tenant list not loaded: {error}"));
                tokio::time::sleep(CONNECT_RETRY).await;
            }
        }
    }
    None
}

async fn forward_core_events(engine: Arc<Engine>, events: ScopeSender) {
    let mut receiver = engine.subscribe();
    loop {
        let event = match receiver.recv().await {
            Ok(event) => event,
            Err(tokio::sync::broadcast::error::RecvError::Lagged(_)) => CoreEvent::SidebarChanged,
            Err(tokio::sync::broadcast::error::RecvError::Closed) => return,
        };
        if events.send(ScopeEvent::Core(event)).is_err() {
            return;
        }
    }
}

/// Syncs the sidebar every `every` and at once after a realtime event or a finished sign-in
/// asked for it. After sign-in errors it skips the ticks of its sign-in backoff.
async fn refresh_loop(
    engine: Arc<Engine>,
    events: ScopeSender,
    mut nudges: mpsc::UnboundedReceiver<()>,
    every: Duration,
    first: watch::Sender<FirstRefresh>,
    tasks: AccountTasks,
) {
    let mut interval = tokio::time::interval(every);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut forwards_healing = false;
    let mut backoff = SignInBackoff::default();
    let mut held_until: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            _ = interval.tick() => {
                if held_until.is_some_and(|until| tokio::time::Instant::now() < until) {
                    continue;
                }
            }
            nudge = nudges.recv() => {
                if nudge.is_none() {
                    return;
                }
                tokio::time::sleep(REFRESH_SETTLE).await;
                while nudges.try_recv().is_ok() {}
                backoff.reset();
            }
        }
        held_until = None;
        match engine.refresh_sidebar().await {
            Ok(_) => {
                backoff.reset();
                if !std::mem::replace(&mut forwards_healing, true) {
                    let engine = engine.clone();
                    tasks.spawn(async move { engine.heal_all_forwards(FORWARD_HEAL_PAUSE).await });
                }
                if let Err(error) = engine.refresh_folders().await {
                    crate::diagnostics::record(format!(
                        "sync: chat folders and channel layout not refreshed: {error}"
                    ));
                }
                let _ = events.send(ScopeEvent::Connection(ConnectionState::Online));
                let _ = events.send(ScopeEvent::Synced(Utc::now()));
                note_first_refresh(&first, FirstRefresh::Synced);
            }
            Err(error) => {
                let _ = events.send(ScopeEvent::Connection(classify_core_error(&error)));
                note_first_refresh(&first, FirstRefresh::Tried);
                if sync_needs_sign_in(&error) {
                    held_until = Some(tokio::time::Instant::now() + backoff.next_wait());
                } else {
                    tokio::time::sleep(CONNECT_RETRY).await;
                }
            }
        }
    }
}

/// Keeps the realtime socket of one scope up. A start that fails on sign-in waits out the
/// sign-in backoff; a finished sign-in or the banner's Retry tries again at once and asks the
/// sidebar to refresh too.
async fn realtime_loop(
    session: Session,
    engine: Arc<Engine>,
    events: ScopeSender,
    nudge: mpsc::UnboundedSender<()>,
    mut activity: watch::Receiver<bool>,
    resend: Arc<Notify>,
    presence: Arc<Mutex<PresenceGate>>,
    live_retry: Arc<Notify>,
) {
    let mut backoff = SignInBackoff::default();
    loop {
        let _ = events.send(ScopeEvent::Live(LiveState::Connecting));
        let config = RealtimeConfig {
            initially_active: *activity.borrow(),
            retry: Some(live_retry.clone()),
            ..RealtimeConfig::default()
        };
        let wait = match Realtime::start_with(&session, config).await {
            Ok(mut realtime) => {
                backoff.reset();
                loop {
                    let event = tokio::select! {
                        event = realtime.recv() => event,
                        Ok(()) = activity.changed() => {
                            realtime.set_activity(*activity.borrow_and_update());
                            continue;
                        }
                        _ = resend.notified() => {
                            realtime.resend_activity();
                            continue;
                        }
                    };
                    let Some(event) = event else { break };
                    match event {
                        RealtimeEvent::Message(message) => {
                            let _ = events.send(ScopeEvent::Live(LiveState::Live));
                            if let Some(conversation_id) = thread_signal(&message) {
                                let _ = events.send(ScopeEvent::ThreadChanged(conversation_id));
                            }
                            let receipt_engine = engine.clone();
                            let receipt_event = message.clone();
                            engine.handle_pin_event(&message);
                            if message.conversation_id.as_deref() == Some(chatsvc::ACTIVITY_FEED_ID)
                            {
                                let activity_engine = engine.clone();
                                tokio::spawn(
                                    async move { activity_engine.refresh_activity().await },
                                );
                            }
                            tokio::spawn(async move {
                                receipt_engine.handle_receipt_event(&receipt_event).await
                            });
                            tokio::spawn(handle_message_event(
                                engine.clone(),
                                nudge.clone(),
                                message,
                            ));
                        }
                        RealtimeEvent::Typing(typing) => {
                            let _ = events.send(ScopeEvent::Typing(typing));
                        }
                        RealtimeEvent::Status(status) => {
                            if status.kind != StatusKind::Connected {
                                crate::diagnostics::record(format!(
                                    "live: {:?} {}",
                                    status.kind, status.detail
                                ));
                            }
                            let _ = events.send(ScopeEvent::Live(live_state_for(status.kind)));
                            if let Some(signal) = link_signal_for(status.kind) {
                                link_signal(&presence, signal);
                            }
                            let receipt_engine = engine.clone();
                            let receipt_status = status.clone();
                            tokio::spawn(async move {
                                receipt_engine.handle_receipt_status(&receipt_status).await
                            });
                        }
                        RealtimeEvent::Presence(updates) => {
                            engine.apply_presence(&updates);
                            if engine.concerns_me(&updates) {
                                let engine = engine.clone();
                                tokio::spawn(async move { engine.refresh_own_status().await });
                            }
                        }
                        RealtimeEvent::Endpoint(endpoint) => {
                            link_signal(
                                &presence,
                                LinkSignal::Endpoint(endpoint.endpoint_id.clone()),
                            );
                            let engine = engine.clone();
                            tokio::spawn(async move { engine.presence_endpoint(endpoint).await });
                        }
                    }
                }
                let _ = events.send(ScopeEvent::Live(LiveState::Reconnecting));
                link_signal(&presence, LinkSignal::Disconnected);
                REALTIME_RETRY
            }
            Err(error) => {
                crate::diagnostics::record(format!("live: start failed: {error}"));
                let _ = events.send(ScopeEvent::Live(LiveState::Failed));
                link_signal(&presence, LinkSignal::Disconnected);
                if realtime_needs_sign_in(&error) {
                    backoff.next_wait()
                } else {
                    REALTIME_RETRY
                }
            }
        };
        tokio::select! {
            _ = tokio::time::sleep(wait) => {}
            _ = live_retry.notified() => {
                backoff.reset();
                let _ = nudge.send(());
            }
        }
    }
}

async fn presence_resubscribe_loop(engine: Arc<Engine>) {
    let mut interval = tokio::time::interval(PRESENCE_RESUBSCRIBE);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    interval.tick().await;
    loop {
        interval.tick().await;
        let _ = engine.resubscribe_presence().await;
    }
}

/// A thread update or a new message in a chat can start or end a meeting (the call bubble is a message).
pub fn thread_signal(event: &MessageEvent) -> Option<String> {
    match event.kind {
        EventKind::ThreadUpdate | EventKind::NewMessage => event.conversation_id.clone(),
        _ => None,
    }
}

pub fn refresh_plan(event: &MessageEvent) -> Option<RefreshPlan> {
    let conversation_id = event.conversation_id.clone()?;
    match event.kind {
        EventKind::MessageUpdate => Some(match event.message_id.clone() {
            Some(message_id) => RefreshPlan::Message {
                conversation_id,
                message_id,
            },
            None => RefreshPlan::Newer { conversation_id },
        }),
        EventKind::NewMessage => Some(match event.message_id.clone() {
            Some(message_id) => RefreshPlan::Arrival {
                conversation_id,
                message_id,
            },
            None => RefreshPlan::Newer { conversation_id },
        }),
        _ => None,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RefreshPlan {
    Newer {
        conversation_id: String,
    },
    Arrival {
        conversation_id: String,
        message_id: String,
    },
    Message {
        conversation_id: String,
        message_id: String,
    },
}

async fn handle_message_event(
    engine: Arc<Engine>,
    nudge: mpsc::UnboundedSender<()>,
    event: MessageEvent,
) {
    let Some(plan) = refresh_plan(&event) else {
        return;
    };
    let outcome = match &plan {
        RefreshPlan::Newer { conversation_id }
        | RefreshPlan::Arrival {
            conversation_id, ..
        } => engine.fetch_newer(conversation_id).await.map(|_| ()),
        RefreshPlan::Message {
            conversation_id,
            message_id,
        } => engine
            .refresh_message(conversation_id, message_id)
            .await
            .map(|_| ()),
    };
    let unknown = matches!(outcome, Err(teams_core::Error::UnknownConversation(_)));
    if unknown || event.kind == EventKind::NewMessage {
        let _ = nudge.send(());
    }
    if let (
        Ok(()),
        RefreshPlan::Arrival {
            conversation_id,
            message_id,
        },
    ) = (outcome, &plan)
    {
        let _ = engine
            .fetch_until_cached(conversation_id, message_id, &ARRIVAL_RETRY_DELAYS)
            .await;
    }
}

async fn calendar_loop(session: Session, settings: Arc<Store>, events: EventSender) {
    let calendar = Calendar::new(&session);
    let (nudge, mut nudges) = mpsc::unbounded_channel();
    let _ = events.send(BackendEvent::CalendarNudge(nudge));
    let mut interval = tokio::time::interval(CALENDAR_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut last_fetch: Option<tokio::time::Instant> = None;
    let mut deferred_fetch: Option<tokio::time::Instant> = None;
    loop {
        tokio::select! {
            _ = interval.tick() => {}
            _ = tokio::time::sleep_until(deferred_fetch.unwrap_or_else(tokio::time::Instant::now)), if deferred_fetch.is_some() => {}
            nudge = nudges.recv() => {
                if nudge.is_none() {
                    return;
                }
                while nudges.try_recv().is_ok() {}
                if let Some(fetched) = last_fetch.filter(|fetched| fetched.elapsed() < CALENDAR_MIN_GAP) {
                    deferred_fetch = Some(fetched + CALENDAR_MIN_GAP);
                    continue;
                }
            }
        }
        deferred_fetch = None;
        last_fetch = Some(tokio::time::Instant::now());
        let (start, end) = fetch_window(Utc::now(), Local::now().offset().fix());
        let accounts = store::load_calendar_accounts(&settings);
        let mut fetched_accounts = accounts.clone();
        let mut combined = Vec::new();
        let mut outlook_failed = false;
        if accounts.outlook_selected {
            match calendar.calendar_view(start, end).await {
                Ok(fetched) => combined.extend(fetched),
                Err(error) => {
                    outlook_failed = true;
                    crate::diagnostics::record(format!(
                        "calls: outlook calendar not loaded: {}",
                        shorten(&error.to_string())
                    ));
                }
            }
        }
        match crate::google_calendar_sync::fetch_google_events(
            &settings,
            &mut fetched_accounts,
            start,
            end,
        )
        .await
        {
            Ok((google_events, account_errors)) => {
                // Only refreshed tokens: a calendar toggle made during the fetch stays.
                let _ = store::merge_google_tokens(&settings, &fetched_accounts);
                combined.extend(google_events);
                for message in account_errors {
                    crate::diagnostics::record(format!(
                        "calls: google account not loaded: {}",
                        shorten(&message)
                    ));
                }
            }
            Err(error) => crate::diagnostics::record(format!(
                "calls: google calendar not loaded: {}",
                shorten(&error)
            )),
        }
        if combined.is_empty() && outlook_failed && !accounts.has_google() {
            continue;
        }
        let home = {
            use store::CalendarProvider;
            let source = match accounts.home.provider {
                CalendarProvider::Outlook => chatsvc::CalendarSource::Outlook,
                CalendarProvider::Google => chatsvc::CalendarSource::Google,
                CalendarProvider::CalDav => chatsvc::CalendarSource::CalDav,
            };
            Some(chatsvc::HomeCalendar {
                source,
                account_id: accounts.home.account_id.as_str(),
                calendar_id: accounts.home.calendar_id.as_str(),
            })
        };
        let merged = chatsvc::merge_calendar_events(combined, home);
        if events.send(BackendEvent::Calendar(merged)).is_err() {
            return;
        }
    }
}

async fn pins_loop(session: Session, events: ScopeSender) {
    let pins = Pins::new(&session);
    let mut chat_ids: Vec<String> = Vec::new();
    let mut channel_ids: Vec<String> = Vec::new();
    let mut interval = tokio::time::interval(PINS_INTERVAL);
    interval.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    loop {
        interval.tick().await;
        if let Ok(pinned) = pins.pinned_chats().await {
            chat_ids = pinned.chat_ids;
        }
        if let Ok(pinned) = pins.pinned_channels().await {
            channel_ids = pinned.channel_ids;
        }
        let combined = chat_ids.iter().chain(channel_ids.iter()).cloned().collect();
        if events.send(ScopeEvent::Favorites(combined)).is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn event(kind: EventKind, conversation: Option<&str>, message: Option<&str>) -> MessageEvent {
        MessageEvent {
            resource_type: "x".into(),
            kind,
            conversation_id: conversation.map(str::to_owned),
            message_id: message.map(str::to_owned),
            received_at: Utc::now(),
        }
    }

    #[test]
    fn new_message_waits_for_its_arrival() {
        assert_eq!(
            refresh_plan(&event(EventKind::NewMessage, Some("c"), Some("m"))),
            Some(RefreshPlan::Arrival {
                conversation_id: "c".into(),
                message_id: "m".into()
            })
        );
        assert_eq!(
            refresh_plan(&event(EventKind::NewMessage, Some("c"), None)),
            Some(RefreshPlan::Newer {
                conversation_id: "c".into()
            })
        );
    }

    #[test]
    fn update_refreshes_one_message() {
        assert_eq!(
            refresh_plan(&event(EventKind::MessageUpdate, Some("c"), Some("m"))),
            Some(RefreshPlan::Message {
                conversation_id: "c".into(),
                message_id: "m".into()
            })
        );
        assert_eq!(
            refresh_plan(&event(EventKind::MessageUpdate, Some("c"), None)),
            Some(RefreshPlan::Newer {
                conversation_id: "c".into()
            })
        );
    }

    #[test]
    fn thread_updates_and_new_messages_signal_a_possible_meeting_change() {
        assert_eq!(
            thread_signal(&event(EventKind::ThreadUpdate, Some("c"), None)).as_deref(),
            Some("c")
        );
        assert_eq!(
            thread_signal(&event(EventKind::NewMessage, Some("c"), Some("m"))).as_deref(),
            Some("c")
        );
        assert_eq!(
            thread_signal(&event(EventKind::Typing, Some("c"), None)),
            None
        );
        assert_eq!(
            thread_signal(&event(EventKind::ThreadUpdate, None, None)),
            None
        );
    }

    #[test]
    fn typing_and_missing_conversation_are_ignored() {
        assert_eq!(
            refresh_plan(&event(EventKind::Typing, Some("c"), None)),
            None
        );
        assert_eq!(
            refresh_plan(&event(EventKind::NewMessage, None, None)),
            None
        );
    }

    #[test]
    fn session_errors_map_to_states() {
        assert_eq!(
            classify_session_error(&session::Error::NoAppTab),
            ConnectionState::NoAppTab
        );
        assert_eq!(
            classify_session_error(&session::Error::LoginRequired("x".into())),
            ConnectionState::LoginRequired
        );
        assert_eq!(live_state_for(StatusKind::Connected), LiveState::Live);
    }

    #[test]
    fn sign_in_errors_back_off_from_half_a_minute_to_half_an_hour_until_reset() {
        let mut backoff = SignInBackoff::default();
        let waits: Vec<u64> = (0..9).map(|_| backoff.next_wait().as_secs()).collect();
        assert_eq!(waits, vec![30, 60, 120, 240, 480, 960, 1800, 1800, 1800]);
        for _ in 0..100 {
            backoff.next_wait();
        }
        assert_eq!(backoff.next_wait(), SIGN_IN_BACKOFF_MAX);
        backoff.reset();
        assert_eq!(backoff.next_wait(), SIGN_IN_BACKOFF_FIRST);
        assert_eq!(backoff.next_wait(), Duration::from_secs(60));
    }

    #[test]
    fn only_sign_in_errors_back_off() {
        let api = |status: u16, message: &str| {
            session::Error::api(
                status,
                "https://teams.microsoft.com/api",
                serde_json::json!({ "error": { "message": message } }),
            )
        };
        let no_token = || session::Error::NoFreshToken {
            scope: "chatsvc".into(),
            detail: " (token refresh failed in teams: invalid_grant)".into(),
        };
        assert!(needs_sign_in(&session::Error::LoginRequired("x".into())));
        assert!(needs_sign_in(&no_token()));
        assert!(needs_sign_in(&api(400, "AADSTS50076: multi-factor needed")));
        assert!(needs_sign_in(&session::Error::Cdp(
            "refresh failed: interaction_required".into()
        )));
        assert!(!needs_sign_in(&session::Error::NoAppTab));
        assert!(!needs_sign_in(&api(503, "service busy")));
        assert!(sync_needs_sign_in(&teams_core::Error::Graph(
            graph::Error::Session(no_token())
        )));
        assert!(!sync_needs_sign_in(&teams_core::Error::Graph(
            graph::Error::Session(api(500, "boom"))
        )));
        assert!(!sync_needs_sign_in(&teams_core::Error::Unsupported("x")));
        assert!(realtime_needs_sign_in(&chatsvc::Error::Session(no_token())));
        assert!(!realtime_needs_sign_in(&chatsvc::Error::Decode("x".into())));
    }

    #[test]
    fn a_guest_org_reports_presence_only_while_shown() {
        let home = ScopeKey::home(AccountId::PRIMARY);
        let guest = ScopeKey::guest(AccountId::PRIMARY, "ab-12");
        let other = ScopeKey::guest(AccountId::PRIMARY, "cd-34");
        assert!(reports_presence(&home, &View::Scope(guest.clone())));
        assert!(reports_presence(&guest, &View::Scope(guest.clone())));
        assert!(!reports_presence(&guest, &View::Scope(home.clone())));
        assert!(!reports_presence(&guest, &View::Scope(other.clone())));
        assert!(reports_presence(&guest, &View::All));
    }

    #[test]
    fn stopping_an_account_aborts_its_tasks_and_every_later_one() {
        let tasks = AccountTasks::default();
        let (held, mut closed) = mpsc::unbounded_channel::<()>();
        let later = held.clone();
        tasks.spawn(async move {
            let _held = held;
            std::future::pending::<()>().await
        });
        tasks.stop();
        tasks.spawn(async move {
            let _held = later;
            std::future::pending::<()>().await
        });
        let ended = crate::runtime::handle()
            .block_on(async { tokio::time::timeout(Duration::from_secs(5), closed.recv()).await });
        assert_eq!(ended, Ok(None));
    }

    #[test]
    fn stopping_an_account_stops_its_call_registration() {
        let tasks = AccountTasks::default();
        let launcher = Arc::new(CallLauncher::unstarted());
        tasks.keep_calls(launcher.clone());
        tasks.stop();
        let late = Arc::new(CallLauncher::unstarted());
        tasks.keep_calls(late.clone());
        for launcher in [launcher, late] {
            let mut handle = launcher.start_call(calling::CallSpec::Echo);
            assert!(matches!(
                handle.updates.try_recv(),
                Ok(calling::CallUpdate::State(calling::CallState::Ended { .. }))
            ));
        }
    }

    #[test]
    fn the_first_refresh_only_moves_forward() {
        let (first, state) = watch::channel(FirstRefresh::Pending);
        note_first_refresh(&first, FirstRefresh::Tried);
        assert_eq!(*state.borrow(), FirstRefresh::Tried);
        note_first_refresh(&first, FirstRefresh::Synced);
        note_first_refresh(&first, FirstRefresh::Tried);
        assert_eq!(*state.borrow(), FirstRefresh::Synced);
    }

    #[test]
    fn only_connect_and_disconnect_move_the_link() {
        assert_eq!(
            link_signal_for(StatusKind::Connected),
            Some(LinkSignal::Connected)
        );
        assert_eq!(
            link_signal_for(StatusKind::Disconnected),
            Some(LinkSignal::Disconnected)
        );
        assert_eq!(link_signal_for(StatusKind::MessageLoss), None);
        assert_eq!(link_signal_for(StatusKind::Error), None);
    }
}
