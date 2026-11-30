use std::collections::HashMap;
use std::path::Path;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use tokio::sync::{Notify, mpsc, watch};

use crate::backend::{BackendEvent, ConnectionState, ScopeEvent};
use crate::browser_sign_in::BrowserSignInState;
use crate::linux_park::{self, ParkClock};
use crate::scope::ScopeKey;

const STARTUP_WAIT: Duration = Duration::from_secs(20);
const RELAUNCH_WAIT: Duration = Duration::from_secs(5);
const POLL_STEP: Duration = Duration::from_millis(100);
const CHECK_WAIT: Duration = Duration::from_millis(250);
const HIDE_POLL: Duration = Duration::from_millis(500);
const HIDE_STABLE_CHECKS: u32 = 4;
// MSAL key budget (500 ms) + CDP close (up to 3 s) + profile release (2 s) must fit.
const STOP_TIMEOUT: Duration = Duration::from_secs(6);

static LINUX_BROWSER: OnceLock<browser::Browser> = OnceLock::new();
static LIVE_RETRY: OnceLock<Mutex<HashMap<ScopeKey, Arc<Notify>>>> = OnceLock::new();
static UI_EVENTS: OnceLock<mpsc::UnboundedSender<BackendEvent>> = OnceLock::new();
static LOGIN_LAUNCH: AtomicU8 = AtomicU8::new(LoginLaunch::Idle as u8);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
enum LoginLaunch {
    Idle = 0,
    Opening = 1,
    Shown = 2,
}

fn live_retries() -> &'static Mutex<HashMap<ScopeKey, Arc<Notify>>> {
    LIVE_RETRY.get_or_init(|| Mutex::new(HashMap::new()))
}

/// Lets the managed-browser supervisor push splash/banner updates into the UI event loop.
pub fn attach_ui_events(sender: mpsc::UnboundedSender<BackendEvent>) {
    let _ = UI_EVENTS.set(sender);
}

fn publish_sign_in(state: BrowserSignInState) {
    crate::browser_sign_in::set(state.clone());
    if let Some(sender) = UI_EVENTS.get() {
        let _ = sender.send(BackendEvent::BrowserSignIn(state));
    }
}

/// A finished launch that is not showing a login window must not leave the
/// splash on "opening the browser". A visible window still waits for sign-in.
fn sign_in_after_browser_ready(visible_login: bool) -> BrowserSignInState {
    if visible_login {
        BrowserSignInState::AwaitingSignIn
    } else {
        BrowserSignInState::Idle
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum SignInStep {
    Done,
    Needed,
}

/// What a scope's connection means for the sign-in window. Only the scope the window shows moves
/// it: an org in the background that needs sign-in (MFA) waits in the account menu.
fn sign_in_step(key: &ScopeKey, event: &ScopeEvent, shown: &ScopeKey) -> Option<SignInStep> {
    if key != shown {
        return None;
    }
    match event {
        ScopeEvent::Connection(ConnectionState::Online) => Some(SignInStep::Done),
        ScopeEvent::Connection(ConnectionState::LoginRequired) => Some(SignInStep::Needed),
        _ => None,
    }
}

pub fn note_backend_event(event: &BackendEvent, shown: &ScopeKey) {
    let BackendEvent::Scope(key, event) = event else {
        return;
    };
    if let ScopeEvent::LiveRetry(retry) = event
        && let Ok(mut retries) = live_retries().lock()
    {
        retries.insert(key.clone(), retry.clone());
    }
    match sign_in_step(key, event, shown) {
        Some(SignInStep::Done) => {
            LOGIN_LAUNCH.store(LoginLaunch::Idle as u8, Ordering::SeqCst);
            publish_sign_in(BrowserSignInState::Idle);
        }
        Some(SignInStep::Needed) => request_login_window(key.tenant_id(), false),
        None => {}
    }
}

/// Opens the managed browser for Microsoft sign-in when it is hidden, in the guest `tenant` so
/// its own sign-in (MFA) can run. `force` is the banner action: it may open the window again
/// after the user closed it. An automatic request opens it once and does not reopen a closed window.
pub fn request_login_window(tenant: Option<&str>, force: bool) {
    let Some(browser) = LINUX_BROWSER.get().cloned() else {
        return;
    };
    let visible = browser.is_visible_managed();
    let busy = browser.is_busy();
    let current = login_launch();
    let Some(next) = login_launch_decision(current, visible, busy, force) else {
        return;
    };
    if LOGIN_LAUNCH
        .compare_exchange(
            current as u8,
            next as u8,
            Ordering::SeqCst,
            Ordering::SeqCst,
        )
        .is_err()
    {
        return;
    }
    publish_sign_in(BrowserSignInState::Opening);
    let tenant = tenant.map(str::to_owned);
    app_base::runtime::handle().spawn(async move {
        match browser.login_window_in(tenant.as_deref()).await {
            Ok(()) => {
                LOGIN_LAUNCH.store(LoginLaunch::Shown as u8, Ordering::SeqCst);
                publish_sign_in(BrowserSignInState::AwaitingSignIn);
            }
            Err(error) => {
                log::warn!("browser login window failed: {error}");
                LOGIN_LAUNCH.store(LoginLaunch::Idle as u8, Ordering::SeqCst);
                publish_sign_in(BrowserSignInState::Failed(error.to_string()));
            }
        }
    });
}

fn login_launch() -> LoginLaunch {
    match LOGIN_LAUNCH.load(Ordering::SeqCst) {
        value if value == LoginLaunch::Opening as u8 => LoginLaunch::Opening,
        value if value == LoginLaunch::Shown as u8 => LoginLaunch::Shown,
        _ => LoginLaunch::Idle,
    }
}

/// `Some(Opening)` means start the visible window. `None` means leave it alone.
fn login_launch_decision(
    current: LoginLaunch,
    visible: bool,
    busy: bool,
    force: bool,
) -> Option<LoginLaunch> {
    if visible || busy {
        return None;
    }
    match current {
        LoginLaunch::Opening => None,
        LoginLaunch::Shown if !force => None,
        LoginLaunch::Idle | LoginLaunch::Shown => Some(LoginLaunch::Opening),
    }
}

fn trigger_live_retry() {
    if let Ok(retries) = live_retries().lock() {
        for retry in retries.values() {
            retry.notify_one();
        }
    }
}

#[derive(Default)]
struct HideAfterLogin {
    stable: u32,
}

impl HideAfterLogin {
    fn reset(&mut self) {
        self.stable = 0;
    }

    fn step(&mut self, status: Option<&browser::Status>, session_ready: bool) -> bool {
        let Some(status) = status else {
            self.stable = 0;
            return false;
        };
        if !status.running || status.mode != browser::Mode::Visible {
            self.reset();
            return false;
        }
        let teams_loaded = status.login_state == browser::LoginState::NotRequired
            && status
                .tabs
                .iter()
                .any(|tab| tab.app == Some(browser::App::Teams) && !tab.parked);
        if !teams_loaded || !session_ready {
            self.stable = 0;
            return false;
        }
        self.stable += 1;
        if self.stable >= HIDE_STABLE_CHECKS {
            self.reset();
            return true;
        }
        false
    }
}

/// Moves a managed visible Chrome window back to headless once Teams sign-in completes, matching WebView2 on Windows.
async fn hide_after_login(browser: browser::Browser, headless_notify: Arc<Notify>) {
    let mut tracker = HideAfterLogin::default();
    loop {
        tokio::time::sleep(HIDE_POLL).await;
        if browser.is_busy() {
            tracker.stable = 0;
            continue;
        }
        if !browser.is_visible_managed() {
            tracker.reset();
            continue;
        }
        let status = browser.status().await.ok();
        let session_ready = match status.as_ref() {
            Some(status)
                if status.running
                    && status.mode == browser::Mode::Visible
                    && status.login_state == browser::LoginState::NotRequired
                    && status
                        .tabs
                        .iter()
                        .any(|tab| tab.app == Some(browser::App::Teams) && !tab.parked) =>
            {
                browser.teams_sign_in_ready().await
            }
            _ => false,
        };
        if tracker.step(status.as_ref(), session_ready) {
            log::info!("Teams sign-in finished: moving Chrome to the background");
            publish_sign_in(BrowserSignInState::Finishing);
            if let Err(error) = browser.headless().await {
                log::error!("Failed to switch Chrome to headless: {error}");
                publish_sign_in(BrowserSignInState::Failed(error.to_string()));
            } else {
                headless_notify.notify_waiters();
                trigger_live_retry();
            }
        }
    }
}

pub fn start(endpoint: &str) -> Arc<dyn session::Transport> {
    let browser = match browser::Browser::detect() {
        Ok(browser) => browser,
        Err(error) => {
            log::warn!("Could not detect Chrome/Chromium on system: {error}");
            publish_sign_in(BrowserSignInState::Failed(error.to_string()));
            return Arc::new(session::CdpTransport::new(endpoint));
        }
    };
    let _ = LINUX_BROWSER.set(browser.clone());
    let endpoint = browser.endpoint();
    let endpoint = endpoint.as_str();
    let (init_done_tx, init_done_rx) = watch::channel(false);
    let headless_notify = Arc::new(Notify::new());
    let supervisor_browser = browser.clone();
    let supervisor_notify = headless_notify.clone();
    publish_sign_in(BrowserSignInState::Opening);
    app_base::runtime::handle().spawn(async move {
        let first_run = !Path::new(&supervisor_browser.config().profile).exists();
        let outcome = if first_run {
            publish_sign_in(BrowserSignInState::Opening);
            supervisor_browser.login_window_in(None).await
        } else {
            supervisor_browser.ensure_running().await
        };
        match &outcome {
            Ok(()) => {
                publish_sign_in(sign_in_after_browser_ready(
                    supervisor_browser.is_visible_managed(),
                ));
            }
            Err(error) => {
                log::warn!("browser launch failed: {error}");
                publish_sign_in(BrowserSignInState::Failed(error.to_string()));
            }
        }
        let _ = init_done_tx.send(true);
        app_base::runtime::handle().spawn(hide_after_login(
            supervisor_browser.clone(),
            supervisor_notify.clone(),
        ));
        let mut watchdog = browser::Watchdog::spawn(
            supervisor_browser.clone(),
            browser::WatchdogConfig::default(),
        );
        while let Some(event) = watchdog.events.recv().await {
            match event {
                browser::BrowserEvent::LoginRequired => {
                    if supervisor_browser.is_visible_managed() {
                        publish_sign_in(BrowserSignInState::AwaitingSignIn);
                        continue;
                    }
                    log::info!("Teams sign-in required: opening browser window");
                    publish_sign_in(BrowserSignInState::Opening);
                    match supervisor_browser.login_window_in(None).await {
                        Ok(()) => publish_sign_in(BrowserSignInState::AwaitingSignIn),
                        Err(error) => {
                            log::error!("Failed to open login window: {error}");
                            publish_sign_in(BrowserSignInState::Failed(error.to_string()));
                        }
                    }
                }
                browser::BrowserEvent::Hung => {
                    log::warn!("Chrome renderer hung, watchdog restarting");
                }
                browser::BrowserEvent::Died => {
                    log::info!("Chrome process closed, watchdog will restart headless if needed");
                }
                browser::BrowserEvent::Started | browser::BrowserEvent::Restarted => {
                    log::info!("Chrome browser ready on port");
                    if supervisor_browser.is_visible_managed() {
                        publish_sign_in(BrowserSignInState::AwaitingSignIn);
                    }
                    supervisor_notify.notify_waiters();
                }
            }
        }
    });
    let park = ParkClock::new();
    // Parking checks the MSAL cache over CDP, so it runs with a Chromium browser only.
    // macOS keeps the clock but never parks: nobody has run it there yet.
    if cfg!(target_os = "linux") && browser.bidi().is_none() {
        linux_park::spawn(park.clone(), browser.clone(), endpoint);
    }
    Arc::new(LinuxTransport::new(
        endpoint,
        browser,
        init_done_rx,
        headless_notify,
        park,
    ))
}

pub fn stop() {
    let Some(browser) = LINUX_BROWSER.get().cloned() else {
        return;
    };
    let _ = app_base::runtime::handle().block_on(async move {
        let _ = tokio::time::timeout(STOP_TIMEOUT, browser.stop()).await;
    });
}

struct LinuxTransport {
    inner: Arc<dyn session::Transport>,
    browser: browser::Browser,
    init_done: watch::Receiver<bool>,
    headless_notify: Arc<Notify>,
    park: Arc<ParkClock>,
}

impl LinuxTransport {
    fn new(
        endpoint: &str,
        browser: browser::Browser,
        init_done: watch::Receiver<bool>,
        headless_notify: Arc<Notify>,
        park: Arc<ParkClock>,
    ) -> Self {
        LinuxTransport {
            inner: browser::session_transport(&browser, endpoint),
            browser,
            init_done,
            headless_notify,
            park,
        }
    }

    async fn wait_if_busy(&self) {
        let deadline = tokio::time::Instant::now() + RELAUNCH_WAIT;
        while self.browser.is_busy() && tokio::time::Instant::now() < deadline {
            tokio::time::sleep(POLL_STEP).await;
        }
    }
}

impl session::Transport for LinuxTransport {
    fn check(&self) -> session::BoxFuture<'_, session::Result<()>> {
        Box::pin(async move {
            let mut init_done = self.init_done.clone();
            let _ = tokio::time::timeout(STARTUP_WAIT, init_done.wait_for(|done| *done)).await;
            let mut down_since: Option<tokio::time::Instant> = None;
            loop {
                let busy = self.browser.is_busy();
                let visible_login = self.browser.is_visible_managed();
                if !busy && !visible_login && self.inner.check().await.is_ok() {
                    return Ok(());
                }
                if visible_login && (busy || self.browser.is_running().await) {
                    down_since = None;
                    tokio::select! {
                        _ = self.headless_notify.notified() => {}
                        _ = tokio::time::sleep(CHECK_WAIT) => {}
                    }
                    continue;
                }
                let started = *down_since.get_or_insert_with(tokio::time::Instant::now);
                if started.elapsed() >= STARTUP_WAIT {
                    return self.inner.check().await;
                }
                tokio::time::sleep(CHECK_WAIT).await;
            }
        })
    }

    fn open(
        &self,
        app: session::App,
        with_events: bool,
    ) -> session::BoxFuture<'_, session::Result<Option<session::OpenedTab>>> {
        Box::pin(async move {
            self.wait_if_busy().await;
            if self.browser.is_visible_managed() {
                return Ok(None);
            }
            self.park.touch();
            self.inner.open(app, with_events).await
        })
    }

    fn wake(&self, app: session::App) -> session::BoxFuture<'_, session::Result<()>> {
        Box::pin(async move {
            self.wait_if_busy().await;
            if self.browser.is_visible_managed() {
                return Ok(());
            }
            self.park.touch();
            self.inner.wake(app).await
        })
    }

    fn diagnose(&self) -> session::BoxFuture<'_, session::Result<session::Diagnosis>> {
        Box::pin(async move {
            self.wait_if_busy().await;
            if self.browser.is_visible_managed() {
                return Ok(session::Diagnosis {
                    login_pending: true,
                    app_tab_open: false,
                });
            }
            self.inner.diagnose().await
        })
    }

    fn hold(&self, app: session::App, held: bool) {
        self.park.hold(held);
        self.inner.hold(app, held)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tab(app: Option<browser::App>, login: bool, parked: bool) -> browser::Tab {
        browser::Tab {
            id: "1".into(),
            app,
            host: Some("teams.cloud.microsoft".into()),
            login,
            parked,
        }
    }

    fn status(
        mode: browser::Mode,
        login_state: browser::LoginState,
        tabs: Vec<browser::Tab>,
    ) -> browser::Status {
        browser::Status {
            running: true,
            mode,
            tabs,
            login_state,
        }
    }

    #[test]
    fn login_launch_decision_opens_once_and_the_action_can_reopen() {
        assert_eq!(
            login_launch_decision(LoginLaunch::Idle, false, false, false),
            Some(LoginLaunch::Opening)
        );
        assert_eq!(
            login_launch_decision(LoginLaunch::Opening, false, false, true),
            None
        );
        assert_eq!(
            login_launch_decision(LoginLaunch::Shown, true, false, true),
            None
        );
        assert_eq!(
            login_launch_decision(LoginLaunch::Shown, false, false, false),
            None
        );
        assert_eq!(
            login_launch_decision(LoginLaunch::Shown, false, false, true),
            Some(LoginLaunch::Opening)
        );
        assert_eq!(
            login_launch_decision(LoginLaunch::Idle, false, true, true),
            None
        );
    }

    #[test]
    fn only_the_shown_scope_opens_the_sign_in_window() {
        let home = ScopeKey::home(crate::scope::AccountId::PRIMARY);
        let guest = ScopeKey::guest(crate::scope::AccountId::PRIMARY, "ab-12");
        let needs = ScopeEvent::Connection(ConnectionState::LoginRequired);
        let online = ScopeEvent::Connection(ConnectionState::Online);
        assert_eq!(sign_in_step(&guest, &needs, &home), None);
        assert_eq!(sign_in_step(&guest, &online, &home), None);
        assert_eq!(
            sign_in_step(&guest, &needs, &guest),
            Some(SignInStep::Needed)
        );
        assert_eq!(sign_in_step(&home, &needs, &home), Some(SignInStep::Needed));
        assert_eq!(sign_in_step(&home, &online, &home), Some(SignInStep::Done));
        assert_eq!(
            sign_in_step(&home, &ScopeEvent::Synced(chrono::Utc::now()), &home),
            None
        );
    }

    #[test]
    fn sign_in_after_browser_ready_is_idle_when_headless() {
        assert_eq!(sign_in_after_browser_ready(false), BrowserSignInState::Idle);
        assert_eq!(
            sign_in_after_browser_ready(true),
            BrowserSignInState::AwaitingSignIn
        );
    }

    #[test]
    fn waits_for_stable_msal_cache_before_hiding() {
        let mut tracker = HideAfterLogin::default();
        let login = status(
            browser::Mode::Visible,
            browser::LoginState::Required,
            vec![tab(None, true, false)],
        );
        assert!(!tracker.step(Some(&login), false));

        // OAuth redirected back to Teams, but MSAL has not saved tokens yet.
        let pre_token = status(
            browser::Mode::Visible,
            browser::LoginState::NotRequired,
            vec![tab(Some(browser::App::Teams), false, false)],
        );
        assert!(!tracker.step(Some(&pre_token), false));
        assert!(!tracker.step(Some(&pre_token), true));

        // Transient login/poll blip resets stability counter.
        assert!(!tracker.step(None, false));

        for _ in 0..HIDE_STABLE_CHECKS - 1 {
            assert!(!tracker.step(Some(&pre_token), true));
        }
        assert!(tracker.step(Some(&pre_token), true));
    }

    #[test]
    fn never_hides_when_login_tab_still_open() {
        let mut tracker = HideAfterLogin::default();
        let stuck_login = status(
            browser::Mode::Visible,
            browser::LoginState::Required,
            vec![
                tab(Some(browser::App::Teams), false, false),
                tab(None, true, false),
            ],
        );
        for _ in 0..HIDE_STABLE_CHECKS + 2 {
            assert!(!tracker.step(Some(&stuck_login), true));
        }
    }

    #[test]
    fn key_names_without_a_usable_token_keep_the_window_open() {
        let mut tracker = HideAfterLogin::default();
        let teams = status(
            browser::Mode::Visible,
            browser::LoginState::NotRequired,
            vec![tab(Some(browser::App::Teams), false, false)],
        );
        for _ in 0..HIDE_STABLE_CHECKS + 2 {
            assert!(!tracker.step(Some(&teams), false));
        }
    }

    #[test]
    fn stop_timeout_covers_browser_shutdown() {
        let timeouts = browser::Timeouts::default();
        let worst_case = timeouts.msal_key + timeouts.profile_release + Duration::from_secs(3);
        assert!(STOP_TIMEOUT >= worst_case);
    }
}
