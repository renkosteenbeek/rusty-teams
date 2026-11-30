---
status: accepted
date: 2026-11-30
superseded-by:
---

# ADR 0028: An All accounts view beside the per-org view

## Context

Since ADR 0026 and ADR 0027 every org of every account runs live in one window, but the window shows one org at a time, as Teams does. Someone with a second employer or a customer tenant switches orgs all day to see where something new arrived. Teams has no view that shows several orgs at once.

`GUARDRAILS.md` lets own features add to Teams, never replace a Teams behaviour. The options were: merge every org into the one chat list for good, or keep the per-org view exactly as Teams shows one org and add a separate view that the user picks.

## Decision

- The account menu gets an "All accounts" entry at the top while the window holds more than one org. Picking it shows the All accounts view; picking an org returns to the per-org view, which is unchanged. The view is saved in `accounts.json` (`"all": true`), so a restart opens it again.
- Chat list: one Favorites section with each org's favorites in that org's own order, orgs in account and org order; each org's own sections as separate sections titled "<section> · <org>"; Other chats and Muted merged across orgs by last activity. Every row carries its org (`ScopeKey`) and shows a small org label; rows with the same id in two orgs, such as `48:notes`, stay two rows. Opening a row opens the chat in its own org.
- Quick views (Mentions, Drafts, Saved) and the Unread, Chats and Meeting chats filters work across every org; rows name their org.
- Activity: one feed merged by time, each row naming its org; read and seen markers go to the org of the row through that org's engine. The rail's Activity badge counts the shown org in the per-org view and every org in the All accounts view; the Chat badge and the Teams dot count the orgs in view.
- Teams list: the teams of each org under a header with the org's name; channel and team actions act on that org.
- Search (Ctrl+K): chats, channels, people and messages of every org, named with their org, opened in their org.
- New chat: a "From" picker chooses the account and org the chat is created in, the primary account's home by default; people search runs in that org.
- Window chrome that needs one org (own status, connection banner, composer settings) uses the org of the open chat, else the primary account's home. Calls and the calendar stay with the primary account (ADR 0027); their pages switch the chrome to it.
- Presence: every guest org counts as shown in the All accounts view, so each reports presence as its own shown org would.

What stays per org: creating, renaming, moving and deleting sections, dragging a chat into a section, and moving it out only work within the chat's own org; the All accounts view has no New section, because a section belongs to one org. Calls, meetings, the calendar, agents and MCP stay with the primary account.

## Consequences

- People with several accounts or guest orgs see everything new in one list without switching, while the per-org view still matches Teams one to one.
- Every list keys its rows by org and id. Code that lists chats, activity or search results for the window reads the scopes in view (`AppState::scopes_in_view`) instead of the shown scope.
- Guest orgs report presence while the All accounts view is open, which Teams only does for the org it shows.
- Search in the All accounts view sends one request per org.
