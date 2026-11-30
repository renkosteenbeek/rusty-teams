use super::sidebar::SidebarTab;
use crate::app_state::Selection;

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct LastViews {
    chat: Option<Selection>,
    channel: Option<Selection>,
}

impl LastViews {
    pub fn remember(&mut self, selection: &Selection) {
        if selection.is_chat() {
            self.chat = Some(selection.clone());
        } else {
            self.channel = Some(selection.clone());
        }
    }

    /// `first_chat` and `first_channel` are the top rows of the lists the window shows.
    pub fn restore(
        &self,
        tab: SidebarTab,
        current: Option<&Selection>,
        first_chat: Option<Selection>,
        first_channel: Option<Selection>,
    ) -> Option<Selection> {
        match (tab, current) {
            (SidebarTab::Chats, Some(current)) if current.is_chat() => None,
            (SidebarTab::Channels, Some(current)) if current.is_channel() => None,
            (SidebarTab::Chats, _) => self.chat.clone().or(first_chat),
            (SidebarTab::Channels, _) => self.channel.clone().or(first_channel),
            _ => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::scope::{AccountId, ScopeKey};

    fn home() -> ScopeKey {
        ScopeKey::home(AccountId::PRIMARY)
    }

    #[test]
    fn each_app_gets_back_its_own_conversation() {
        let mut last = LastViews::default();
        let chat = Selection::chat(home(), "19:chat");
        let channel = Selection::channel(home(), "19:channel");
        last.remember(&chat);
        last.remember(&channel);
        assert_eq!(
            last.restore(
                SidebarTab::Chats,
                Some(&channel),
                Some(Selection::chat(home(), "19:first")),
                None
            ),
            Some(chat.clone())
        );
        assert_eq!(
            last.restore(
                SidebarTab::Channels,
                Some(&chat),
                None,
                Some(Selection::channel(home(), "19:general"))
            ),
            Some(channel.clone())
        );
        assert_eq!(
            last.restore(SidebarTab::Chats, Some(&chat), None, None),
            None
        );
        assert_eq!(
            last.restore(SidebarTab::Calendar, Some(&channel), None, None),
            None
        );
    }

    #[test]
    fn each_app_falls_back_to_its_first_conversation() {
        let last = LastViews::default();
        let channel = Selection::channel(home(), "19:channel");
        assert_eq!(
            last.restore(
                SidebarTab::Chats,
                Some(&channel),
                Some(Selection::chat(home(), "19:first")),
                None
            ),
            Some(Selection::chat(home(), "19:first"))
        );
        let chat = Selection::chat(home(), "19:chat");
        assert_eq!(
            last.restore(
                SidebarTab::Channels,
                Some(&chat),
                None,
                Some(Selection::channel(home(), "19:general"))
            ),
            Some(Selection::channel(home(), "19:general"))
        );
        assert_eq!(
            last.restore(SidebarTab::Channels, Some(&chat), None, None),
            None
        );
    }

    #[test]
    fn a_remembered_conversation_keeps_its_scope() {
        let mut last = LastViews::default();
        let guest = ScopeKey::guest(AccountId::PRIMARY, "tenant");
        let chat = Selection::chat(guest.clone(), "19:chat");
        last.remember(&chat);
        let restored = last.restore(
            SidebarTab::Chats,
            None,
            Some(Selection::chat(home(), "19:first")),
            None,
        );
        assert_eq!(restored.map(|selection| selection.scope), Some(guest));
    }
}
