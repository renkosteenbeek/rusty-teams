use calling::AcceptMode;
use gpui_kit::assets::IconName;
use gpui_kit::component::{h_flex, v_flex};
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;

use super::center::NotificationCenter;
use super::layout::{AVATAR_GAP, TOAST_PADDING};
use super::platform;
use crate::app_state::AppState;
use crate::call::{RingEntry, RingKey};
use crate::scope::ScopeKey;
use crate::theme;
use crate::views::avatar::person_avatar;
use crate::views::call_view::pulsing;
use crate::views::widgets::icon;

pub const RING_AVATAR: f32 = 56.;
const RING_WIDTH: f32 = 3.;
const RING_GAP: f32 = 3.;
const TOAST_RADIUS: f32 = 10.;
const BUTTON_HEIGHT: f32 = 32.;
pub const ENDS_CURRENT_CALL: &str = "Accept ends current call";

pub(super) fn toast_radius(window: &Window) -> Pixels {
    px(card_radius(platform::window_transparency_available(window)))
}

fn card_radius(window_transparent: bool) -> f32 {
    if window_transparent { TOAST_RADIUS } else { 0. }
}

pub struct RingView {
    app: Entity<AppState>,
    center: Entity<NotificationCenter>,
    key: RingKey,
    _subscription: Subscription,
}

impl RingView {
    pub fn new(center: Entity<NotificationCenter>, key: RingKey, cx: &mut Context<Self>) -> Self {
        let app = center.read(cx).app().clone();
        let subscription = cx.observe(&app, |_, _, cx| cx.notify());
        RingView {
            app,
            center,
            key,
            _subscription: subscription,
        }
    }
}

pub(super) fn answer_button(
    id: &'static str,
    label: &str,
    glyph: IconName,
    fill: Hsla,
    ink: Hsla,
) -> Stateful<gpui_kit::Div> {
    h_flex()
        .id(id)
        .h(px(BUTTON_HEIGHT))
        .px(px(10.))
        .gap(px(5.))
        .flex_none()
        .items_center()
        .justify_center()
        .rounded_full()
        .bg(fill)
        .text_color(ink)
        .text_size(px(13.))
        .font_weight(FontWeight::SEMIBOLD)
        .cursor_pointer()
        .hover(|button| button.opacity(0.85))
        .child(icon(glyph, 16., ink))
        .child(label.to_owned())
}

fn caller_avatar(state: &AppState, entry: &RingEntry) -> AnyElement {
    let directory = &state
        .scope(&ScopeKey::home(entry.account))
        .unwrap_or_else(|| state.shown())
        .directory;
    let avatar = person_avatar(
        directory,
        entry.caller_user_id().as_deref(),
        entry.caller_name(),
        RING_AVATAR,
    );
    let ringed = div()
        .p(px(RING_GAP))
        .rounded_full()
        .border(px(RING_WIDTH))
        .border_color(theme::green())
        .child(avatar);
    pulsing(ringed, "ring-avatar-pulse")
}

impl Render for RingView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let state = self.app.read(cx);
        let Some(entry) = state.rings.get(self.key).cloned() else {
            return div().size_full().bg(theme::popup()).into_any_element();
        };
        window.set_window_title(&format!("{}: {}", entry.caller_name(), entry.subtitle()));
        let ends_current = state.call.is_some();
        let org = state.ring_org(entry.account);
        let avatar = caller_avatar(state, &entry);
        let key = self.key;
        let decline_center = self.center.clone();
        let accept_center = self.center.clone();
        let decline = answer_button(
            "ring-decline",
            "Decline",
            IconName::PhoneOff,
            theme::red(),
            theme::white(),
        )
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            decline_center.update(cx, |center, cx| center.decline_ring(key, cx));
        });
        let accept = answer_button(
            "ring-accept",
            entry.accept_label(),
            IconName::Phone,
            theme::green(),
            theme::white(),
        )
        .on_click(move |_, _, cx| {
            cx.stop_propagation();
            accept_center.update(cx, |center, cx| {
                center.accept_ring(key, AcceptMode::Audio, cx)
            });
        });
        let video_center = self.center.clone();
        let accept_video = entry.ring.video.then(|| {
            answer_button(
                "ring-accept-video",
                "Video",
                IconName::Video,
                theme::green(),
                theme::white(),
            )
            .on_click(move |_, _, cx| {
                cx.stop_propagation();
                video_center.update(cx, |center, cx| {
                    center.accept_ring(key, AcceptMode::Video, cx)
                });
            })
        });
        div()
            .id(SharedString::from(format!("ring-{key}")))
            .size_full()
            .rounded(toast_radius(window))
            .bg(theme::popup())
            .overflow_hidden()
            .child(
                div().size_full().p(px(TOAST_PADDING)).child(
                    h_flex()
                        .size_full()
                        .gap(px(AVATAR_GAP))
                        .items_start()
                        .child(avatar)
                        .child(
                            v_flex()
                                .flex_1()
                                .min_w_0()
                                .gap(px(2.))
                                .child(
                                    div()
                                        .truncate()
                                        .text_size(px(15.))
                                        .font_weight(FontWeight::SEMIBOLD)
                                        .text_color(theme::text())
                                        .child(entry.caller_name().to_owned()),
                                )
                                .child(
                                    div()
                                        .text_size(px(12.5))
                                        .text_color(theme::text_muted())
                                        .child(entry.subtitle()),
                                )
                                .children(org.map(|org| {
                                    div()
                                        .truncate()
                                        .text_size(px(12.))
                                        .text_color(theme::text_muted())
                                        .child(org)
                                }))
                                .when(ends_current, |column| {
                                    column.child(
                                        div()
                                            .text_size(px(12.))
                                            .text_color(theme::amber())
                                            .child(ENDS_CURRENT_CALL),
                                    )
                                })
                                .child(
                                    h_flex()
                                        .mt(px(8.))
                                        .gap(px(6.))
                                        .child(decline)
                                        .child(accept)
                                        .children(accept_video),
                                ),
                        ),
                ),
            )
            .into_any_element()
    }
}

#[cfg(test)]
mod tests {
    use super::{TOAST_RADIUS, card_radius};

    #[test]
    fn toast_cards_turn_square_without_window_transparency() {
        assert_eq!(card_radius(true), TOAST_RADIUS);
        assert_eq!(card_radius(false), 0.);
    }
}
