//! Sign-in progress of each account's managed browser window (Linux/macOS).
//!
//! The session transport waits on CDP while the browser shows Microsoft login.
//! This state drives splash/banner copy so the user is not stuck on a generic
//! «Signing in» line with no pointer to the browser window.

use std::collections::HashMap;

use crate::scope::AccountId;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum BrowserSignInState {
    #[default]
    Idle,
    /// The browser is starting or the login window is being opened.
    Opening,
    /// The visible managed browser waits for the user to finish Microsoft login.
    AwaitingSignIn,
    /// Login succeeded; the browser is moving headless / session is finishing.
    Finishing,
    /// No browser found or the launch failed.
    Failed(String),
}

/// The sign-in state of every account's browser; an account without one is idle.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct BrowserSignIns(HashMap<AccountId, BrowserSignInState>);

impl BrowserSignIns {
    pub fn of(&self, account: AccountId) -> &BrowserSignInState {
        const IDLE: &BrowserSignInState = &BrowserSignInState::Idle;
        self.0.get(&account).unwrap_or(IDLE)
    }

    /// False when `account` was in `state` already.
    pub fn set(&mut self, account: AccountId, state: BrowserSignInState) -> bool {
        self.0.insert(account, state.clone()).unwrap_or_default() != state
    }

    pub fn forget(&mut self, account: AccountId) {
        self.0.remove(&account);
    }
}

#[cfg(test)]
mod tests {
    use super::{BrowserSignInState, BrowserSignIns};
    use crate::scope::AccountId;

    #[test]
    fn each_account_has_its_own_sign_in_state() {
        let mut states = BrowserSignIns::default();
        let second = AccountId(2);
        assert_eq!(states.of(AccountId::PRIMARY), &BrowserSignInState::Idle);
        assert!(states.set(second, BrowserSignInState::AwaitingSignIn));
        assert!(!states.set(second, BrowserSignInState::AwaitingSignIn));
        assert_eq!(states.of(AccountId::PRIMARY), &BrowserSignInState::Idle);
        assert_eq!(states.of(second), &BrowserSignInState::AwaitingSignIn);
        assert!(states.set(AccountId::PRIMARY, BrowserSignInState::Opening));
        assert_eq!(states.of(second), &BrowserSignInState::AwaitingSignIn);
        states.forget(second);
        assert_eq!(states.of(second), &BrowserSignInState::Idle);
        assert_eq!(states.of(AccountId::PRIMARY), &BrowserSignInState::Opening);
        assert!(!states.set(AccountId(3), BrowserSignInState::Idle));
    }
}
