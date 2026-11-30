use std::future::Future;

use chatsvc::HistoryShare;
use chrono::{DateTime, Duration, Utc};
use gpui_kit::*;
use store::{ChannelNotifications, ChatRecord, MemberRecord};
use teams_core::roster_event::{RosterChange, RosterEvent, SharedHistory, merge_members};

use std::collections::{HashMap, HashSet};

use crate::app_state::{AppState, Selection, chat_title};
use crate::chat_filter::{ChatFilter, filtered_sections};
use crate::notice::{NoticeAction, short_error, truncated};
use crate::scope::{Scope, ScopeKey};
use crate::sidebar_model::{
    ALL_MUTED_ID, ScopeSections, Section, SectionInput, Step, build_sections, merge_sections,
    next_chat, step_id, step_unread, unpaged_lists, visible_chats,
};

pub const TITLE_LIMIT: usize = 40;

fn section_input<'a>(
    scope: &'a Scope,
    collapsed: &'a HashSet<String>,
    expanded_lists: &'a HashSet<String>,
) -> SectionInput<'a> {
    SectionInput {
        scope: &scope.key,
        chats: &scope.sidebar.chats,
        directory: &scope.directory,
        collapsed,
        expanded_lists,
        typing: &scope.typing,
        now: Utc::now(),
        offset: app_base::format::Zone::Local,
    }
}

impl Scope {
    pub fn keeps_unread(&self, chat_id: &str) -> bool {
        self.keep_unread.as_deref() == Some(chat_id)
    }

    pub fn channel_notifications(&self, channel_id: &str) -> Option<ChannelNotifications> {
        self.sidebar.teams.iter().find_map(|team| {
            team.channels
                .iter()
                .any(|channel| channel.id == channel_id)
                .then(|| team.channel_notifications(channel_id))
        })
    }

    pub(crate) fn chat_record(&self, chat_id: &str) -> Option<ChatRecord> {
        self.sidebar
            .chats
            .iter()
            .find(|chat| chat.id == chat_id)
            .cloned()
    }
}

impl AppState {
    pub fn mark_chat_unread(&mut self, key: &ScopeKey, chat_id: &str, cx: &mut Context<Self>) {
        self.mark_chat_unread_from(key, chat_id, None, cx);
    }

    pub fn mark_chat_unread_from(
        &mut self,
        key: &ScopeKey,
        chat_id: &str,
        message_created_at: Option<DateTime<Utc>>,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chat_record(key, chat_id) else {
            return;
        };
        let Some(last_message_at) = chat.last_message_at else {
            return;
        };
        let Some(engine_or_demo) = self.chat_action_engine(key, cx) else {
            return;
        };
        let selected = self.selection.as_ref() == Some(&Selection::chat(key.clone(), chat_id));
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        let last_read_at =
            message_created_at.unwrap_or(last_message_at) - Duration::milliseconds(1);
        let _ = scope.store.mark_chat_unread(chat_id, last_read_at);
        if selected {
            scope.keep_unread = Some(chat_id.to_owned());
        }
        let store = scope.store.clone();
        self.reload_sidebar(key, cx);
        let Some(engine) = engine_or_demo else {
            return;
        };
        let owned_id = chat_id.to_owned();
        let revert_id = owned_id.clone();
        let restored_read_at = chat.last_read_at.unwrap_or(last_message_at);
        let key = key.clone();
        self.run_chat_action(
            "Mark as unread",
            async move {
                match message_created_at {
                    Some(created_at) => engine.mark_unread_from(&owned_id, created_at).await,
                    None => engine.mark_unread(&owned_id).await,
                }
            },
            move |state, cx| {
                let _ = store.mark_chat_read(&revert_id, restored_read_at);
                if let Some(scope) = state.scope_mut(&key)
                    && scope.keep_unread.as_deref() == Some(revert_id.as_str())
                {
                    scope.keep_unread = None;
                }
                state.reload_sidebar(&key, cx);
            },
            |_, _| {},
            cx,
        );
    }

    pub fn set_chat_muted(
        &mut self,
        key: &ScopeKey,
        chat_id: &str,
        muted: bool,
        cx: &mut Context<Self>,
    ) {
        if self.chat_record(key, chat_id).is_none() {
            return;
        }
        let Some(engine_or_demo) = self.chat_action_engine(key, cx) else {
            return;
        };
        let Some(store) = self.store_for(key) else {
            return;
        };
        let _ = store.set_chat_muted(chat_id, muted);
        self.reload_sidebar(key, cx);
        let Some(engine) = engine_or_demo else {
            return;
        };
        let owned_id = chat_id.to_owned();
        let revert_id = owned_id.clone();
        let key = key.clone();
        self.run_chat_action(
            if muted { "Mute" } else { "Unmute" },
            async move { engine.set_chat_muted(&owned_id, muted).await },
            move |state, cx| {
                let _ = store.set_chat_muted(&revert_id, !muted);
                state.reload_sidebar(&key, cx);
            },
            |_, _| {},
            cx,
        );
    }

    pub fn set_channel_notifications(
        &mut self,
        key: &ScopeKey,
        channel_id: &str,
        notifications: ChannelNotifications,
        cx: &mut Context<Self>,
    ) {
        let Some(previous) = self
            .scope(key)
            .and_then(|scope| scope.channel_notifications(channel_id))
        else {
            return;
        };
        if previous == notifications {
            return;
        }
        let Some(engine_or_demo) = self.chat_action_engine(key, cx) else {
            return;
        };
        let Some(store) = self.store_for(key) else {
            return;
        };
        let _ = store.set_channel_notifications(channel_id, notifications);
        self.reload_sidebar(key, cx);
        let Some(engine) = engine_or_demo else {
            return;
        };
        let owned_id = channel_id.to_owned();
        let revert_id = owned_id.clone();
        let key = key.clone();
        self.run_chat_action(
            "Change notifications",
            async move {
                engine
                    .set_channel_notifications(&owned_id, notifications)
                    .await
            },
            move |state, cx| {
                let _ = store.set_channel_notifications(&revert_id, previous);
                state.reload_sidebar(&key, cx);
            },
            |_, _| {},
            cx,
        );
    }

    pub fn hide_chat(&mut self, key: &ScopeKey, chat_id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_record(key, chat_id) else {
            return;
        };
        let Some(engine_or_demo) = self.chat_action_engine(key, cx) else {
            return;
        };
        self.remove_chat_locally(key, chat_id, cx);
        let Some(engine) = engine_or_demo else {
            return;
        };
        let owned_id = chat_id.to_owned();
        let undo_id = owned_id.clone();
        let text = format!("\"{}\" hidden", truncated(&chat_title(&chat), TITLE_LIMIT));
        let (revert_key, undo_key) = (key.clone(), key.clone());
        self.run_chat_action(
            "Hide",
            async move { engine.hide_chat(&owned_id).await },
            move |state, cx| state.restore_chat_locally(&revert_key, &chat, cx),
            move |state, cx| {
                let undo = NoticeAction::new("Undo", move |state, cx| {
                    state.unhide_chat(&undo_key, &undo_id, cx)
                });
                state.raise_notice(text, Some(undo), cx);
            },
            cx,
        );
    }

    pub fn unhide_chat(&mut self, key: &ScopeKey, chat_id: &str, cx: &mut Context<Self>) {
        let Some(engine) = self.chat_action_engine(key, cx).flatten() else {
            return;
        };
        let owned_id = chat_id.to_owned();
        self.run_chat_action(
            "Undo",
            async move { engine.unhide_chat(&owned_id).await },
            |_, _| {},
            |_, _| {},
            cx,
        );
    }

    pub fn leave_chat(&mut self, key: &ScopeKey, chat_id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_record(key, chat_id) else {
            return;
        };
        let Some(engine_or_demo) = self.chat_action_engine(key, cx) else {
            return;
        };
        self.remove_chat_locally(key, chat_id, cx);
        let Some(engine) = engine_or_demo else {
            return;
        };
        let owned_id = chat_id.to_owned();
        let key = key.clone();
        self.run_chat_action(
            "Leave chat",
            async move { engine.leave_chat(&owned_id).await },
            move |state, cx| state.restore_chat_locally(&key, &chat, cx),
            |_, _| {},
            cx,
        );
    }

    pub fn remove_chat_member(
        &mut self,
        key: &ScopeKey,
        chat_id: &str,
        user_id: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chat_record(key, chat_id) else {
            return;
        };
        let Some(engine_or_demo) = self.chat_action_engine(key, cx) else {
            return;
        };
        let Some(store) = self.store_for(key) else {
            return;
        };
        let mut without_member = chat.clone();
        without_member
            .members
            .retain(|member| member.user_id.as_deref() != Some(user_id));
        let _ = store.upsert_chats(std::slice::from_ref(&without_member));
        self.reload_sidebar(key, cx);
        let Some(engine) = engine_or_demo else {
            return;
        };
        let (owned_chat_id, owned_user_id) = (chat_id.to_owned(), user_id.to_owned());
        let key = key.clone();
        self.run_chat_action(
            "Remove from chat",
            async move {
                engine
                    .remove_chat_member(&owned_chat_id, &owned_user_id)
                    .await
            },
            move |state, cx| state.restore_chat_locally(&key, &chat, cx),
            |_, _| {},
            cx,
        );
    }

    pub fn add_chat_members(
        &mut self,
        key: &ScopeKey,
        chat_id: &str,
        people: Vec<MemberRecord>,
        share: HistoryShare,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chat_record(key, chat_id) else {
            return;
        };
        let Some(engine_or_demo) = self.chat_action_engine(key, cx) else {
            return;
        };
        let Some(store) = self.store_for(key) else {
            return;
        };
        let mut with_members = chat.clone();
        merge_members(&mut with_members.members, &people);
        let _ = store.upsert_chats(std::slice::from_ref(&with_members));
        self.reload_sidebar(key, cx);
        let Some(engine) = engine_or_demo else {
            self.add_demo_roster_line(key, chat_id, &people, share, cx);
            return;
        };
        let owned_chat_id = chat_id.to_owned();
        let key = key.clone();
        self.run_chat_action(
            "Add people",
            async move {
                engine
                    .add_chat_members(&owned_chat_id, &people, share)
                    .await
            },
            move |state, cx| state.restore_chat_locally(&key, &chat, cx),
            |_, _| {},
            cx,
        );
    }

    fn add_demo_roster_line(
        &mut self,
        key: &ScopeKey,
        chat_id: &str,
        people: &[MemberRecord],
        share: HistoryShare,
        cx: &mut Context<Self>,
    ) {
        let me = self
            .scope(key)
            .and_then(|scope| scope.directory.me.as_ref());
        let event = RosterEvent {
            change: RosterChange::Added,
            initiator_id: me.map(|person| person.user_id.clone()),
            initiator_name: me.map(|person| person.display_name.clone()),
            member_ids: people
                .iter()
                .filter_map(|person| person.user_id.clone())
                .collect(),
            member_names: people
                .iter()
                .map(|person| Some(person.display_name.clone()))
                .collect(),
            history: match share {
                HistoryShare::None => SharedHistory::None,
                HistoryShare::Days(days) => SharedHistory::Days(days),
                HistoryShare::All => SharedHistory::All,
            },
            topic: None,
            app_name: None,
        };
        self.store_demo_roster_line(key, chat_id, &event, cx);
    }

    fn store_demo_roster_line(
        &mut self,
        key: &ScopeKey,
        chat_id: &str,
        event: &RosterEvent,
        cx: &mut Context<Self>,
    ) {
        let Some(store) = self.store_for(key) else {
            return;
        };
        let now = Utc::now();
        let record = crate::demo::roster_record(
            chat_id,
            &format!("demo-roster-{}", now.timestamp_millis()),
            now,
            event,
        );
        let _ = store.upsert_messages(std::slice::from_ref(&record));
        cx.emit(crate::app_state::AppEvent::Messages(
            key.clone(),
            chat_id.to_owned(),
        ));
        cx.notify();
    }

    /// Teams' "Remove chat history": hidden for me only until a newer message arrives.
    pub fn remove_chat_history(&mut self, key: &ScopeKey, chat_id: &str, cx: &mut Context<Self>) {
        let Some(chat) = self.chat_record(key, chat_id) else {
            return;
        };
        let Some(engine_or_demo) = self.chat_action_engine(key, cx) else {
            return;
        };
        self.remove_chat_locally(key, chat_id, cx);
        let Some(engine) = engine_or_demo else {
            return;
        };
        let owned_id = chat_id.to_owned();
        let key = key.clone();
        self.run_chat_action(
            "Remove chat history",
            async move { engine.remove_chat_history(&owned_id).await },
            move |state, cx| state.restore_chat_locally(&key, &chat, cx),
            |_, _| {},
            cx,
        );
    }

    pub fn rename_chat(
        &mut self,
        key: &ScopeKey,
        chat_id: &str,
        topic: &str,
        cx: &mut Context<Self>,
    ) {
        let Some(chat) = self.chat_record(key, chat_id) else {
            return;
        };
        let topic = topic.trim().to_owned();
        if topic == chat.title.trim() || chatsvc::topic_problem(&topic).is_some() {
            return;
        }
        let Some(engine_or_demo) = self.chat_action_engine(key, cx) else {
            return;
        };
        let Some(store) = self.store_for(key) else {
            return;
        };
        let mut renamed = chat.clone();
        renamed.title = topic.clone();
        let _ = store.upsert_chats(std::slice::from_ref(&renamed));
        self.reload_sidebar(key, cx);
        let Some(engine) = engine_or_demo else {
            let me = self
                .scope(key)
                .and_then(|scope| scope.directory.me.as_ref());
            let event = RosterEvent {
                change: RosterChange::Renamed,
                initiator_id: me.map(|person| person.user_id.clone()),
                initiator_name: me.map(|person| person.display_name.clone()),
                member_ids: Vec::new(),
                member_names: Vec::new(),
                history: SharedHistory::None,
                topic: (!topic.is_empty()).then(|| topic.clone()),
                app_name: None,
            };
            self.store_demo_roster_line(key, chat_id, &event, cx);
            return;
        };
        let owned_id = chat_id.to_owned();
        let key = key.clone();
        self.run_chat_action(
            "Rename group chat",
            async move { engine.rename_chat(&owned_id, &topic).await },
            move |state, cx| state.restore_chat_locally(&key, &chat, cx),
            |_, _| {},
            cx,
        );
    }

    /// Teams turns adding people to a 1:1 into a new group chat draft with everyone, in the org
    /// of that 1:1.
    pub fn start_group_chat_with(&mut self, people: Vec<MemberRecord>, cx: &mut Context<Self>) {
        self.new_chat_people = people;
        let key = self.shown.clone();
        self.start_new_chat_in(key, cx);
    }

    pub(crate) fn chat_record(&self, key: &ScopeKey, chat_id: &str) -> Option<ChatRecord> {
        self.scope(key)?.chat_record(chat_id)
    }

    /// `None` stops the action. `Some(None)` is demo mode, which only changes the local store.
    pub fn chat_action_engine(
        &mut self,
        key: &ScopeKey,
        cx: &mut Context<Self>,
    ) -> Option<Option<std::sync::Arc<crate::backend::Engine>>> {
        if self.mode.read_only {
            self.raise_notice("Read-only mode: chat not changed".to_owned(), None, cx);
            return None;
        }
        match self.engine_for(key) {
            Some(engine) => Some(Some(engine)),
            None if self.mode.demo => Some(None),
            None => None,
        }
    }

    fn remove_chat_locally(&mut self, key: &ScopeKey, chat_id: &str, cx: &mut Context<Self>) {
        let removed = Selection::chat(key.clone(), chat_id);
        let was_selected = self.selection.as_ref() == Some(&removed);
        let next = was_selected
            .then(|| self.next_chat_after(&removed))
            .flatten();
        let Some(store) = self.store_for(key) else {
            return;
        };
        let _ = store.remove_chats(&[chat_id.to_owned()]);
        self.reload_sidebar(key, cx);
        if was_selected {
            self.leave_removed_selection(key, next, cx);
        }
    }

    pub(crate) fn leave_removed_selection(
        &mut self,
        key: &ScopeKey,
        next: Option<Selection>,
        cx: &mut Context<Self>,
    ) {
        match next {
            Some(next) => self.select(next, cx),
            None => {
                self.selection = None;
                if let Some(scope) = self.scope_mut(key) {
                    scope.keep_unread = None;
                }
                cx.emit(crate::app_state::AppEvent::Selection);
                cx.notify();
            }
        }
    }

    fn restore_chat_locally(&mut self, key: &ScopeKey, chat: &ChatRecord, cx: &mut Context<Self>) {
        let Some(store) = self.store_for(key) else {
            return;
        };
        let _ = store.upsert_chats(std::slice::from_ref(chat));
        let _ = store.set_chat_muted(&chat.id, chat.muted);
        self.reload_sidebar(key, cx);
    }

    pub(crate) fn next_chat_after(&self, removed: &Selection) -> Option<Selection> {
        next_chat(&self.chat_sections(), removed)
    }

    pub fn adjacent_chat(&self, step: Step) -> Option<Selection> {
        let current = self
            .selection
            .as_ref()
            .filter(|selection| selection.is_chat());
        step_id(&visible_chats(&self.chat_sections()), current, step)
    }

    pub fn adjacent_unread_chat(&self, step: Step) -> Option<Selection> {
        let current = self
            .selection
            .as_ref()
            .filter(|selection| selection.is_chat());
        step_unread(&self.chat_sections(), current, step)
    }

    /// The chat list the window shows: the shown scope's sections, or in the All accounts view
    /// the sections of every scope merged.
    pub fn chat_sections(&self) -> Vec<Section> {
        if !self.view.is_all() {
            let scope = self.shown();
            return build_sections(&section_input(
                scope,
                &scope.collapsed,
                &self.expanded_lists,
            ));
        }
        let merged = self
            .scopes_in_view()
            .map(|scope| {
                let unpaged = unpaged_lists(&scope.directory);
                ScopeSections {
                    key: scope.key.clone(),
                    org: self.org_label(&scope.key),
                    sections: build_sections(&section_input(scope, &scope.collapsed, &unpaged)),
                }
            })
            .collect();
        merge_sections(merged, &self.all_collapsed, &self.expanded_lists)
    }

    /// The chat list narrowed by `filter`, with `mentioned` per scope and the open chat kept.
    pub fn filtered_chat_sections(
        &self,
        filter: &ChatFilter,
        mentioned: &HashMap<ScopeKey, HashSet<String>>,
        selected: Option<&Selection>,
    ) -> Vec<Section> {
        let no_mentions = HashSet::new();
        let filtered = |scope: &Scope| {
            let selected_id = selected
                .filter(|selection| selection.scope == scope.key)
                .and_then(Selection::chat_id);
            filtered_sections(
                &section_input(scope, &scope.collapsed, &self.expanded_lists),
                filter,
                mentioned.get(&scope.key).unwrap_or(&no_mentions),
                selected_id,
            )
        };
        if !self.view.is_all() {
            return filtered(self.shown());
        }
        let merged = self
            .scopes_in_view()
            .map(|scope| ScopeSections {
                key: scope.key.clone(),
                org: self.org_label(&scope.key),
                sections: filtered(scope),
            })
            .collect();
        let unpaged: HashSet<String> = [ALL_MUTED_ID.to_owned()].into();
        merge_sections(merged, &self.all_collapsed, &unpaged)
            .into_iter()
            .filter(|section| !section.items.is_empty())
            .map(|section| Section {
                show_empty_hint: false,
                ..section
            })
            .collect()
    }

    pub fn run_chat_action(
        &mut self,
        label: &'static str,
        call: impl Future<Output = teams_core::Result<()>> + Send + 'static,
        revert: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        on_success: impl FnOnce(&mut Self, &mut Context<Self>) + 'static,
        cx: &mut Context<Self>,
    ) {
        let receiver = crate::runtime::spawn(call);
        cx.spawn(async move |this, cx| {
            let failure = match receiver.await {
                Ok(Ok(())) => None,
                Ok(Err(error)) => Some(short_error(&error)),
                Err(_) => Some("cancelled".to_owned()),
            };
            this.update(cx, |state, cx| match failure {
                None => on_success(state, cx),
                Some(reason) => {
                    revert(state, cx);
                    state.raise_notice(format!("{label} failed: {reason}"), None, cx);
                }
            })
            .ok();
        })
        .detach();
    }
}
