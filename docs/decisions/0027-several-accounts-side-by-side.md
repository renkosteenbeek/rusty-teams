---
status: accepted
date: 2026-11-30
superseded-by:
---

# ADR 0027: Several accounts side by side, one browser profile and port each

## Context

Since ADR 0026 every org of the signed-in account runs live in one window. People with more than one Microsoft work account (a second employer, a customer tenant with its own user) still had to run a second copy of the app. Teams lets you add work accounts in the account menu and keeps all of them live.

Options for a second account were: several MSAL accounts in the one browser profile, as the Teams web client does when you add an account in the browser, or a browser profile and DevTools port of its own per account.

Several MSAL accounts in one profile do not hold up when they run side by side for hours. Teams only renews the refresh token of the account that is active in the page; the page cookies and the realtime worker act as that active account. Running a second account's orgs through the same page would mean switching the page's active account back and forth, and the account that is not active ends up with stale tokens.

## Decision

- Every account gets its own sign-in browser: the primary account keeps profile `rusty-teams-chrome` (Firefox `rusty-teams-firefox`) and port 9222; account n (n >= 2) gets profile `rusty-teams-chrome-<n>` (Firefox `rusty-teams-firefox-<n>`) and the lowest port from 9223 on that no account uses and nothing listens on. Each browser has its own login window state, watchdog and parking.
- `accounts.json` beside the caches is the registry: every account with its id, port, user id, email, name, home tenant and orgs, and the scope the window shows. It replaces `orgs.json`, which is no longer read. A missing file is the primary account alone.
- Data layout: the primary account keeps the data folder (`cache.sqlite3`, `cache-<tenant>.sqlite3`); account n keeps the same file names in `accounts/<n>/`. App settings stay in `app.sqlite3` for all accounts (ADR 0025).
- Each account runs its home session once and all of its orgs as scopes (ADR 0026). The account menu shows one section per account with its orgs, Add account at the end and Remove account for every account but the primary one. Removing an account stops its tasks and browser and deletes its folder, its browser profile and the profile's `.mode` and `.mcas` files.
- Identity guard: when an account's home session connects, the app reads Graph `me`. An account without a user records it. Another user than the recorded one keeps the account's orgs stopped, and the menu says "Signed in as another user" until the browser signs in as the right user again. The user of another registered account makes the new account a duplicate: it is removed again with its profile and data, and a notice says the account is already added.
- Calls, Meet now, new meetings, the calendar, agents and MCP stay with the primary account in this step. Chats of another account show no call or meeting buttons, and its window has no Calendar and Calls tab.
- Windows stays single-account: it signs in through one WebView2 and has no Add account. An explicit `--endpoint` also runs the primary account alone.

## Consequences

- Several work accounts run in one window like in Teams, each fully live, at the cost of one browser process per account.
- Toasts, unread counts and Teams links work across accounts the same way they work across orgs.
- Calls for a second account need its own calling registration; that is a later step, as is a calendar per account.
- A browser profile that another user signed in to is not repaired automatically: the user signs in again in that account's window, or removes the account.
