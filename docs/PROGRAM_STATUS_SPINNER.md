# Make the title spinner follow application work

Status: proposed engineering spec. Paths below are relative to the Zellij repository.

## Problem

The Acme-style pane-title spinner tracks whether a shell command is running. An interactive application such as Pi remains a running shell command while waiting for its next instruction, so the spinner can remain active while the application is idle.

The current path is:

- `zellij-server/src/panes/grid.rs` records a start time on OSC 133 `C` and clears it on prompt, input, or command-end markers.
- `zellij-server/src/panes/terminal_pane.rs` exposes that shell-command clock through `Pane::command_running_since()`.
- `zellij-server/src/ui/pane_contents_and_ui.rs` starts showing the spinner after three seconds.
- `zellij-server/src/panes/tiled_panes/mod.rs` schedules animation while a visible title has a running-command clock.

Pi 1.3.0 reports application state through OSC 7501 and terminal progress through OSC 9;4. This Zellij checkout does not implement OSC 7501. It recognizes OSC 9;4 as a ConEmu subcommand and ignores it rather than treating it as a notification. Neither signal updates the title spinner.

This is a missing application-status integration, not evidence that the animation timer itself is stuck. Restoring pi-tweaks stdout interception or title animation is not the fix.

## Desired behavior

Applications that report their state control whether their pane title spins. Ordinary shell commands keep the existing OSC 133 behavior.

An application can remain open indefinitely in `idle`, `done`, `blocked`, or `error` without spinning. It spins only while reporting `working`, subject to the existing three-second threshold. Redrawing output or changing a title must not independently imply application work.

Keep the existing title layout, spinner glyphs, animation interval, and visibility rules. This change does not add notifications, status text, new title controls, or Pi-specific configuration.

## Scope and protocol

Implement the [Program Status Protocol, OSC 7501](https://www.superlogical.com/rex/docs/build/program-status), revision 0.4, as terminal-local state for each pane. Follow its parsing, record, validation, and lifetime rules. The protocol is the normative wire-format reference; this document specifies how its state affects the existing spinner.

Support root and named records, including replacement, hierarchical clear, and application inheritance. Do not advertise general protocol support while silently treating named records as root reports or ignoring the required record model.

Do not map OSC 9;4 into application records in this change. Pi already supports OSC 7501, which distinguishes waiting for the user from working and reports the final settlement boundary. Continue keeping ConEmu progress sequences out of desktop notifications. Progress-protocol support can be added separately without changing the precedence rules below.

### Detection and parsing

- Answer `OSC 7501 ; ? ST` locally through the pane's existing PTY-reply path. A fixed `OSC 7501 ; ? ST` reply is sufficient. Do not depend on the host terminal supporting the protocol.
- Preserve reply ordering: when the application sends this query followed by primary device attributes, the status reply must precede the device-attributes reply. Pi uses that ordering to detect support.
- Accept both BEL and ESC-backslash terminators and input split across arbitrary PTY chunks.
- Queries must not acquire spinner ownership, create records, or start animation.
- Reports replace their addressed record completely. Missing fields must not retain values from an older report.
- Follow the protocol's rules for unknown keys, duplicate keys, malformed pairs, invalid ids, and unknown states. An invalid named id must never fall back to the root record.
- Validate a report before changing stored state. Enforce the sequence, field, decoded-text, record-count, and hierarchy limits in the protocol. Reject invalid base64, invalid UTF-8, and decoded control characters atomically, including in fields not currently displayed.
- Treat application ids, labels, and messages as untrusted data, never as markup or shell input. Reply only to detection queries, with a fixed response containing no report data.

The spinner needs record states, not message contents. Do not infer activity from `app`, `title`, `msg`, window titles, or screen text.

## Busy-state ownership

Keep application status separate from OSC 133 row markers and shell-command state. Command selection, prompt navigation, and trailing-prompt detection must retain their existing shell semantics.

Expose one effective busy clock to both title rendering and animation scheduling. Do not combine application activity and the old shell clock with a boolean OR: that would preserve the original bug whenever the shell still considers `pi` a running command.

Within the current shell-command context:

| Source | Effective spinner activity |
| --- | --- |
| No application report has taken control | Existing OSC 133 shell-command behavior |
| Application status has taken control and any current record is `working` | Busy |
| Application status has taken control and no current record is `working` | Not busy, even if the shell command remains running |

A blocked record is not working. If one record is blocked while another is working, the working record still justifies the spinner.

Receiving a valid application report establishes explicit application control, including reports of `idle`, `done`, `blocked`, or `error`. Reporting an inactive state is not equivalent to having no application integration.

Repeated `working` reports and metadata-only updates must not restart the three-second threshold or animation phase. Transitioning from no working records to at least one starts a new clock. Transitioning to no working records removes the spinner on the next render, even when no printable output arrives.

### Cleanup and shell fallback

Stored outcome records and ownership of the current spinner are different concerns:

- A root `clear` removes all records and releases application ownership. A named `clear` removes that record and its descendants; recompute activity from the remaining records.
- Releasing application ownership must not resurrect a shell busy clock inherited from before or during the application's ownership. A subsequent fresh shell command can start its own clock.
- At a new OSC 133 `A` shell prompt, apply the protocol's lifetime rules: remove `working` and `blocked` records, and drop `idle` records. Preserve `done` and `error` records as required by the protocol, but end their authority to suppress the next shell command's spinner.
- A later shell command must spin normally even if historical `done` or `error` records remain stored.
- On exit of the process attached to the pane, apply the same active-record lifetime rules and end spinner ownership. Pane destruction discards all associated state.
- A full terminal reset (RIS) clears all records and ownership. A soft reset (DECSTR), screen clearing, resize, and primary/alternate-screen switches do not clear protocol records.
- Do not introduce a heartbeat or inactivity timeout. A silent, genuinely working application must continue spinning.

Do not infer exit of a foreground child merely because there is no output. When the attached process is a shell, returning from a child normally relies on the shell prompt marker or an explicit application `clear`.

## Pi interoperability dependency

Pi 1.3.0 also emits OSC 133 `A`, `B`, and `C` around rendered transcript messages. Those markers describe historical message layout, not actual shell lifecycle. Rendering a completed message can end with `C` and leave shell-derived busy state active.

There is a direct conflict with OSC 7501: its specification requires a terminal to treat OSC 133 `A` as a new shell prompt and expire active application records. Zellij cannot distinguish a real shell prompt from an application replaying the same bytes just by inspecting the marker.

Therefore, native OSC 7501 support is necessary for this design but is not, by itself, a guarantee that the current Pi renderer will behave correctly. The integration must also stop Pi transcript redraws from impersonating shell lifecycle. Resolve that in Pi's producer code, for example by removing those shell markers from transcript rendering and using a distinct navigation mechanism if needed. Do not special-case `app=pi`, suppress terminal output globally, or ignore genuine shell prompts in Zellij.

Until that producer behavior is corrected or a captured PTY trace establishes that the affected Pi mode does not emit these markers, report this as an interoperability dependency. Do not claim the original Pi scenario fixed merely because synthetic OSC 7501 tests pass.

Pi already sends `state=clear` when its terminal stops and replays its current status on resume. Zellij should consume those signals without a Pi extension, environment override, or custom title spinner.

## Implementation boundaries

Likely affected files:

- `zellij-server/src/panes/grid.rs`: dispatch OSC 7501, maintain protocol state and shell-context ownership, and expose effective activity. A small colocated parser module is reasonable if validation would otherwise overwhelm the grid implementation.
- `zellij-server/src/panes/terminal_pane.rs` and `zellij-server/src/tab/mod.rs`: expose effective application-or-shell activity through the pane interface. Migrate internal callers directly if the accessor is renamed.
- `zellij-server/src/ui/pane_contents_and_ui.rs`: derive the title spinner from effective activity.
- `zellij-server/src/panes/tiled_panes/mod.rs`: schedule animation from the same effective activity, rather than the raw OSC 133 clock.
- `zellij-server/src/panes/unit/grid_tests.rs`: cover parsing, precedence, timing transitions, cleanup, and unchanged shell-marker behavior.
- `zellij-integration-tests/tests/`: verify title rendering and query/reply behavior through the PTY boundary, following the existing test placement convention.

Keep stored OSC 133 row metadata independent from the effective spinner clock. A spinner fix must not alter command-output selection or prompt serialization.

## Validation and acceptance

### Protocol and state tests

Cover these sequences with deterministic time where timing matters:

1. A detection query followed by a device-attributes query receives replies in the required order, for both terminators and fragmented input.
2. `idle -> working -> done`, cancellation to `idle`, failure to `error`, and `working -> blocked -> working` produce the expected busy transitions.
3. Repeated working reports preserve the clock. Leaving and re-entering working starts a new clock.
4. Shell `C -> application working -> application done` stops the spinner despite the still-running shell command. An additional `C` without a new prompt must not reassert shell activity while explicit application control remains active.
5. A new shell prompt expires active records correctly. Retained done/error outcomes do not suppress a subsequent ordinary shell command.
6. Root clear does not resurrect the application's inherited shell clock. Named clear preserves unrelated records and recomputes activity.
7. Root idle with a working child still spins. No remaining working records means no spinner, including when only blocked records remain.
8. Full reset and process exit follow their specified lifetimes. Soft reset, clear-screen, resize, and alternate-screen transitions preserve records.
9. Invalid reports leave records and clocks unchanged. Include bad ids, unknown states, duplicate keys, invalid text, size limits, and record-cap eviction.
10. Existing OSC 133 navigation, selection, serialization, and OSC 9 notification tests continue to pass.

### Rendering and integration tests

- An explicit inactive status removes an already visible spinner even without subsequent printable bytes.
- Working status starts title animation after the existing threshold; inactive status stops rescheduling it. Repeated start/stop cycles do not accumulate jobs.
- Switching panes, resizing, collapsing titles, and temporarily showing floating panes do not preserve stale spinner glyphs or change application status.
- Query replies return only to the originating pane, and status records never affect another pane's title.

### Manual acceptance

With a Zellij build containing this change and a compatible Pi renderer:

1. Start Pi with pi-tweaks busy-state overrides absent and no forced program-status environment setting. Confirm detection succeeds.
2. Wait idle longer than three seconds: no spinner.
3. Run work longer than three seconds: spinner appears. Completion, cancellation, an unretried error, and waiting for user approval remove it.
4. Resize, scroll, and redraw while idle: no spinner returns. Resume a suspended Pi session: its reported state is restored correctly.
5. Exit Pi and run a long ordinary shell command: shell fallback still spins and clears on completion.

Capture the pane's incoming PTY bytes if the original symptom remains. Identify whether the last relevant event was an application status, a shell marker, or a missing cleanup event before changing precedence rules.

Acceptance requires both the Zellij state/rendering tests and the real Pi flow above. This spec does not assert that the producer-side interoperability dependency has already been fixed.
