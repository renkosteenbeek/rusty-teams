use std::collections::HashMap;

use app_ui_kit::layout::ISLAND_GAP;
use gpui_kit::component::v_flex;
use gpui_kit::*;

use super::conversation::ConversationView;
use super::shell::AppShell;
use crate::app_state::{AppState, Selection, selection_title};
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
        let conversation = cx.new(|cx| ConversationView::popped_out(app, selection, window, cx));
        ChatPopOutView { conversation }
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
