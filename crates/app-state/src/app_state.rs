use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Instant;

use chatsvc::TypingEvent;
use gpui_kit::*;
use store::{ChatRecord, Sidebar, Store};
use teams_core::{ChatSection, ChatSectionSettings, CoreEvent, ImageRef};

use crate::backend::{BackendEvent, ConnectionState, Engine, LiveState, ScopeEvent};
use crate::browser_sign_in::{BrowserSignInState, BrowserSignIns};
use crate::call::{ActiveCall, CallLauncher, CallMedia, MissedCall, Rings};
use crate::card_state::TaskDialogState;
use crate::data;
use crate::forward_selection::ForwardSelection;
use crate::image_view_gallery::ViewerRequest;
use crate::message_actions::ForwardSource;
use crate::notice::Notice;
use crate::profile_state::ProfileRequest;
use crate::scope::{AccountId, Scope, ScopeKey, View};
use crate::store_set::StoreSet;

const RECENT_MESSAGES_FOR_TYPING: usize = 5;
const ALL_COLLAPSED_META_KEY: &str = "ui.all_accounts_collapsed_sections";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuickView {
    Mentions,
    Drafts,
    Saved,
}

impl QuickView {
    pub fn title(self) -> String {
        match self {
            QuickView::Mentions => app_base::ui_locale::tr("sidebar.quick_view.mentions"),
            QuickView::Drafts => app_base::ui_locale::tr("sidebar.quick_view.drafts"),
            QuickView::Saved => app_base::ui_locale::tr("sidebar.quick_view.saved"),
        }
    }

    pub fn empty_text(self) -> String {
        match self {
            QuickView::Mentions => app_base::ui_locale::tr("sidebar.quick_view.mentions_empty"),
            QuickView::Drafts => app_base::ui_locale::tr("sidebar.quick_view.drafts_empty"),
            QuickView::Saved => app_base::ui_locale::tr("sidebar.quick_view.saved_empty"),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Target {
    Chat(String),
    Channel(String),
}

/// The conversation the window shows, with the scope it belongs to.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Selection {
    pub scope: ScopeKey,
    pub target: Target,
}

impl Selection {
    pub fn chat(scope: ScopeKey, chat_id: impl Into<String>) -> Selection {
        Selection {
            scope,
            target: Target::Chat(chat_id.into()),
        }
    }

    pub fn channel(scope: ScopeKey, channel_id: impl Into<String>) -> Selection {
        Selection {
            scope,
            target: Target::Channel(channel_id.into()),
        }
    }

    pub fn conversation_id(&self) -> &str {
        match &self.target {
            Target::Chat(id) | Target::Channel(id) => id,
        }
    }

    pub fn chat_id(&self) -> Option<&str> {
        match &self.target {
            Target::Chat(id) => Some(id),
            Target::Channel(_) => None,
        }
    }

    pub fn channel_id(&self) -> Option<&str> {
        match &self.target {
            Target::Channel(id) => Some(id),
            Target::Chat(_) => None,
        }
    }

    pub fn is_chat(&self) -> bool {
        matches!(self.target, Target::Chat(_))
    }

    pub fn is_channel(&self) -> bool {
        matches!(self.target, Target::Channel(_))
    }
}

pub enum AppEvent {
    Sidebar,
    Activity,
    Selection,
    Messages(ScopeKey, String),
    Images(Vec<String>),
    Jump,
    Status,
    Directory,
    Cards(ScopeKey, String),
    TaskDialog,
    Typing,
    LocalPreviews,
    Outbox(ScopeKey, String),
    Scheduled,
    Pins(ScopeKey, String),
    Saved,
    CallHistory,
    Translation,
    Forward,
    ForwardSelection,
    ImageViewer,
    StatusMessage,
    CalendarEventPeek,
    Settings(crate::settings_section::SettingsSection),
    Profile,
    Call,
    Ring,
    LiveMeeting,
    MissedCall(MissedCall),
    MeetingReminder,
    MeetingChime,
    CallTone(chatsvc::sounds::CallTone),
    SoundSettings,
    ChatSettings,
    FollowedStatus {
        scope: ScopeKey,
        user_id: String,
        text: &'static str,
    },
}

#[derive(Debug, Clone, Copy, Default)]
pub struct Mode {
    pub demo: bool,
    pub read_only: bool,
    pub demo_sync: Option<std::time::Duration>,
}

pub struct AppState {
    /// Every open scope, in display order.
    pub scopes: Vec<Scope>,
    /// The scope the window chrome belongs to. In the All accounts view: the scope of the open
    /// chat or of the new chat, else the primary account's home.
    pub shown: ScopeKey,
    /// One org as Teams shows it, or every org of every account together.
    pub view: View,
    /// Tells the backends what the window shows, for the presence of guest orgs.
    pub view_to_backend: Option<tokio::sync::watch::Sender<View>>,
    /// Collapsed sections of the All accounts chat list.
    pub all_collapsed: HashSet<String>,
    pub stores: Arc<StoreSet>,
    pub settings: Arc<Store>,
    pub selection: Option<Selection>,
    pub new_chat: bool,
    pub new_chat_people: Vec<store::MemberRecord>,
    pub browser_sign_in: BrowserSignIns,
    pub mode: Mode,
    pub expanded_lists: HashSet<String>,
    pub start_on_channels: bool,
    /// Every account with its organizations, and the scope this window shows.
    pub accounts: app_base::accounts::Accounts,
    /// Where `accounts` is saved; `None` keeps it in memory, as in the demo and in tests.
    pub accounts_file: Option<std::path::PathBuf>,
    /// The running backend of every account; `None` in the demo and in tests.
    pub backends: Option<crate::account_actions::Backends>,
    /// Accounts whose browser is signed in as another user than the one recorded for them.
    pub other_user: HashSet<AccountId>,
    /// The account added in this run, shown once it connects.
    pub pending_account: Option<AccountId>,
    pub task_dialog: Option<TaskDialogState>,
    pub notice: Option<Notice>,
    pub connection_banner: crate::connection_banner::BannerTiming,
    pub notice_count: u64,
    typing_timer_running: bool,
    pub quick_view: Option<QuickView>,
    pub manage_team: Option<crate::manage_team::ManageTeam>,
    pub calendar_events: Vec<chatsvc::CalendarEvent>,
    pub calendar_event_peek_request: Option<chatsvc::CalendarEvent>,
    /// Authorize URL while Google OAuth waits on the loopback redirect.
    pub google_connect_pending: Option<String>,
    /// Bumped on cancel so a late loopback result is discarded.
    pub google_connect_generation: u64,
    pub calendar_nudge: Option<tokio::sync::mpsc::UnboundedSender<()>>,
    pub calls_list: crate::call::CallsList,
    /// The speed dial of every account loaded so far.
    pub speed_dials: HashMap<AccountId, Vec<crate::call::SpeedDialEntry>>,
    pub forward_request: Option<ForwardSource>,
    pub forward_selection: Option<ForwardSelection>,
    pub image_viewer_request: Option<ViewerRequest>,
    pub notifications_paused_until: Option<chrono::DateTime<chrono::Utc>>,
    pub status_menu_open: bool,
    /// The account whose status message the dialog edits once it opens.
    pub status_message_request: Option<AccountId>,
    pub profile_request: Option<ProfileRequest>,
    pub call: Option<ActiveCall>,
    pub held_call: Option<ActiveCall>,
    pub call_end: Option<crate::call::end_screen::CallEndScreen>,
    pub call_media: Option<Entity<CallMedia>>,
    /// The call registration of every account that has one; an account calls and rings only
    /// through its own.
    pub call_launchers: HashMap<AccountId, Arc<CallLauncher>>,
    /// A ring of another account accepted while a call still ends; answered once it has ended.
    pub pending_answer: Option<crate::call::PendingAnswer>,
    pub call_count: u64,
    pub call_share_sound: bool,
    pub call_share_motion: bool,
    pub call_share_standout: bool,
    pub call_report_enabled: bool,
    pub call_view: crate::call::ViewSettings,
    pub call_background: crate::call::BackgroundPick,
    pub call_camera: calling::DeviceChoice,
    pub call_input: calling::DeviceChoice,
    pub call_output: calling::DeviceChoice,
    pub call_mic: calling::MicSettings,
    pub call_video_quality: calling::VideoQuality,
    pub call_effects: calling::CameraEffects,
    pub meet_now_pending: bool,
    pub prejoin: Option<crate::call::PendingJoin>,
    pub prejoin_count: u64,
    pub join_options: crate::call::JoinOptions,
    pub rsvp_send_response: bool,
    pub meeting_toasts: crate::call::MeetingToasts,
    pub demo_meetings: Vec<chatsvc::CalendarEvent>,
    pub calendar_week: crate::call::week::CalendarWeek,
    pub calendar_prefs: crate::call::calendar_prefs::CalendarPrefs,
    pub regional_prefs: crate::regional::RegionalPrefs,
    /// Month the mini month shows after the user moved it; `None` follows the grid.
    pub calendar_mini_month: Option<chrono::NaiveDate>,
    /// Calendar list groups expanded with Show all (this session only).
    pub calendar_expanded_groups: Vec<String>,
    /// Mailbox time zone name, written back unchanged with the work hours.
    pub mailbox_time_zone: Option<String>,
    /// Bumped when the hour grid should align to local «now» (open / Today / day-week span).
    pub calendar_scroll_to_now: u64,
    pub call_backgrounds: crate::call::BackgroundLibrary,
    pub transfer_picker: Option<AnyView>,
    pub transcript_panel: Option<AnyView>,
    pub rings: Rings,
}

pub struct AppHandle(pub Entity<AppState>);

impl Global for AppHandle {}

impl EventEmitter<AppEvent> for AppState {}

fn load_all_collapsed(settings: &Store) -> HashSet<String> {
    settings
        .meta(ALL_COLLAPSED_META_KEY)
        .ok()
        .flatten()
        .map(|value| {
            value
                .lines()
                .filter(|id| !id.is_empty())
                .map(str::to_owned)
                .collect()
        })
        .unwrap_or_default()
}

pub fn target_for(sidebar: &Sidebar, conversation_id: &str) -> Option<Target> {
    if sidebar.chats.iter().any(|chat| chat.id == conversation_id) {
        return Some(Target::Chat(conversation_id.to_owned()));
    }
    sidebar
        .teams
        .iter()
        .flat_map(|team| team.channels.iter())
        .any(|channel| channel.id == conversation_id)
        .then(|| Target::Channel(conversation_id.to_owned()))
}

pub fn selection_for(scope: &Scope, conversation_id: &str) -> Option<Selection> {
    target_for(&scope.sidebar, conversation_id).map(|target| Selection {
        scope: scope.key.clone(),
        target,
    })
}

pub fn chat_title(chat: &ChatRecord) -> String {
    chat.display_title()
}

pub fn selection_title(sidebar: &Sidebar, selection: &Selection) -> String {
    target_title(sidebar, &selection.target)
}

pub fn target_title(sidebar: &Sidebar, target: &Target) -> String {
    match target {
        Target::Chat(id) => sidebar
            .chats
            .iter()
            .find(|chat| &chat.id == id)
            .map(chat_title)
            .unwrap_or_else(|| "Chat".to_owned()),
        Target::Channel(id) => sidebar
            .teams
            .iter()
            .find_map(|team| {
                team.channels
                    .iter()
                    .find(|channel| &channel.id == id)
                    .map(|channel| format!("{} / {}", team.team.name, channel.name))
            })
            .unwrap_or_else(|| "Channel".to_owned()),
    }
}

impl AppState {
    pub fn new(scope: Scope, settings: Arc<Store>, mode: Mode) -> Self {
        let speed_dials = HashMap::from([(
            AccountId::PRIMARY,
            crate::call::speed_dial::load(&settings, AccountId::PRIMARY),
        )]);
        let notifications_paused_until = crate::notify::pause::load(&settings);
        let calendar_prefs = crate::call::calendar_prefs::load_calendar_prefs(&settings);
        let regional_prefs = crate::regional_format::load_regional_prefs(&settings);
        let all_collapsed = load_all_collapsed(&settings);
        let mut state = AppState {
            shown: scope.key.clone(),
            view: View::Scope(scope.key.clone()),
            view_to_backend: None,
            all_collapsed,
            stores: Arc::new(StoreSet::in_memory()),
            scopes: vec![scope],
            settings,
            selection: None,
            new_chat: false,
            new_chat_people: Vec::new(),
            browser_sign_in: BrowserSignIns::default(),
            mode,
            expanded_lists: HashSet::new(),
            start_on_channels: false,
            accounts: app_base::accounts::Accounts::default(),
            accounts_file: None,
            backends: None,
            other_user: HashSet::new(),
            pending_account: None,
            task_dialog: None,
            notice: None,
            connection_banner: Default::default(),
            notice_count: 0,
            typing_timer_running: false,
            quick_view: None,
            manage_team: None,
            calendar_events: Vec::new(),
            calendar_event_peek_request: None,
            google_connect_pending: None,
            google_connect_generation: 0,
            calendar_nudge: None,
            calls_list: crate::call::CallsList::default(),
            speed_dials,
            forward_request: None,
            forward_selection: None,
            image_viewer_request: None,
            notifications_paused_until,
            status_menu_open: false,
            status_message_request: None,
            profile_request: None,
            call: None,
            call_end: None,
            held_call: None,
            call_media: None,
            call_launchers: HashMap::new(),
            pending_answer: None,
            call_count: 0,
            call_share_sound: false,
            call_share_motion: false,
            call_share_standout: false,
            call_report_enabled: true,
            call_view: crate::call::ViewSettings::default(),
            call_background: crate::call::BackgroundPick::None,
            call_camera: calling::DeviceChoice::SystemDefault,
            call_input: calling::DeviceChoice::SystemDefault,
            call_output: calling::DeviceChoice::SystemDefault,
            call_mic: calling::MicSettings::default(),
            call_video_quality: calling::VideoQuality::default(),
            call_effects: calling::CameraEffects::default(),
            meet_now_pending: false,
            prejoin: None,
            prejoin_count: 0,
            join_options: crate::call::JoinOptions::default(),
            rsvp_send_response: true,
            meeting_toasts: crate::call::MeetingToasts::default(),
            demo_meetings: Vec::new(),
            calendar_week: crate::call::week::CalendarWeek::with_span(
                calendar_prefs.initial_span(),
            ),
            calendar_prefs,
            regional_prefs,
            calendar_mini_month: None,
            calendar_expanded_groups: Vec::new(),
            mailbox_time_zone: None,
            calendar_scroll_to_now: 0,
            call_backgrounds: if mode.demo {
                crate::call::demo_library()
            } else {
                crate::call::BackgroundLibrary::new(crate::call::default_cache_directory())
            },
            transfer_picker: None,
            transcript_panel: None,
            rings: Rings::default(),
        };
        state.call_share_sound = crate::call::load_share_sound(&state.settings);
        state.call_share_motion =
            crate::call::load_flag(&state.settings, crate::call::SHARE_MOTION_META_KEY);
        state.call_share_standout =
            crate::call::load_flag(&state.settings, crate::call::SHARE_STANDOUT_META_KEY);
        state.call_report_enabled = crate::call::load_report_enabled(&state.settings);
        state.call_view = crate::call::ViewSettings::load(&state.settings);
        state.call_background = crate::call::load_background(&state.settings);
        state.call_camera = crate::call::load_camera(&state.settings);
        state.call_input = crate::call::load_input(&state.settings);
        state.call_output = crate::call::load_output(&state.settings);
        crate::call::apply_sound_output(&state.call_output);
        state.call_mic = crate::call::load_mic(&state.settings);
        state.call_video_quality = crate::call::load_video_quality(&state.settings);
        state.call_effects = crate::call::load_camera_effects(&state.settings);
        state.join_options = crate::call::load_join_options(&state.settings);
        state.call_backgrounds.customs = crate::call::load_custom_backgrounds(&state.settings);
        state.apply_regional_format();
        state
    }

    pub fn scope(&self, key: &ScopeKey) -> Option<&Scope> {
        self.scopes.iter().find(|scope| scope.key == *key)
    }

    pub fn scope_mut(&mut self, key: &ScopeKey) -> Option<&mut Scope> {
        self.scopes.iter_mut().find(|scope| scope.key == *key)
    }

    pub fn shown(&self) -> &Scope {
        self.scope(&self.shown).expect("the shown scope is open")
    }

    pub fn shown_mut(&mut self) -> &mut Scope {
        let shown = &self.shown;
        self.scopes
            .iter_mut()
            .find(|scope| scope.key == *shown)
            .expect("the shown scope is open")
    }

    /// The scope calendar and mailbox calls go through: the primary account, at home when open.
    pub fn primary(&self) -> &Scope {
        self.scope(&ScopeKey::home(AccountId::PRIMARY))
            .or_else(|| {
                self.scopes
                    .iter()
                    .find(|scope| scope.key.account == AccountId::PRIMARY)
            })
            .unwrap_or_else(|| self.shown())
    }

    /// The sign-in state of the browser of the shown scope's account.
    pub fn shown_sign_in(&self) -> &BrowserSignInState {
        self.browser_sign_in.of(self.shown.account)
    }

    pub fn engine_for(&self, key: &ScopeKey) -> Option<Arc<Engine>> {
        self.scope(key)?.engine.clone()
    }

    pub fn store_for(&self, key: &ScopeKey) -> Option<Arc<Store>> {
        self.scope(key).map(|scope| scope.store.clone())
    }

    /// Collapses or opens a section: one of `scope`, or with `None` a section of the All accounts
    /// list that merges every scope.
    pub fn toggle_collapsed(
        &mut self,
        scope: Option<&ScopeKey>,
        section_id: &str,
        cx: &mut Context<Self>,
    ) {
        if data::is_pending_folder(section_id) {
            return;
        }
        match scope {
            None => {
                if !self.all_collapsed.insert(section_id.to_owned()) {
                    self.all_collapsed.remove(section_id);
                }
                self.save_all_collapsed();
            }
            Some(key) => {
                let Some(scope) = self.scope_mut(key) else {
                    return;
                };
                let now_collapsed = scope.collapsed.insert(section_id.to_owned());
                if !now_collapsed {
                    scope.collapsed.remove(section_id);
                }
                scope.save_collapsed();
                self.sync_folder_expanded(key, section_id, !now_collapsed);
            }
        }
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }

    pub fn collapse_sections(
        &mut self,
        sections: &[(Option<ScopeKey>, String)],
        cx: &mut Context<Self>,
    ) {
        let mut changed = false;
        for (scope, id) in sections {
            if data::is_pending_folder(id) {
                continue;
            }
            match scope {
                None => {
                    if self.all_collapsed.insert(id.clone()) {
                        self.save_all_collapsed();
                        changed = true;
                    }
                }
                Some(key) => {
                    let Some(scope) = self.scope_mut(key) else {
                        continue;
                    };
                    if scope.collapsed.insert(id.clone()) {
                        scope.save_collapsed();
                        self.sync_folder_expanded(key, id, false);
                        changed = true;
                    }
                }
            }
        }
        if changed {
            cx.emit(AppEvent::Sidebar);
            cx.notify();
        }
    }

    /// The collapsed sections of `scope`, or of the All accounts list for `None`.
    pub fn collapsed_in(&self, scope: Option<&ScopeKey>) -> Option<&HashSet<String>> {
        match scope {
            None => Some(&self.all_collapsed),
            Some(key) => self.scope(key).map(|scope| &scope.collapsed),
        }
    }

    fn save_all_collapsed(&self) {
        let mut ids: Vec<&str> = self.all_collapsed.iter().map(String::as_str).collect();
        ids.sort_unstable();
        let _ = self
            .settings
            .set_meta(ALL_COLLAPSED_META_KEY, &ids.join("\n"));
    }

    pub fn mark_all_chats_read(&mut self, cx: &mut Context<Self>) {
        let unread: Vec<(ScopeKey, String)> = self
            .scopes_in_view()
            .flat_map(|scope| {
                scope
                    .sidebar
                    .chats
                    .iter()
                    .filter(|chat| chat.unread)
                    .map(|chat| (scope.key.clone(), chat.id.clone()))
            })
            .collect();
        for (key, conversation_id) in unread {
            self.mark_chat_read(&key, &conversation_id, cx);
        }
    }

    /// Whether a scope in view has older chats to load, and whether one is loading them.
    pub fn older_chats(&self) -> (bool, bool) {
        self.scopes_in_view()
            .filter_map(|scope| scope.engine.as_ref())
            .fold((false, false), |(more, loading), engine| {
                (
                    more || engine.has_older_chats(),
                    loading || engine.is_loading_older_chats(),
                )
            })
    }

    pub fn request_older_chats(&self) {
        for engine in self
            .scopes_in_view()
            .filter_map(|scope| scope.engine.clone())
            .filter(|engine| engine.has_older_chats() && !engine.is_loading_older_chats())
        {
            drop(crate::runtime::spawn(async move {
                if let Err(error) = engine.load_older_chats().await {
                    crate::diagnostics::record(format!("sync: older chats not loaded: {error}"));
                }
            }));
        }
    }

    pub fn toggle_list_expanded(&mut self, section_id: &str, cx: &mut Context<Self>) {
        if !self.expanded_lists.remove(section_id) {
            self.expanded_lists.insert(section_id.to_owned());
        }
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }

    fn sync_folder_expanded(&mut self, key: &ScopeKey, folder_id: &str, expanded: bool) {
        let read_only = self.mode.read_only;
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        let Some(folder) = scope
            .directory
            .folders
            .iter_mut()
            .find(|folder| folder.id == folder_id && folder.expanded.is_some())
        else {
            return;
        };
        folder.expanded = Some(expanded);
        let _ = scope.store.set_folder_expanded(folder_id, expanded);
        if let Some(engine) = scope.engine.clone().filter(|_| !read_only) {
            let folder_id = folder_id.to_owned();
            drop(crate::runtime::spawn(async move {
                engine.set_folder_expanded(&folder_id, expanded).await
            }));
        }
    }

    pub fn set_chat_section(
        &mut self,
        section: ChatSection,
        enabled: bool,
        cx: &mut Context<Self>,
    ) {
        let key = self.shown.clone();
        let Some(engine_or_demo) = self.chat_action_engine(&key, cx) else {
            return;
        };
        let previous = self.shown().directory.section_settings;
        let mut updated = previous;
        updated.set(section, enabled);
        self.apply_section_settings(&key, updated, cx);
        let Some(engine) = engine_or_demo else {
            return;
        };
        self.run_chat_action(
            "Chat list setting",
            async move { engine.set_section_enabled(section, enabled).await },
            move |state, cx| state.apply_section_settings(&key, previous, cx),
            |_, _| {},
            cx,
        );
    }

    pub fn set_skin_tone(&mut self, tone: u8, cx: &mut Context<Self>) {
        let key = self.shown.clone();
        let Some(engine_or_demo) = self.chat_action_engine(&key, cx) else {
            return;
        };
        let store = self.shown().store.clone();
        let previous = teams_core::skin_tone(&store);
        let _ = teams_core::store_account_skin_tone(&store, tone);
        let Some(engine) = engine_or_demo else {
            return;
        };
        self.run_chat_action(
            "Skin tone",
            async move { engine.set_skin_tone(tone).await },
            move |_, _| {
                let _ = teams_core::store_account_skin_tone(&store, previous);
            },
            |_, _| {},
            cx,
        );
    }

    fn apply_section_settings(
        &mut self,
        key: &ScopeKey,
        settings: ChatSectionSettings,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        scope.directory.section_settings = settings;
        let _ = teams_core::store_section_settings(&scope.store, &settings);
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }

    pub fn request_avatars(
        &mut self,
        key: &ScopeKey,
        user_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        let wanted = scope.directory.missing_avatars(user_ids);
        if wanted.is_empty() {
            return;
        }
        let mut changed = false;
        let mut uncached = Vec::new();
        for user_id in wanted {
            match data::cached_avatar(&scope.store, &user_id) {
                Some(cached) => {
                    scope.directory.set_avatar(&user_id, cached);
                    changed = true;
                }
                None => uncached.push(user_id),
            }
        }
        if let Some(engine) = scope.engine.clone().filter(|_| !uncached.is_empty()) {
            scope.directory.mark_avatars_pending(&uncached);
            let done = data::fetch_avatars(&engine, uncached.clone());
            let key = key.clone();
            self.on_done(done, cx, move |state, cx| {
                if let Some(scope) = state.scope_mut(&key) {
                    scope.resolve_pending_avatars(&uncached);
                }
                cx.emit(AppEvent::Directory);
                cx.notify();
            });
            changed = true;
        }
        if changed {
            cx.emit(AppEvent::Directory);
            cx.notify();
        }
    }

    pub fn request_images(
        &mut self,
        key: &ScopeKey,
        images: Vec<ImageRef>,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        let Some(engine) = scope.engine.clone() else {
            return;
        };
        let wanted = scope
            .directory
            .images_to_request(images.iter().map(|image| image.url.clone()));
        let mut changed = false;
        for image in images
            .into_iter()
            .filter(|image| wanted.contains(&image.url))
        {
            match engine.image_path(&image) {
                Some(path) => {
                    scope.directory.set_image(&image.url, &path);
                    changed = true;
                }
                None => {
                    let done = data::fetch_image(&engine, image.clone());
                    let key = key.clone();
                    cx.spawn(async move |this, cx| {
                        let failure = match done.await {
                            Ok(Ok(())) => None,
                            Ok(Err(error)) => Some(error),
                            Err(_) => Some("cancelled".to_owned()),
                        };
                        if let Some(failure) = failure {
                            let host = image
                                .url
                                .split("://")
                                .nth(1)
                                .and_then(|rest| rest.split('/').next())
                                .unwrap_or_default();
                            log::warn!("image from {host} not loaded: {failure}");
                            this.update(cx, |state, cx| {
                                if let Some(scope) = state.scope_mut(&key) {
                                    scope.directory.mark_image_failed(&image.url);
                                }
                                cx.notify();
                            })
                            .ok();
                        }
                    })
                    .detach();
                }
            }
        }
        if changed {
            cx.emit(AppEvent::Images(wanted));
            cx.notify();
        }
    }

    pub fn jump_to_message(
        &mut self,
        selection: Selection,
        message_id: String,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.scope_mut(&selection.scope) else {
            return;
        };
        scope.pending_jump = Some((selection.conversation_id().to_owned(), message_id));
        if self.selection.as_ref() == Some(&selection) {
            cx.emit(AppEvent::Jump);
        } else {
            self.select(selection, cx);
        }
    }

    fn on_done(
        &self,
        done: data::Done,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
    ) {
        cx.spawn(async move |this, cx| {
            let _ = done.await;
            this.update(cx, |state, cx| then(state, cx)).ok();
        })
        .detach();
    }

    pub fn request_presence(
        &mut self,
        key: &ScopeKey,
        user_ids: Vec<String>,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        let pushed = scope.live == LiveState::Live;
        let wanted = scope.directory.stale_presence(user_ids, now, pushed);
        if wanted.is_empty() {
            return;
        }
        scope.directory.mark_presence_pending(&wanted);
        if let Some(engine) = scope.engine.clone() {
            scope.directory.mark_presence_requested(&wanted, now);
            drop(data::watch_presence(&engine, wanted.clone()));
            let done = data::refresh_presence(&engine, wanted.clone());
            let key = key.clone();
            self.on_done(done, cx, move |state, cx| {
                let Some(scope) = state.scope_mut(&key) else {
                    return;
                };
                scope.sync_presence();
                scope.directory.save_presence(&scope.store, &wanted);
                scope.directory.settle_presence(&wanted);
                state.announce_followed_changes(&key, cx);
                cx.emit(AppEvent::Directory);
                cx.notify();
            });
        }
    }

    pub fn move_chat(
        &mut self,
        key: &ScopeKey,
        conversation_id: &str,
        folder_id: Option<&str>,
        cx: &mut Context<Self>,
    ) {
        self.place_chat(key, conversation_id, folder_id, None, cx);
    }

    pub fn drop_chat_on(
        &mut self,
        key: &ScopeKey,
        conversation_id: &str,
        target_conversation_id: &str,
        folder_id: &str,
        cx: &mut Context<Self>,
    ) {
        if conversation_id == target_conversation_id {
            return;
        }
        let Some(slot) = self
            .scope(key)
            .and_then(|scope| scope.directory.slot_of(folder_id, target_conversation_id))
        else {
            return;
        };
        self.place_chat(key, conversation_id, Some(folder_id), Some(slot), cx);
    }

    /// The Favorites folder of `key`, where a chat dropped on the merged Favorites goes.
    pub fn favorites_folder(&self, key: &ScopeKey) -> Option<String> {
        self.scope(key)?
            .directory
            .folders
            .iter()
            .find(|folder| folder.kind == data::FolderKind::Favorites)
            .map(|folder| folder.id.clone())
            .filter(|id| !data::is_pending_folder(id))
    }

    pub fn place_chat(
        &mut self,
        key: &ScopeKey,
        conversation_id: &str,
        folder_id: Option<&str>,
        index: Option<usize>,
        cx: &mut Context<Self>,
    ) {
        if self.mode.read_only {
            return;
        }
        let key = key.clone();
        let Some(scope) = self.scope_mut(&key) else {
            return;
        };
        let previous_folder = scope
            .directory
            .folder_of(conversation_id)
            .map(|folder| folder.id.clone());
        scope.directory.place(conversation_id, folder_id, index);
        if let Some(engine) = scope.engine.clone() {
            let previous = previous_folder.clone();
            let done = match (folder_id, previous.as_deref()) {
                (Some(folder_id), _) => Some(data::move_to_folder(
                    &engine,
                    conversation_id,
                    folder_id,
                    index,
                )),
                (None, Some(previous)) => {
                    Some(data::remove_from_folder(&engine, conversation_id, previous))
                }
                (None, None) => None,
            };
            if let Some(done) = done {
                self.on_done(done, cx, move |state, cx| {
                    if let Some(scope) = state.scope_mut(&key) {
                        scope.reload_directory();
                    }
                    cx.emit(AppEvent::Sidebar);
                    cx.notify();
                });
            }
        }
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }

    pub fn mark_chat_read(
        &mut self,
        key: &ScopeKey,
        conversation_id: &str,
        cx: &mut Context<Self>,
    ) {
        let mode = self.mode;
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        if scope.keep_unread.as_deref() == Some(conversation_id) {
            scope.keep_unread = None;
        }
        if mode.demo {
            if let Some(chat) = scope
                .sidebar
                .chats
                .iter()
                .find(|chat| chat.id == conversation_id)
            {
                let mut read = chat.clone();
                read.unread = false;
                let _ = scope.store.upsert_chats(&[read]);
                self.reload_sidebar(key, cx);
            }
            return;
        }
        if mode.read_only {
            return;
        }
        if let Some(engine) = scope.engine.clone() {
            let _ = scope
                .store
                .mark_chat_read(conversation_id, chrono::Utc::now());
            self.reload_sidebar(key, cx);
            let conversation_id = conversation_id.to_owned();
            drop(crate::runtime::spawn(async move {
                engine.mark_read(&conversation_id).await
            }));
        }
    }

    pub fn mark_channel_read(&mut self, key: &ScopeKey, channel_id: &str, cx: &mut Context<Self>) {
        let mode = self.mode;
        if mode.read_only {
            return;
        }
        let Some(scope) = self.scope(key) else {
            return;
        };
        let _ = scope.store.mark_channel_read(channel_id);
        let engine = scope.engine.clone();
        self.reload_sidebar(key, cx);
        if mode.demo {
            return;
        }
        if let Some(engine) = engine {
            let channel_id = channel_id.to_owned();
            drop(crate::runtime::spawn(async move {
                engine.mark_read(&channel_id).await
            }));
        }
    }

    pub fn mark_all_channels_read(&mut self, cx: &mut Context<Self>) {
        let keys: Vec<ScopeKey> = self
            .scopes_in_view()
            .map(|scope| scope.key.clone())
            .collect();
        for key in keys {
            self.mark_all_channels_read_in(key, cx);
        }
    }

    fn mark_all_channels_read_in(&mut self, key: ScopeKey, cx: &mut Context<Self>) {
        let Some(engine_or_demo) = self.chat_action_engine(&key, cx) else {
            return;
        };
        let Some(scope) = self.scope(&key) else {
            return;
        };
        let previous_unread: Vec<store::ChannelReadState> = scope
            .sidebar
            .teams
            .iter()
            .flat_map(|team| team.channels.iter())
            .map(|channel| store::ChannelReadState {
                channel_id: channel.id.clone(),
                unread: channel.unread,
                last_message_at: None,
                read_until: None,
            })
            .collect();
        let previous_mentions: Vec<(String, store::ChannelMentions)> = scope
            .sidebar
            .teams
            .iter()
            .flat_map(|team| team.mentions.iter())
            .map(|(channel_id, mentions)| (channel_id.clone(), *mentions))
            .collect();
        let store = scope.store.clone();
        let _ = store.mark_all_channels_read();
        self.reload_sidebar(&key, cx);
        let Some(engine) = engine_or_demo else {
            return;
        };
        self.run_chat_action(
            "Mark all as read",
            async move { engine.mark_all_channels_read().await },
            move |state, cx| {
                let _ = store.apply_channel_read_states(&previous_unread);
                let _ = store.replace_channel_mentions(&previous_mentions);
                state.reload_sidebar(&key, cx);
            },
            |_, _| {},
            cx,
        );
    }

    pub fn open_quick_view(&mut self, view: QuickView, cx: &mut Context<Self>) {
        self.cancel_prejoin(cx);
        self.new_chat = false;
        self.follow_selection(cx);
        self.quick_view = Some(view);
        if view == QuickView::Saved {
            let keys: Vec<ScopeKey> = self
                .scopes_in_view()
                .map(|scope| scope.key.clone())
                .collect();
            for key in keys {
                self.refresh_saved(&key, cx);
            }
        }
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }

    pub fn close_quick_view(&mut self, cx: &mut Context<Self>) {
        if self.quick_view.take().is_some() {
            cx.emit(AppEvent::Sidebar);
            cx.notify();
        }
    }

    /// Opens a new chat. In the All accounts view it starts from the primary account's home;
    /// [`AppState::set_new_chat_scope`] picks another account or org.
    pub fn start_new_chat(&mut self, cx: &mut Context<Self>) {
        let primary = self.primary().key.clone();
        self.start_new_chat_in(primary, cx);
    }

    pub(crate) fn start_new_chat_in(&mut self, key: ScopeKey, cx: &mut Context<Self>) {
        self.quick_view = None;
        self.new_chat = true;
        if self.view.is_all() {
            self.follow(key, cx);
        }
        cx.emit(AppEvent::Selection);
        cx.notify();
    }

    /// The account and org a new chat of the All accounts view is created in.
    pub fn set_new_chat_scope(&mut self, key: &ScopeKey, cx: &mut Context<Self>) {
        if !self.new_chat || !self.view.is_all() || self.scope(key).is_none() {
            return;
        }
        self.new_chat_people.clear();
        self.follow(key.clone(), cx);
        cx.emit(AppEvent::Selection);
        cx.notify();
    }

    pub fn close_new_chat(&mut self, cx: &mut Context<Self>) {
        if !self.new_chat {
            return;
        }
        self.new_chat = false;
        self.follow_selection(cx);
        cx.emit(AppEvent::Selection);
        cx.notify();
    }

    pub fn select(&mut self, selection: Selection, cx: &mut Context<Self>) {
        self.cancel_prejoin(cx);
        self.call_end = None;
        let was_drafting = std::mem::take(&mut self.new_chat);
        let left_quick_view = self.quick_view.take().is_some();
        let left_manage_team = self.manage_team.take().is_some();
        if self.view.is_all() {
            self.follow(selection.scope.clone(), cx);
        }
        if !was_drafting && self.selection.as_ref() == Some(&selection) {
            if left_quick_view || left_manage_team {
                cx.emit(AppEvent::Sidebar);
                cx.notify();
            }
            return;
        }
        let key = selection.scope.clone();
        let conversation_id = selection.conversation_id().to_owned();
        if let Some(scope) = self.scope_mut(&key) {
            scope.keep_unread = None;
            scope.last_target = Some(selection.target.clone());
        }
        self.selection = Some(selection);
        self.forward_selection = None;
        cx.emit(AppEvent::Selection);
        cx.notify();
        self.refresh_live_meeting(&key, &conversation_id, cx);
        self.refresh_language_stamps(&key, &conversation_id, cx);
        self.refresh_partner_absence(&key, &conversation_id, cx);
    }

    fn apply_typing(&mut self, key: &ScopeKey, event: TypingEvent, cx: &mut Context<Self>) {
        let Some(scope) = self.scope(key) else {
            return;
        };
        let is_me = scope
            .directory
            .me
            .as_ref()
            .is_some_and(|me| me.user_id == event.user_id);
        if is_me {
            return;
        }
        if event.active {
            let display_name = match event.display_name.trim() {
                "" => crate::people::resolve_names(scope, std::slice::from_ref(&event.user_id))
                    .remove(&event.user_id)
                    .unwrap_or_default(),
                _ => event.display_name.clone(),
            };
            let Some(scope) = self.scope_mut(key) else {
                return;
            };
            scope.typing.start(
                &event.conversation_id,
                &event.user_id,
                &display_name,
                Instant::now(),
                event.received_at,
            );
            self.request_avatars(key, vec![event.user_id.clone()], cx);
            self.schedule_typing_expiry(cx);
        } else if let Some(scope) = self.scope_mut(key) {
            scope.typing.clear(&event.conversation_id, &event.user_id);
        }
        cx.emit(AppEvent::Typing);
        cx.notify();
    }

    fn clear_typists_who_sent(
        &mut self,
        key: &ScopeKey,
        conversation_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        if !scope.typing.is_active(conversation_id) {
            return;
        }
        let Ok(recent) = scope
            .store
            .messages(conversation_id, None, RECENT_MESSAGES_FOR_TYPING)
        else {
            return;
        };
        let mut changed = false;
        for message in recent {
            if let Some(sender_id) = message.sender_id.as_deref() {
                changed |=
                    scope
                        .typing
                        .message_from(conversation_id, sender_id, message.created_at);
            }
        }
        if changed {
            cx.emit(AppEvent::Typing);
            cx.notify();
        }
    }

    fn next_typing_expiry(&self) -> Option<Instant> {
        self.scopes
            .iter()
            .filter_map(|scope| scope.typing.next_expiry())
            .min()
    }

    fn schedule_typing_expiry(&mut self, cx: &mut Context<Self>) {
        if self.typing_timer_running {
            return;
        }
        self.typing_timer_running = true;
        cx.spawn(async move |this, cx| {
            loop {
                let next = this.update(cx, |state, _| {
                    let next = state.next_typing_expiry();
                    state.typing_timer_running = next.is_some();
                    next
                });
                let Ok(Some(next)) = next else { return };
                cx.background_executor()
                    .timer(next.saturating_duration_since(Instant::now()))
                    .await;
                let alive = this.update(cx, |state, cx| {
                    let now = Instant::now();
                    let mut expired = false;
                    for scope in &mut state.scopes {
                        expired |= scope.typing.expire(now);
                    }
                    if expired {
                        cx.emit(AppEvent::Typing);
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    return;
                }
            }
        })
        .detach();
    }

    pub fn reload_sidebar(&mut self, key: &ScopeKey, cx: &mut Context<Self>) {
        let demo = self.mode.demo;
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        scope.sidebar_load.local_change();
        if let Ok(sidebar) = scope.store.sidebar() {
            scope.sidebar = sidebar;
            scope.apply_bot_titles();
        }
        if !demo {
            scope.reload_directory();
        }
        self.calls_list.invalidate();
        if !demo {
            self.load_own_time_zone(cx);
        }
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }

    pub(crate) fn adopt_loaded_sidebar(
        &mut self,
        key: &ScopeKey,
        loaded: crate::sidebar_load::LoadedSidebar,
        cx: &mut Context<Self>,
    ) {
        let demo = self.mode.demo;
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        scope.sidebar = loaded.sidebar;
        scope.apply_bot_titles();
        if !demo {
            scope.reload_directory_without_unread();
            scope.directory.unread_counts = loaded.unread.counts;
            scope.directory.unread_importance = loaded.unread.importance;
        }
        self.calls_list.invalidate();
        if !demo {
            self.load_own_time_zone(cx);
        }
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }

    pub fn apply(&mut self, event: BackendEvent, cx: &mut Context<Self>) {
        match event {
            BackendEvent::Scope(key, event) => self.apply_scope_event(&key, event, cx),
            BackendEvent::BrowserSignIn(account, sign_in) => {
                let note = format!("browser_sign_in: {} {sign_in:?}", account.0);
                if self.browser_sign_in.set(account, sign_in) {
                    app_base::diagnostics::record(note);
                }
                self.refresh_connection_banner(cx);
                cx.emit(AppEvent::Status);
                cx.notify();
            }
            BackendEvent::Calls(account, launcher) => {
                if self.accounts.get(account).is_none() {
                    launcher.stop();
                    return;
                }
                launcher.set_default_camera(self.call_camera.clone());
                launcher.set_default_mic(self.call_mic);
                self.call_launchers.insert(account, launcher);
                self.load_own_time_zone(cx);
            }
            BackendEvent::Calendar(events) => {
                self.apply_calendar(events, cx);
                self.refresh_visible_calendar(cx);
            }
            BackendEvent::CalendarNudge(nudge) => self.calendar_nudge = Some(nudge),
            BackendEvent::Ring(account, event) => {
                if self.accounts.get(account).is_some() {
                    self.on_engine_event(account, event, cx);
                }
            }
            BackendEvent::Orgs(account, list) => self.take_org_list(account, list, cx),
            BackendEvent::Identity(account, identity, reply) => {
                self.take_identity(account, identity, reply, cx)
            }
        }
        cx.notify();
    }

    fn apply_scope_event(&mut self, key: &ScopeKey, event: ScopeEvent, cx: &mut Context<Self>) {
        let demo = self.mode.demo;
        let primary = *key == ScopeKey::home(AccountId::PRIMARY);
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        match event {
            ScopeEvent::Connection(connection) => {
                if connection != scope.connection {
                    app_base::diagnostics::record(format!("connection: {connection:?}"));
                }
                let online = connection == ConnectionState::Online;
                scope.connection = connection;
                if online {
                    self.show_added_account(key, cx);
                }
                self.refresh_connection_banner(cx);
                cx.emit(AppEvent::Status);
            }
            ScopeEvent::LiveRetry(retry) => scope.live_retry = Some(retry),
            ScopeEvent::ThreadChanged(conversation_id) => {
                self.on_thread_changed(key, &conversation_id, cx)
            }
            ScopeEvent::Engine(engine) => {
                scope.engine = Some(engine.clone());
                let waiting = scope.directory.waiting_presence_ids();
                if primary {
                    crate::agent_api::engine_ready(engine, cx);
                }
                self.run_pending_calendar_load(cx);
                self.load_work_hours(cx);
                self.resend_outbox(key, cx);
                self.refresh_scheduled(key, cx);
                self.refresh_translation_settings(key, cx);
                self.refresh_recording_policy(key, cx);
                self.refresh_messaging_policy(key, cx);
                self.refresh_sound_settings(key, cx);
                self.refresh_chat_settings(key, cx);
                self.request_presence(key, waiting, cx);
                self.watch_followed_presence(key, cx);
                self.refresh_own_status(key, cx);
                cx.emit(AppEvent::Status);
            }
            ScopeEvent::Core(CoreEvent::SidebarChanged) => self.reload_sidebar_after_sync(key, cx),
            ScopeEvent::Core(CoreEvent::ActivityChanged) => cx.emit(AppEvent::Activity),
            ScopeEvent::Core(
                CoreEvent::MessagesChanged { conversation_id }
                | CoreEvent::ReceiptsChanged { conversation_id },
            ) => {
                self.clear_typists_who_sent(key, &conversation_id, cx);
                self.refresh_language_stamps(key, &conversation_id, cx);
                cx.emit(AppEvent::Messages(key.clone(), conversation_id));
            }
            ScopeEvent::Core(CoreEvent::MessagesStoredLate {
                conversation_id,
                message_ids,
            }) => scope.late_arrivals.insert(&conversation_id, message_ids),
            ScopeEvent::Core(CoreEvent::PinsChanged { conversation_id }) => {
                self.refresh_pins(key, &conversation_id, cx);
            }
            ScopeEvent::Core(CoreEvent::ImagesChanged { keys }) => {
                if let Some(engine) = &scope.engine {
                    for image_key in &keys {
                        let image = ImageRef {
                            id: String::new(),
                            url: image_key.clone(),
                            width: None,
                            height: None,
                            alt: None,
                        };
                        if let Some(path) = engine.image_path(&image) {
                            scope.directory.set_image(image_key, &path);
                        }
                    }
                }
                cx.emit(AppEvent::Images(keys));
            }
            ScopeEvent::Core(CoreEvent::PresenceChanged) => {
                let changed = scope.sync_presence();
                scope.directory.save_presence(&scope.store, &changed);
                self.announce_followed_changes(key, cx);
                cx.emit(AppEvent::Directory);
                cx.notify();
            }
            ScopeEvent::Core(CoreEvent::PresenceStatusChanged(status)) => {
                self.apply_own_status(key, status, cx);
                if let Some(scope) = self.scope_mut(key) {
                    scope.reload_directory();
                }
            }
            ScopeEvent::Core(_) => {
                if !demo {
                    scope.reload_directory();
                }
                cx.emit(AppEvent::Directory);
            }
            ScopeEvent::Typing(event) => self.apply_typing(key, event, cx),
            ScopeEvent::Live(live) => {
                scope.live = live;
                self.refresh_connection_banner(cx);
                cx.emit(AppEvent::Status);
            }
            ScopeEvent::Favorites(ids) => {
                scope.favorite_ids = ids;
                if !demo {
                    scope.reload_directory();
                }
                cx.emit(AppEvent::Sidebar);
            }
            ScopeEvent::Synced(time) => {
                let first = scope.last_sync.is_none();
                scope.last_sync = Some(time);
                if first {
                    self.refresh_saved(key, cx);
                }
                cx.emit(AppEvent::Status);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use crate::scope::{AccountId, Scope, ScopeKey};
    use std::sync::Arc;

    use chatsvc::TypingEvent;
    use chrono::{Duration, Utc};
    use gpui_kit::{AppContext as _, TestAppContext};
    use store::{
        ChannelRecord, ChatRecord, MemberRecord, MessageRecord, SidebarTeam, Store, TeamRecord,
    };
    use teams_core::CoreEvent;

    use super::{
        AppEvent, AppState, Mode, Selection, Target, chat_title, selection_for, selection_title,
    };
    use crate::backend::{BackendEvent, ScopeEvent};
    use crate::data::Person;
    use store::Sidebar;

    fn chat(id: &str, title: &str, unread: bool) -> ChatRecord {
        ChatRecord {
            id: id.into(),
            kind: "group".into(),
            title: title.into(),
            member_summary: "Member".into(),
            last_message_at: None,
            last_read_at: None,
            unread,
            ..Default::default()
        }
    }

    fn home() -> ScopeKey {
        ScopeKey::home(AccountId::PRIMARY)
    }

    fn scope_with_sidebar(key: ScopeKey) -> Scope {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let mut scope = Scope::open(key, store, Mode::default());
        scope.sidebar = sidebar();
        scope
    }

    #[test]
    fn selection_kind_follows_sidebar() {
        let scope = scope_with_sidebar(home());
        assert_eq!(
            selection_for(&scope, "c1"),
            Some(Selection::chat(home(), "c1"))
        );
        assert_eq!(
            selection_for(&scope, "ch"),
            Some(Selection::channel(home(), "ch"))
        );
        assert_eq!(selection_for(&scope, "x"), None);
    }

    #[test]
    fn a_selection_names_the_scope_it_was_made_in() {
        let guest = ScopeKey::guest(AccountId::PRIMARY, "tenant");
        let scope = scope_with_sidebar(guest.clone());
        let selection = selection_for(&scope, "c1").unwrap();
        assert_eq!(selection.scope, guest);
        assert_ne!(selection, Selection::chat(home(), "c1"));
    }

    #[test]
    fn selection_constructors_set_target_and_scope() {
        let chat = Selection::chat(home(), "c1");
        assert_eq!(chat.target, Target::Chat("c1".into()));
        assert_eq!(chat.conversation_id(), "c1");
        assert_eq!(chat.chat_id(), Some("c1"));
        assert_eq!(chat.channel_id(), None);
        assert!(chat.is_chat() && !chat.is_channel());
        let channel = Selection::channel(ScopeKey::home(AccountId(2)), "ch");
        assert_eq!(channel.scope, ScopeKey::home(AccountId(2)));
        assert_eq!(channel.target, Target::Channel("ch".into()));
        assert_eq!(channel.chat_id(), None);
        assert_eq!(channel.channel_id(), Some("ch"));
        assert!(channel.is_channel());
    }

    fn sidebar() -> Sidebar {
        Sidebar {
            chats: vec![chat("c1", "First", true), chat("c2", "", false)],
            teams: vec![SidebarTeam {
                rights: Default::default(),
                team: TeamRecord {
                    id: "t".into(),
                    name: "Team".into(),
                },
                channels: vec![ChannelRecord {
                    id: "ch".into(),
                    team_id: "t".into(),
                    name: "General".into(),
                    membership_type: None,
                    last_message_at: None,
                    unread: false,
                }],
                hidden: false,
                hidden_channel_ids: Vec::new(),
                notifications: Default::default(),
                mentions: Default::default(),
            }],
        }
    }

    #[test]
    fn empty_chat_title_falls_back_to_members() {
        assert_eq!(chat_title(&sidebar().chats[1]), "Member");
    }

    #[test]
    fn selection_titles() {
        assert_eq!(
            selection_title(&sidebar(), &Selection::channel(home(), "ch")),
            "Team / General"
        );
        assert_eq!(
            selection_title(&sidebar(), &Selection::chat(home(), "c1")),
            "First"
        );
    }

    fn typing_event(user_id: &str, active: bool) -> BackendEvent {
        BackendEvent::Scope(
            home(),
            ScopeEvent::Typing(TypingEvent {
                conversation_id: "c1".into(),
                user_id: user_id.into(),
                display_name: format!("Name {user_id}"),
                active,
                received_at: Utc::now(),
            }),
        )
    }

    #[gpui_kit::test]
    fn events_for_an_unknown_scope_are_dropped(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let settings = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| {
            cx.new(|_| {
                AppState::new(
                    Scope::open(home(), store, Mode::default()),
                    settings,
                    Mode::default(),
                )
            })
        });
        let stranger = ScopeKey::home(AccountId(2));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.apply(
                    BackendEvent::Scope(stranger.clone(), ScopeEvent::Favorites(vec!["c1".into()])),
                    cx,
                );
                state.apply(
                    BackendEvent::Scope(
                        stranger.clone(),
                        ScopeEvent::Typing(TypingEvent {
                            conversation_id: "c1".into(),
                            user_id: "ada".into(),
                            display_name: "Ada".into(),
                            active: true,
                            received_at: Utc::now(),
                        }),
                    ),
                    cx,
                );
                assert!(state.scope(&stranger).is_none());
                assert_eq!(state.scopes.len(), 1);
                assert!(state.shown().favorite_ids.is_empty());
                assert!(state.shown().typing.names("c1").is_empty());
                state.apply(
                    BackendEvent::Scope(home(), ScopeEvent::Favorites(vec!["c1".into()])),
                    cx,
                );
                assert_eq!(state.shown().favorite_ids, vec!["c1".to_owned()]);
            })
        });
    }

    #[gpui_kit::test]
    fn two_scopes_with_the_same_chat_id_stay_apart(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let settings = Arc::new(Store::open_in_memory().unwrap());
        let guest = ScopeKey::guest(AccountId::PRIMARY, "ab-12");
        let app = cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(
                    Scope::open(
                        home(),
                        Arc::new(Store::open_in_memory().unwrap()),
                        Mode::default(),
                    ),
                    settings,
                    Mode::default(),
                );
                state.scopes.push(Scope::open(
                    guest.clone(),
                    Arc::new(Store::open_in_memory().unwrap()),
                    Mode::default(),
                ));
                state
            })
        });
        let seen = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        cx.update(|cx| {
            let seen = seen.clone();
            cx.subscribe(&app, move |_, event: &AppEvent, _| {
                if let AppEvent::Messages(key, conversation_id) = event {
                    seen.borrow_mut()
                        .push((key.clone(), conversation_id.clone()));
                }
            })
            .detach();
        });
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.apply(
                    BackendEvent::Scope(
                        guest.clone(),
                        ScopeEvent::Core(CoreEvent::MessagesChanged {
                            conversation_id: "48:notes".into(),
                        }),
                    ),
                    cx,
                );
                state.apply(
                    BackendEvent::Scope(
                        guest.clone(),
                        ScopeEvent::Typing(TypingEvent {
                            conversation_id: "48:notes".into(),
                            user_id: "ada".into(),
                            display_name: "Ada".into(),
                            active: true,
                            received_at: Utc::now(),
                        }),
                    ),
                    cx,
                );
                assert!(state.shown().typing.names("48:notes").is_empty());
                assert_eq!(
                    state.scope(&guest).unwrap().typing.names("48:notes"),
                    vec!["Ada".to_owned()]
                );
            })
        });
        cx.run_until_parked();
        assert_eq!(*seen.borrow(), vec![(guest, "48:notes".to_owned())]);
    }

    #[gpui_kit::test]
    fn toggle_collapsed_ignores_pending_sections(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let settings = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| {
            cx.new(|_| {
                AppState::new(
                    Scope::open(
                        ScopeKey::home(AccountId::PRIMARY),
                        store.clone(),
                        Mode::default(),
                    ),
                    settings,
                    Mode::default(),
                )
            })
        });
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.toggle_collapsed(Some(&home()), "pending-section:1", cx);
                assert!(state.shown().collapsed.is_empty());
            })
        });
    }

    #[gpui_kit::test]
    fn typing_events_track_other_users_and_ignore_me(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let settings = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(
                    Scope::open(
                        ScopeKey::home(AccountId::PRIMARY),
                        store.clone(),
                        Mode::default(),
                    ),
                    settings,
                    Mode::default(),
                );
                state.shown_mut().directory.me = Some(Person {
                    user_id: "me".into(),
                    display_name: "Me".into(),
                });
                state
            })
        });
        let names =
            |cx: &mut TestAppContext| cx.update(|cx| app.read(cx).shown().typing.names("c1"));
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.apply(typing_event("me", true), cx);
                state.apply(typing_event("ada", true), cx);
            })
        });
        assert_eq!(names(cx), vec!["Name ada".to_owned()]);

        let message = MessageRecord {
            conversation_id: "c1".into(),
            message_id: "m1".into(),
            sender_id: Some("ada".into()),
            created_at: Utc::now() + Duration::seconds(1),
            ..Default::default()
        };
        store.upsert_messages(&[message]).unwrap();
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.apply(
                    BackendEvent::Scope(
                        home(),
                        ScopeEvent::Core(CoreEvent::MessagesChanged {
                            conversation_id: "c1".into(),
                        }),
                    ),
                    cx,
                )
            })
        });
        assert!(names(cx).is_empty());

        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.apply(typing_event("ada", true), cx);
                state.apply(typing_event("ada", false), cx);
            })
        });
        assert!(names(cx).is_empty());
    }

    #[gpui_kit::test]
    fn typing_without_a_display_name_uses_the_chat_member_name(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let store = Arc::new(Store::open_in_memory().unwrap());
        let settings = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(
                    Scope::open(
                        ScopeKey::home(AccountId::PRIMARY),
                        store.clone(),
                        Mode::default(),
                    ),
                    settings,
                    Mode::default(),
                );
                let mut member_chat = chat("c1", "First", false);
                member_chat.members = vec![MemberRecord {
                    user_id: Some("ada".into()),
                    display_name: "Ada Lovelace".into(),
                }];
                state.shown_mut().sidebar.chats = vec![member_chat];
                state
            })
        });
        cx.update(|cx| {
            app.update(cx, |state, cx| {
                state.apply(
                    BackendEvent::Scope(
                        home(),
                        ScopeEvent::Typing(TypingEvent {
                            conversation_id: "c1".into(),
                            user_id: "ada".into(),
                            display_name: String::new(),
                            active: true,
                            received_at: Utc::now(),
                        }),
                    ),
                    cx,
                )
            })
        });
        assert_eq!(
            cx.update(|cx| app.read(cx).shown().typing.names("c1")),
            vec!["Ada Lovelace".to_owned()]
        );
    }
}
