use std::collections::HashMap;
use std::sync::Arc;
use std::time::Instant;

use gpui_kit::*;
use teams_core::PersonProfile;

use crate::app_state::{AppEvent, AppState, Selection};
use crate::data::existing_one_on_one;
use crate::demo_profiles;
use crate::notice::short_error;
use crate::profile_model::is_stale;
use crate::scope::ScopeKey;

#[derive(Default)]
pub struct ProfileEntry {
    pub profile: Option<Arc<PersonProfile>>,
    pub fetching: bool,
    pub failed: bool,
    fetched_at: Option<Instant>,
}

impl ProfileEntry {
    fn is_fresh(&self, now: Instant) -> bool {
        self.profile.is_some() && self.fetched_at.is_some_and(|at| !is_stale(at, now))
    }
}

pub struct ProfileRequest {
    pub scope: ScopeKey,
    pub user_id: String,
    pub anchor: Point<Pixels>,
}

pub type ProfileCache = HashMap<String, ProfileEntry>;

impl AppState {
    pub fn open_profile_card(
        &mut self,
        key: &ScopeKey,
        user_id: &str,
        anchor: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.profile_request = Some(ProfileRequest {
            scope: key.clone(),
            user_id: user_id.to_owned(),
            anchor,
        });
        self.request_profile(key, user_id, false, cx);
        self.request_avatars(key, vec![user_id.to_owned()], cx);
        cx.emit(AppEvent::Profile);
        cx.notify();
    }

    pub fn take_profile_request(&mut self) -> Option<ProfileRequest> {
        self.profile_request.take()
    }

    pub fn request_profile(
        &mut self,
        key: &ScopeKey,
        user_id: &str,
        force: bool,
        cx: &mut Context<Self>,
    ) {
        let now = Instant::now();
        let demo = self.mode.demo;
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        let engine = scope.engine.clone();
        let entry = scope.profiles.entry(user_id.to_owned()).or_default();
        if entry.fetching || (!force && entry.is_fresh(now)) {
            return;
        }
        let owned_id = user_id.to_owned();
        let receiver = if demo {
            crate::runtime::spawn(demo_profiles::load(owned_id.clone()))
        } else if let Some(engine) = engine {
            let id = owned_id.clone();
            crate::runtime::spawn(async move {
                engine
                    .person_profile(&id)
                    .await
                    .map_err(|error| short_error(&error))
            })
        } else {
            entry.failed = true;
            cx.notify();
            return;
        };
        entry.fetching = true;
        entry.failed = false;
        cx.notify();
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let result = receiver
                .await
                .unwrap_or_else(|_| Err("cancelled".to_owned()));
            this.update(cx, |state, cx| {
                state.finish_profile(&key, &owned_id, result, cx)
            })
            .ok();
        })
        .detach();
    }

    fn finish_profile(
        &mut self,
        key: &ScopeKey,
        user_id: &str,
        result: Result<PersonProfile, String>,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        let entry = scope.profiles.entry(user_id.to_owned()).or_default();
        entry.fetching = false;
        match result {
            Ok(profile) => {
                let related: Vec<String> = profile
                    .manager
                    .iter()
                    .chain(&profile.direct_reports)
                    .map(|person| person.id.clone())
                    .collect();
                entry.profile = Some(Arc::new(profile));
                entry.failed = false;
                entry.fetched_at = Some(Instant::now());
                self.request_avatars(key, related, cx);
            }
            Err(_) => entry.failed = true,
        }
        cx.notify();
    }

    pub fn copy_profile_email(&mut self, email: &str, cx: &mut Context<Self>) {
        cx.write_to_clipboard(ClipboardItem::new_string(email.to_owned()));
        self.raise_notice("Email copied".to_owned(), None, cx);
    }

    pub fn open_chat_with(&mut self, key: &ScopeKey, user_id: &str, cx: &mut Context<Self>) {
        let scope = key.clone();
        self.with_one_on_one(key, user_id, cx, move |state, chat_id, cx| {
            state.select(Selection::chat(scope, chat_id), cx)
        });
    }

    /// Teams starts a 1:1 call from the profile card; the 1:1 chat is the call thread.
    pub fn call_person(
        &mut self,
        key: &ScopeKey,
        user_id: &str,
        with_video: bool,
        cx: &mut Context<Self>,
    ) {
        if !self.calls_available(key) {
            return;
        }
        let scope = key.clone();
        self.with_one_on_one(key, user_id, cx, move |state, chat_id, cx| {
            if with_video {
                state.start_chat_video_call(&scope, chat_id, cx);
            } else {
                state.start_chat_call(&scope, chat_id, cx);
            }
        });
    }

    fn with_one_on_one(
        &mut self,
        key: &ScopeKey,
        user_id: &str,
        cx: &mut Context<Self>,
        then: impl FnOnce(&mut Self, &str, &mut Context<Self>) + 'static,
    ) {
        let Some(scope) = self.scope(key) else {
            return;
        };
        let existing =
            existing_one_on_one(&scope.sidebar.chats, scope.directory.me.as_ref(), user_id)
                .map(|chat| chat.id.clone());
        let engine = scope.engine.clone();
        if let Some(chat_id) = existing {
            then(self, &chat_id, cx);
            return;
        }
        if self.mode.read_only {
            self.raise_notice("Read-only mode: chat not created".to_owned(), None, cx);
            return;
        }
        let Some(engine) = engine else {
            self.raise_notice("No chat with this person yet".to_owned(), None, cx);
            return;
        };
        let user_id = user_id.to_owned();
        let receiver = crate::runtime::spawn(async move {
            engine
                .create_one_on_one(&user_id)
                .await
                .map_err(|error| short_error(&error))
        });
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let outcome = receiver
                .await
                .unwrap_or_else(|_| Err("cancelled".to_owned()));
            this.update(cx, |state, cx| match outcome {
                Ok(chat_id) => {
                    state.reload_sidebar(&key, cx);
                    then(state, &chat_id, cx);
                }
                Err(reason) => {
                    state.raise_notice(format!("Chat could not be opened: {reason}"), None, cx)
                }
            })
            .ok();
        })
        .detach();
    }
}
