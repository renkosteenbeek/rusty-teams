use std::time::Instant;

use app_base::scope::AccountId;
use calling::{IncomingRing, RingSignal, RingState};
use chrono::{DateTime, Utc};

const ORGID_PREFIX: &str = "8:orgid:";

/// A ring of one account. Every account's call engine numbers its rings from the same start, so
/// the ring id alone does not name a ring.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct RingKey {
    pub account: AccountId,
    pub ring_id: u64,
}

/// `<account>-<ring id>`, the form desktop notifications carry.
impl std::fmt::Display for RingKey {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}-{}", self.account.0, self.ring_id)
    }
}

impl std::str::FromStr for RingKey {
    type Err = ();

    fn from_str(text: &str) -> Result<Self, Self::Err> {
        let (account, ring_id) = text.split_once('-').ok_or(())?;
        Ok(RingKey {
            account: AccountId(account.parse().map_err(|_| ())?),
            ring_id: ring_id.parse().map_err(|_| ())?,
        })
    }
}

#[derive(Debug, Clone)]
pub struct RingEntry {
    pub account: AccountId,
    pub ring: IncomingRing,
    pub state: RingState,
    pub demo: bool,
}

impl RingEntry {
    pub fn key(&self) -> RingKey {
        RingKey {
            account: self.account,
            ring_id: self.ring.ring_id,
        }
    }

    pub fn caller_user_id(&self) -> Option<String> {
        self.ring
            .caller
            .mri
            .strip_prefix(ORGID_PREFIX)
            .map(str::to_owned)
    }

    pub fn caller_name(&self) -> &str {
        &self.ring.caller.display_name
    }

    pub fn subtitle(&self) -> &'static str {
        match (self.ring.video, self.ring.is_group) {
            (true, _) => "Incoming video call",
            (false, true) => "Incoming group audio call",
            (false, false) => "Incoming audio call",
        }
    }

    pub fn accept_label(&self) -> &'static str {
        if self.ring.video { "Audio" } else { "Accept" }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MissedCall {
    pub account: AccountId,
    pub caller_mri: String,
    pub caller_name: String,
    pub thread_id: Option<String>,
    pub at: DateTime<Utc>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RingOutcome {
    Missed(MissedCall),
    Gone,
}

#[derive(Default)]
pub struct Rings {
    entries: Vec<RingEntry>,
}

impl Rings {
    pub fn push(&mut self, account: AccountId, ring: IncomingRing, demo: bool, now: Instant) {
        let key = RingKey {
            account,
            ring_id: ring.ring_id,
        };
        if self.entries.iter().any(|entry| entry.key() == key) {
            return;
        }
        self.entries.push(RingEntry {
            account,
            ring,
            state: RingState::start(now),
            demo,
        });
    }

    pub fn get(&self, key: RingKey) -> Option<&RingEntry> {
        self.entries.iter().find(|entry| entry.key() == key)
    }

    pub fn ringing(&self) -> impl Iterator<Item = &RingEntry> {
        self.entries.iter().filter(|entry| entry.state.is_ringing())
    }

    pub fn first_ringing(&self) -> Option<RingKey> {
        self.ringing().next().map(RingEntry::key)
    }

    pub fn is_ringing(&self) -> bool {
        self.ringing().next().is_some()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn signal(
        &mut self,
        key: RingKey,
        signal: RingSignal,
        now: Instant,
    ) -> Option<RingOutcome> {
        let index = self.entries.iter().position(|entry| entry.key() == key)?;
        let next = self.entries[index].state.next(signal, now);
        self.entries[index].state = next;
        self.settle(index)
    }

    pub fn tick(&mut self, now: Instant) -> Vec<(RingKey, RingOutcome)> {
        let mut outcomes = Vec::new();
        let keys: Vec<RingKey> = self.entries.iter().map(RingEntry::key).collect();
        for key in keys {
            if let Some(outcome) = self.signal(key, RingSignal::Tick, now) {
                outcomes.push((key, outcome));
            }
        }
        outcomes
    }

    /// Forgets the rings of an account that was removed.
    pub fn forget_account(&mut self, account: AccountId) {
        self.entries.retain(|entry| entry.account != account);
    }

    fn settle(&mut self, index: usize) -> Option<RingOutcome> {
        let entry = &self.entries[index];
        if entry.state.is_ringing() {
            return None;
        }
        let outcome = if entry.state.is_missed() {
            RingOutcome::Missed(MissedCall {
                account: entry.account,
                caller_mri: entry.ring.caller.mri.clone(),
                caller_name: entry.ring.caller.display_name.clone(),
                thread_id: entry.ring.thread_id.clone(),
                at: Utc::now(),
            })
        } else {
            RingOutcome::Gone
        };
        self.entries.remove(index);
        Some(outcome)
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use calling::{Caller, EndKind};

    use super::*;

    const PRIMARY: AccountId = AccountId::PRIMARY;
    const SECOND: AccountId = AccountId(2);

    fn key(ring_id: u64) -> RingKey {
        RingKey {
            account: PRIMARY,
            ring_id,
        }
    }

    fn ring(ring_id: u64, video: bool) -> IncomingRing {
        IncomingRing {
            ring_id,
            caller: Caller {
                mri: "8:orgid:caller".into(),
                display_name: "Cara".into(),
            },
            thread_id: Some("19:a_b@unq.gbl.spaces".into()),
            video,
            is_group: false,
            subject: None,
        }
    }

    #[test]
    fn a_ring_stays_until_it_is_settled() {
        let start = Instant::now();
        let mut rings = Rings::default();
        rings.push(PRIMARY, ring(1, false), false, start);
        assert!(rings.is_ringing());
        assert!(rings.tick(start + Duration::from_secs(5)).is_empty());
        assert!(rings.get(key(1)).is_some());
    }

    #[test]
    fn thirty_seconds_without_an_answer_make_a_missed_call() {
        let start = Instant::now();
        let mut rings = Rings::default();
        rings.push(PRIMARY, ring(1, false), false, start);
        let outcomes = rings.tick(start + Duration::from_secs(30));
        assert_eq!(outcomes.len(), 1);
        let (ring_id, RingOutcome::Missed(missed)) = &outcomes[0] else {
            panic!("not missed")
        };
        assert_eq!(*ring_id, key(1));
        assert_eq!(missed.caller_name, "Cara");
        assert_eq!(missed.thread_id.as_deref(), Some("19:a_b@unq.gbl.spaces"));
        assert!(rings.is_empty() && !rings.is_ringing());
    }

    #[test]
    fn the_caller_hanging_up_is_missed_but_answering_elsewhere_is_not() {
        let start = Instant::now();
        let mut rings = Rings::default();
        rings.push(PRIMARY, ring(1, false), false, start);
        rings.push(PRIMARY, ring(2, false), false, start);
        let cancelled = rings.signal(key(1), RingSignal::Remote(EndKind::Cancelled), start);
        assert!(matches!(cancelled, Some(RingOutcome::Missed(_))));
        let elsewhere = rings.signal(
            key(2),
            RingSignal::Remote(EndKind::AnsweredElsewhere),
            start,
        );
        assert_eq!(elsewhere, Some(RingOutcome::Gone));
    }

    #[test]
    fn accept_and_decline_leave_no_missed_call() {
        let start = Instant::now();
        let mut rings = Rings::default();
        rings.push(PRIMARY, ring(1, false), false, start);
        rings.push(PRIMARY, ring(2, false), false, start);
        assert_eq!(
            rings.signal(key(1), RingSignal::Accept, start),
            Some(RingOutcome::Gone)
        );
        assert_eq!(
            rings.signal(key(2), RingSignal::Decline, start),
            Some(RingOutcome::Gone)
        );
        assert!(rings.is_empty());
        assert_eq!(rings.signal(key(1), RingSignal::Accept, start), None);
    }

    #[test]
    fn a_ring_id_rings_only_once() {
        let start = Instant::now();
        let mut rings = Rings::default();
        rings.push(PRIMARY, ring(1, false), false, start);
        rings.push(PRIMARY, ring(1, false), false, start);
        assert_eq!(rings.ringing().count(), 1);
    }

    #[test]
    fn video_calls_offer_audio_and_video_answers() {
        let audio = RingEntry {
            account: PRIMARY,
            ring: ring(1, false),
            state: RingState::start(Instant::now()),
            demo: false,
        };
        let video = RingEntry {
            ring: ring(2, true),
            ..audio.clone()
        };
        assert_eq!(audio.subtitle(), "Incoming audio call");
        assert_eq!(audio.accept_label(), "Accept");
        assert_eq!(video.subtitle(), "Incoming video call");
        assert_eq!(video.accept_label(), "Audio");
        assert_eq!(audio.caller_user_id().as_deref(), Some("caller"));
    }

    #[test]
    fn group_rings_say_so() {
        let mut group = ring(3, false);
        group.is_group = true;
        let entry = RingEntry {
            account: PRIMARY,
            ring: group,
            state: RingState::start(Instant::now()),
            demo: false,
        };
        assert_eq!(entry.subtitle(), "Incoming group audio call");
    }

    #[test]
    fn the_same_ring_id_of_two_accounts_rings_twice_and_settles_apart() {
        let start = Instant::now();
        let mut rings = Rings::default();
        rings.push(PRIMARY, ring(1, false), false, start);
        rings.push(SECOND, ring(1, true), false, start);
        assert_eq!(rings.ringing().count(), 2);
        let second = RingKey {
            account: SECOND,
            ring_id: 1,
        };
        assert!(rings.get(second).unwrap().ring.video);
        assert!(!rings.get(key(1)).unwrap().ring.video);
        assert_eq!(
            rings.signal(second, RingSignal::Decline, start),
            Some(RingOutcome::Gone)
        );
        assert!(rings.get(second).is_none());
        assert_eq!(rings.first_ringing(), Some(key(1)));
        let outcomes = rings.tick(start + Duration::from_secs(30));
        let [(missed_key, RingOutcome::Missed(missed))] = outcomes.as_slice() else {
            panic!("not missed")
        };
        assert_eq!(*missed_key, key(1));
        assert_eq!(missed.account, PRIMARY);
    }

    #[test]
    fn removing_an_account_forgets_its_rings() {
        let start = Instant::now();
        let mut rings = Rings::default();
        rings.push(PRIMARY, ring(1, false), false, start);
        rings.push(SECOND, ring(1, false), false, start);
        rings.forget_account(SECOND);
        assert_eq!(rings.ringing().count(), 1);
        assert_eq!(rings.first_ringing(), Some(key(1)));
    }

    #[test]
    fn ring_keys_survive_the_text_of_a_desktop_notification() {
        let key = RingKey {
            account: SECOND,
            ring_id: 42,
        };
        assert_eq!(key.to_string(), "2-42");
        assert_eq!("2-42".parse::<RingKey>(), Ok(key));
        assert_eq!("42".parse::<RingKey>(), Err(()));
        assert_eq!("x-42".parse::<RingKey>(), Err(()));
    }
}
