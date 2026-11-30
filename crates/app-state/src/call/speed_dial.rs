use gpui_kit::Context;
use store::Store;

use crate::app_state::AppState;
use crate::scope::AccountId;

const META_KEY: &str = "call_speed_dial";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SpeedDialEntry {
    pub user_id: String,
    pub name: String,
}

/// Every account keeps its own speed dial, the primary one under the plain key.
fn meta_key(account: AccountId) -> String {
    if account.is_primary() {
        META_KEY.to_owned()
    } else {
        format!("{META_KEY}.{}", account.0)
    }
}

pub fn load(store: &Store, account: AccountId) -> Vec<SpeedDialEntry> {
    store
        .meta(&meta_key(account))
        .ok()
        .flatten()
        .map(|text| parse(&text))
        .unwrap_or_default()
}

pub(crate) fn save(store: &Store, account: AccountId, entries: &[SpeedDialEntry]) {
    let _ = store.set_meta(&meta_key(account), &serialize(entries));
}

fn serialize(entries: &[SpeedDialEntry]) -> String {
    entries
        .iter()
        .map(|entry| {
            format!(
                "{}\t{}",
                entry.user_id,
                entry.name.replace(['\t', '\n'], " ")
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn parse(text: &str) -> Vec<SpeedDialEntry> {
    text.lines()
        .filter_map(|line| line.split_once('\t'))
        .filter(|(user_id, _)| !user_id.is_empty())
        .map(|(user_id, name)| SpeedDialEntry {
            user_id: user_id.to_owned(),
            name: name.to_owned(),
        })
        .collect()
}

fn with_added(entries: &[SpeedDialEntry], added: SpeedDialEntry) -> Option<Vec<SpeedDialEntry>> {
    if entries.iter().any(|entry| entry.user_id == added.user_id) {
        return None;
    }
    let mut next = entries.to_vec();
    next.push(added);
    Some(next)
}

impl AppState {
    pub fn speed_dial(&self, account: AccountId) -> &[SpeedDialEntry] {
        self.speed_dials
            .get(&account)
            .map(Vec::as_slice)
            .unwrap_or_default()
    }

    pub fn on_speed_dial(&self, account: AccountId, user_id: &str) -> bool {
        self.speed_dial(account)
            .iter()
            .any(|entry| entry.user_id == user_id)
    }

    pub(crate) fn load_speed_dial(&mut self, account: AccountId) {
        if !self.speed_dials.contains_key(&account) {
            let entries = load(&self.settings, account);
            self.speed_dials.insert(account, entries);
        }
    }

    pub fn add_to_speed_dial(
        &mut self,
        account: AccountId,
        user_id: &str,
        name: &str,
        cx: &mut Context<Self>,
    ) {
        let added = SpeedDialEntry {
            user_id: user_id.to_owned(),
            name: name.to_owned(),
        };
        let Some(next) = with_added(self.speed_dial(account), added) else {
            return;
        };
        save(&self.settings, account, &next);
        self.speed_dials.insert(account, next);
        cx.notify();
    }

    pub fn remove_from_speed_dial(
        &mut self,
        account: AccountId,
        user_id: &str,
        cx: &mut Context<Self>,
    ) {
        let entries = self.speed_dials.entry(account).or_default();
        entries.retain(|entry| entry.user_id != user_id);
        save(&self.settings, account, entries);
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(user_id: &str, name: &str) -> SpeedDialEntry {
        SpeedDialEntry {
            user_id: user_id.to_owned(),
            name: name.to_owned(),
        }
    }

    #[test]
    fn entries_survive_a_round_trip_in_order() {
        let entries = vec![entry("b", "Grace\tHopper"), entry("a", "Ada Lovelace")];
        assert_eq!(
            parse(&serialize(&entries)),
            [entry("b", "Grace Hopper"), entry("a", "Ada Lovelace")]
        );
        assert_eq!(parse("broken\n\tno id\n"), []);
    }

    #[test]
    fn every_account_keeps_its_own_speed_dial() {
        let store = Store::open_in_memory().unwrap();
        save(&store, AccountId::PRIMARY, &[entry("a", "Ada")]);
        save(&store, AccountId(2), &[entry("b", "Grace")]);
        assert_eq!(load(&store, AccountId::PRIMARY), [entry("a", "Ada")]);
        assert_eq!(load(&store, AccountId(2)), [entry("b", "Grace")]);
        assert_eq!(load(&store, AccountId(3)), []);
        assert_eq!(meta_key(AccountId::PRIMARY), META_KEY);
    }

    #[test]
    fn adding_a_person_twice_keeps_one_entry() {
        let entries = vec![entry("a", "Ada")];
        assert_eq!(with_added(&entries, entry("a", "Ada")), None);
        assert_eq!(
            with_added(&entries, entry("b", "Grace")),
            Some(vec![entry("a", "Ada"), entry("b", "Grace")])
        );
    }
}
