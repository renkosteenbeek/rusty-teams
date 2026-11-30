---
status: accepted
date: 2026-11-30
superseded-by:
---

# ADR 0026: Every org runs live, the window switches in place

## Context

ADR 0017 showed one org per process: picking another org in the account menu restarted the app on that org's cache. The other orgs only had an event socket for toasts, without quick reply, and channel posts of other orgs stayed quiet. That restart was a deviation from Teams, which switches orgs in the same window and keeps every org of the account up to date.

Since ADR 0025 and the scope refactor, the window can hold the store, engine and data of several orgs side by side (`Scope`, keyed by account and tenant). Options were: keep the restart, or run every org as a full scope and switch the shown one in place.

## Decision

- Every org of the signed-in account runs as a full scope with its own cache, engine, sync and realtime socket. The account connects its home session once; a guest org uses that session in its tenant (`Session::in_tenant`).
- `StoreSet` opens one cache per scope, shared by the window and the backend. The primary account keeps `cache.sqlite3` (or the `--database` path) and `cache-<tenant id>.sqlite3` beside it; any further account gets the same file names in `accounts/<n>/`.
- The home org syncs its chat list every 120 s, a guest org every 300 s; realtime events fetch at once in every org. Guest orgs start one after another once the home org has synced, the shown org first.
- The account menu shows an org in place (`AppState::show_scope`) and restores the chat it showed last. The shown org is saved in `orgs.json`, so a restart opens it again.
- Presence goes out for the home org always and for a guest org only while it is shown, as in Teams.
- Toasts come from every org; a toast of an org the window does not show names that org. Clicking it shows that org and opens the chat, and quick reply sends through that org's engine. The tray and dock badge count unread chats of every org.
- The sign-in window opens by itself only for the shown org, in its tenant. A guest org in the background that needs sign-in (MFA) shows that in the account menu; once shown, its banner says the org needs sign-in and its action opens the window in that tenant.
- A Teams link with a tenant id opens in the scope of that tenant, else in the shown scope.
- Calls stay on the home tenant's registration; Outlook calendar comes from the primary account's home tenant.

## Consequences

- This removes the deviation of ADR 0017: switching orgs no longer restarts the app, as in Teams.
- More sockets and syncs run at once: one realtime socket and one sync loop per org. The slower guest refresh and the staggered start keep the extra load small.
- Conversation ids such as `48:notes` exist in several scopes at once, so events, toasts and selections carry their scope.
- Lists and window chrome still read the shown scope; several accounts in one window are the next step and need the same work for accounts.
