---
kind: architecture
status: active
---

# macOS Native UI

The Swift app is Ottam's presentation shell: windows and scenes, commands and
menus, Settings, navigation, notifications, transient per-window state, and
rendering of state Core supplies. `@State`, `@SceneStorage` and `@AppStorage`
hold UI state only; durable domain authority stays behind the Core protocol
(`AgentConnection`, one per app, shared by every window).

## Shell Rules

- One Workspace is one AppKit-owned window with SwiftUI column content. Chat
  is the workspace window's only page; Review, Terminal, Plan, file and
  Subagent views are tabs in its tools pane.
- Settings is a separate app window for app and machine plumbing (harnesses,
  auth, named agents, terminal and machine-local preferences). It is never a
  workspace page. Its `Search Settings` field is the only search; there is no
  workspace search until a concrete use case exists.
- AppKit interop only where SwiftUI cannot provide the desktop behavior.
  Justify any custom control against the system one it replaces.
- Mirror stable user actions through focused commands and menus before adding
  toolbar-only controls. Keep debug and rebuild actions out of product menus.
- Back and Forward (⌘[ / ⌘], the toolbar's navigational group) move through
  the sidebar selections the user made in that window: conversations and
  New Chat, never tools-pane tabs. Restoring a window, capture launches, and
  Back/Forward themselves record nothing (`NavigationHistory`). Decided
  2026-12-05: history is per window and in memory only, as in Finder, so a
  relaunch restores the selection without its history.
- Share status vocabulary (badges, progress, warnings) across surfaces. The
  one exception is a running turn's trailer, which shows the thread mark
  (`ThreadSpinner`) as the transcript's working state; controls and loading
  states keep the system `ProgressView`.
- While Core is unavailable the workspace chooser swaps its content, at the
  same size, for startup, reconnecting or failure content; no card layers over
  it. A failure in an open workspace keeps the workspace and shows
  `CoreRecoverySheet`.
- Window frames (`WindowPlacement`) save per app identity, worktree builds
  included, and register as native autosave names only after the restored frame
  is fitted to a display; there are no per-monitor layouts. UI-test and capture
  launches skip restoration (`isEnabledForCurrentLaunch`).
- Workspace windows reopen only through AppKit state restoration
  (`WorkspaceWindowRestoration`), so they follow the system "Close windows
  when quitting an application" setting and ⌥⌘Q; otherwise launch opens the
  Welcome window. Decided 2026-11-14: Ottam honors the user's system choice
  rather than reopening workspaces on its own. Pending onboarding restores
  none, so its window opens instead. A saved workspace missing from the
  cached workspace list is skipped (`shouldRestore`), and a restored window
  whose workspace Core reports `storageNotFound` closes rather than showing
  the error (`isMissingRecord`).
- Quitting stops every agent's work: runs, and background tasks or subagents
  that outlived theirs. When Core reports any, quit first asks with a native
  alert, Cancel by default (`WorkingAgentQuitWarning`);
  that covers ⌘Q, the updater's relaunch and logout alike. A SIGTERM quit
  never asks, and one arriving while the alert is up answers Quit. Cancel on
  the updater's relaunch keeps the downloaded update: Sparkle closes its
  window, the sidebar's update button stays, and Check for Updates… offers
  Install and Relaunch again without downloading. Decided 2026-11-15:
  quitting mid-turn must not lose
  work silently, and one gate keeps every quit path the same.
- A scheduled update check never opens a window over a workspace: it shows an
  update button at the trailing edge of each sidebar footer, which opens
  Sparkle's standard window (`AppUpdater`, Sparkle's gentle reminders). Checks
  the user starts open the window directly, and so do a critical update,
  which should not wait, and one found while no workspace sidebar is on
  screen, which has nowhere to show the button. The button stays while the
  update is available, through Remind Me Later and a closed window; Skip
  This Version or a check that finds nothing removes it. Decided 2026-11-15:
  an update can wait, a window over a workspace interrupts reading a turn,
  and the button is the reminder, so looking at the update must not end it.

## Sidebar And Toolbar

- The sidebar (`SidebarView`, `OttamWorkspaceLogic/SidebarSections.swift`) is
  one merged `List`. A selected, waiting, working or unseen row always shows
  regardless of a section's visible cap. Section collapse restores with the
  window; "Show more" and parent folds do not persist.
- Delegated children are indented rows under their parent, not a
  `DisclosureGroup`: the system triangle sits only at the leading edge and the
  parent's fold chevron must trail its title.
- Rows stay a `Label` with an empty icon so the selected title bolds. A sidebar
  `List` row cannot be shorter than the Sidebar icon size's height; the
  row-inset and row-height modifiers do not lower it.
- The agents pill is an `NSMenuToolbarItem` (AX "Agents") beside the title,
  shown only while the selected conversation has a parent or children. Names
  live in its tooltip and AX label, not in the pill.
- A worktree conversation has no sidebar badge (2026-11-18): the window
  subtitle reads `<project> · <branch> · Worktree`
  (`OttamWorkspaceLogic/WorkspaceContextSubtitle.swift`), which keeps rows
  uncluttered.
- While the selected conversation's agent controls other apps, the toolbar
  shows a tinted icon, whose menu names them and stops the turn. It stays a few
  seconds past the last call, so it doesn't blink between clicks, and leaves
  when the turn ends. Decided 2026-12-03: naming them in the subtitle was too
  easy to miss.

## Attention

Core decides which conversations want the user, needing input or unseen, and
when a client alerts; the app reports focus and presents
(`server/attention.rs`, `AttentionStore`). Decided 2026-11-17: a backgrounded
remote client cannot hold a connection, so the decision cannot live in one.

- Focus is the selected conversation of the main workspace window (main, not
  key, so sheets, alerts and the quit panel keep it) while Ottam is active,
  that window is on screen, and the screen is awake, unlocked and the
  console's. Otherwise, Settings in front included, there is none.
- Focus is the seen signal: focusing a conversation clears it, a run end
  still settling included. There is no mark-seen call.
- Banners only open their conversation, reopening a closed window: one per
  conversation and state, replacing the last, threaded by workspace. A
  newer run ending while the conversation is still unseen alerts nothing
  and withdraws the older run's banner (decided 2026-11-18: repeat alerts
  from a parent its children keep waking are noise, and a stale banner
  misleads). Authorization is asked on the first banner, never at launch.
  The Settings toggles gate banners only; the sidebar and Dock badge show
  regardless.
- A banner is the conversation's title over what it wants: a finished run's
  last message, or the ask or failure. No subtitle; the workspace name added
  noise (decided 2026-11-18). Every detail arrives as markdown, bounded but
  not cut to fit; the app renders it to plain text, one line per block,
  with Foundation's parser, then cuts it, so the cut a user sees falls on
  rendered text.
- Sidebar marks in priority order: approval (derived in the app from pending
  asks), running (the system's small spinner), unseen (the accent dot, as
  Mail's unread). The Dock badge counts conversations with any attention.
- Deliberate absence: an approval whose workspace window is closed is still
  answered `cancelled`, so it never needs input; asks do not outlive the
  client that would answer them.

## Surfaces And Materials

Semantic content surfaces for static operational content; Liquid Glass only
for floating controls over rich content. Sidebar, toolbar and Settings keep
platform-default materials; code, diff and editor surfaces stay opaque enough
to read. Repeated cards and status tokens use shared semantic styles.

### Composer Panels

The composer and the panels stacked above it (question, plan, command) are
floating controls, so they are glass through `ComposerPanelChrome`:
`.glassEffect(.regular)`, no opaque fill, one `GlassEffectContainer` whose
spacing equals the card gap so cards stay apart at rest.

- A panel's glass materializes in place (`.glassEffectTransition(.materialize)`).
  Rejected: a `.matchedGeometry` morph out of the composer, which drags the
  panel's content over the composer while the glass grows.
- Arrival and departure run in an explicit `withAnimation`; a value-keyed
  `.animation` on the stack never reaches them, which is why the thread keeps
  its own copy of the shown question.
- Panel fields are plain SwiftUI fields with a quaternary fill, no focus ring.
  Rejected: the system rounded-border field, translucent AppKit chrome that
  flashes black when animated over glass.
- A panel is a focus section: number keys and ⌘↩ act only while it has focus,
  so a composer draft is never answered by accident. ⌘↩ is a key handler, not
  a button shortcut (which fires from anywhere in the window). An arriving
  panel takes focus only when no text view holds it.
- Single-select rows expose a radio group via `accessibilityRepresentation`;
  multi-select rows expose checkboxes. The tool row keeps the record (answer,
  Skipped, Not answered).
- The question panel's draft, page and collapse state live in
  `ChatPendingQuestion`, per conversation, and survive switching away.

### Quote Reply

- Transcript overlays (`QuoteReplyPresenter`) are AppKit subviews of the
  transcript scroll view above the clip view, so they move in the same pass
  that scrolls the text. AppKit moves only the hosting view and passes clicks
  outside the surface through; SwiftUI draws the glass because
  `NSGlassEffectView` has no materialize.
- Every re-show is a fresh surface (`.id(generation)`); a dismissed card never
  morphs back. Content changes fade around the resize, never during it.
- Never give this glass a `glassEffectID` or `glassEffectUnion`: on macOS 26
  either one inside a `GlassEffectContainer` around focusable controls makes
  the key-view walk loop forever when a field gains focus.
- Reply adds, never sends: replies wait above the composer as removable chips
  (`ChatQuoteCommentList`) and the next message carries them as Markdown block
  quotes ahead of the draft (`OttamPresentationLogic/QuoteReply.swift`).
  They are kept per conversation in `ChatWorkspaceModel`, so the tools pane
  can add to them and a switch keeps them; they do not outlast a relaunch. User
  bubbles render inline Markdown; block quotes and fenced code are the block
  forms they keep. A fence draws as wrapped code on a tile inside the bubble,
  never as a code card: the bubble already frames it.

### Review Target

- What Review compares belongs to the conversation, not the checkout, so each
  conversation has its own `DiffReviewModel` and one's choice never changes
  another's (`ConversationToolsStore.reviewModel`). The choice outlives a
  relaunch (`ReviewTargetStorage`); the pane's tabs do not.
- Decided 2026-12-01: a worktree opens on its base and a primary checkout on
  its uncommitted changes, because a worktree's work is its branch while a
  primary checkout often sits on a long-lived one.
- A new target's diff and its name in the header change together, when the
  diff lands. A target that fails shows its error, never the last target's
  diff; a failed refresh keeps its own diff and says so.

### Review Files

- Each expanded Review file is one read-only TextKit 2 text view in a scroll
  view that scrolls only sideways, inside the SwiftUI file list
  (`DiffFileTextView`). Decided 2026-12-01: per-line SwiftUI rows stalled the
  tools pane's slide, overflowed the AX capture, and a selection cannot span
  a lazy stack's rows. Review renders unified only.
- Line numbers and change markers live in the scroll view's vertical ruler,
  not in text layout fragments, so they stay put during sideways scrolling
  and the gutter can be hit-tested. Every line has one fixed height; the
  gutter and line backgrounds place a line by its index. Never add a
  baseline offset to the text: TextKit 2 takes it out of the line height and
  puts a tall line's spare height above the glyphs, so the layout fragment
  draws them centered instead (`DiffLayoutFragment`).
- The text keeps a map from text lines to old and new diff line numbers;
  Copy takes code only, never numbers or separator labels.
- Find is one bar above the file list, searching the focused file; no card
  grows its own bar.
- A line comment is a reply: it is written in a native popover, waits as a
  composer chip, and travels as message text (place, diff snippet, note), so
  every adapter takes it without a protocol change. The transcript leaves the
  snippet out (`QuoteReply.transcriptBody`). Review shows a gutter bar
  while the chip waits and its first line still reads as cited
  (`DiffLineComments.swift`). Decided 2026-12-01: no inline threads.
- Deliberate absence: no loader while the tools pane slides; Review joins
  the pane with it. Decided 2026-12-04: a load's result lands only once the
  slide ends, because a large diff landing mid-slide stalls it
  (`DiffReviewModel.readyToLand`).

## Agent Avatars

A named agent or delegated child shows a shape tile (`AgentAvatarView`,
`OttamWorkspaceLogic/AgentAvatar.swift`) seeded by a 32-bit value; a parent
keeps its product's brand tile; tiles never appear on sidebar rows.

- A named agent always stores `avatarSeed` (default: FNV-1a of the lowercased
  name), so a rename keeps the tile and Shuffle replaces it.
- A child stores no seed, only `delegated_named_agent_id`; Core sends the
  agent's current seed with the child so a Shuffle reaches every child. An
  ad-hoc child gets a random seed from Core.
- Rejected: pixel identicons (noise at 16–18 pt) and tetromino tiles (mirror
  pairs blur at 16 pt).

## Verification

Route-level behavior depends on the real window, toolbar, sidebar, safe areas
and Settings scenes, so verify it in the launched app: one focused registered
scenario (`./scripts/ui-test.sh run <scenario-id>`), or
`./scripts/smoke-app-bundle.sh` for packaging and page inventory, with paired
pixel and AX evidence under `.build/ui-tests/current`.

Harness limits the code does not show:

- Setting the question panel's Other field AX value directly does not update
  its SwiftUI binding; typed input does, so `chat.question-panel` picks an
  option instead.
- An AX audit walks the tree for about half a second and can miss a live
  transcript row during a fast stream; wait on the element. Never read "the
  run finished" from `chat.run-status` disappearing; wait on the composer's
  primary button carrying `chat.submit`.
