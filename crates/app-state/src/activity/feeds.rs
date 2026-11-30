//! The Activity feed of every scope, and the feed of the scopes the window shows.
use teams_core::ActivitySnapshot;

use super::feed::Feed;
use super::server::entries_of;
use crate::scope::{ScopeKey, View};

struct ScopeActivity {
    key: ScopeKey,
    snapshot: ActivitySnapshot,
    seen_locally_ms: i64,
}

impl ScopeActivity {
    fn has_unread(&self) -> bool {
        entries_of(&self.key, &self.snapshot, self.seen_locally_ms).any(|entry| !entry.read)
    }

    fn rings(&self) -> bool {
        entries_of(&self.key, &self.snapshot, self.seen_locally_ms)
            .any(|entry| entry.counts_for_bell)
    }
}

#[derive(Default)]
pub struct ActivityFeeds {
    scopes: Vec<ScopeActivity>,
}

impl ActivityFeeds {
    pub fn contains(&self, key: &ScopeKey) -> bool {
        self.scopes.iter().any(|scope| scope.key == *key)
    }

    pub fn keys(&self) -> impl Iterator<Item = &ScopeKey> {
        self.scopes.iter().map(|scope| &scope.key)
    }

    /// Takes the feed of `key`; `seen_locally_ms` is when its bell was last reset.
    pub fn set(&mut self, key: ScopeKey, snapshot: ActivitySnapshot, seen_locally_ms: i64) {
        match self.scopes.iter_mut().find(|scope| scope.key == key) {
            Some(scope) => {
                scope.snapshot = snapshot;
                scope.seen_locally_ms = seen_locally_ms;
            }
            None => self.scopes.push(ScopeActivity {
                key,
                snapshot,
                seen_locally_ms,
            }),
        }
    }

    /// Keeps the feeds of the scopes `open` names.
    pub fn retain(&mut self, open: impl Fn(&ScopeKey) -> bool) {
        self.scopes.retain(|scope| open(&scope.key));
    }

    pub fn seen_locally_ms(&self, key: &ScopeKey) -> Option<i64> {
        self.scopes
            .iter()
            .find(|scope| scope.key == *key)
            .map(|scope| scope.seen_locally_ms)
    }

    /// One feed of every scope `view` shows; its sections order the rows by time.
    pub fn feed(&self, view: &View) -> Feed {
        Feed::new(
            self.scopes
                .iter()
                .filter(|scope| view.shows(&scope.key))
                .flat_map(|scope| entries_of(&scope.key, &scope.snapshot, scope.seen_locally_ms))
                .collect(),
        )
    }

    pub fn mark_read(&mut self, key: &ScopeKey, message_ids: &[String]) {
        if let Some(scope) = self.scopes.iter_mut().find(|scope| scope.key == *key) {
            for message_id in message_ids {
                scope.snapshot.mark_read(message_id);
            }
        }
    }

    /// Reads every row of the scopes `view` shows; returns the scopes that had unread rows.
    pub fn mark_all_read(&mut self, view: &View, now_ms: i64) -> Vec<ScopeKey> {
        self.scopes
            .iter_mut()
            .filter(|scope| view.shows(&scope.key) && scope.has_unread())
            .map(|scope| {
                scope.snapshot.mark_all_read(now_ms);
                scope.key.clone()
            })
            .collect()
    }

    /// Resets the bell of the scopes `view` shows; returns the scopes whose bell rang.
    pub fn mark_seen(&mut self, view: &View, now_ms: i64) -> Vec<ScopeKey> {
        self.scopes
            .iter_mut()
            .filter(|scope| view.shows(&scope.key) && scope.rings())
            .map(|scope| {
                scope.seen_locally_ms = now_ms;
                scope.key.clone()
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use teams_core::{ActivityHorizons, ActivityItem};

    use super::*;
    use crate::scope::AccountId;

    fn snapshot(items: &[(&str, i64)]) -> ActivitySnapshot {
        ActivitySnapshot {
            items: items
                .iter()
                .map(|(id, timestamp_ms)| ActivityItem {
                    message_id: (*id).into(),
                    activity_id: (*id).into(),
                    activity_type: "mention".into(),
                    activity_subtype: "person".into(),
                    source_thread_id: format!("chat-{id}"),
                    timestamp_ms: *timestamp_ms,
                    version_ms: *timestamp_ms,
                    ..ActivityItem::default()
                })
                .collect(),
            horizons: ActivityHorizons::default(),
        }
    }

    fn home() -> ScopeKey {
        ScopeKey::home(AccountId::PRIMARY)
    }

    fn guest() -> ScopeKey {
        ScopeKey::guest(AccountId::PRIMARY, "ab-12")
    }

    fn second() -> ScopeKey {
        ScopeKey::home(AccountId(2))
    }

    fn feeds() -> ActivityFeeds {
        let mut feeds = ActivityFeeds::default();
        feeds.set(home(), snapshot(&[("1", 100), ("2", 400)]), 0);
        feeds.set(guest(), snapshot(&[("1", 300)]), 0);
        feeds.set(second(), snapshot(&[("9", 200)]), 0);
        feeds
    }

    #[test]
    fn the_all_view_merges_every_scope_by_time_and_a_scope_view_keeps_its_own() {
        let feeds = feeds();
        let today = chrono::Utc::now().date_naive();
        let merged = feeds.feed(&View::All);
        let order: Vec<(ScopeKey, &str)> = merged
            .sections(
                super::super::Filter::default(),
                today,
                chrono::FixedOffset::east_opt(0).unwrap(),
            )
            .into_iter()
            .flat_map(|section| section.entries)
            .map(|entry| (entry.scope.clone(), entry.id.as_str()))
            .collect();
        assert_eq!(
            order,
            vec![
                (home(), "2"),
                (guest(), "1"),
                (second(), "9"),
                (home(), "1")
            ]
        );
        assert_eq!(merged.bell_count(), 4);
        assert!(merged.get(&guest(), "1").is_some());
        assert_ne!(merged.get(&guest(), "1"), merged.get(&home(), "1"));
        let guest_only = feeds.feed(&View::Scope(guest()));
        assert_eq!(guest_only.entries().len(), 1);
        assert_eq!(guest_only.bell_count(), 1);
        assert_eq!(feeds.feed(&View::Scope(home())).bell_count(), 2);
    }

    #[test]
    fn marking_read_and_seen_stays_in_its_scope() {
        let mut feeds = feeds();
        feeds.mark_read(&guest(), &["1".to_owned()]);
        let all = feeds.feed(&View::All);
        assert!(all.get(&guest(), "1").unwrap().read);
        assert!(!all.get(&home(), "1").unwrap().read);
        assert_eq!(feeds.mark_seen(&View::Scope(home()), 1_000), vec![home()]);
        assert_eq!(feeds.feed(&View::Scope(home())).bell_count(), 0);
        assert_eq!(feeds.feed(&View::Scope(second())).bell_count(), 1);
        assert_eq!(feeds.seen_locally_ms(&home()), Some(1_000));
        assert_eq!(
            feeds.mark_all_read(&View::All, 2_000),
            vec![home(), second()]
        );
        assert_eq!(feeds.feed(&View::All).unread_count(), 0);
        feeds.retain(|key| *key != second());
        assert!(!feeds.contains(&second()));
        assert_eq!(feeds.keys().count(), 2);
    }
}
