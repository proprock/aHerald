# Portable configuration

Codex session names are opt-in: set `[codex] session_names = true` to show names on
resident cards. Transient cards additionally require `transient_names = true` and start
an app-server per card. Usage polling is independent of these switches.

Without `--config`, aHerald uses exactly `config.toml` in the directory containing
the running `aherald.exe`. It never searches the working directory or APPDATA.
Normal event, hook, resident and demo startup creates an absent standard file
with the current defaults, including documented options, from
`config.example.toml`. Help/status/quit do not create configuration files.
Existing standard files are never replaced, merged or upgraded automatically.

The file is written completely to a private file in the same directory and
published with an exclusive rename. Concurrent initial launches observe a complete
file; a file created meanwhile wins. A write failure reports the target path and
OS reason. The installation directory must be writable to create the first file;
otherwise prepare the file before installation or select a writable custom file.
In hook mode errors still honor the successful, notification-only hook contract
and report the operational problem on stderr.

`--config PATH` retains its previous meaning: use that file, fail if it is missing
or invalid, and never create it. Relative explicit paths remain relative to the
launch working directory. Relative resource paths (pet manifests, animations and
sounds) are resolved from the chosen configuration file's directory, for both
default and custom files. No environment-variable or tilde expansion is performed.

`[general] mode` defaults to `"resident"` (before AH-310 it was `"transient"`). It governs
`--hook`, `--event` and a start with no operation when no mode flag is given; `--notify` always
uses the resident unless `--transient` is given. A `config.toml` created by an older version holds
an explicit `mode = "transient"` and is never edited: change that line to `mode = "resident"` to
follow the new default.

`[codex] permission_delay_sec` (default `3`, range 0..=120) holds a Codex permission request in
the resident for that many seconds before its card, sound and messenger forward; a request the
session shows answered meanwhile (by the automatic reviewer, for example) shows nothing. Set it to
`0` for the behaviour before AH-304: every request at once. Transient mode ignores it. Details in
[Permission delay](codex-approval-observation.md#permission-delay-ah-304).

Default hook invocation is `aherald.exe --hook --resident`. The PowerShell wrapper
in `examples/hooks.windows.json` retains `| Out-String` for GUI executable response
capture. Add `--config` only when using a custom file; no automatic hook edits occur.

## Manual migration

### Active originating session (AH-098)

`[notifications] suppress_when_focused = true` and
`[sounds] suppress_when_focused = true` are independent and default on, including
in existing files that omit them. Set either to `false` to retain that output.
Suppression requires positive window **and** active-session identification;
unknown identity delivers both outputs. A suppressed card never appears later
after a focus change. Lifecycle handling and deduplication continue.

Current positive identification is limited to Claude hooks in a classic Windows
console, on macOS (opt-in) to Claude hooks in the selected tab of Terminal.app or
iTerm2, and on a Linux X11 session to Claude hooks in a terminal that shows one session per
window (xterm, urxvt, rxvt, st, mlterm, aterm, eterm, alacritty). Desktop apps, Codex, tabbed
terminals (GNOME Terminal, Konsole, Kitty), tmux and Wayland sessions retain notifications. See the
[coverage matrix and manual checks](active-session.md) before relying on suppression.

### Session warnings (AH-100 / AH-101)

Idle reminders use 55 minutes for Claude and 25 minutes for Codex once enabled. Both warning
types are off until enabled: `idle_enabled` defaults to `false` (also when the key is omitted)
and a context warning needs a threshold. Setup and the installer turn them on per agent.
Context warnings remain off until a threshold is configured. For example:

```toml
[claude.warnings]
context_enabled = true
idle_enabled = true
context_tokens = "400k"
idle_minutes = 55

[codex.warnings]
context_enabled = true
idle_enabled = true
context_tokens = "250k"
idle_minutes = 25
```

`context_tokens` accepts positive integer tokens, an integer string or an integer
string ending in lowercase `k` (`k = 1000`). Fractions, signs, zero and overflow
are rejected. Each agent's threshold is independent and omitted by default (off).
`context_enabled` defaults to `true` (it only matters once a threshold exists) and
`idle_enabled` to `false`; set either to `false` to disable that warning while retaining its
threshold. The Windows installer uses
these flags. When first enabled there without a context threshold, it supplies
250k tokens for Codex or 400k for Claude; existing thresholds are preserved.
Codex requires the `PostModelRequest` binding, verified with CLI
`0.166.0-alpha.5.1`; rerun explicit hook setup to add it to an older installation.
Other versions and desktop dispatch need separate verification. Codex uses the
successful main request's `input_tokens`, which already includes cached input.
On Linux, the explicit opt-in probe verified Codex CLI 0.166.0's real model
request through a private bridge and resident; installed hook dispatch remains
to be checked. See [Linux verification](portable-linux.md#verification-matrix).
Claude input context includes fresh input, cache creation and cache reads, each counted once. It is the
last reported API input, not a prediction of the next request. Missing readings
do not count as zero. A crossing strictly above the threshold queues one
`context_warning`; a known reading at/below the threshold rearms it.
The card shows the observed value and threshold, for example
`Context: 250.001k > 250k`. Kilotokens use `k = 1000`, with enough fractional
digits to preserve the exact token count. The harness is already in the heading.

`idle_minutes` accepts 1..525600 minutes, or `0` to disable only that agent's idle
reminder. Omission keeps the agent's default, including in a partial warnings
table. The timer starts at a main-session Stop
boundary (end of an agent response). A new user submission or tool activity
cancels it; the next completion starts a new episode. Error, interruption and
session end cancel it too. Each episode queues at most one `idle_warning`,
strictly after the threshold, on the next presentation-loop tick (about one
second while idle on Windows/macOS). Agent and session identities are isolated;
subagent evidence does not reset or start the main session's timer. This is an
elapsed-time reminder, not proof that the provider's cache expired. Another Stop
hook can continue work: observable tool activity cancels the provisional timer,
but pure model continuation and delayed hook delivery cannot be perfectly
distinguished by these lifecycle hooks.
The card shows elapsed time and that agent's limit, for example
`Idle: 27m 30s (limit 25m)`. Both warning types keep the values measured when the
warning was created; they do not advance while waiting in the notification queue.

### Messenger forwarding (AH-213)

A *sink* sends each card the queue accepted as new to a messenger, in addition to the card. There
are two types: `webhook`, an HTTP POST that serves Telegram, ntfy, Slack, Discord and anything else
that takes a request, and `command`, which runs a program (mail, Signal, `ssh`, `say`). Nothing is
sent unless you configure a sink.

```toml
[forward]
enabled = true            # initial state of the tray "Messenger" switch

[[forward.sinks]]
type = "webhook"
kinds = ["turn_complete", "permission_required", "input_required", "error"]  # the default
include_folder = false    # the default; see below
include_host = false      # the default; see below
include_session_name = false
url = "https://ntfy.sh/${AHERALD_NTFY_TOPIC}"
```

- **What is sent:** a line such as `Claude: input required`. With `include_folder = true` and/or
  `include_host = true` the message starts with a header line, then a blank line, then that line:

  ```text
  workstation-1/aHerald

  Claude: input required
  ```

  The header is `host/folder` with both, only the host or only the folder with one, and absent
  (no blank line either) with neither, so the default message is exactly `Claude: input required`.
  An event that carries no folder leaves it out. The sink sends only the event kind, harness
  and metadata that you opt in to share.
- **`include_session_name = true`** puts the harness, optional location and known session name
  on the first line and the event on the second.

  ```text
  Codex (aHerald): Review
  turn complete
  ```

  The location is `host/folder` when both are included. The parentheses are omitted when there is
  no location. The setting is off by default for each sink. Codex uses its local app-server with
  `[codex] session_names = true`. Claude uses session names from its statusLine wrapper. The lookup
  runs in the background. An unavailable name uses the format described above.
- **`include_host`:** the computer's name, as the system reports it (control characters removed,
  at most 64 characters, not shortened or hashed). If it cannot be read or is empty, the sink sends the
  computer's IP address instead: the address of the network interface that the default route
  uses, IPv4 first (found without sending a packet or asking a DNS server). If there is no address
  either, the header has no host. Looking the name up never delays a card or a hook. The IP address
  is covered by the same setting and the same entry in the [privacy register](privacy.md).
  In 0.16.0 and earlier the folder stood in brackets after the harness name (`Claude (aHerald):
  input required`). When no session name is shown, the folder now appears in the separate header.
- **Secrets are never in `config.toml`.** Write `${NAME}` where a secret belongs; aHerald replaces
  it with the environment variable `NAME` when it starts. A literal `token` key is refused at load
  without being echoed. A missing or empty variable shows a card naming the variable, not its value.
  A resident started from the Windows Run key or the installer sees only your *user* environment
  variables, so set them with `setx` or in System Properties and restart aHerald.
- **Filter:** `kinds` is independent of `notifications.suppress_when_focused`, which concerns the
  screen in front of you. aHerald does not detect that you are away from the computer.
- **Tray switch:** when a sink is configured, the tray menu has a **Messenger** item beside Sound and
  Pop-up (Windows, macOS and Linux). It switches all sinks off and on until you exit; the next start
  uses `forward.enabled`.
- **Delivery:** each sink has its own worker, a queue of 32 messages (the oldest is dropped when
  full) and three tries, two seconds apart; a webhook that answers HTTP 429 or 503 with a
  `Retry-After` of whole seconds is retried after that delay instead (at most 30 seconds). A slow or
  unreachable messenger never delays cards, the tray or hooks. A
  failure is shown as a card once for each distinct error, never with the token.

#### Webhook sink

`type = "webhook"` POSTs a body template to a URL.

**Telegram.** Create a bot with @BotFather and copy its token. Send the bot any message, then open
`https://api.telegram.org/bot<token>/getUpdates` and read `message.chat.id` (a number; a group id
is negative). Set the token in the user environment, then:

```toml
[[forward.sinks]]
type = "webhook"
kinds = ["permission_required", "input_required"]
url = "https://api.telegram.org/bot${AHERALD_TELEGRAM_TOKEN}/sendMessage"
content_type = "application/json"
body = '{"chat_id": "123456789", "text": "{text}"}'
```

**ntfy** needs no body or content type (the default is the plain message text):

```toml
[[forward.sinks]]
type = "webhook"
url = "https://ntfy.sh/${AHERALD_NTFY_TOPIC}"
```

- **`${NAME}`** (in `url` and `body`) is replaced when aHerald starts by the environment variable
  `NAME`. Use it for every secret: the token, a secret topic, a webhook address. The value is
  scrubbed from every error and card. A missing or empty variable shows a card naming the
  variable. Put no secret literally in `url` or `body`: aHerald does not check for it.
- **`{text}`, `{kind}`, `{harness}`, `{folder}`, `{host}`, `{session_name}`** (in `body` only) are
  replaced at each send. `{text}` is the whole message, including any line breaks shown above.
  A JSON body escapes the line breaks and a form body encodes them (`%0A`), a plain-text body keeps
  them. The folder, host and session placeholders are empty when their corresponding setting
  is off or the value is unavailable. Use the single placeholders to set your own layout.
  Replacement runs in one pass, so a value containing `{kind}` and other braces such as JSON
  braces stay as written.
- **`content_type`** defaults to `text/plain; charset=utf-8` and also chooses how the values are
  made safe, because a folder name can hold any character:
  a JSON type (`application/json`, `…+json`) escapes them to sit inside a JSON string, so write your
  own quotes around the placeholder (`"text": "{text}"`);
  `application/x-www-form-urlencoded` percent-encodes them; any other type inserts them as written,
  so do not use a JSON or form body with such a type.
- `url` is `https://` (plain `http://` works but sends everything in the clear). A 2xx answer is a
  success; anything else is an error card with the HTTP status.

#### Command sink

`type = "command"` runs a program for each message, for services that have a command line rather
than an HTTP endpoint: mail through `msmtp` or `mutt`, `signal-cli`, a notification on another
machine through `ssh`, a spoken alert with `say`.

```toml
[[forward.sinks]]
type = "command"
kinds = ["permission_required", "input_required"]
command = ["signal-cli", "-a", "${AHERALD_SIGNAL_NUMBER}", "send", "-m", "{text}", "+15557654321"]
```

- **`command`** is the program and its arguments, one array element each. **No shell reads it**: a
  folder name with spaces, quotes, `;` or `$(...)` stays one argument and nothing runs. The program
  is found through `PATH` of the resident (a resident started from the Run key, the installer or a
  desktop autostart entry has a shorter `PATH` than your terminal; use a full path if in doubt). No
  argument may start with `{folder}` or `{session_name}`, because a name such as `-x` would read
  as an option.
- **`stdin`** (optional) is written to the program's standard input, then closed. Use it for mail
  bodies and for anything that must stay out of the argument list.
- **`${NAME}`** (in `command` and `stdin`) is replaced when aHerald starts, as for a webhook, and
  scrubbed from errors. Other local users can list a program's arguments with `ps`, so for a secret
  prefer `stdin`, or let the program read its own configuration or environment; the program
  inherits the resident's environment.
- **`{text}`, `{kind}`, `{harness}`, `{folder}`, `{host}`, `{session_name}`** are filled at each
  send as written. `{text}` can hold multiple lines in one argument.
  The folder, host and session placeholders are empty when their corresponding setting is off
  or the value is unavailable.
- **Result:** exit status 0 is a success. Anything else, a program that is not found, or one that
  runs over 10 seconds (it is killed) is one error card per distinct error, naming the exit status
  and never the program's output or arguments. Retries, the queue of 32 and the per-sink worker
  are those of a webhook.
- **`ssh` runs its arguments through a shell on the other machine.** Send values such as
  `{text}` and `{session_name}` on standard input for the remote program to read.

```toml
[[forward.sinks]]
type = "command"
command = ["ssh", "desktop", "read -r line; notify-send aHerald \"$line\""]
stdin = "{text}\n"
```

Mail, with a configured `msmtp` (it takes the recipient from the headers with `-t`):

```toml
[[forward.sinks]]
type = "command"
kinds = ["permission_required", "input_required", "error"]
command = ["msmtp", "-t"]
stdin = "To: me@example.com\nSubject: aHerald\n\n{text}\n"
```

With `mutt` (the body comes from standard input):

```toml
[[forward.sinks]]
type = "command"
command = ["mutt", "-s", "aHerald: {text}", "me@example.com"]
stdin = "{text}\n"
```

On macOS, a spoken alert: `command = ["say", "{text}"]`.

### Agents in containers and virtual machines (AH-224)

Per-environment recipes and the guest setup are in [sandboxes](sandboxes.md).

An agent inside a container or VM cannot reach the resident's same-user pipe. With
`[remote] enabled = true` (resident mode) aHerald also accepts the hook payload over HTTP:

```
POST /v1/hook?agent=claude|codex      Authorization: Bearer <token>      body: the hook stdin
```

`aherald --remote-info` prints `AHERALD_ENDPOINT` and `AHERALD_TOKEN` (and creates the token file
`remote-token`, readable by you only, beside `config.toml`). In the guest, run one of two senders
with those two variables set:

- `examples/sandbox/aherald-ping.sh claude|codex`, a shell script that needs `curl`; register it
  with `examples/sandbox/claude-settings.json` or `codex-hooks.json` (AH-225). The Claude plugin's
  `aherald-hook.sh` does the same when `AHERALD_ENDPOINT` is set, but it also registers
  `UserPromptSubmit`, which posts the prompt, so prefer the example files in a guest.
- `aherald-ping`, a small program with no dependencies (AH-226): `aherald-ping --hook --agent
  claude` replaces `aherald --hook --agent claude` in the guest's hook line. It drops the events
  aHerald does not use itself and keeps only the fields aHerald reads: no tool input, prompt,
  transcript path or full working directory leaves the guest. `aherald-ping --self-test` checks the
  address and token without making a card.

- Turn ends and waits make cards (`Stop`, `StopFailure`, `PermissionRequest`, `Notification`,
  `SessionEnd`). Tool and prompt activity and completed Codex model requests only mark the session
  as working, which dismisses its idle reminder (AH-303); a guest's token counts are dropped, so
  context warnings do not work for a guest's sessions. The payload is parsed here, so a guest can
  never name a window or terminal of this machine, and a card from a guest is never suppressed for
  being "watched".
- The token only keeps other local clients out. There is no TLS: bind to loopback or a private
  bridge, not to `0.0.0.0`. With the shell sender a `PermissionRequest` payload carries the tool
  input (for Bash, the command waiting for approval); aHerald never stores or logs it, but on the
  wire it is plain text. `aherald-ping` removes it before sending.
- A bind that fails (a Docker bridge that does not exist yet) is logged as `remote.bind_failed` and
  tried again every 30 seconds. There is no autostart: a resident must be running.
- Limits: 64 KiB per request, one second per request, eight connections at once.

### Desk HUD over a serial port (AH-325)

With `[hud] enabled = true` and `serial_port` set, the resident sends a small read-only snapshot of
your agent sessions and quota to a desk display such as the reTerminal Sticky
([protocol](hud-protocol.md)):

```toml
[hud]
enabled = true
serial_port = "/dev/ttyACM0"   # COM5 on Windows, /dev/cu.usbserial-1110 on macOS
include_folder = false
include_session_name = false
```

- Each session reads `working` (prompt, tool or model activity), `needs_you` (a permission or input
  wait), `done` (turn ended), or `idle` after 10 minutes done; a session that ends leaves the list.
  It is shown whatever the card settings say. Quota comes from the Claude and Codex usage features
  when they are on.
- Session ids go out as short salted hashes. The folder name goes out only with `include_folder`, the
  known session name only with `include_session_name`; with both on, the device gets both.
- The port is 115200 baud, 8N1, and aHerald holds DTR and RTS low once it is open. A board with
  auto-reset, such as the reTerminal Sticky, still restarts once when the port opens; its hello after
  boot brings the snapshot back about two seconds later. aHerald opens it when there is something to send and writes only when the snapshot
  changes, when the device says hello, and as a heartbeat every 20 seconds. Hooks never wait for it.
- The port is optional: a port that does not exist is taken as a device not plugged in (for example
  one that runs on Wi-Fi) and tried again at the next change, without a card, also at start and after
  **Apply** (AH-340). A port that exists but cannot be opened (held by another program, no permission,
  not a serial device) is shown once as a card, unless the device was already there in this run. So
  after the cable comes back, the device updates with the next agent event, not at once: an idle
  resident does not wake up to look for it. Meanwhile the device shows its last view as stale. A
  mistyped `serial_port` looks like an unplugged device and raises no card either.
- The device can only read: nothing it sends answers an agent or dismisses a card.
- **Tray switch (AH-333):** with `[hud]` on, the tray menu has a **HUD** item right after Messenger
  (Windows, macOS and Linux). Off lets go of the serial port, sends nothing, and `GET /v1/hud` answers
  `404`, so the device shows its last view as stale. Sessions and quota are still followed, so on again
  sends the current view at once. The switch lasts until you exit; the next start uses `enabled`.

### Desk HUD over the network (AH-326)

With both `[hud] enabled = true` and `[remote] enabled = true`, a HUD device on your network can poll
the snapshot instead of using a cable:

```
GET /v1/hud?rev=<last rev seen, 0 at first>      Authorization: Bearer <hud token>
```

- The answer is the snapshot as JSON, or `204 No Content` when `rev` is still current. `401` means
  a wrong token; `404` means the HUD is off.
- The HUD has its own token, kept in `hud-token` beside `config.toml` (readable by you only) and
  printed by `aherald --remote-info` as `AHERALD_HUD_TOKEN`. It opens only `GET /v1/hud`, and the hook
  token does not open it, so a token read from the device cannot post events.
- To reach a device on your LAN, `[remote] bind` must be this computer's address on that network.
  There is no TLS: anyone on the network can read the snapshot as it passes, which includes the
  labels you opted into. Prefer a private network and a firewall rule that admits only the device.
- `serial_port` is not needed for this; both can be used at once.

### Setting up a HUD device for Wi-Fi (AH-327)

Connect the device with its cable, set `[hud] serial_port`, stop the resident if it runs
(`aherald --quit`; it holds the port) and run:

```
aherald --hud-provision
```

It asks for the Wi-Fi name and password (typed without echo; nothing is read from saved networks or
the keychain) and for the address the device polls, suggested from `[remote] bind` when that is not
loopback. It sends them with the HUD token over the cable and says whether the device accepted them.
The device stores them; the password is kept by the device, not by aHerald. Then start aHerald again
with `[hud]` and `[remote]` on.

Firmware that keeps several networks (the hello's `"networks"` cap) adds each provisioned network to
its list, or replaces the one with the same name, each with its own address, and joins the
strongest one in range. With the resident stopped, `aherald --hud-networks` lists them (name,
address, open; never a password) and `aherald --hud-forget-wifi SSID` removes one (AH-356).

### A screenshot of the HUD (AH-347)

With the device on its cable and the resident running with `[hud] serial_port`, run:

```
aherald --hud-screenshot hud.png
```

The resident, which holds the port, asks the device for the screen it shows and this command writes
it as a greyscale PNG, upright as you see the device (800 × 480 or 480 × 800). A typical screen takes
1–3 s over the cable; snapshots keep reaching the device meanwhile. Only over the cable: a device on
Wi-Fi alone cannot be asked. The command says why there is no picture: aHerald not running (or started
before an upgrade), the HUD off, no serial port or no device on it, a firmware without screenshots
(aHerald-hud before HUD-018), the device busy or with nothing drawn yet, no answer in time, or a damaged
reply. One screenshot at a time, the next no sooner than 2 s after the last. The picture may show
session names and folders; it goes only to the file you name.

### Showing a page on the HUD (AH-348)

With the device on its cable and the resident running, make it show a page without touching it:

```
aherald --hud-show weather --view 1 --orientation portrait
aherald --hud-show clock --hud-screenshot clock.png
aherald --hud-show current --orientation auto
```

`PAGE` is `home`, `dashboard`, `agent`, `usage` (the quota page, USAGE on the device's Home; firmware
before aHerald-hud HUD-062 ignores it), `sessions`, `clock`, `weather`, `settings`, `about` or `current`; `--view` picks the page's view (0 is the first; past the last shows the last);
`--orientation landscape` or `portrait` holds that layout whichever way the device stands, until
`--orientation auto` or a restart. The command waits until the panel shows it and prints what the
device shows; with `--hud-screenshot` it then takes the screenshot. Nothing is written to the
device's flash, so after a restart it shows what its buttons last chose. It needs firmware with
aHerald-hud's HUD-019 and works only over the cable.

### Desk HUD relay for a remote workstation (AH-328)

When the agents run on another computer (for example a cloud Windows workstation reached over a VPN and
RDP) and the HUD sits beside this one, let this aHerald show the other's HUD:

```toml
[hud]
enabled = true
serial_port = "COM5"                  # and/or [remote] for a device on Wi-Fi
upstream = "http://10.8.0.1:47821"    # the other computer's [remote] bind, reachable from here
upstream_token = "${AHERALD_HUD_UPSTREAM_TOKEN}"
```

- On the other computer, turn on `[hud]` and `[remote]` and run `aherald --remote-info`. Put its
  `AHERALD_HUD_TOKEN` into the environment variable named here (user environment on Windows) and
  restart aHerald. A literal token in `upstream_token` is refused at load.
- This aHerald then shows only the other computer's sessions and quota, polled every 10 seconds.
- If the other computer cannot be reached, the device keeps the last view until its `stale_after`
  runs out, then shows it as stale. A refused token or a reply that is not a HUD snapshot is shown
  as a card; an unreachable host is not.
- The poll is plain HTTP. Keep it inside the VPN.

### Claude status line text

`[claude.statusline] format` is the text `aherald --statusline` prints when you have no status
line command of your own (empty by default: nothing is printed). If you have one, native setup
wraps it as before and the format is ignored. Example, with the fields Claude Code documents at
<https://code.claude.com/docs/en/statusline>:

```toml
[claude.statusline]
format = "{context_window} · {rate_limits.five_hour} · {rate_limits.seven_day} · {model.display_name}{[ {effort.level}]} · {workspace.repo.name}{[ · {worktree.branch}]}{[ · #{pr.number}]} · +{cost.total_lines_added} -{cost.total_lines_removed} · {cost.total_cost_usd}"
```

- `{a.b.c}` inserts the JSON field at that path. Strings, numbers and booleans are inserted
  as they are; a missing, null, object or array value is empty. `workspace.repo` is an object (`host`, `owner`, `name`), so write `{workspace.repo.name}`.
  A field ending in `_usd` is shown as dollars (`$1.23`) and one ending in `_duration_ms` as a
  span in whole minutes (`1:12`, `12 min`, `2d 3:05`).
  A field whose name ends in `_percentage` is rounded and gets its sign (`24%`; write no `%`).
  Whole objects `{context_window}`, `{rate_limits.five_hour}`, `{rate_limits.seven_day}` and
  `{rate_limits.spend_limit}` render as the tray menu line does (`ctx 9% used`, `5h 79% / 3:29`,
  `7d 96% / 4d 19:00`): the context follows `[claude.statusline] display_ctx` (`used` by default;
  it names its choice, `ctx 91% remain`) and the quotas follow `display_usage` (`remain` by
  default, as in the menu; their time says what is left). With
  `[claude.statusline] color = true` (default), the label, number and time or word are coloured; the
  number uses the tray icon's thresholds on remaining capacity (green above 60%, amber above 20%,
  red below). A segment with missing data is empty, so put it in `{[ ... ]}`.
  A field named `resets_at` is shown as the time left in the usage card's form: `3d 5:10`, `4:05`, `15 min`.
  Token counts (names ending in `tokens`, and `context_window_size`) are shortened to `18k`,
  `18.6M`; other numbers are inserted unchanged.
  `config.example.toml` lists every field with its availability.
- `{{` and `}}` are literal braces. `{[ ... ]}` is an optional group, dropped whole when a field
  written directly inside it is empty, so separators disappear with their value (`worktree`,
  `workspace.repo`, `effort` and `rate_limits` are absent in many sessions).
- The template may contain ANSI colour escapes; control characters in inserted values become
  spaces, a value is cut at 256 characters and the line at 4096 bytes.
- A mistake in the template fails configuration loading with the reason; the wrapper itself
  never fails and prints nothing if the configuration cannot be read. It never creates it.
- Native setup installs the wrapper when Claude Code is selected and either a Claude context
  threshold or a format is set. Run setup again after first adding a format.

Use resident mode. The Claude context warning additionally needs the `--statusline`
wrapper, installed automatically by native setup when Claude Code and Claude
context warnings are selected; no OAuth access is needed. Both idle integrations
need UserPromptSubmit, PreToolUse, PostToolUse, Stop and SessionEnd; retain the
existing PermissionRequest and agent-specific error/interruption hooks. Preview
the updated installer with `aherald --install-hooks claude` or `codex`, inspect
the diff, then explicitly run with `--apply` if desired. Existing files are never
upgraded automatically; review/trust changed hooks in the agent normally.

State is memory-only and bounded to 64 recently observed sessions. Restart waits
for fresh evidence. A paused resident postpones idle delivery until resumed.
An overdue deadline is checked after the machine resumes if the OS monotonic
clock includes the suspended interval; no wake-from-sleep or cross-platform
suspend-time guarantee is provided. When the notification queue is full, a bounded
pending warning is retried on native-loop ticks; `queue_rejected` is logged once
per blocked warning. Activity/session end cancels stale pending idle warnings too.

Warning cards keep the originating agent/session. Their settings are
`[events.context_warning]` and `[events.idle_warning]`, using the ordinary event
settings (default duration 3000 ms, amber accent, no configured sound). Builtin
artwork reuses the permission/input pictures; normal pet/custom overrides work.
Preview with `--event context_warning` or `--event idle_warning`; the standard
`--demo` keeps its original five-event sequence.

**Upgrade:** this build uses IPC frame version 2 so new evidence-only activity
events cannot become false completion cards in older residents. Quit the old
resident with its old executable before replacing it, then start the new build.
Mixed versions reject frames safely; a new executable cannot send `--quit` to a
version-1 resident. The tray Quit action remains available.

### Portable path migration

Quit the resident. Copy your old `%APPDATA%\aHerald\config.toml` to `config.toml`
beside the installed executable, preserving any existing destination you want to
keep. Copy relative resources with their directory layout, or adjust their paths.
Restart aHerald, remove `--config` from hooks that should use the standard file,
and review/trust changed hook commands through Codex's normal workflow. Alternatively
keep the old file and pass its explicit path. aHerald neither reads nor moves it
automatically; there is no legacy-location fallback.

## Verification (2026-10-25)

Tests execute a copied Windows binary from another working directory, under paths
with spaces and Unicode. Invalid working-directory and APPDATA configurations are
ignored. Creation, preservation, eight concurrent first loads, explicit missing
files, write failures with path/reason and relative resources are covered. Hook
responses and bounded completion remain covered by the existing process suite.
Formatting, Clippy, all-target tests and a Windows x64 release build are required.
The earlier real-card, queue-navigation, restart and chat-transition acceptance
is recorded in tray-usage.md and notification-click.md. No user hook file or old
configuration was migrated as part of this implementation.

## Errors and diagnostics

An invalid file is reported as `invalid configuration: <table.key> <reason>` (or
`invalid TOML syntax at line N`); the message never contains the offending value. The
tray **Apply** command (**Restart** on older macOS builds) validates the file first. If it is invalid, the running
resident keeps its current configuration and shows the error on the details card.

`aherald.log` (beside the configuration, 64 KiB with one backup) records fixed codes
only, never payloads: `resident_started`, `resident_stopped`, `resident_startup_failed`,
`invalid_configuration`, `render_failed`, `render_fallback`, `usage_failed` (once per
failing episode), `ipc_failure`, `queue_rejected`, `agent_activation_failed`, `hook.delivery_failed` (a hook could not hand its
event to the resident) and `artwork.reduced` (artwork over the memory budget at the monitor's
scale is drawn at the configured scale; once per scale).
Invalid-configuration and startup codes are written at `warn` level regardless of
`general.logging`, because that setting cannot be read from an invalid file.
