# Privacy

aHerald shows cards for events your coding agents report. It reads as little as it can,
keeps nothing it does not need, logs no content, and sends nothing over the network unless
you turn on a feature that does. This page lists every place where it reads data that is
not its own, or sends data anywhere, and how to turn each one off.

## Always on

| What | When | What is read or kept | Where it goes | Turn off |
|---|---|---|---|---|
| Hook and bridge payloads (`--hook`, `--notify`) | Every agent event, including tool and prompt activity, which goes to a running resident as one IPC message per hook (no card) | The event type, the session id, the turn and agent ids, the tool call id (`tool_use_id`, tool activity only) and the working directory. Tool input and output are never kept or forwarded. Only the folder's last component is kept for the card: control and bidirectional characters are removed and it is capped at 40 characters (`src/events.rs`). Payloads are limited to 64 KiB. | The local resident, over IPC limited to your user (Windows: same user and logon session; macOS/Linux: a socket in a private per-user directory) | Remove the hook or bridge |
| Codex session names | Only with `[codex] session_names = true`. Transient mode also requires `transient_names = true`. | The thread name, asked read-only from your own `codex app-server` process (`src/session_source.rs`, `src/app_server.rs`). It never resumes a thread or answers a request. | Memory, and any messenger sink with `include_session_name = true` | Set `session_names = false` (the default) |
| Which window and session you are looking at | Before showing a card, to suppress cards for the session in front of you and to bring its terminal forward on a click | The hook's process ancestry. Windows: console window and process snapshot. macOS: the parent chain up to a known terminal application, and whether that application is active. Linux X11: `/proc/<pid>/comm`, `_NET_ACTIVE_WINDOW` and `_NET_WM_PID`. Window contents are never read (`src/focus.rs`, `src/*/focus.rs`, `src/mac/terminal.rs`, `src/linux/activation.rs`). | Stays in memory | — (anything unproven means the card is shown) |
| Claude Desktop sessions | Clicking a card from a Claude Code session that runs inside Claude Desktop | Only the `cliSessionId` field of Desktop's `local_*.json` files (files at most 1 MiB, at most 30 days old), to build the link that opens that session (`src/activation/claude_desktop.rs`). Prompts, titles and every other field are ignored. | Stays in memory | — |
| Operational log (`aherald.log`) | Always, at `[general] logging` level (default `warn`) | Fixed record codes and, with `debug`, timings. Never payloads, prompts, paths, session names or tokens (`src/operational_log.rs`). | A local file, rotated by size | `logging = "off"` |
| Last raw answers for `--raw-output` | Resident with usage or a statusLine wrapper | The last unparsed usage answer and the last statusLine payload | Memory only, never written to disk | — |

## Opt-in (off by default)

| Feature | Switch | What is read | Where it goes |
|---|---|---|---|
| Terminal tab detection (macOS) | `[general] detect_terminal_tab = true` | The selected tab of Terminal or iTerm2, through AppleScript; macOS asks for Automation access (`src/mac/focus.rs`) | Stays in memory |
| Claude statusLine wrapper | `--install-statusline --apply` or the setup option | From Claude Code's statusLine payload: session id, session name, 5-hour and 7-day quota, input context token count (`src/statusline.rs`). Your own status line command receives the payload unchanged; `[claude.statusline] format` renders fields locally to standard output. | The local resident |
| Claude quota | With `[claude.usage] enabled = true`, in `token` mode, or in `auto` mode when opening the usage card or when statusLine quota is unavailable | Claude Code's OAuth access token from `~/.claude/.credentials.json` (macOS: the login Keychain item `Claude Code-credentials`, behind the system's prompt), read per request into a zeroing buffer and never logged, persisted, refreshed or written back. The non-secret `subscriptionType` label supplies the plan name. `source = "statusline"` uses only local quota reports. | The token goes only to `https://api.anthropic.com/api/oauth/usage` |
| Codex quota | `[codex.usage] enabled = true` | Rate limits, read-only from your own `codex app-server` (`src/usage_service.rs`) | Stays on this machine |
| Session warnings | `[claude.warnings]` / `[codex.warnings]` thresholds | The input context token count (Claude from the statusLine report; Codex from its `PostModelRequest` hook: session, turn and agent ids and the token count only, `src/codex_context.rs`; the hook reports progress to a running resident whatever the thresholds) and the time since the last turn | Stays on this machine |
| Messenger forwarding | `[[forward.sinks]]` (the tray **Messenger** switch stops it) | Each accepted card supplies the event kind and harness label. With `include_folder = true` the sink gets the folder name. With `include_host = true` it gets the computer name or its IP address. With `include_session_name = true` it gets the known session name from the local Codex app-server or Claude statusLine report. Secrets come only from environment variables named by `${NAME}`, are held in zeroing memory and never appear in an error, log or card (`src/forward.rs`, `src/webhook.rs`, `src/command_sink.rs`). | The webhook URL or command configured for that sink | Set `include_session_name = false` (the default) to keep names local |
| Desk HUD (serial) | `[hud] enabled = true` with `serial_port` (resident only) | From the events the resident already gets: each session's harness, state and when it began, under a hash of its id salted per run; the folder name only with `include_folder` and the session name only with `include_session_name`; what the tray's usage line of Claude and Codex shows from the usage features: window percentages and reset times, the fetch status, and for an account billed without windows its plan and spend (used, limit, currency, percent); whether quota reads as remaining or used. Kept in memory, at most 32 sessions (`src/hud.rs`, `src/hud_service.rs`). Nothing is read from the device except its hello. | The serial port you configure, at most 2 KiB per snapshot |
| Desk HUD relay | `[hud] upstream` and `upstream_token` (resident only) | Every 10 s, a `GET /v1/hud` to the configured host with the HUD token taken from the environment variable you name; the reply (that host's HUD snapshot, at most 2048 bytes) is shown on this computer's HUD. Nothing about this computer is sent. Plain HTTP: keep it inside a VPN or private network (`src/hud_relay.rs`). | The host in `upstream` |
| HUD provisioning | Only when you run `aherald --hud-provision` | The Wi-Fi name and password you type, the address you confirm and the HUD token, written once to the device on `[hud] serial_port`. The password is held in a zeroing buffer and never printed, logged or stored by aHerald; saved networks and credential stores are not read (`src/hud_provision.rs`). | The device on the cable, which stores them |
| HUD screenshot | Only when you run `aherald --hud-screenshot` | One request over the serial cable to the device on `[hud] serial_port`, which answers with the frame it shows: whatever is on the panel, which may include session names and folder names that this computer sent it. The frame goes only to the running resident and from there to the PNG file you name; it is not logged, kept or sent anywhere else, and the device sends it only over the cable, never over Wi-Fi or a relay. At most one request at a time, the next no sooner than 2 s after the last (`src/hud_shot.rs`). | This computer: the file you name |
| Desk HUD (network) | `[hud] enabled = true` and `[remote] enabled = true` (resident only) | The same snapshot as the serial HUD, served on `GET /v1/hud` to a client that shows the separate HUD token from the owner-only file `hud-token`; the hook token does not open it and the HUD token opens nothing else (`src/remote.rs`). No TLS: on a LAN bind, the snapshot and the token cross the network in plain text. | Whoever holds the HUD token and can reach `[remote] bind` |
| Events from containers and VMs | `[remote] enabled = true` (resident only) | An HTTP listener on `bind` (default `127.0.0.1:47821`) takes hook payloads with a bearer token kept in the owner-only file `remote-token`; turn ends, waits, tool and prompt activity and completed Codex model requests are used (a guest's token count is dropped), and at most 64 KiB is read (`src/remote.rs`). With the example hook files a guest sends one or two requests per tool call and one per Codex model request. No TLS: bind to loopback or a private bridge. Guest senders differ: `aherald-ping` strips the payload to the fields aHerald reads (for activity: the event name, `session_id`, `turn_id`, `agent_id`, `tool_use_id` and, for `PostModelRequest`, `status`); `examples/sandbox/aherald-ping.sh` and the plugin launcher post it whole, which includes the command awaiting approval in a `PermissionRequest`, the tool input in `PreToolUse` and `PostToolUse`, and the tool input and error in Claude's `PostToolUseFailure`. | This machine's resident |

## Never

- Answer an agent's permission request, change prompts or tool arguments, or run commands
  taken from a payload. Dismissing a card never answers the agent.
- Read transcripts or observe sessions that do not report through a hook, a bridge,
  `--notify` or the remote listener.
- Read tokens other than the opt-in Claude quota above.
- Send anything to aHerald's authors or any analytics service. There is no telemetry.
- Change agent hooks, settings or autostart entries unless you run an explicit setup
  command or choose the option in an installer (dry run first, backups, a receipt).

## Changing this page

A change that reads new data, touches another application's files, or sends anything to a new
destination must be opt-in and off by default. It must be agreed before implementation and
recorded here in the same pull request (see `AGENTS.md`, "Privacy").
