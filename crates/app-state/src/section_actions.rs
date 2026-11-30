use std::collections::VecDeque;

use gpui_kit::*;
use teams_core::FolderChange;

use crate::app_state::{AppEvent, AppState};
use crate::data::{Directory, PENDING_FOLDER_PREFIX};
use crate::scope::ScopeKey;

pub const READ_ONLY_SECTIONS: &str = "Read-only mode: sections not changed";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueuedFolderChange {
    pub change: FolderChange,
    pub label: &'static str,
    pub created_id: String,
}

#[derive(Debug, Default)]
pub struct SectionChanges {
    queue: VecDeque<QueuedFolderChange>,
    created: u64,
}

impl SectionChanges {
    pub fn push(&mut self, change: FolderChange, label: &'static str) -> QueuedFolderChange {
        self.created += 1;
        let queued = QueuedFolderChange {
            change,
            label,
            created_id: format!("{PENDING_FOLDER_PREFIX}{}", self.created),
        };
        self.queue.push_back(queued.clone());
        queued
    }

    pub fn in_flight(&self) -> Option<&QueuedFolderChange> {
        self.queue.front()
    }

    pub fn finish(&mut self) -> Option<&QueuedFolderChange> {
        self.queue.pop_front();
        self.queue.front()
    }

    pub fn clear(&mut self) {
        self.queue.clear();
    }

    pub fn reapply(&self, directory: &mut Directory) {
        for queued in &self.queue {
            directory.apply_folder_change(&queued.change, &queued.created_id);
        }
    }
}

impl AppState {
    pub fn create_section(&mut self, key: &ScopeKey, name: &str, cx: &mut Context<Self>) {
        let change = FolderChange::Create {
            name: name.to_owned(),
        };
        self.change_sections(key, change, "New section", cx);
    }

    pub fn rename_section(
        &mut self,
        key: &ScopeKey,
        folder_id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let change = FolderChange::Rename {
            folder_id: folder_id.to_owned(),
            name: name.to_owned(),
        };
        self.change_sections(key, change, "Rename section", cx);
    }

    pub fn delete_section(&mut self, key: &ScopeKey, folder_id: &str, cx: &mut Context<Self>) {
        let change = FolderChange::Delete {
            folder_id: folder_id.to_owned(),
        };
        self.change_sections(key, change, "Delete section", cx);
    }

    pub fn move_section(
        &mut self,
        key: &ScopeKey,
        folder_id: &str,
        target_folder_id: &str,
        cx: &mut Context<Self>,
    ) {
        let change = FolderChange::Move {
            folder_id: folder_id.to_owned(),
            target_folder_id: target_folder_id.to_owned(),
        };
        self.change_sections(key, change, "Move section", cx);
    }

    fn change_sections(
        &mut self,
        key: &ScopeKey,
        change: FolderChange,
        label: &'static str,
        cx: &mut Context<Self>,
    ) {
        if self.mode.read_only {
            self.raise_notice(READ_ONLY_SECTIONS.to_owned(), None, cx);
            return;
        }
        let demo = self.mode.demo;
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        if scope.engine.is_none() {
            if demo {
                let demo_id = uuid::Uuid::new_v4().to_string();
                scope.directory.apply_folder_change(&change, &demo_id);
                self.notify_sections(cx);
            }
            return;
        }
        let starts_now = scope.section_changes.in_flight().is_none();
        let queued = scope.section_changes.push(change, label);
        scope
            .directory
            .apply_folder_change(&queued.change, &queued.created_id);
        self.notify_sections(cx);
        if starts_now {
            self.run_next_section_change(key, cx);
        }
    }

    fn run_next_section_change(&mut self, key: &ScopeKey, cx: &mut Context<Self>) {
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        let Some(queued) = scope.section_changes.in_flight().cloned() else {
            return;
        };
        let Some(engine) = scope.engine.clone() else {
            scope.section_changes.clear();
            return;
        };
        let (failed_key, done_key) = (key.clone(), key.clone());
        self.run_chat_action(
            queued.label,
            async move { engine.change_folders(queued.change).await },
            move |state, cx| state.finish_section_change(&failed_key, cx),
            move |state, cx| state.finish_section_change(&done_key, cx),
            cx,
        );
    }

    fn finish_section_change(&mut self, key: &ScopeKey, cx: &mut Context<Self>) {
        let Some(scope) = self.scope_mut(key) else {
            return;
        };
        let has_next = scope.section_changes.finish().is_some();
        scope.reload_directory();
        self.notify_sections(cx);
        if has_next {
            self.run_next_section_change(key, cx);
        }
    }

    fn notify_sections(&mut self, cx: &mut Context<Self>) {
        cx.emit(AppEvent::Sidebar);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::{Directory, FolderChange, SectionChanges};
    use crate::data::{FolderInfo, FolderKind};

    fn create(name: &str) -> FolderChange {
        FolderChange::Create { name: name.into() }
    }

    #[test]
    fn folder_changes_run_one_at_a_time_in_order() {
        let mut changes = SectionChanges::default();
        assert!(changes.in_flight().is_none());
        changes.push(create("a"), "New section");
        changes.push(create("b"), "New section");
        assert_eq!(changes.in_flight().unwrap().change, create("a"));
        assert_eq!(changes.finish().unwrap().change, create("b"));
        assert!(changes.finish().is_none());
        assert!(changes.in_flight().is_none());
    }

    #[test]
    fn same_name_creates_get_distinct_pending_ids() {
        let mut changes = SectionChanges::default();
        changes.push(create("Todo"), "New section");
        changes.push(create("Todo"), "New section");
        let mut directory = Directory::default();
        changes.reapply(&mut directory);
        assert_eq!(directory.folders.len(), 2);
        assert_ne!(directory.folders[0].id, directory.folders[1].id);
    }

    #[test]
    fn pending_create_survives_a_directory_reload() {
        let mut changes = SectionChanges::default();
        changes.push(create("Todo"), "New section");
        let reloaded = || Directory {
            folders: vec![FolderInfo {
                id: "recent".into(),
                name: String::new(),
                kind: FolderKind::Recent,
                expanded: None,
                conversation_ids: Vec::new(),
            }],
            ..Default::default()
        };
        let mut directory = reloaded();
        changes.reapply(&mut directory);
        assert_eq!(directory.folders[0].name, "Todo");
        changes.finish();
        let mut directory = reloaded();
        changes.reapply(&mut directory);
        assert_eq!(directory.folders.len(), 1);
    }
}
