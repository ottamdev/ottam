---
kind: architecture
status: active
---

# Chat Architecture

Core owns durable Conversations, Messages, Runs, inputs and the normalized
transcript spine; lifecycle events stay separate from transcript content. The
Swift Workspace model consumes the ordered protocol stream and projects it into
native presentation. It keeps no second durable transcript store, and message
phase and parent references never reorder the transcript or add cards.

Ownership on the Swift side:

| Area | Owner |
| --- | --- |
| Unsent text, images, quotes and line comments | `ChatDraft`, one per chat and one for New Chat (app state, `UserDefaults`) |
| Mode picks | `ChatWorkspaceModel` |
| Merging transcript revisions, display-clock publication | `ChatTranscriptStore` |
| Everything after publication | [renderer](transcript/markdown-renderer.md) |
| Per-conversation sessions and eviction | `ConversationTranscriptCache` |
| Queued messages | `ChatMessageQueue` (app state, `UserDefaults`) |
| Reader state (open groups, reading place) | `ChatConversationUIState` |

A send takes the message out of the composer and puts it back if core refuses
it. Once core has the message it never returns as a draft: if its run fails to
start it waits in the queue, whose retry replays the post by idempotency key
(`ChatWorkspaceModel.submit`).
New Chat's draft keeps its working root and worktree choice. What the composer
shows as attached is exactly what is submitted.

Core sends each transcript item with a capped preview, and nothing may render
a cut body as if it were whole. `ChatTranscriptStore.loadBodies` reads
the rest: streaming text while on screen, user messages always, and tool
arguments up to one body page (rows decode them as JSON; past a page a row
falls back to the tool's title and locations).

## Session Observations And Failures

- Retry activity uses the turn-status row; failures and actionable usage
  limits use the notice surface; permission presentation wins over both.
- Saved observations are labeled "Last reported": an elapsed reset time does
  not prove quota replenished, and quota text alone supplies no reset time.
- Termination and Core disconnection clear transient activity; a stale
  snapshot cannot restore it. A newer watermark may restore activity for a
  continuing Run after a reconnect; terminal Runs stay closed.
- A failed turn keeps a persistent notice derived from the saved run error.
  Opening it never retries. Retry (`ChatWorkspaceModel.retryableFailedRunID`)
  is offered only for the latest failed turn, while idle, with working root and
  engine available and no input still resolving delivery. It posts an explicit
  continuation with the failed run's engine, model, mode and effort; the old
  output and failure stay in history.
- A tool result Core could not store keeps the assistant text readable and
  shows "Some tool details could not be saved completely". Only a genuinely
  missing transcript range gets the transcript-loss warning.

## Conversation Cache

`ConversationTranscriptCache` keeps one `ConversationTranscriptSession` per
recently opened conversation (store, last detail, resync flag,
`TranscriptViewSession`); eviction drops them together.

- The cap counts conversations, not bytes: a session's memory is mostly what
  was built from its text, so a byte budget on body text never fired. The
  shown and running conversations are never evicted; memory pressure keeps
  only the shown one; Core replacement and workspace change drop all.
- Cached stores keep merging deltas and read no bodies. A gap, recovery
  notice or undecodable delta marks the session for resync on return; the mark
  clears only when a resync finishes.
- A cached return shows the cached detail without applying it (engine, mode,
  usage may be stale) and refreshes without the first transcript page.
- `ChatConversationUIState` keys open activity groups by member ID because a
  group's ID changes when older pages prepend. It survives eviction and Core
  replacement; a workspace change clears it. The Subagent tab is not cached.

## Sending Into A Working Run

| gesture | live Run | no live Run |
| --- | --- | --- |
| Return | queue behind the turn | send |
| Command-Return | steer into the turn | send |
| Escape twice, or Return on an empty draft | stop the Run | — |

Steering is the deliberate gesture because it costs something (interrupts or
lands mid-thought); queueing needs nothing from the adapter, so the unmodified
key queues and a live Run never disables the composer. An engine without
native steer steers through interrupt-and-continue: capability changes the
mechanism, not the gesture. Exception: an autonomous follow-up run takes over
a message sent while one streams, and the button reads Send, not Queue.

The queue is app state, not a Core concept; see
[persistence › Stop And Steer](../../backend/persistence.md#stop-and-steer).
Nothing is written mid-Run, so the live Run stays at the tail for the turn.
Queued messages drain one per Run, only after `completed`. `canceled`,
`failed` and `interrupted` hold the queue: stopping is how the reader takes
the wheel back and must not fire the next message, and a steer's follow-up
Run is already starting. Removing every queued item is the discard path;
there is no separate clear verb.

## Composer Controls

- Engine, model, effort and mode belong to each conversation; the saved
  per-engine picks are new-chat defaults only, changed only from a draft.
  Opening a chat never writes them. Sends use the chat's pending pick over
  what its session on that engine confirmed (a pre-migration session falls
  back to its latest run's request, never one Core refused), else over that
  engine's new-chat default. Model and level are one pair: a model pick
  keeps no level from the old model.
- The Model, Effort and Mode pages list only the agent's real options, with
  one checked, and the checked one is what runs; there is no "Default" row
  (`ChatSelectorDefaultRow`). A pick the agent no longer lists checks none,
  and the chip names it by id, since it is still what gets sent. The option the agent runs on its
  own is captioned "Default", and choosing it clears the pick so a later
  change to the agent's default is followed; in an existing chat it sends
  the agent's own default id, since nil means "keep what the session
  confirmed" to Core. An option whose name says "default" and whose
  description is another option's name is an alias for that one and is
  hidden. Effort resolves the same way for every agent: a concrete level the
  agent reported for the model, else the recommendation standing in for the
  agent's own `default` level (both captioned, nothing sent), else the
  model's recommendation, else Medium, the engine-wide level, or the middle
  of the list (uncaptioned and sent, even over the agent's own
  configuration).
- The composer chip leads with the agent's icon in place of its name, then
  the model and effort that run. The name stays on the chip only when
  another configured agent draws the same icon, and always in its tooltip
  and accessibility label (`ChatWorkspaceModel.chipNamesAgent`).
- The composer names an agent by its product ("Claude Code"), which core
  sends beside the labeled display name; the label ("— Your setup") shows
  only when another configured agent runs the same product
  (`ChatWorkspaceModel.composerName(for:)`).
- An unusable new-chat engine moves to a ready one on load, or on a refresh
  only if it was already unusable (setup made another agent ready). A
  sign-in verdict that just arrived shows on the engine instead of moving
  the saved default. The composer prepares the engine it will send to, never
  one that fallback chose, so no agent the user never picked is launched
  (`ChatWorkspaceModel.applyListedEngines`).
- Modes apply to a live session at once or defer; model and effort picks
  ride the next message. The run that carries them settles the picks it
  carried when it confirms or ends, so a cancelled switch shows what the agent
  runs; a pick made after that send stays for the next one. The agent's word
  is filed under the run's engine, never a pending or new-chat engine.
  Pending picks are not persisted. Without `liveModeChange`, a mode pick during a
  turn applies to the next turn.
- "Always allow tool actions" appears only for agents that support it; in a
  draft it edits the default, in a chat that chat's value.
- `ChatContextGauge` is a drawn ring because a circular `ProgressView`
  ignores tint on macOS. Missing token values read as unavailable, never zero.

## Command Picker

`/` at the start of an otherwise empty composer opens `ChatCommandPanel`:
modes, agent commands and skills. Modes list before the agent reports
commands. A command that takes input is inserted; others send at once unless
attachments are pending. Codex skills use `$name`. The open card replaces a
plan or question panel, which returns on Esc or send (`isCommandPickerOpen`).

## Plan Review And File Tabs

- A pending plan approval gets no transcript card; other permissions keep
  theirs. `ChatPlanPanel` lists the adapter's own options; Revise picks the
  stay-in-plan option and focuses the composer. A plan arriving for the
  conversation on screen opens the Plan tab even over Review or Terminal.
- File tabs (`ConversationTool.file`, keyed by `MarkdownFileID`) share the
  Plan tab's viewer, keep their place across switches, survive a file's
  deletion and return, and last for the window's lifetime.
- `HostedContinuationDividerCard` marks the first output of a run whose engine
  differs from the previous run's (replayed vs resumed); a same-engine replay
  gets one too; none when the predecessor run is not loaded.

## Attachments

Image attachments are typed Chat content. Composer previews, submitted
content and the transcript agree: removing a preview removes it from
submission, and an agent that does not accept images fails visibly before
submission rather than dropping the attachment.

- Submission emits ACP image content blocks beside text. No private agent
  syntax, no double base64. Agents receive the image itself; Ottam never
  relies on a model reading a local path, and internal storage paths never
  appear as prose.
- Attachment bytes belong to Ottam's durable Conversation domain, not an
  adapter home. Relative Markdown image paths resolve against the
  Conversation's resource root; absolute and `~/` paths stand alone. Links and
  inline file references stay inside the root.
- Image reads are not held to the root (rendering only draws pixels, and an
  agent's `/tmp` output should show). Containment is enforced at the read
  boundary instead: `MarkdownImageAttachment.readLocal` opens only regular
  files, nonblocking, on a local volume, under 32 MB, never resolving a name
  inside an automount point, and refuses a file URL naming a host.
- Loading and decode failures produce compact stable placeholders; an async
  image result may change its block height but never owns scroll mode.

Not implemented: repository-file mentions, inline image tokens, file
promises from other apps, non-image attachments.
