use chatsvc::sound_settings::SoundSettings;
use gpui_kit::Context;

use crate::app_state::{AppEvent, AppState};
use crate::runtime;
use crate::scope::ScopeKey;

const ORGID_PREFIX: &str = "8:orgid:";

pub fn user_mri(user_id: &str) -> String {
    if user_id.starts_with("8:") {
        user_id.to_owned()
    } else {
        format!("{ORGID_PREFIX}{user_id}")
    }
}

impl AppState {
    pub fn refresh_sound_settings(&mut self, key: &ScopeKey, cx: &mut Context<Self>) {
        let Some(engine) = self.engine_for(key) else {
            return;
        };
        let read = runtime::spawn(async move { engine.sound_settings().await });
        let key = key.clone();
        cx.spawn(async move |this, cx| {
            let settings = match read.await {
                Ok(Ok(settings)) => settings,
                Ok(Err(error)) => {
                    log::warn!("sound settings not read: {error}");
                    return;
                }
                Err(_) => return,
            };
            this.update(cx, |state, cx| {
                state.apply_account_sounds(&key, settings, cx)
            })
            .ok();
        })
        .detach();
    }

    pub fn save_sound_settings(
        &mut self,
        previous: SoundSettings,
        updated: SoundSettings,
        cx: &mut Context<Self>,
    ) {
        let key = self.shown.clone();
        let Some(engine_or_demo) = self.chat_action_engine(&key, cx) else {
            self.apply_account_sounds(&key, previous, cx);
            return;
        };
        let Some(engine) = engine_or_demo else {
            self.shown_mut().account_sounds = Some(updated);
            return;
        };
        let Some(user_mri) = self
            .shown()
            .directory
            .me
            .as_ref()
            .map(|me| user_mri(&me.user_id))
        else {
            self.apply_account_sounds(&key, previous, cx);
            return;
        };
        self.shown_mut().account_sounds = Some(updated.clone());
        let restore = previous.clone();
        self.run_chat_action(
            "Sound setting",
            async move {
                engine
                    .save_sound_settings(&user_mri, &previous, &updated)
                    .await
            },
            move |state, cx| state.apply_account_sounds(&key, restore, cx),
            |_, _| {},
            cx,
        );
    }

    fn apply_account_sounds(
        &mut self,
        key: &ScopeKey,
        settings: SoundSettings,
        cx: &mut Context<Self>,
    ) {
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        scope.account_sounds = Some(settings);
        cx.emit(AppEvent::SoundSettings);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_ringtone_endpoint_gets_a_skype_mri() {
        assert_eq!(user_mri("f74e540a"), "8:orgid:f74e540a");
        assert_eq!(user_mri("8:orgid:f74e540a"), "8:orgid:f74e540a");
    }
}
