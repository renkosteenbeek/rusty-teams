use std::collections::HashMap;

use chrono::Utc;
use gpui_kit::*;
use teams_core::stored_activity_feed;

use super::feed::{Entry, Feed};
use super::feeds::ActivityFeeds;
use crate::agent_api;
use crate::app_state::{AppEvent, AppState};
use crate::demo;
use crate::scope::{Scope, ScopeKey, View};

const SEEN_KEY: &str = "activity_seen_ms";

/// The Activity feed of every scope. [`ActivityCenter::feed`] is the feed of the scopes the window
/// shows: the shown org's own, or in the All accounts view every org's merged by time.
pub struct ActivityCenter {
    app: Entity<AppState>,
    main_window: AnyWindowHandle,
    feeds: ActivityFeeds,
    view: View,
    feed: Feed,
    _subscription: Subscription,
    _proposal_observation: Option<Subscription>,
}

fn seen_of(scope: &Scope) -> i64 {
    scope
        .store
        .meta(SEEN_KEY)
        .ok()
        .flatten()
        .and_then(|text| text.parse().ok())
        .unwrap_or(0)
}

impl ActivityCenter {
    pub fn new(app: Entity<AppState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let subscription = cx.subscribe(&app, |this, _, event: &AppEvent, cx| {
            this.on_app_event(event, cx);
        });
        let proposal_observation =
            agent_api::handle(cx).map(|api| cx.observe(&api, |this, _, cx| this.on_proposals(cx)));
        let view = app.read(cx).view.clone();
        let mut center = ActivityCenter {
            app,
            main_window: window.window_handle(),
            feeds: ActivityFeeds::default(),
            view,
            feed: Feed::default(),
            _subscription: subscription,
            _proposal_observation: proposal_observation,
        };
        center.load(true, cx);
        center
    }

    pub fn feed(&self) -> &Feed {
        &self.feed
    }

    pub fn mark_read(&mut self, scope: &ScopeKey, id: &str, cx: &mut Context<Self>) {
        self.mark_read_where(|entry| entry.scope == *scope && entry.id == id, cx);
    }

    pub fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        agent_api::mark_all_proposals_seen(cx);
        if self.feed.unread_count() == 0 {
            return;
        }
        let marked = self
            .feeds
            .mark_all_read(&self.view, Utc::now().timestamp_millis());
        self.rebuild(cx);
        self.app.update(cx, |state, cx| {
            for key in &marked {
                state.mark_all_activity_read(key, cx);
            }
        });
    }

    /// Teams resets the bell when the feed is opened.
    pub fn mark_seen(&mut self, cx: &mut Context<Self>) {
        if self.feed.bell_count() == 0 {
            return;
        }
        let now_ms = Utc::now().timestamp_millis();
        let seen = self.feeds.mark_seen(&self.view, now_ms);
        let state = self.app.read(cx);
        for key in &seen {
            if let Some(scope) = state.scope(key) {
                let _ = scope.store.set_meta(SEEN_KEY, &now_ms.to_string());
            }
        }
        self.rebuild(cx);
    }

    fn mark_read_where(&mut self, matches: impl Fn(&Entry) -> bool, cx: &mut Context<Self>) {
        let mut message_ids: HashMap<ScopeKey, Vec<String>> = HashMap::new();
        for entry in self.feed.unread_entries().filter(|entry| matches(entry)) {
            message_ids
                .entry(entry.scope.clone())
                .or_default()
                .push(entry.id.clone());
        }
        if message_ids.is_empty() {
            return;
        }
        for (key, ids) in &message_ids {
            self.feeds.mark_read(key, ids);
        }
        self.rebuild(cx);
        self.app.update(cx, |state, cx| {
            for (key, ids) in message_ids {
                state.mark_activity_read(&key, ids, cx);
            }
        });
    }

    fn on_app_event(&mut self, event: &AppEvent, cx: &mut Context<Self>) {
        match event {
            AppEvent::Activity => self.load(true, cx),
            AppEvent::Sidebar => self.load(false, cx),
            AppEvent::Selection => self.on_selection(cx),
            AppEvent::Messages(key, conversation_id)
                if self.in_foreground(key, conversation_id, cx) =>
            {
                let (key, conversation_id) = (key.clone(), conversation_id.clone());
                self.mark_read_where(
                    |entry| entry.scope == key && entry.conversation_id == conversation_id,
                    cx,
                );
            }
            _ => {}
        }
    }

    /// Reads the stored feed of every open scope, or with `again` false only of scopes opened
    /// since, and follows the window to another view.
    fn load(&mut self, again: bool, cx: &mut Context<Self>) {
        let state = self.app.read(cx);
        let demo = state.mode.demo;
        let mut changed = self.view != state.view;
        self.view = state.view.clone();
        for scope in &state.scopes {
            let known = self.feeds.contains(&scope.key);
            if known && (demo || !again) {
                continue;
            }
            let snapshot = if demo {
                demo::activity_snapshot(&scope.key)
            } else {
                match stored_activity_feed(&scope.store) {
                    Some(snapshot) => snapshot,
                    None if known => continue,
                    None => Default::default(),
                }
            };
            let seen = self
                .feeds
                .seen_locally_ms(&scope.key)
                .unwrap_or_else(|| seen_of(scope));
            self.feeds.set(scope.key.clone(), snapshot, seen);
            changed = true;
        }
        let open: Vec<ScopeKey> = state.scopes.iter().map(|scope| scope.key.clone()).collect();
        if self.feeds.keys().any(|key| !open.contains(key)) {
            self.feeds.retain(|key| open.contains(key));
            changed = true;
        }
        if changed {
            self.rebuild(cx);
            self.request_avatars(cx);
        }
    }

    fn on_selection(&mut self, cx: &mut Context<Self>) {
        let Some((key, conversation_id)) = self.selected_conversation(cx) else {
            return;
        };
        agent_api::mark_conversation_proposals_seen(&conversation_id, cx);
        self.mark_read_where(
            |entry| entry.scope == key && entry.conversation_id == conversation_id,
            cx,
        );
    }

    fn on_proposals(&mut self, cx: &mut Context<Self>) {
        if let Some((key, conversation_id)) = self.selected_conversation(cx)
            && self.in_foreground(&key, &conversation_id, cx)
        {
            agent_api::mark_conversation_proposals_seen(&conversation_id, cx);
        }
        cx.notify();
    }

    fn selected_conversation(&self, cx: &App) -> Option<(ScopeKey, String)> {
        self.app.read(cx).selection.as_ref().map(|selection| {
            (
                selection.scope.clone(),
                selection.conversation_id().to_owned(),
            )
        })
    }

    /// Points at a main window reopened from the tray.
    pub fn attach_main_window(&mut self, window: &Window) {
        self.main_window = window.window_handle();
    }

    fn in_foreground(&self, key: &ScopeKey, conversation_id: &str, cx: &mut Context<Self>) -> bool {
        self.selected_conversation(cx)
            .is_some_and(|(selected, id)| selected == *key && id == conversation_id)
            && self
                .main_window
                .update(cx, |_, window, _| window.is_window_active())
                .unwrap_or(false)
    }

    fn rebuild(&mut self, cx: &mut Context<Self>) {
        self.feed = self.feeds.feed(&self.view);
        cx.notify();
    }

    fn request_avatars(&self, cx: &mut Context<Self>) {
        let mut user_ids: HashMap<ScopeKey, Vec<String>> = HashMap::new();
        for entry in self.feed.entries() {
            if let Some(user_id) = entry.latest_actor().and_then(|actor| actor.user_id.clone()) {
                user_ids
                    .entry(entry.scope.clone())
                    .or_default()
                    .push(user_id);
            }
        }
        if user_ids.is_empty() {
            return;
        }
        self.app.update(cx, |state, cx| {
            for (key, mut ids) in user_ids {
                ids.sort();
                ids.dedup();
                state.request_avatars(&key, ids, cx);
            }
        });
    }
}
