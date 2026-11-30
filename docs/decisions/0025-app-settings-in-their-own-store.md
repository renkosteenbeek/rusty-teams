---
status: accepted
date: 2026-11-30
superseded-by:
---

# ADR 0025: App settings in their own store

## Context

All local settings lived in the meta table of the org's cache (`cache.sqlite3` or `cache-<tenant>.sqlite3`). With several accounts and orgs open in one window, each with its own cache, a setting would have no single home: the theme, devices or notification pause would depend on which cache happened to be read.

Options were the primary account's home cache, or a store of its own.

## Decision

- App and device settings live in `app.sqlite3` beside the caches (`AppState.settings`): appearance and zoom, language, regional format, startup, calls (devices, effects, layout, speed dial, prejoin), notifications and pause, external browser, calendar accounts and preferences, emoji recents, agents and MCP, updates, diagnostics, and UI choices such as the Activity filter.
- Everything tied to a Teams account stays in that org's cache: sync data, drafts, outbox, scheduled messages, local copies of Teams account settings, translation languages, followed presence, collapsed sections and teams, Activity seen marker.
- No migration: on the first start the app settings are at their defaults.

## Consequences

- Settings survive removing an account and can be read before any sign-in.
- Agent proposals sit in the settings store although each names a conversation; with several orgs they may need the org next to the conversation.
- Users set their app settings once more after the update.
