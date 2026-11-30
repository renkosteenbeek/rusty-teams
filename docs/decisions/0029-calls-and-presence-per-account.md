---
status: accepted
date: 2026-11-30
superseded-by:
---

# ADR 0029: Calls and presence per account

## Context

ADR 0027 kept calls, meetings and the calendar on the primary account: only the primary account registered with the Teams calling service, so a second account could not be called, and its chats showed no call, Meet now, Join or Schedule meeting button. The status menu had one status row for whatever org the window showed. Teams signs every work account in with its own calls and its own presence.

The options were: keep one call registration and place every account's calls through the primary one, or give every account a registration of its own. A registration is tied to the signed-in user of its session, so a call or ring of the second account cannot go through the first one's.

## Decision

- Every account starts its own call registration (`CallLauncher`) on its home session once its identity check passed, ringable like the primary one. The launchers live in `AppState.call_launchers`, keyed by account. Stopping or removing an account stops its registration; a removed account's call ends and its rings are forgotten.
- One call runs at a time. The audio device module and other media statics stay process-wide. Device, microphone, camera, effects and video quality are app settings and apply to every launcher and every call.
- A call belongs to the org of its chat or person (`ActiveCall.scope`). A 1:1 or group call, Meet now in a group chat, Join of a chat's meeting, a meeting link in a chat and Schedule meeting from a chat or profile go through that org's account. Calendar joins, Meet now and Join with an ID of the Calendar page and meeting reminders stay on the primary account, as the calendar does.
- Call, Meet now, Join and Schedule meeting show for every account once its launcher exists and stay hidden until then, so no button is a dead click. The Calls tab follows the same rule.
- Rings are keyed by account and ring id, as every engine numbers its rings from the same start. With more than one account, the ring card and its desktop notification name the ringing account's org.
- Accepting a ring while a call runs ends that call. Within the same account the ring is answered at once, as before: the engine runs one call after the other. A ring of another account is answered once the running call has ended (at most 5 seconds later), because that account's engine still holds the audio devices. No call is put on hold across accounts.
- The Calls page of an org shows its call history and its account's speed dial; every account keeps its own speed dial. The All accounts view merges the call history of every account's home org by time, each row naming its org, and shows the primary account's speed dial.
- Presence is per account. With several accounts, each account section in the account menu has its own status row (Available, Busy, Do not disturb, Be right back, Appear away, Appear offline, duration, reset) and its own status message row. A status is set in the account's status org: its home org, or the guest org the per-org view shows, as Teams keeps a presence per org. The avatar badge, the tray and the status shortcuts follow the account of the window chrome; a slash command follows the account of its chat. Busy and In a call come from Teams for the account whose registration carries the call.
- Toasts check Do not disturb, Busy and a call on another device of the toast's own account. The window's own call mutes the toasts of every account, as one person sits in it. Pause notifications stays app-wide. Meeting reminders follow the primary account's status.

## Consequences

- Every account can call, be called and join meetings like in Teams, and each shows its own status.
- Each further account costs one more registration: a Trouter socket in that account's browser tab, two HTTP clients (call and poll session), its registration with the registrar, a relay lookup and four background tasks. Call media exists only during a call and shares the one WebRTC factory.
- Two calls at once, holding a call of one account while answering another, a calendar per account and agents or MCP per account are not built.
