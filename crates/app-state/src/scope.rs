use std::collections::{HashMap, HashSet};
use std::sync::Arc;

use chrono::{DateTime, Utc};
use store::{Sidebar, Store};
use teams_core::{ChatApp, PinnedMessage, PresenceStatus, ScheduledDraft};

pub use app_base::scope::{AccountId, ScopeKey, Tenant, View};

use crate::app_state::{Mode, Target};
use crate::backend::{ConnectionState, Engine, LiveState};
use crate::card_state::CardState;
use crate::data::{self, Directory, Presence, PresenceKind};
use crate::local_previews::{LocalPreview, load_local_previews};
use crate::message_actions::SavedSet;
use crate::notify::LateArrivals;
use crate::presence_follow::status_change_text;
use crate::profile_state::ProfileCache;
use crate::translation::TranslationState;
use crate::typing::TypingState;
use calling::meeting::LiveMeeting;

const COLLAPSED_META_KEY: &str = "ui.collapsed_sections";

/// Everything the window knows about one account in one org: its cache, its engine and the data
/// read from them.
pub struct Scope {
    pub key: ScopeKey,
    pub store: Arc<Store>,
    pub engine: Option<Arc<Engine>>,
    pub sidebar: Sidebar,
    pub favorite_ids: Vec<String>,
    pub late_arrivals: LateArrivals,
    pub acked_urgent: HashSet<String>,
    pub connection: ConnectionState,
    pub live: LiveState,
    pub last_sync: Option<DateTime<Utc>>,
    pub live_retry: Option<Arc<tokio::sync::Notify>>,
    pub directory: Directory,
    pub collapsed: HashSet<String>,
    pub pending_jump: Option<(String, String)>,
    pub cards: CardState,
    pub bot_apps: HashMap<String, Vec<ChatApp>>,
    pub bot_apps_pending: HashSet<String>,
    pub followed_presence: Vec<crate::presence_follow::FollowedPerson>,
    pub dismissed_absence_notices: HashSet<String>,
    pub followed_changes: Vec<(String, &'static str)>,
    pub keep_unread: Option<String>,
    pub restorable_deletes: crate::restorable_deletes::RestorableDeletes,
    pub typing: TypingState,
    pub(crate) sidebar_load: crate::sidebar_load::SidebarLoad,
    pub(crate) warm_chats: crate::warm_chats::WarmChats,
    pub local_previews: HashMap<String, LocalPreview>,
    pub scheduled: Vec<ScheduledDraft>,
    pub scheduled_polling: bool,
    pub saved: SavedSet,
    pub call_history: Vec<teams_core::CallLogEntry>,
    pub pins: HashMap<String, Vec<PinnedMessage>>,
    pub post_follows: crate::post_follow::PostFollows,
    pub own_status: PresenceStatus,
    pub own_email: String,
    pub own_time_zone: Option<String>,
    pub own_time_zone_requested: bool,
    pub profiles: ProfileCache,
    pub recording_policy: teams_core::RecordingPolicy,
    pub allow_priority_messages: bool,
    pub account_sounds: Option<chatsvc::sound_settings::SoundSettings>,
    pub chat_settings: teams_core::ChatSettingsDocument,
    pub markdown_mode: bool,
    pub actions_on_right_click: bool,
    pub demo_chat_desktop: HashMap<String, teams_core::DesktopNotifications>,
    pub own_tenant: Option<String>,
    pub translation: TranslationState,
    pub section_changes: crate::section_actions::SectionChanges,
    pub live_meetings: HashMap<String, LiveMeeting>,
    pub live_refreshing: HashSet<String>,
    /// The chat or channel last open in this scope, shown again when the window comes back to it.
    pub last_target: Option<Target>,
}

impl Scope {
    /// The scope as its cache knows it; the engine arrives later from its backend.
    pub fn open(key: ScopeKey, store: Arc<Store>, mode: Mode) -> Scope {
        let sidebar = store.sidebar().unwrap_or_default();
        let chat_settings = teams_core::stored_chat_settings(&store);
        let markdown_mode = crate::chat_settings_actions::stored_markdown_mode(&store);
        let actions_on_right_click =
            crate::chat_settings_actions::stored_actions_on_right_click(&store);
        let local_previews = load_local_previews(&store);
        let followed_presence = crate::presence_follow::load_followed(&store);
        let collapsed = load_collapsed(&store);
        let mut scope = Scope {
            key,
            store,
            engine: None,
            sidebar,
            favorite_ids: Vec::new(),
            late_arrivals: LateArrivals::default(),
            acked_urgent: HashSet::new(),
            connection: if mode.demo {
                ConnectionState::Online
            } else {
                ConnectionState::Connecting
            },
            live: LiveState::Off,
            last_sync: None,
            live_retry: None,
            directory: Directory::default(),
            collapsed,
            pending_jump: None,
            cards: CardState::default(),
            bot_apps: HashMap::new(),
            bot_apps_pending: HashSet::new(),
            followed_presence,
            dismissed_absence_notices: HashSet::new(),
            followed_changes: Vec::new(),
            keep_unread: None,
            restorable_deletes: Default::default(),
            typing: TypingState::default(),
            sidebar_load: Default::default(),
            warm_chats: Default::default(),
            local_previews,
            scheduled: Vec::new(),
            scheduled_polling: false,
            saved: SavedSet::default(),
            call_history: Vec::new(),
            pins: HashMap::new(),
            post_follows: Default::default(),
            own_status: PresenceStatus::default(),
            own_email: String::new(),
            own_time_zone: None,
            own_time_zone_requested: false,
            profiles: ProfileCache::new(),
            recording_policy: teams_core::RecordingPolicy::default(),
            allow_priority_messages: true,
            account_sounds: None,
            chat_settings,
            markdown_mode,
            actions_on_right_click,
            demo_chat_desktop: HashMap::new(),
            own_tenant: None,
            translation: TranslationState::default(),
            section_changes: Default::default(),
            live_meetings: HashMap::new(),
            live_refreshing: HashSet::new(),
            last_target: None,
        };
        scope.load_cached_translation_settings();
        if !mode.demo {
            scope.directory.load_cached_presence(&scope.store);
            scope.reload_directory();
        }
        scope
    }

    pub(crate) fn save_collapsed(&self) {
        let mut ids: Vec<&str> = self.collapsed.iter().map(String::as_str).collect();
        ids.sort_unstable();
        let _ = self.store.set_meta(COLLAPSED_META_KEY, &ids.join("\n"));
    }

    fn adopt_folder_expanded(&mut self) {
        let snapshot = self.collapsed.clone();
        for folder in &self.directory.folders {
            match folder.expanded {
                Some(true) => {
                    self.collapsed.remove(&folder.id);
                }
                Some(false) => {
                    self.collapsed.insert(folder.id.clone());
                }
                None => {}
            }
        }
        if self.collapsed != snapshot {
            self.save_collapsed();
        }
    }

    pub(crate) fn reload_directory_without_unread(&mut self) {
        self.directory.me = data::me(&self.store);
        self.own_email = self
            .store
            .meta("me_email")
            .ok()
            .flatten()
            .unwrap_or_default();
        self.directory.folders = data::folders(&self.store, &self.favorite_ids);
        self.directory.external = self
            .store
            .external_people()
            .unwrap_or_default()
            .into_iter()
            .collect();
        self.reapply_section_changes();
        self.directory.section_settings = teams_core::stored_section_settings(&self.store);
        self.adopt_folder_expanded();
        self.directory.pinned_channels = data::pinned_channels(&self.store);
        if self.directory.pinned_channels.is_empty() {
            let known: HashSet<&str> = self
                .sidebar
                .teams
                .iter()
                .flat_map(|team| team.channels.iter().map(|channel| channel.id.as_str()))
                .collect();
            self.directory.pinned_channels = self
                .favorite_ids
                .iter()
                .filter(|id| known.contains(id.as_str()))
                .cloned()
                .collect();
        }
        self.resolve_pending_avatars(&[]);
        self.sync_presence();
    }

    pub fn reload_directory(&mut self) {
        self.reload_directory_without_unread();
        let unread = crate::sidebar_load::unread_of(self.engine.as_deref(), &self.sidebar.chats);
        self.directory.unread_counts = unread.counts;
        self.directory.unread_importance = unread.importance;
    }

    pub fn reapply_section_changes(&mut self) {
        self.section_changes.reapply(&mut self.directory);
    }

    pub(crate) fn resolve_pending_avatars(&mut self, requested: &[String]) {
        for user_id in self.directory.pending_avatars() {
            match data::cached_avatar(&self.store, &user_id) {
                Some(cached) => self.directory.set_avatar(&user_id, cached),
                None if requested.contains(&user_id) => self.directory.mark_avatar_failed(&user_id),
                None => {}
            }
        }
    }

    pub(crate) fn sync_presence(&mut self) -> Vec<String> {
        let Some(engine) = self.engine.clone() else {
            return Vec::new();
        };
        self.directory
            .requested_presence_ids()
            .into_iter()
            .filter(|user_id| {
                let Some(kind) = data::presence_kind(&engine, user_id) else {
                    return false;
                };
                let activity_changed = self
                    .directory
                    .set_activity(user_id, data::presence_activity(&engine, user_id));
                let previous = self.directory.presence_of(user_id);
                let changed = self.directory.set_presence(user_id, kind);
                if changed {
                    self.note_followed_change(user_id, previous, kind);
                }
                changed || activity_changed
            })
            .collect()
    }

    pub fn all_channels(&self) -> impl Iterator<Item = &store::ChannelRecord> {
        self.sidebar.teams.iter().flat_map(|team| &team.channels)
    }

    pub fn channel_name(&self, channel_id: &str) -> Option<String> {
        self.sidebar
            .teams
            .iter()
            .flat_map(|team| &team.channels)
            .find(|channel| channel.id == channel_id)
            .map(|channel| channel.name.clone())
    }

    /// The one-on-one chat with `user_id` in this scope's chat list.
    pub fn one_on_one_chat_with(&self, user_id: &str) -> Option<String> {
        self.sidebar
            .chats
            .iter()
            .find(|chat| {
                data::is_one_on_one(chat)
                    && chat
                        .members
                        .iter()
                        .any(|member| member.user_id.as_deref() == Some(user_id))
            })
            .map(|chat| chat.id.clone())
    }

    pub fn is_presence_followed(&self, user_id: &str) -> bool {
        self.followed_presence
            .iter()
            .any(|person| person.user_id == user_id)
    }

    pub(crate) fn note_followed_change(
        &mut self,
        user_id: &str,
        previous: Presence,
        next: PresenceKind,
    ) {
        if !self.is_presence_followed(user_id) {
            return;
        }
        if let Some(text) = status_change_text(previous, next) {
            self.followed_changes.push((user_id.to_owned(), text));
        }
    }
}

fn load_collapsed(store: &Store) -> HashSet<String> {
    store
        .meta(COLLAPSED_META_KEY)
        .ok()
        .flatten()
        .map(|value| {
            value
                .lines()
                .map(str::to_owned)
                .filter(|id| !id.is_empty())
                .collect()
        })
        .unwrap_or_default()
}
