use gpui_kit::assets::IconName;
use gpui_kit::component::{
    button::{Button, ButtonVariants as _},
    h_flex,
    menu::{DropdownMenu as _, PopupMenuItem},
};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::shortcuts::{StartAudioCall, StartVideoCall};
use super::widgets::{icon, menu_icon};
use crate::app_state::{AppState, Selection, Target};
use crate::call::{is_echo_chat, plan_for_chat};
use crate::i18n::tr;
use crate::theme;

const BUTTON_SIZE: f32 = 30.;
const GLYPH_SIZE: f32 = 16.;
const JOIN_HEIGHT: f32 = 30.;
const CHEVRON_WIDTH: f32 = 18.;
const CHEVRON_GLYPH: f32 = 12.;
pub const HEADER_CALL_TAG: &str = "header-call";
pub const HEADER_CALL_OPTIONS_TAG: &str = "header-call-options";
const GROUP_KIND: &str = "group";
const MEETING_KIND: &str = "meeting";

pub fn header_call_controls(
    app: &Entity<AppState>,
    state: &AppState,
    selection: &Selection,
    compact: bool,
) -> Vec<AnyElement> {
    let conversation_id = selection.conversation_id().to_owned();
    let mut controls = Vec::new();
    if !state.calls_available(&selection.scope) {
        return controls;
    }
    let Some(scope) = state.scope(&selection.scope) else {
        return controls;
    };
    let chat = selection
        .chat_id()
        .and_then(|chat_id| scope.sidebar.chats.iter().find(|chat| chat.id == chat_id));
    let running = scope.running_meeting(&conversation_id).is_some();
    let meeting_chat = chat.is_some_and(|chat| chat.kind.eq_ignore_ascii_case(MEETING_KIND));
    if running || meeting_chat {
        let join_app = app.clone();
        let join_id = conversation_id.clone();
        let join_scope = selection.scope.clone();
        let (background, foreground) = if running {
            (theme::green(), theme::white())
        } else {
            (theme::accent(), theme::on_accent())
        };
        controls.push(
            h_flex()
                .id("header-join")
                .h(px(JOIN_HEIGHT))
                .px(px(14.))
                .gap(px(6.))
                .flex_none()
                .items_center()
                .rounded_full()
                .bg(background)
                .text_color(foreground)
                .text_size(px(13.))
                .font_weight(FontWeight::SEMIBOLD)
                .cursor_pointer()
                .hover(|button| button.opacity(0.85))
                .when(running, |button| {
                    button.child(icon(IconName::Phone, 14., foreground))
                })
                .child(tr("common.join"))
                .on_click(move |_, _, cx| {
                    join_app.update(cx, |state, cx| {
                        state.join_chat_meeting(&join_scope, &join_id, cx)
                    });
                })
                .into_any_element(),
        );
    }
    let callable = chat.is_some_and(|chat| {
        is_echo_chat(chat) || plan_for_chat(chat, scope.directory.me.as_ref()).is_some()
    });
    if let Some(chat) = chat.filter(|_| callable) {
        let meet_now = chat.kind == GROUP_KIND && !is_echo_chat(chat);
        controls.push(call_split_button(app, meet_now, compact));
    }
    controls
}

fn start_call(app: &Entity<AppState>, with_video: bool, cx: &mut App) {
    app.update(cx, |state, cx| {
        if let Some(Selection {
            scope,
            target: Target::Chat(chat_id),
        }) = state.selection.clone()
        {
            if with_video {
                state.start_chat_video_call(&scope, &chat_id, cx);
            } else {
                state.start_chat_call(&scope, &chat_id, cx);
            }
        }
    });
}

fn call_split_button(app: &Entity<AppState>, meet_now: bool, compact: bool) -> AnyElement {
    let primary_app = app.clone();
    let menu_app = app.clone();
    let labelled = meet_now && !compact;
    let (icon_name, tooltip_key) = match meet_now {
        true => (IconName::Video, "calls.chrome.meet_now"),
        false => (IconName::Phone, "calls.chrome.audio_call"),
    };
    h_flex()
        .flex_none()
        .items_center()
        .child(
            Button::new(HEADER_CALL_TAG)
                .ghost()
                .h(px(BUTTON_SIZE))
                .map(|button| {
                    if labelled {
                        button.px(px(8.))
                    } else {
                        button.p_0().w(px(BUTTON_SIZE))
                    }
                })
                .tooltip(tr(tooltip_key))
                .debug_selector(|| HEADER_CALL_TAG.into())
                .child(
                    h_flex()
                        .gap(px(6.))
                        .items_center()
                        .child(icon(icon_name, GLYPH_SIZE, theme::text_soft()))
                        .when(labelled, |row| {
                            row.child(
                                div()
                                    .text_size(px(14.))
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .text_color(theme::text())
                                    .child(tr("calls.chrome.meet_now")),
                            )
                        }),
                )
                .on_click(move |_, _, cx| start_call(&primary_app, meet_now, cx)),
        )
        .child(
            Button::new(HEADER_CALL_OPTIONS_TAG)
                .ghost()
                .p_0()
                .w(px(CHEVRON_WIDTH))
                .h(px(BUTTON_SIZE))
                .tooltip(tr("calls.chrome.call_options"))
                .debug_selector(|| HEADER_CALL_OPTIONS_TAG.into())
                .child(icon(
                    IconName::ChevronDown,
                    CHEVRON_GLYPH,
                    theme::text_soft(),
                ))
                .dropdown_menu(move |popup, _, _| {
                    let video = menu_app.clone();
                    let audio = menu_app.clone();
                    let audio_item = PopupMenuItem::new(tr("calls.chrome.audio_call"))
                        .icon(menu_icon(IconName::Phone))
                        .action(Box::new(StartAudioCall))
                        .on_click(move |_, _, cx| start_call(&audio, false, cx));
                    if meet_now {
                        popup.item(audio_item)
                    } else {
                        popup
                            .item(
                                PopupMenuItem::new(tr("calls.chrome.video_call"))
                                    .icon(menu_icon(IconName::Video))
                                    .action(Box::new(StartVideoCall))
                                    .on_click(move |_, _, cx| start_call(&video, true, cx)),
                            )
                            .item(audio_item)
                    }
                }),
        )
        .into_any_element()
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use gpui_kit::{AppContext as _, TestAppContext};
    use store::{ChatRecord, MemberRecord, Store};

    use super::{GROUP_KIND, header_call_controls};
    use crate::app_state::{AppState, Mode, Selection};
    use crate::call::CallLauncher;
    use crate::scope::{AccountId, Scope, ScopeKey};

    const CHAT: &str = "19:team@thread.v2";

    fn scope(key: ScopeKey) -> Scope {
        let store = Arc::new(Store::open_in_memory().unwrap());
        let member = |user_id: &str, name: &str| MemberRecord {
            user_id: Some(user_id.into()),
            display_name: name.into(),
        };
        store
            .upsert_chats(&[ChatRecord {
                id: CHAT.into(),
                kind: GROUP_KIND.into(),
                title: "Team".into(),
                members: vec![member("u-ann", "Ann"), member("u-bo", "Bo")],
                ..Default::default()
            }])
            .unwrap();
        Scope::open(key, store, Mode::default())
    }

    #[gpui_kit::test]
    fn every_account_with_a_launcher_offers_call_buttons(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let primary = ScopeKey::home(AccountId::PRIMARY);
        let guest = ScopeKey::guest(AccountId::PRIMARY, "ab-12");
        let second = ScopeKey::home(AccountId(2));
        let settings = Arc::new(Store::open_in_memory().unwrap());
        let app = cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(scope(primary.clone()), settings, Mode::default());
                state.scopes.push(scope(guest.clone()));
                state.scopes.push(scope(second.clone()));
                state
                    .call_launchers
                    .insert(AccountId::PRIMARY, CallLauncher::stopped());
                state
            })
        });
        let controls = |key: &ScopeKey, cx: &mut TestAppContext| {
            cx.update(|cx| {
                let state = app.read(cx);
                header_call_controls(&app, state, &Selection::chat(key.clone(), CHAT), false).len()
            })
        };
        assert_eq!(controls(&primary, cx), 1);
        assert_eq!(controls(&guest, cx), 1);
        assert_eq!(controls(&second, cx), 0, "no launcher for account 2 yet");
        cx.update(|cx| {
            app.update(cx, |state, _| {
                state
                    .call_launchers
                    .insert(AccountId(2), CallLauncher::stopped());
            })
        });
        assert_eq!(controls(&second, cx), 1);
    }
}
