use gpui_kit::assets::IconName;
use gpui_kit::component::{
    h_flex,
    input::{Input, InputEvent, InputState},
    v_flex,
};
use std::collections::{HashMap, HashSet};
use std::ops::Range;
use std::time::Duration;

use chrono::Local;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use store::SearchHit;
use teams_core::substrate_search::{SearchSession, Suggestions};
use teams_core::{HIGHLIGHT_END, HIGHLIGHT_START};

use super::avatar::{person_avatar, spec_avatar, team_avatar};
use super::switcher_server::{
    PersonResult, merge_messages, people_results, server_message_results,
};
use super::widgets::icon;
use crate::app_state::{AppState, Selection, Target, chat_title};
use crate::data::{Directory, is_one_on_one};
use crate::format;
use crate::fuzzy;
use crate::runtime;
use crate::scope::{Scope, ScopeKey};
use crate::sidebar_model::{AvatarSpec, avatar_for};
use crate::theme::{self, ElevatedSurface as _};

const MAX_RESULTS: usize = 9;
const MAX_RESULTS_WITH_MESSAGES: usize = 5;
const MAX_MESSAGE_RESULTS: usize = 5;
const MIN_MESSAGE_QUERY_CHARS: usize = 2;
const MAX_PEOPLE_RESULTS: usize = 4;
const MIN_SERVER_QUERY_CHARS: usize = 2;
const SERVER_DEBOUNCE: Duration = Duration::from_millis(200);
const MESSAGE_GROUP: &str = "Messages";
const PEOPLE_GROUP: &str = "People";
const CARD_WIDTH: f32 = 520.;
const CARD_TOP: f32 = 6.;

pub enum SwitcherEvent {
    Pick(Selection),
    PickMessage {
        selection: Selection,
        message_id: String,
    },
    PickPerson {
        scope: ScopeKey,
        user_id: String,
    },
    Close,
}

/// The title and selection of every conversation the switcher lists, by scope and id.
pub type Conversations = HashMap<(ScopeKey, String), (String, Selection)>;

#[derive(Clone)]
pub struct MessageResult {
    pub selection: Selection,
    pub message_id: String,
    pub author: String,
    pub conversation: String,
    pub date: String,
    pub snippet: String,
    pub matches: Vec<Range<usize>>,
}

pub fn parse_snippet(snippet: &str) -> (String, Vec<Range<usize>>) {
    let mut text = String::with_capacity(snippet.len());
    let mut matches = Vec::new();
    let mut start: Option<usize> = None;
    for character in snippet.chars() {
        match character {
            HIGHLIGHT_START => start = Some(text.len()),
            HIGHLIGHT_END => {
                if let Some(begin) = start.take().filter(|begin| *begin < text.len()) {
                    matches.push(begin..text.len());
                }
            }
            '\n' | '\r' => text.push(' '),
            other => text.push(other),
        }
    }
    (text, matches)
}

pub fn message_results(
    hits: Vec<(ScopeKey, SearchHit)>,
    conversations: &Conversations,
    today: chrono::NaiveDate,
    offset: app_base::format::Zone,
) -> Vec<MessageResult> {
    hits.into_iter()
        .filter_map(|(scope, hit)| {
            let (conversation, selection) = conversations
                .get(&(scope, hit.conversation_id.clone()))?
                .clone();
            let (snippet, matches) = parse_snippet(&hit.snippet);
            Some(MessageResult {
                selection,
                message_id: hit.message_id,
                author: hit.sender_name.unwrap_or_else(|| "Unknown".to_owned()),
                conversation,
                date: format::list_time_label(hit.created_at, today, offset),
                snippet,
                matches,
            })
        })
        .collect()
}

#[derive(Clone)]
pub enum CandidateAvatar {
    Chat(AvatarSpec),
    Team { name: String, key: String },
}

#[derive(Clone)]
pub struct Candidate {
    pub title: String,
    pub subtitle: String,
    pub avatar: CandidateAvatar,
    pub selection: Selection,
}

impl Candidate {
    fn group(&self) -> &'static str {
        match self.selection {
            Selection {
                target: Target::Chat(_),
                ..
            } => "Chats",
            Selection {
                target: Target::Channel(_),
                ..
            } => "Channels",
        }
    }
}

pub struct Switcher {
    app: Entity<AppState>,
    input: Entity<InputState>,
    candidates: Vec<(String, Candidate)>,
    conversations: Conversations,
    results: Vec<Candidate>,
    people: Vec<PersonResult>,
    local_messages: Vec<MessageResult>,
    server_messages: Vec<MessageResult>,
    messages: Vec<MessageResult>,
    search_session: SearchSession,
    generation: u64,
    rows_scroll: ScrollHandle,
    highlighted: usize,
    _subscription: Subscription,
}

impl EventEmitter<SwitcherEvent> for Switcher {}

/// The chats and channels of the scopes in view; the All accounts view names each one's org.
pub fn candidates_in_view(state: &AppState) -> Vec<(String, Candidate)> {
    let all = state.view.is_all();
    state
        .scopes_in_view()
        .flat_map(|scope| {
            let org = all.then(|| state.org_label(&scope.key));
            candidates_of(scope, org.as_deref())
        })
        .collect()
}

/// The chats and channels of `scope`; `org` follows each subtitle.
pub fn candidates_of(scope: &Scope, org: Option<&str>) -> Vec<(String, Candidate)> {
    let me = scope.directory.me.as_ref();
    let with_org = |subtitle: String| match org {
        Some(org) => format!("{subtitle} · {org}"),
        None => subtitle,
    };
    let chats = scope.sidebar.chats.iter().map(|chat| {
        let title = chat_title(chat);
        (
            title.clone(),
            Candidate {
                title,
                subtitle: with_org(if is_one_on_one(chat) {
                    "Chat".to_owned()
                } else {
                    format!("Group chat, {} participants", chat.members.len())
                }),
                avatar: CandidateAvatar::Chat(avatar_for(chat, me)),
                selection: Selection::chat(scope.key.clone(), chat.id.clone()),
            },
        )
    });
    let channels = scope.sidebar.teams.iter().flat_map(|team| {
        team.channels.iter().map(|channel| {
            (
                format!("{} / {}", team.team.name, channel.name),
                Candidate {
                    title: channel.name.clone(),
                    subtitle: with_org(team.team.name.clone()),
                    avatar: CandidateAvatar::Team {
                        name: team.team.name.clone(),
                        key: team.team.id.clone(),
                    },
                    selection: Selection::channel(scope.key.clone(), channel.id.clone()),
                },
            )
        })
    });
    chats.chain(channels).collect()
}

pub fn candidate_avatar(
    directory: &Directory,
    avatar: &CandidateAvatar,
    size: f32,
    ring: Hsla,
) -> AnyElement {
    match avatar {
        CandidateAvatar::Chat(spec) => spec_avatar(directory, spec, size, ring),
        CandidateAvatar::Team { name, key } => {
            let photo = directory.avatar(&teams_core::team_avatar_key(key));
            team_avatar(photo, name, key, size, size / 4.)
        }
    }
}

pub fn clamp_highlight(current: usize, delta: isize, length: usize) -> usize {
    if length == 0 {
        return 0;
    }
    (current as isize + delta).clamp(0, length as isize - 1) as usize
}

impl Switcher {
    pub fn new(
        app: Entity<AppState>,
        candidates: Vec<(String, Candidate)>,
        initial_query: &str,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let input = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Jump to a chat, channel, person or message")
        });
        if !initial_query.is_empty() {
            let query = initial_query.to_owned();
            input.update(cx, |input, cx| input.set_value(query, window, cx));
        }
        let subscription = cx.subscribe_in(&input, window, Self::on_input_event);
        input.update(cx, |input, cx| input.focus(window, cx));
        let conversations = candidates
            .iter()
            .map(|(title, candidate)| {
                (
                    (
                        candidate.selection.scope.clone(),
                        candidate.selection.conversation_id().to_owned(),
                    ),
                    (title.clone(), candidate.selection.clone()),
                )
            })
            .collect();
        let mut switcher = Switcher {
            app,
            input,
            candidates,
            conversations,
            results: Vec::new(),
            people: Vec::new(),
            local_messages: Vec::new(),
            server_messages: Vec::new(),
            messages: Vec::new(),
            search_session: SearchSession::new(),
            generation: 0,
            rows_scroll: ScrollHandle::new(),
            highlighted: 0,
            _subscription: subscription,
        };
        switcher.refresh(initial_query, cx);
        switcher
    }

    fn refresh(&mut self, query: &str, cx: &mut Context<Self>) {
        let wants_messages = query.trim().chars().count() >= MIN_MESSAGE_QUERY_CHARS;
        let limit = if wants_messages {
            MAX_RESULTS_WITH_MESSAGES
        } else {
            MAX_RESULTS
        };
        self.results = fuzzy::rank(query, &self.candidates, limit);
        self.results
            .sort_by_key(|candidate| candidate.group() != "Chats");
        self.local_messages.clear();
        self.server_messages.clear();
        self.messages.clear();
        self.people.clear();
        self.highlighted = 0;
        self.generation += 1;
        if wants_messages {
            self.schedule_local_search(query.to_owned(), cx);
        }
        if query.trim().chars().count() >= MIN_SERVER_QUERY_CHARS {
            self.schedule_server_search(query.trim().to_owned(), cx);
        }
    }

    fn schedule_local_search(&mut self, query: String, cx: &mut Context<Self>) {
        let stores: Vec<(ScopeKey, std::sync::Arc<store::Store>)> = self
            .app
            .read(cx)
            .scopes_in_view()
            .map(|scope| (scope.key.clone(), scope.store.clone()))
            .collect();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let hits = cx
                .background_spawn(async move {
                    let mut hits: Vec<(ScopeKey, SearchHit)> = stores
                        .into_iter()
                        .flat_map(|(key, store)| {
                            store
                                .search_messages(&query, None, MAX_MESSAGE_RESULTS)
                                .unwrap_or_default()
                                .into_iter()
                                .map(move |hit| (key.clone(), hit))
                        })
                        .collect();
                    hits.sort_by(|left, right| right.1.created_at.cmp(&left.1.created_at));
                    hits.truncate(MAX_MESSAGE_RESULTS);
                    hits
                })
                .await;
            this.update(cx, |switcher, cx| {
                switcher.apply_local(generation, hits, cx)
            })
            .ok();
        })
        .detach();
    }

    fn apply_local(
        &mut self,
        generation: u64,
        hits: Vec<(ScopeKey, SearchHit)>,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        self.local_messages = message_results(
            hits,
            &self.conversations,
            Local::now().date_naive(),
            app_base::format::Zone::Local,
        );
        self.messages = merge_messages(
            &self.local_messages,
            self.server_messages.clone(),
            MAX_MESSAGE_RESULTS,
        );
        cx.notify();
    }

    /// Asks the search service of every scope in view; each answer adds its people and messages.
    fn schedule_server_search(&mut self, query: String, cx: &mut Context<Self>) {
        let engines: Vec<(ScopeKey, std::sync::Arc<crate::backend::Engine>)> = self
            .app
            .read(cx)
            .scopes_in_view()
            .filter_map(|scope| Some((scope.key.clone(), scope.engine.clone()?)))
            .collect();
        for (key, engine) in engines {
            let generation = self.generation;
            let search_session = self.search_session.clone();
            let query = query.clone();
            cx.spawn(async move |this, cx| {
                cx.background_executor().timer(SERVER_DEBOUNCE).await;
                let still_current = this
                    .update(cx, |switcher, _| switcher.generation == generation)
                    .unwrap_or(false);
                if !still_current {
                    return;
                }
                let receiver = runtime::spawn(async move {
                    engine.server_suggestions(&search_session, &query).await
                });
                let suggestions = match receiver.await {
                    Ok(Ok(suggestions)) => suggestions,
                    _ => return,
                };
                this.update(cx, |switcher, cx| {
                    switcher.apply_server(generation, &key, suggestions, cx)
                })
                .ok();
            })
            .detach();
        }
    }

    fn apply_server(
        &mut self,
        generation: u64,
        key: &ScopeKey,
        suggestions: Suggestions,
        cx: &mut Context<Self>,
    ) {
        if generation != self.generation {
            return;
        }
        let held_message = self
            .highlighted
            .checked_sub(self.results.len() + self.people.len())
            .and_then(|index| self.messages.get(index))
            .map(|message| message.message_id.clone());
        let shown_titles: HashSet<String> = self
            .results
            .iter()
            .map(|candidate| candidate.title.clone())
            .collect();
        let (my_user_id, org) = {
            let state = self.app.read(cx);
            (
                state
                    .scope(key)
                    .and_then(|scope| scope.directory.me.as_ref())
                    .map(|me| me.user_id.clone()),
                state.view.is_all().then(|| state.org_label(key)),
            )
        };
        let room = MAX_PEOPLE_RESULTS.saturating_sub(self.people.len());
        let people = people_results(
            key,
            org.as_deref(),
            &suggestions.people,
            &shown_titles,
            my_user_id.as_deref(),
            room,
        );
        self.people.extend(people);
        let now = Local::now();
        self.server_messages.extend(server_message_results(
            key,
            &suggestions.messages,
            &self.conversations,
            now.date_naive(),
            app_base::format::Zone::Local,
        ));
        self.messages = merge_messages(
            &self.local_messages,
            self.server_messages.clone(),
            MAX_MESSAGE_RESULTS,
        );
        let held_position = held_message.and_then(|message_id| {
            self.messages
                .iter()
                .position(|message| message.message_id == message_id)
        });
        self.highlighted = match held_position {
            Some(position) => self.results.len() + self.people.len() + position,
            None => self.highlighted.min(self.result_count().saturating_sub(1)),
        };
        cx.notify();
    }

    fn result_count(&self) -> usize {
        self.results.len() + self.people.len() + self.messages.len()
    }

    fn on_input_event(
        &mut self,
        input: &Entity<InputState>,
        event: &InputEvent,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                let query = input.read(cx).value().to_string();
                self.refresh(&query, cx);
                cx.notify();
            }
            InputEvent::PressEnter { .. } => self.pick(cx),
            _ => {}
        }
    }

    fn pick(&mut self, cx: &mut Context<Self>) {
        let person_index = self.highlighted.checked_sub(self.results.len());
        let message_index = person_index.and_then(|index| index.checked_sub(self.people.len()));
        if let Some(candidate) = self.results.get(self.highlighted) {
            cx.emit(SwitcherEvent::Pick(candidate.selection.clone()));
        } else if let Some(person) = person_index.and_then(|index| self.people.get(index)) {
            cx.emit(SwitcherEvent::PickPerson {
                scope: person.scope.clone(),
                user_id: person.user_id.clone(),
            });
        } else if let Some(message) = message_index.and_then(|index| self.messages.get(index)) {
            cx.emit(SwitcherEvent::PickMessage {
                selection: message.selection.clone(),
                message_id: message.message_id.clone(),
            });
        } else {
            cx.emit(SwitcherEvent::Close);
        }
    }

    fn on_key_down(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        match event.keystroke.key.as_str() {
            "down" => self.highlighted = clamp_highlight(self.highlighted, 1, self.result_count()),
            "up" => self.highlighted = clamp_highlight(self.highlighted, -1, self.result_count()),
            "escape" => cx.emit(SwitcherEvent::Close),
            _ => return,
        }
        self.rows_scroll.scroll_to_item(row_position(
            &self.results,
            self.people.len(),
            self.highlighted,
        ));
        cx.notify();
    }
}

fn row_position(results: &[Candidate], people: usize, highlighted: usize) -> usize {
    let groups = |candidates: &[Candidate]| {
        candidates
            .iter()
            .enumerate()
            .filter(|(index, candidate)| {
                *index == 0 || candidates[index - 1].group() != candidate.group()
            })
            .count()
    };
    if highlighted < results.len() {
        return groups(&results[..=highlighted]) + highlighted;
    }
    let before_people = groups(results) + results.len();
    let person = highlighted - results.len();
    if person < people {
        return before_people + 1 + person;
    }
    let before_messages = before_people + if people > 0 { 1 + people } else { 0 };
    before_messages + 1 + (person - people)
}

fn group_header(label: &'static str) -> AnyElement {
    div()
        .px(px(12.))
        .pt(px(8.))
        .pb(px(4.))
        .text_size(px(11.))
        .font_weight(FontWeight::SEMIBOLD)
        .text_color(theme::text_muted())
        .child(label)
        .into_any_element()
}

impl Render for Switcher {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let highlighted = self.highlighted;
        let state = self.app.read(cx);
        let directory_of =
            |key: &ScopeKey| &state.scope(key).unwrap_or_else(|| state.shown()).directory;
        let mut rows: Vec<AnyElement> = Vec::new();
        let mut last_group = "";
        for (index, candidate) in self.results.iter().enumerate() {
            if candidate.group() != last_group {
                last_group = candidate.group();
                rows.push(group_header(last_group));
            }
            let selection = candidate.selection.clone();
            let avatar = candidate_avatar(
                directory_of(&candidate.selection.scope),
                &candidate.avatar,
                28.,
                theme::popup(),
            );
            let kind_icon = match candidate.selection {
                Selection {
                    target: Target::Chat(_),
                    ..
                } => IconName::MessageCircle,
                Selection {
                    target: Target::Channel(_),
                    ..
                } => IconName::Hash,
            };
            rows.push(
                h_flex()
                    .id(ElementId::Name(format!("switch-{index}").into()))
                    .mx(px(6.))
                    .px(px(6.))
                    .h(px(44.))
                    .gap(px(10.))
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(index == highlighted, |row| row.bg(theme::popup_hover()))
                    .hover(|row| row.bg(theme::popup_hover()))
                    .child(avatar)
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .text_color(theme::text())
                                    .child(candidate.title.clone()),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.))
                                    .text_color(theme::text_muted())
                                    .child(candidate.subtitle.clone()),
                            ),
                    )
                    .child(icon(kind_icon, 14., theme::text_muted()))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(SwitcherEvent::Pick(selection.clone()));
                    }))
                    .into_any_element(),
            );
        }
        if !self.people.is_empty() {
            rows.push(group_header(PEOPLE_GROUP));
        }
        for (offset, person) in self.people.iter().enumerate() {
            let index = self.results.len() + offset;
            let (person_scope, user_id) = (person.scope.clone(), person.user_id.clone());
            rows.push(
                h_flex()
                    .id(ElementId::Name(format!("switch-person-{index}").into()))
                    .mx(px(6.))
                    .px(px(6.))
                    .h(px(44.))
                    .gap(px(10.))
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(index == highlighted, |row| row.bg(theme::popup_hover()))
                    .hover(|row| row.bg(theme::popup_hover()))
                    .child(person_avatar(
                        directory_of(&person.scope),
                        Some(&person.user_id),
                        &person.name,
                        28.,
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(14.))
                                    .text_color(theme::text())
                                    .child(person.name.clone()),
                            )
                            .when(!person.subtitle.is_empty(), |column| {
                                column.child(
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(theme::text_muted())
                                        .child(person.subtitle.clone()),
                                )
                            }),
                    )
                    .child(icon(IconName::User, 14., theme::text_muted()))
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(SwitcherEvent::PickPerson {
                            scope: person_scope.clone(),
                            user_id: user_id.clone(),
                        });
                    }))
                    .into_any_element(),
            );
        }
        if !self.messages.is_empty() {
            rows.push(group_header(MESSAGE_GROUP));
        }
        for (offset, message) in self.messages.iter().enumerate() {
            let index = self.results.len() + self.people.len() + offset;
            let (selection, message_id) = (message.selection.clone(), message.message_id.clone());
            let marks = message
                .matches
                .iter()
                .map(|range| {
                    (
                        range.clone(),
                        HighlightStyle {
                            color: Some(theme::text()),
                            font_weight: Some(FontWeight::BOLD),
                            ..Default::default()
                        },
                    )
                })
                .collect::<Vec<_>>();
            rows.push(
                h_flex()
                    .id(ElementId::Name(format!("switch-message-{index}").into()))
                    .mx(px(6.))
                    .px(px(6.))
                    .h(px(52.))
                    .gap(px(10.))
                    .items_center()
                    .rounded(px(6.))
                    .cursor_pointer()
                    .when(index == highlighted, |row| row.bg(theme::popup_hover()))
                    .hover(|row| row.bg(theme::popup_hover()))
                    .child(person_avatar(
                        directory_of(&message.selection.scope),
                        None,
                        &message.author,
                        28.,
                    ))
                    .child(
                        v_flex()
                            .flex_1()
                            .min_w_0()
                            .gap(px(1.))
                            .child(
                                h_flex()
                                    .gap(px(6.))
                                    .items_baseline()
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(13.))
                                            .font_weight(FontWeight::SEMIBOLD)
                                            .text_color(theme::text())
                                            .child(message.author.clone()),
                                    )
                                    .child(
                                        div()
                                            .min_w_0()
                                            .truncate()
                                            .text_size(px(12.))
                                            .text_color(theme::text_muted())
                                            .child(format!("in {}", message.conversation)),
                                    )
                                    .child(div().flex_1())
                                    .child(
                                        div()
                                            .flex_none()
                                            .text_size(px(11.))
                                            .text_color(theme::text_muted())
                                            .child(message.date.clone()),
                                    ),
                            )
                            .child(
                                div()
                                    .truncate()
                                    .text_size(px(12.5))
                                    .text_color(theme::text_soft())
                                    .child(
                                        StyledText::new(message.snippet.clone())
                                            .with_highlights(marks),
                                    ),
                            ),
                    )
                    .on_click(cx.listener(move |_, _, _, cx| {
                        cx.emit(SwitcherEvent::PickMessage {
                            selection: selection.clone(),
                            message_id: message_id.clone(),
                        });
                    }))
                    .into_any_element(),
            );
        }
        let footer = h_flex()
            .h(px(32.))
            .px(px(12.))
            .gap(px(16.))
            .items_center()
            .text_size(px(11.))
            .text_color(theme::text_muted())
            .child("Enter to open")
            .child("Arrows to select")
            .child("Esc to close");
        div()
            .id("switcher-backdrop")
            .absolute()
            .size_full()
            .top_0()
            .left_0()
            .flex()
            .justify_center()
            .items_start()
            .pt(px(CARD_TOP))
            .on_click(cx.listener(|_, _, _, cx| cx.emit(SwitcherEvent::Close)))
            .child(
                v_flex()
                    .id("switcher-card")
                    .w(px(CARD_WIDTH))
                    .max_h(px(640.))
                    .rounded(px(10.))
                    .flyout_surface()
                    .overflow_hidden()
                    .on_click(|_, _, cx| cx.stop_propagation())
                    .on_key_down(cx.listener(Self::on_key_down))
                    .child(
                        h_flex()
                            .p(px(8.))
                            .pl(px(12.))
                            .gap(px(8.))
                            .items_center()
                            .child(icon(IconName::Search, 14., theme::text_muted()))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Input::new(&self.input).appearance(false).bordered(false),
                                ),
                            ),
                    )
                    .child(
                        v_flex()
                            .id("switcher-rows")
                            .track_scroll(&self.rows_scroll)
                            .w_full()
                            .flex_1()
                            .min_h_0()
                            .overflow_y_scroll()
                            .py_1()
                            .children(rows),
                    )
                    .child(footer),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Candidate, CandidateAvatar, clamp_highlight, parse_snippet, row_position};
    use crate::app_state::Selection;
    use crate::scope::{AccountId, ScopeKey};
    use teams_core::{HIGHLIGHT_END, HIGHLIGHT_START};

    #[test]
    fn snippet_markers_become_ranges() {
        let raw = format!("a {HIGHLIGHT_START}Build{HIGHLIGHT_END} 42\nok");
        let (text, matches) = parse_snippet(&raw);
        assert_eq!(text, "a Build 42 ok");
        assert_eq!(matches, vec![2..7]);
    }

    #[test]
    fn unterminated_or_empty_markers_are_ignored() {
        let raw = format!("{HIGHLIGHT_START}{HIGHLIGHT_END}x{HIGHLIGHT_START}y");
        assert_eq!(parse_snippet(&raw), ("xy".to_owned(), Vec::new()));
    }

    #[test]
    fn highlight_stays_inside_the_list() {
        assert_eq!(clamp_highlight(0, -1, 3), 0);
        assert_eq!(clamp_highlight(2, 1, 3), 2);
        assert_eq!(clamp_highlight(1, 1, 3), 2);
        assert_eq!(clamp_highlight(0, 1, 0), 0);
    }

    fn candidate(selection: Selection) -> Candidate {
        Candidate {
            title: String::new(),
            subtitle: String::new(),
            avatar: CandidateAvatar::Team {
                name: String::new(),
                key: String::new(),
            },
            selection,
        }
    }

    #[gpui_kit::test]
    fn the_all_accounts_view_searches_every_org_and_names_it(cx: &mut gpui_kit::TestAppContext) {
        use std::sync::Arc;

        use chrono::{NaiveDate, TimeZone, Utc};
        use gpui_kit::AppContext as _;
        use store::{ChatRecord, MemberRecord, SearchHit, Store};

        use super::{Conversations, candidates_in_view, message_results};
        use crate::app_state::{AppState, Mode};
        use crate::scope::Scope;

        cx.update(gpui_kit::init);
        let home = ScopeKey::home(AccountId::PRIMARY);
        let second = ScopeKey::home(AccountId(2));
        let scope = |key: &ScopeKey| {
            let mut scope = Scope::open(
                key.clone(),
                Arc::new(Store::open_in_memory().unwrap()),
                Mode::default(),
            );
            scope.sidebar.chats = vec![ChatRecord {
                id: "48:notes".into(),
                kind: "oneOnOne".into(),
                member_summary: "Dana (You)".into(),
                members: vec![MemberRecord {
                    user_id: Some("dana".into()),
                    display_name: "Dana".into(),
                }],
                ..Default::default()
            }];
            scope
        };
        let app = cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(
                    scope(&home),
                    Arc::new(Store::open_in_memory().unwrap()),
                    Mode::default(),
                );
                state.scopes.push(scope(&second));
                state
            })
        });
        let selections = |cx: &mut gpui_kit::TestAppContext| {
            cx.update(|cx| {
                candidates_in_view(app.read(cx))
                    .into_iter()
                    .map(|(_, candidate)| (candidate.selection, candidate.subtitle))
                    .collect::<Vec<_>>()
            })
        };
        assert_eq!(
            selections(cx),
            vec![(Selection::chat(home.clone(), "48:notes"), "Chat".to_owned())]
        );
        cx.update(|cx| app.update(cx, |state, cx| state.show_all(cx)));
        let all = selections(cx);
        assert_eq!(all.len(), 2);
        assert_eq!(all[1].0, Selection::chat(second.clone(), "48:notes"));
        assert!(all[1].1.starts_with("Chat · "), "{}", all[1].1);
        let conversations: Conversations = all
            .iter()
            .map(|(selection, _)| {
                (
                    (
                        selection.scope.clone(),
                        selection.conversation_id().to_owned(),
                    ),
                    ("Notes".to_owned(), selection.clone()),
                )
            })
            .collect();
        let hit = |id: &str| SearchHit {
            conversation_id: "48:notes".into(),
            message_id: id.into(),
            sender_name: None,
            created_at: Utc.with_ymd_and_hms(2026, 11, 8, 9, 0, 0).unwrap(),
            snippet: String::new(),
        };
        let results = message_results(
            vec![(home.clone(), hit("1")), (second.clone(), hit("1"))],
            &conversations,
            NaiveDate::from_ymd_opt(2026, 11, 8).unwrap(),
            chrono::FixedOffset::east_opt(0).unwrap().into(),
        );
        let opened: Vec<ScopeKey> = results
            .iter()
            .map(|result| result.selection.scope.clone())
            .collect();
        assert_eq!(opened, vec![home, second], "each hit opens in its own org");
    }

    #[test]
    fn row_positions_count_the_group_headers() {
        let results = [
            candidate(Selection::chat(ScopeKey::home(AccountId::PRIMARY), "a")),
            candidate(Selection::chat(ScopeKey::home(AccountId::PRIMARY), "b")),
            candidate(Selection::channel(ScopeKey::home(AccountId::PRIMARY), "c")),
        ];
        assert_eq!(row_position(&results, 2, 0), 1);
        assert_eq!(row_position(&results, 2, 2), 4);
        assert_eq!(row_position(&results, 2, 3), 6);
        assert_eq!(row_position(&results, 2, 5), 9);
        assert_eq!(row_position(&results, 0, 3), 6);
    }
}
