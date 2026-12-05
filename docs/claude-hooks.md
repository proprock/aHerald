# Claude Code hook adapter

Source: <https://code.claude.com/docs/en/hooks> (read 2026-10-25). Live captures on 2026-10-26
(interactive Claude Code): `PermissionRequest`, `Notification` with `notification_type =
permission_prompt` and `Stop` carried `hook_event_name` and `session_id` and no turn id, as
documented. `idle_prompt` arrived about a minute after `Stop` and showed a bogus input-required card
for an idle session (AH-074), so it is ignored. On 2026-11-06, an interactive Claude Code
2.1.319 session on Linux emitted `StopFailure` with `error = rate_limit`. The captured event
contained `hook_event_name`, `session_id`, `error`, `cwd`, `effort`, `last_assistant_message`,
`prompt_id`, `scratchpad_dir` and `transcript_path`. Only field names and the error category
were retained; the raw payload was deleted. An earlier error from the same session reached
Telegram as `Claude (aHerald): error`, but its payload was not captured.
`PermissionRequest` and the `permission_prompt` notification arrived 6 s apart for one prompt.

## Setup with a command

`aherald --install-hooks claude` shows what it would add to `~/.claude/settings.json`, or to `$CLAUDE_CONFIG_DIR/settings.json` when that is set (a dry run);
`--apply` writes it with a `settings.json.aherald-backup` copy and leaves every other setting and hook
alone. The hooks are written in the same form as `--setup` writes them and recorded in its receipt
(`aherald-setup.json`), so `--unsetup` also finds them. `--uninstall-hooks claude --apply` removes only
the entries of this executable; `--hooks-file PATH` picks another settings file. The commands refuse a file that is not valid JSON or has an unexpected shape.

## Setup (manual)

aHerald edits Claude Code settings only when you run the command above. To do it by hand, merge the `hooks` object from
`examples/claude-settings.json` into `~/.claude/settings.json` (or a project `.claude/settings.json`)
after replacing the executable path. Remove the entries to uninstall. Disable processing without
touching settings with `[claude] hooks_enabled = false` in `config.toml`.

## Session names and quota (statusLine)

Hooks carry neither the session's name nor the quota; Claude Code's `statusLine` command receives
both. `aherald --install-statusline` previews (dry run) and `--apply` writes a `statusLine` entry in
`~/.claude/settings.json` that runs `aherald --statusline`. If you already have a status line, it is kept:
the entry becomes `aherald --statusline --then '<your command>'`, your command gets the same input and
its output is shown unchanged, and `--uninstall-statusline --apply` restores it exactly. A `*.aherald-backup`
copy is made. Use `--hooks-file PATH` for another settings file. On Windows the entry is
`C:/…/aherald-cli.exe --statusline` (or a `statusline.ps1` for a path with spaces; see
[installation](installation.md)), and your own command is kept in the setup receipt
`aherald-setup.json` instead of on the line. A later `--setup` that does not want the wrapper
(no Claude context warning or status line format) removes it, as it does the one it installed.

`aherald --statusline` reads only `session_id`, `session_name`, input-context counters
(`context_window.current_usage.input_tokens`, `cache_creation_input_tokens`,
`cache_read_input_tokens`, summed for AH-100) and `rate_limits` (5-hour and 7-day
percentages and reset times) from the payload, hands them to a running resident and never starts one.
Nothing else in the payload is stored or logged. The resident shows the name on Claude cards.
With `[claude.usage] enabled = true`, `source = "auto"` (default) uses a statusLine quota report
no older than `refresh_interval_sec` (300 seconds by default), capped at one hour. After discarding
windows that have reset, it reads the login token and polls the API if no usable window is
available. Opening the usage card in `auto` can also fetch Fable details from the API.
These requests are limited by the configured refresh interval and any server retry delay.
The 5h and Week rows still come from the usable statusLine report. The Fable row shows the
percentage used, its scheduled reset and the age of the API data. When supplied by the API,
a second row shows how much of the overall weekly budget Fable has used and its allowed share.
The Fable rows disappear at their scheduled reset, or after one refresh interval if the API
supplies no reset time.

`source = "token"` uses the API for all rows. `source = "statusline"` uses only local reports
up to one hour old. `rate_limits` is available for eligible subscription accounts
and only after the first model response. The wrapper adds about 4 ms to a status line refresh (see docs/statusline-performance.md), which happens after
each assistant message, and cannot slow the agent's turn. Claude Desktop does not run `statusLine` (a probe command in `settings.json` was never called by a
Desktop session, 2026-10-29), so the statusLine quota reaches aHerald only from Claude Code in a
terminal or IDE; the token quota still works for Desktop.

Session names also come from the hooks (AH-364): `SessionStart` and `UserPromptSubmit` carry
`session_title` when the session has a custom title (`--name`, `/rename`, or a rename in Claude
Desktop), and aHerald reads it from the `UserPromptSubmit` hook it already has. A session renamed
in Desktop is therefore named on its cards from the next prompt on. Claude Code does not send the
title it generates for an unnamed session, so such a session has no name in Desktop. The latest
name from either source wins.

## Event mapping

| Claude hook | Condition | aHerald event |
| --- | --- | --- |
| `Stop` | always (but see `suppress_while_busy`) | `turn_complete` |
| `StopFailure` | any `error` (for example `rate_limit`) | `error` |
| `PermissionRequest` | always | `permission_required` |
| `Notification` | `notification_type = permission_prompt` | `permission_required` |
| `Notification` | `elicitation_dialog`, `agent_needs_input` | `input_required` |
| `Notification` | `idle_prompt` | none: the `Stop` card already announced the finished turn |
| `SessionEnd` | any `reason` (`clear`, `logout`, `prompt_input_exit`, ...) | none: clears that session's pending cards |
| `UserPromptSubmit`, `PreToolUse`, `PostToolUse`, `PostToolUseFailure` | always | none: activity, see below |
| `SubagentStop` and other hooks / notification types | | ignored |

Only event/session/subagent identity, `tool_use_id`, `notification_type` and the sanitized
folder label are used. `UserPromptSubmit`, `PreToolUse`, `PostToolUse` and `PostToolUseFailure`
are activity: they feed the optional session idle timer and tell when a wait card leaves
(next section); they never create cards. Prompts, `message`, `tool_input`, `tool_response`,
`error` and `last_assistant_message` are never stored or logged.

## When a wait card leaves

A permission or input card leaves on evidence from the same `session_id` and `agent_id` that
its request was answered (AH-305; the resident only):

- every tool call that was open (`PreToolUse` seen, no finish yet) when the card arrived
  finished, with `PostToolUse` or `PostToolUseFailure` for its `tool_use_id`;
- the user submitted a prompt (`UserPromptSubmit`);
- the turn or session ended: `Stop` (also a `Stop` held back by `suppress_while_busy`),
  `StopFailure` or `SessionEnd`.

A tool that started after the card never counts, and with no tool open on arrival only a
prompt or the end of the turn clears it. A subagent's events never clear the main session's
card, nor the reverse. Approval shows only through the tool's finish, so an approved command that
runs for minutes keeps its card until it finishes. Claude's `permission_prompt` notification
fires once a prompt has waited about six seconds; if the answer came at about that moment, the
notification can reach the resident after the card left. When the prompt was already answered
(its tool finished and no other tool is open), such a notification shows no card. The next tool call starts with `PreToolUse`, so a later prompt shows
a card as usual. A messenger message already sent is not recalled. A hook run by aHerald 0.17.0
or older sends tool activity without `tool_use_id` or phase; such activity counts as a prompt.

What the Claude Code hook reference says (read 2026-11-16, Claude Code 2.1.325):

- `PreToolUse`, `PostToolUse`, `PostToolUseFailure` and `PermissionDenied` carry `tool_use_id`;
  `PermissionRequest` does not ("like PreToolUse hooks, but without `tool_use_id`"). The ticket's
  fallback for tool finishes without ids is therefore not needed.
- A permission denied in the dialog sends neither `PostToolUseFailure` ("Permission denials fire
  `PreToolUse` but not this event") nor `PermissionDenied` ("it doesn't run when you manually deny
  a permission dialog"); the reference names no hook for it. The card then waits for the next
  prompt or `Stop`.
- `PermissionDenied` fires only when auto mode denies a call; aHerald does not subscribe to it
  yet (AH-319). `PermissionRequest` runs "only when Claude Code is about to ask you for
  permission, or when it would otherwise auto-deny a call that can't prompt", so a call auto mode
  approves sends none.
- An `elicitation_dialog` comes from an MCP tool call, so its card leaves when that call
  finishes. The reference also lists `elicitation_complete` and `elicitation_response`
  notifications and an `ElicitationResult` hook; aHerald does not use them. For
  `agent_needs_input` (a background session or teammate waiting) the reference names no
  answering event, so its card leaves on a prompt or the end of the turn.
- `prompt_id` is now a documented common field; aHerald still keys Claude waits by session
  (AH-318).

## Contract

The hook prints nothing to stdout and exits 0, so Claude Code's permission flow is unchanged;
aHerald never returns a `PermissionRequest` decision. Invalid or oversized input, a disabled
agent, or an unavailable resident process degrade to silent success (details on stderr).
Select the agent with `--hook --agent claude`; omitting `--agent` keeps the Codex behavior.

## Limitations

- Correlation is per `session_id`; `prompt_id` is not used for correlation (AH-318).
  `Stop`/`StopFailure` resolves that session's pending permission/input cards (never another
  session's or Codex's, and even when those events are disabled), and a repeated pending event
  of one session joins that session's unresolved card at any delay (covers the
  `PermissionRequest` + `Notification` pair, seen 6 s apart). A second prompt in the same
  session shows a new card once the first card left (see "When a wait card leaves") or was
  dismissed.
- Every new event plays its sound once, even when a persistent card keeps the selection.
- Session names are Codex-only; Claude cards show "Claude" (the name is only delivered to a
  `statusLine` command, tracked in AH-038). Click-to-activate is described in
  `docs/notification-click.md` (Desktop session link or the terminal window; no tab selection).
- `SessionEnd` never shows a card or plays a sound. In resident mode it resolves the pending
  permission/input cards of that `session_id` (so quitting Claude Code at a prompt leaves no
  stale card), even when those events are disabled, and it never starts a resident that is
  not already running. Transient mode ignores it. Payload fields other than `session_id`
  (including `reason`) are not read. Add the `SessionEnd` entry from the example; Claude Code
  allows its hooks 1.5 s unless the entry sets a longer `timeout`, as the example does.
- `[claude] suppress_while_busy = true` (default): a `Stop` whose payload still lists background
  work, that is a task in `background_tasks` other than a `monitor` or a one-shot
  (`recurring = false`) entry in `session_crons`, is no finished turn. It shows no card and plays
  no sound, and only settles the session's pending waits as activity does; the next `Stop` with
  nothing left shows the card. Only each task's `type` and each wakeup's `recurring` are read;
  descriptions and commands are not. Older Claude Code versions send neither field, so nothing
  is held back. A long-lived task such as `tail -f` or a dev server therefore keeps the card
  away until it ends; set the option to `false` to be told after every turn.
- `SubagentStop` is deliberately ignored: a subagent finishing does not end the user's turn,
  and the main `Stop` follows on its own.

## Quota (opt-in)

With `[claude.usage] enabled = true`, the resident polls
`GET https://api.anthropic.com/api/oauth/usage` (header `anthropic-beta: oauth-2025-04-20`)
in `token` mode or when `auto` has no usable statusLine quota. It reads the access token from
`~/.claude/.credentials.json` (or `CLAUDE_CONFIG_DIR`), or on macOS from the Keychain item
`Claude Code-credentials` through `/usr/bin/security`, the tool Claude Code stores it with, so
no prompt appears. A denied prompt or a locked Keychain is not retried by itself: refresh the
usage card to ask again. The scheduled refresh interval defaults to 300 seconds.
`five_hour` and `seven_day` `utilization` (percent) and `resets_at` (ISO 8601)
feed the same tray tooltip, menu line and usage card as Codex; the tray icon bars follow Codex
unless Claude is the only enabled agent. The details card mirrors the Codex layout: `Claude plan: <subscriptionType from the stored
credentials>`, `5h` and `Week` lines, `Extra usage: enabled|disabled, limit: <used>/<monthly> <currency>`
from `extra_usage` (minor units scaled by `decimal_places`) and `Spend: enabled|disabled,
<used>/<limit> <currency>` from `spend`; missing values show `—`. When the provider reports them,
each of these two lines continues with `, <n>% used`, its own state word (`normal`) and
`, limit reached`. An account billed by usage has no `five_hour` or `seven_day` window (the
response has them as `null`): its plan reads `enterprise` unless the login names another, the
card shows only the spend lines, and the menu and tooltip line is `Claude enterprise: spend 0.74 /
100.00 USD (1%)` whatever `display` says. A response with neither a window nor a spend figure is
refused as "Claude usage response has no quota or spend data", and one that does not parse as
"Claude usage response not recognised". Reset credits and
"ordinary usage allowed" have no counterpart in the endpoint and are omitted. An expired token shows "open Claude Code to refresh"
because aHerald never refreshes or writes tokens. This endpoint and its response are undocumented
and unverified against a live session; other tools (for example rate-tray) use the same source.
The statusLine `rate_limits` report contains only the quota windows. Plan, extra usage and
spend details come from the token-based source.

To see what the endpoint really answered, for example when the card says "Claude usage response
not recognised", run `aherald --raw-output usage --harness claude`: it prints the last response
body (any status) the running resident received, unparsed; nothing is written to disk or the log.
`aherald --raw-output statusline` does the same for the payload Claude Code last sent to the
statusLine wrapper, which is how to see whether it carries `rate_limits` (it does not for
accounts billed by usage). On Windows use the console companion, which shows the output:
`aherald-cli.exe --raw-output usage --harness claude`.

Request safety: redirects are never followed (WinHTTP redirect policy "never"), so the
token cannot be forwarded to another host; any 3xx shows "Claude usage request redirected
(refused)". Proxy settings come from the system (WinHTTP automatic proxy: Windows proxy
settings, WPAD and PAC). After HTTP 429 the next request waits at least
`refresh_interval_sec`, manual refresh included, and at least the `Retry-After` delay
(seconds form only; an HTTP-date is ignored) capped at 15 minutes. A longer
`refresh_interval_sec` still wins over the cap. aHerald zeroes the buffers it owns that
hold the token (file contents, token, request headers) after the request; copies made by
the JSON parser, the standard library or WinHTTP are not covered.

Manual checks (not automated): (1) with `[claude.usage] enabled = true` and `source = "token"` behind a system
proxy or PAC (Settings > Network > Proxy), restart the resident and confirm the usage card
shows `5h`/`Week` values instead of "Claude usage request failed"; (2) to see the
redirect refusal against a real server, point a hosts entry or test proxy at a 302
response for `/api/oauth/usage` and confirm the card shows the "redirected (refused)"
message and the target receives no follow-up request. The loopback redirect behavior is
covered by the automated `https` test.

## Native installer setup

Prefer the [native setup flow](installation.md) for new installations. It writes
Claude exec-form hooks with an absolute executable path and an argument array,
avoiding the shell and runtime discovery. Disable the aHerald plugin before
enabling these hooks. Legacy plugin and manual setup remain alternatives.
