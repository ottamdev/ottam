---
name: ottam-ui-screenshots
description: Verify Ottam macOS UI with real-window screenshots paired with AX evidence through scripts/ui-test.sh. Use when changing or reviewing layout, routes, the tools pane, toolbar, sidebar, or Settings, when asked for rendered UI evidence, or when attaching screenshots to a pull request or issue.
---

# Ottam UI Screenshots

Use this skill when changing or reviewing Ottam macOS UI layout, route panes, split views, toolbar placement, sidebar/list rendering, inspector glass, or safe-area behavior.

## Rule

Use the production Swift UI scenario runner for repeatable route-level and
workflow verification. It pairs real isolated-window pixels with bounded AX
trees, accessibility audits, logs, typed results, and exact cleanup:

```sh
./scripts/ui-test.sh run <scenario-id>
```

The app's screenshot environment variables are private preparation plumbing
owned by the scenario runner. Do not invoke them directly or add scenario
behavior to Bash.

## Commands

Capture the one complete production page inventory with paired semantic
evidence only when packaging, resources, signing, or the page inventory is in
scope, or when the user explicitly asks:

```sh
./scripts/smoke-app-bundle.sh
```

The latest evidence replaces `.build/ui-tests/current`. Before another run,
preserve evidence that matters with a descriptive workflow or feature name:

```sh
./scripts/ui-test.sh archive terminal-layout
```

Archives live at `.build/ui-tests/archive/<name>` and intentionally exclude
isolated home, temporary/control data, staged apps, and Derived Data.

Run a focused registered workflow:

```sh
./scripts/ui-test.sh list
./scripts/ui-test.sh run chat.tools-pane
```

`run <scenario-id>` is the only one of these to reach for while iterating. The
runner has no aggregate real-window suites. Do not run multiple scenarios for
generic confidence; use more than one only for independently affected behavior
or an explicit user request. `./scripts/ui-test.sh native` covers harness and
registry contracts without driving the app.

The bundle smoke builds/signs once, verifies bundle resources, and delegates
its page inventory to an internal `ui-test.sh smoke --source-app` entry point.

## Evaluate

Inspect production screenshots under `.build/ui-tests/current/screenshots` and
pair the visual review with the matching AX tree and audit under
`.build/ui-tests/current/accessibility`. Inspect route screenshots for:

- window chrome and unified toolbar placement
- sidebar selection and `List` rendering
- split-pane sizing and safe areas
- inspector/sidebar material behavior
- route content fitting without overlap

## Attach to a pull request or issue

Publish the full-resolution PNG and inspect a smaller copy of it, so both show
the same state. Scenario screenshots are already native-resolution PNGs.
Computer-use screenshots are reduced JPEGs for the agent: never publish them.
Capture the window itself, which works in the background and includes its
popovers. `app_list_windows` in the computer-use tools gives the window ID:

```sh
screencapture -x -o -l<window-id> full.png
sips -c <height> <width> --cropOffset <top> <left> full.png --out agent-popover.png
sips -Z 1200 agent-popover.png --out agent-popover-small.png
```

Crop to what changed, in pixels of the full image. Skip the small copy when the
crop is already under 1200 pixels, because `-Z` also enlarges.

Pull requests and issues are public. Before attaching, check that no email,
home path, token, or private content is visible, and crop or redact any that
is. Read text-heavy areas at full resolution: text too small to read in the
small copy is legible in the published one.

`gh` uploads images and videos with a repeatable `--attach` on `pr` and `issue`
`create`, `edit`, and `comment` (2.99.0 or later). To place an image under
Visual proof, reference it there in the body file, relative to that file, and
attach the same path; an unreferenced attachment lands at the end of the body:

```sh
# body.md contains: ![Agent popover open over the composer](./agent-popover.png)
gh pr create --title <title> --body-file body.md --attach ./agent-popover.png
```

If only some uploads fail, `gh` exits non-zero but still creates the pull
request or issue. Before retrying a failed `create`, check whether it exists;
if so, run `gh pr edit` or `gh issue edit` with the same body file and every
`--attach` again.

## Troubleshooting

- If `scripts/smoke-app-bundle.sh` fails, inspect `result.json`, `manifest.json`,
  logs, semantic trees, and diagnostics under `.build/ui-tests/current` before
  rerunning.
- If screen lock or Screen Recording availability prevents ScreenCaptureKit
  capture, report the run as environment-unavailable; do not substitute a
  detached or in-app render for authoritative full-window evidence.
- If a plain smoke run is killed by the command harness without output, rerun with `bash -x scripts/smoke-app-bundle.sh` and verify that no `Ottam` process is left running.
- Keep app-side testing support narrow: SwiftUI prepares deterministic product
  state and publishes the attached `NSWindow`; the external driver owns
  pixels, semantics, audits, actions, classification, and cleanup.
