use std::collections::HashMap;

use app_ui_kit::layout::ISLAND_GAP;
use gpui_kit::component::v_flex;
use gpui_kit::*;

use super::conversation::ConversationView;
use super::shell::AppShell;
use crate::app_state::{AppEvent, AppState, Selection, selection_title};
use crate::scope::ScopeKey;
use crate::theme;

pub const POP_OUT_CHAT_LABEL: &str = "Pop out chat";
pub const POP_IN_TOOLTIP: &str = "Pop in back to the main window";
const CHAT_WINDOW_SIZE: (f32, f32) = (760., 820.);
const CHAT_WINDOW_MIN_SIZE: (f32, f32) = (420., 480.);

#[derive(Default)]
struct ChatPopOuts {
    windows: HashMap<Selection, AnyWindowHandle>,
    opening: Vec<Selection>,
}

impl Global for ChatPopOuts {}

pub struct ChatPopOutView {
    conversation: Entity<ConversationView>,
    _subscription: Subscription,
}

impl ChatPopOutView {
    fn new(
        app: Entity<AppState>,
        selection: Selection,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let closing = selection.clone();
        window.on_window_should_close(cx, move |_, cx| {
            forget(&closing, cx);
            true
        });
        let gone = selection.clone();
        let subscription =
            cx.subscribe_in(&app, window, move |_, app, _: &AppEvent, window, cx| {
                if app.read(cx).scope(&gone.scope).is_none() {
                    forget(&gone, cx);
                    window.remove_window();
                }
            });
        let conversation = cx.new(|cx| ConversationView::popped_out(app, selection, window, cx));
        ChatPopOutView {
            conversation,
            _subscription: subscription,
        }
    }
}

impl Render for ChatPopOutView {
    fn render(&mut self, _window: &mut Window, _cx: &mut Context<Self>) -> impl IntoElement {
        v_flex()
            .id("chat-pop-out")
            .size_full()
            .p(px(ISLAND_GAP))
            .bg(theme::background())
            .child(self.conversation.clone())
    }
}

fn forget(selection: &Selection, cx: &mut App) {
    if cx.has_global::<ChatPopOuts>() {
        cx.global_mut::<ChatPopOuts>().windows.remove(selection);
    }
}

pub fn pop_out_chat(app: &Entity<AppState>, scope: &ScopeKey, chat_id: &str, cx: &mut App) {
    let selection = Selection::chat(scope.clone(), chat_id);
    let pop_outs = cx.default_global::<ChatPopOuts>();
    if pop_outs.opening.contains(&selection) {
        return;
    }
    if let Some(handle) = pop_outs.windows.get(&selection).copied() {
        if handle
            .update(cx, |_, window, _| window.activate_window())
            .is_ok()
        {
            return;
        }
        cx.global_mut::<ChatPopOuts>().windows.remove(&selection);
    }
    cx.global_mut::<ChatPopOuts>()
        .opening
        .push(selection.clone());
    let Some(owner) = app.read(cx).scope(scope) else {
        cx.global_mut::<ChatPopOuts>()
            .opening
            .retain(|opening| opening != &selection);
        return;
    };
    let title = selection_title(&owner.sidebar, &selection);
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
            None,
            size(px(CHAT_WINDOW_SIZE.0), px(CHAT_WINDOW_SIZE.1)),
            cx,
        ))),
        window_min_size: Some(size(px(CHAT_WINDOW_MIN_SIZE.0), px(CHAT_WINDOW_MIN_SIZE.1))),
        titlebar: Some(TitlebarOptions {
            title: Some(title.into()),
            ..Default::default()
        }),
        ..Default::default()
    };
    let app = app.clone();
    // open_window draws right away, and the conversation view reads the app entity while rendering.
    cx.defer(move |cx| {
        let window_selection = selection.clone();
        let opened = gpui_kit::open_window(options, cx, move |window, cx| {
            cx.new(|cx| ChatPopOutView::new(app, window_selection, window, cx))
        });
        let pop_outs = cx.global_mut::<ChatPopOuts>();
        pop_outs.opening.retain(|opening| opening != &selection);
        if let Ok((handle, _)) = opened {
            pop_outs.windows.insert(selection, handle);
        }
    });
}

pub fn return_to_main_window(
    app: &Entity<AppState>,
    selection: &Selection,
    window: &mut Window,
    cx: &mut App,
) {
    forget(selection, cx);
    let selection = selection.clone();
    app.update(cx, |state, cx| state.select(selection, cx));
    let main_window = cx
        .windows()
        .into_iter()
        .find(|handle| handle.downcast::<AppShell>().is_some());
    if let Some(main_window) = main_window {
        main_window
            .update(cx, |_, window, _| window.activate_window())
            .ok();
    }
    window.remove_window();
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use app_base::accounts::Account;
    use gpui_kit::{AppContext as _, TestAppContext};
    use store::Store;

    use super::{ChatPopOuts, pop_out_chat};
    use crate::app_state::{AppState, Mode};
    use crate::scope::{AccountId, Scope, ScopeKey};

    #[gpui_kit::test]
    fn the_pop_out_chats_of_a_removed_account_close(cx: &mut TestAppContext) {
        cx.update(gpui_kit::init);
        let second = ScopeKey::home(AccountId(2));
        let app = cx.update(|cx| {
            cx.new(|_| {
                let mut state = AppState::new(
                    Scope::open(
                        ScopeKey::home(AccountId::PRIMARY),
                        Arc::new(Store::open_in_memory().unwrap()),
                        Mode::default(),
                    ),
                    Arc::new(Store::open_in_memory().unwrap()),
                    Mode::default(),
                );
                state.accounts.list.push(Account::new(AccountId(2), 9223));
                state.scopes.push(Scope::open(
                    second.clone(),
                    Arc::new(Store::open_in_memory().unwrap()),
                    Mode::default(),
                ));
                state
            })
        });
        cx.update(|cx| {
            pop_out_chat(&app, &ScopeKey::home(AccountId::PRIMARY), "19:mine", cx);
            pop_out_chat(&app, &second, "19:theirs", cx);
        });
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 2);
        cx.update(|cx| app.update(cx, |state, cx| state.remove_account(AccountId(2), cx)));
        cx.run_until_parked();
        assert_eq!(cx.update(|cx| cx.windows().len()), 1);
        cx.update(|cx| {
            let open = &cx.global::<ChatPopOuts>().windows;
            assert_eq!(open.len(), 1);
            assert!(
                open.keys()
                    .all(|selection| selection.scope.account.is_primary())
            );
        });
    }
}
