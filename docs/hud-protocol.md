# aHerald HUD protocol v1

The wire format between aHerald and a desk HUD device such as the reTerminal Sticky. The snapshot
is built by `src/hud.rs` (AH-324). The transports are added by AH-325 (USB serial), AH-326
(`GET /v1/hud`), AH-327 (provisioning) and AH-328 (relay). Sample snapshots for device tests are in
[`tests/fixtures/hud/`](../tests/fixtures/hud/); aHerald's tests check that each one parses and stays
within the size cap. Background: [notes/hud-sticky-research.md](notes/hud-sticky-research.md).

The protocol carries one read-only snapshot of aHerald's state to a desk device. The device can only
announce itself, read, and send back the frame it shows when the user asks for a screenshot over the
cable. It can never answer an agent, dismiss a card or send a command.

## Snapshot

One JSON object, UTF-8, at most 2048 bytes encoded. Example:

```json
{
  "v": 1,
  "rev": 42,
  "now": 1764672000,
  "stale_after": 60,
  "sessions": [
    {"id": "a1b2c3d4", "harness": "claude", "name": "Fix the build", "folder": "aHerald", "state": "needs_you", "since": 1764671950},
    {"id": "e5f6a7b8", "harness": "codex", "state": "working", "since": 1764671800}
  ],
  "usage": {
    "claude": {"five_hour": {"used": 23, "resets": 1764680000}, "seven_day": {"used": 41, "resets": 1765000000}},
    "codex": {"five_hour": {"used": 7, "resets": 1764690000}, "seven_day": {"used": 12, "resets": 1765100000}}
  },
  "usage_display": "remain"
}
```

| Field | Meaning |
| --- | --- |
| `v` | Protocol version, `1`. A device ignores a snapshot whose `v` it does not know and shows "update firmware". |
| `rev` | Unsigned counter; changes only when anything other than `now` changes. Restarts at 1 with the resident. |
| `now` | Host time, Unix seconds. The device counts `since` and `resets` against it, not against its own RTC. |
| `stale_after` | Seconds. With no snapshot or heartbeat for that long, the device shows its data as stale. |
| `sessions[].id` | 8 hex digits: a hash of the session id under a per-resident random salt. Never the raw id. |
| `sessions[].harness` | `claude`, `codex`, `opencode`, `pi`, `goose`, `crush` or `other`. |
| `sessions[].name` | Optional, at most 40 characters, control and bidirectional-override characters removed: the known session name, only with `[hud] include_session_name = true`. |
| `sessions[].folder` | Optional, cleaned and cut the same way: the session's folder name, only with `[hud] include_folder = true`. Both may be present (AH-345; until then one `label` carried the name or else the folder). |
| `sessions[].state` | `working` (prompt, tool or model activity), `needs_you` (permission or input wait), `done` (turn ended, error or interrupt) or `idle` (`done` for 10 minutes; `since` is then the moment it became idle). A session that ends leaves the list; warnings change nothing. |
| `sessions[].since` | Unix seconds when the state began. |
| `sessions[].dismissed` | Optional, only `true` and only on a `needs_you` session: its wait card was closed in aHerald, so the device does not take its screen over for it and ends a takeover it shows for it (AH-355). Cleared when the session moves on or waits again. An older device ignores it. |
| `more` | Present only when sessions were dropped to keep the size cap: how many. |
| `usage.<agent>` | What the tray menu's usage line of that agent shows (AH-334). An agent the tray does not list is absent. |
| `usage.<agent>.<window>` | `five_hour` is the agent's primary window and `seven_day` its secondary one. `used` in whole percent, 0–100, rounded; `resets` in Unix seconds, absent when unknown. A window without a percentage is absent. |
| `usage.<agent>.status` | Optional: `loading`, `unavailable` or `disabled` while the quota is not current; absent when it is. Windows may then be absent. |
| `usage.<agent>.spend` | Optional, for an account billed without windows: `kind` (`spend`, or `extra` for extra usage), `plan`, `used`, `limit` (texts as the service gives them, at most 40 characters), `currency` (optional) and `percent` (optional, two decimals at most). |
| `usage_display` | Optional: `remain` or `used`, how the tray shows quota. `used` above is always the used part; a device showing `remain` subtracts it from 100. It sits outside `usage` because firmware 0.1.0 drops a snapshot whose `usage` holds anything but agent objects. |
| `utc_offset` | Optional: the host's offset from UTC in minutes at `now`, daylight saving included (for example `60`, `-300`, `330`), for a device clock (AH-344). A change is a new `rev`. Absent from aHerald before it; a device then shows UTC. |

Fields marked optional came after firmware 0.1.0, which ignores them; a device reads unknown fields
as absent.

Sessions are ordered `needs_you`, `working`, `done`, `idle`, then by the most recent `since`. To stay
within 2048 bytes the sender drops sessions from the end and counts them in `more`. aHerald remembers at
most 32 sessions and forgets the one with the oldest `since` first.

## USB serial

- Default port settings: 115200 baud, 8N1, no flow control. The host keeps DTR and RTS low.
- One frame per line: `AHUD1 <crc32> <json>\n`. `<crc32>` is the IEEE CRC-32 of the JSON bytes, as 8
  lowercase hex digits. A frame whose CRC or JSON fails is dropped. Lines without the `AHUD1 ` prefix
  are the device's log and are ignored.
- Device to host: `AHUD1 <crc32> {"hello":{"fw":"0.1.0","proto":[1],"w":800,"h":480}}` at boot,
  again when 3 heartbeats are missed, and (firmware from HUD-073, AH-372) on a heartbeat while the
  data it shows did not come over the cable, at most once every 20 s: its boot hello is lost when
  the cable woke it before the host opened the port. The host answers each with the current
  snapshot. Optional `caps`, a
  list of strings, names the requests the device takes beyond the snapshot: `"shot"` for a
  screenshot (AH-347), `"show"` for showing a page (AH-348), `"networks"` for several saved Wi-Fi networks (AH-356),
  `"diag"` for diagnostics and `"log"` for the debug log (AH-367). A hello without `caps` takes none.
- Host to device:
  - the snapshot on every change of `rev`;
  - `AHUD1 <crc32> {"hb":<now>}` every 20 s otherwise.
  - `AHUD1 <crc32> {"shot":<id>}` when the user runs `aherald --hud-screenshot` (see Screenshot).
  - `AHUD1 <crc32> {"show":{…}}` when the user runs `aherald --hud-show` (see Show a page).
  - `AHUD1 <crc32> {"diag":{"id":<id>}}` when the user runs `aherald --hud-diag`, and
    `{"log":{"id":<id>,"from":<seq>}}` for each page of `aherald --hud-log` (see Diagnostics).
- Nothing else exists. The host ignores anything it receives except `hello`, and `shot`, `shown`
  `diag` and `log` replies to its own requests, and `provisioned` while `--hud-provision` waits for it (see
  Provisioning).

## Screenshot (USB only)

`aherald --hud-screenshot out.png` asks the device on the cable for the frame it shows and writes it
as a PNG (AH-347). It exists only on the serial link: never over Wi-Fi or a relay, and a device answers
it only on the cable. A device that announced `"shot"` in its hello's `caps` takes it; aHerald refuses
at once ("firmware too old") when the last hello since the port opened had no such cap, and otherwise
sends the request and waits. Without a hello since the port opened it holds the request for up to
3 s, as a device the opening resets says hello about 2 s later; a device already running (opening
the port on Linux does not reset it) gets the request then (AH-349, AH-353).

- Host to device: `{"shot":<id>}`. `<id>` is an integer from 1 to 4294967295 that the host picks; the
  device copies it into every reply, so a reply to an earlier request is told apart.
- Device to host, when it has nothing drawn yet or is still sending an earlier screenshot:
  `{"shot":{"id":<id>,"error":"no_frame"}}` or `{"shot":{"id":<id>,"error":"busy"}}`.
- Otherwise `n` chunk records in order, `i` = 0 … `n`−1, possibly between other lines of the device:

  ```json
  {"shot":{"id":7,"w":800,"h":480,"enc":"rle1","crc":"5d1e0b7a","i":0,"n":3,"d":"<base64>"}}
  ```

| Field | Meaning |
| --- | --- |
| `w`, `h` | The frame as the reader sees it: 800 × 480 in landscape, 480 × 800 in portrait, whichever way the device stands. 1 to 800 each. |
| `enc` | `rle1`, the only compression (below). The host refuses any other. |
| `crc` | IEEE CRC-32 of the whole raw frame (below), 8 lowercase hex digits. |
| `i`, `n` | The chunk's index and the number of chunks, 1 to 64. |
| `d` | One piece of the compressed frame in standard base64 (RFC 4648, with padding). Every piece but the last holds exactly 2304 bytes (3072 base64 characters), so a frame line stays under the device's 4096-byte line limit. |

`w`, `h`, `enc`, `crc` and `n` are the same in every chunk of one reply.

**Raw frame.** As Seeed's `Canvas` stores it: `h` rows of `(w + 3) / 4` bytes, four pixels a byte,
the leftmost pixel in the two most significant bits. A pixel is 0 black, 1 dark grey, 2 light grey or 3
white; aHerald writes them as the greys 0, 85, 170 and 255. Bits past `w` at the end of a row carry no
pixel and are ignored (but counted in `crc`).

**`rle1`.** A sequence of packets that decompresses to exactly `h × ((w + 3) / 4)` bytes. A header
byte `c` from `0x00` to `0x7f` is followed by `c + 1` bytes taken as they are; `c` from `0x80` to
`0xff` is followed by one byte that repeats `c − 0x80 + 2` times (2 to 129). A screen that is mostly
white shrinks to a few kilobytes. The reference encoder writes a run packet for 3 or more equal bytes
and literals otherwise (`scripts/make-hud-shot-fixture.py`); any valid packet sequence is accepted.

**Host rules.** The host keeps at most one screenshot in flight and starts the next no sooner than
2 s after the last one started. It drops the whole reply, and reports it damaged, when a chunk comes
out of order, a field disagrees, a piece is not base64 or too long, the decompressed size is wrong or
the CRC fails. It gives up when no chunk came 3 s after the request, or 2 s after the last chunk, or
30 s after the request in all. At 115200 baud a typical screen takes 1–3 s, an incompressible one
about 12 s. A frame line that fails its own CRC is dropped as usual, which leaves a gap and so drops
the reply.

Fixtures: [`tests/fixtures/hud/shot/`](../tests/fixtures/hud/shot/) holds a 158 × 120 frame
(`frame.pgm`), the request (`request.txt`) and the two-chunk reply the reference encoder writes for it
(`reply.txt`), made by `scripts/make-hud-shot-fixture.py`.

## Show a page (USB only)

`aherald --hud-show PAGE [--view N] [--orientation O]` makes the device on the cable show a page, in
a view and an orientation, as if its buttons had been pressed (AH-348); with `--hud-screenshot` it
then takes the screenshot of it. Like the screenshot it exists only on the serial link, needs
`"show"` in the hello's `caps` (aHerald refuses at once when the last hello had none) and changes
nothing the device keeps: no setting or view is written to its flash, so a restart shows what the
buttons last chose.

- Host to device, every field but `id` optional:

  ```json
  {"show":{"id":3,"page":"weather","view":1,"orientation":"portrait"}}
  ```

| Field | Meaning |
| --- | --- |
| `id` | 1 to 4294967295, picked by the host and copied into the answer. |
| `page` | `home`, `dashboard`, `agent`, `usage`, `sessions`, `clock`, `weather`, `settings` or `about` (firmware from HUD-023; an older one ignores it). `usage` is the page its Home calls USAGE; firmware before HUD-062 knows it as `quota` and ignores `usage`, and firmware from HUD-062 still takes `quota` from an older aHerald and answers with `usage`. It is shown as if chosen with the buttons; it also acknowledges a wait that covers the screen. |
| `view` | The page's view, 0 for the first; one past the page's last view shows the last. Without `page`, the page shown now. On `about` (firmware from HUD-051) the views are the screens its OK steps through: 0 About, 1 `SYSTEM` (with the battery and the link, firmware from HUD-052), 2 `LOG`, and from 3 the later screens of `LOG` (3 the second), counted round as its DOWN does; like the other views they are not kept. Firmware with HUD-051 but before HUD-052 had 1 `SYSTEM`, 2 `LINK`, 3 `PROBLEMS`, and its later screens from 4. |
| `orientation` | `landscape` or `portrait` holds that layout, whichever way the device stands, until `auto` hands it back to the accelerometer or the device restarts. |

  An unknown `page` or `orientation`, a `view` that is not a whole number from 0, and unknown fields
  are ignored; the rest of the record still applies.
- Device to host, once the page is drawn and the panel refreshed:

  ```json
  {"shown":{"id":3,"page":"weather","view":1,"orientation":"portrait","auto":false}}
  ```

  `page`, `view` and `orientation` are what the panel shows now (`orientation` is `landscape`,
  `portrait`, `landscape_flipped` or `portrait_flipped`); `auto` says whether the accelerometer
  decides it.
- The host keeps one request in flight and waits 10 s for the answer (a full greyscale refresh takes
  about 2 s). A screenshot taken after the answer shows the new page.

Fixtures: [`tests/fixtures/hud/show/`](../tests/fixtures/hud/show/) holds a request
(`request.txt`) and an answer (`shown.txt`).

## Diagnostics (USB only)

`aherald --hud-diag PATH` asks the device on the cable for its diagnostics and writes them to PATH
as one JSON document (`-` for standard output; AH-367, aHerald-hud HUD-059). It is for measuring the
device (its power draw on battery over a night, what woke it, what failed), not for the user's
data. Like the screenshot it exists only on the serial link and needs `"diag"` in the hello's
`caps`; aHerald refuses at once when the last hello had none.

- Host to device: `{"diag":{"id":5}}`, `id` from 1 to 4294967295, picked by the host.
- Device to host: the answer in one or more parts, each one frame of at most 4096 bytes:

  ```json
  {"diag":{"id":5,"part":0,"of":3,"system":{…},"battery":{…},"link":{…},"power_fields":[…]}}
  {"diag":{"id":5,"part":1,"of":3,"problems_total":1,"problems":[[1765170000,"poll open: ESP_ERR_HTTP_CONNECT"]]}}
  {"diag":{"id":5,"part":2,"of":3,"power":[[1765170300,300,9,-82,6120,3990,99,95,4,12,0,6,5,0,0,-74]]}}
  ```

  `part` counts from 0 to `of` − 1; `of` is at most 32 and the same in every part. The host puts the
  parts together in `part` order into one object: a section that is an array in several parts is
  joined, any other section comes in one part only. Parts of another `id`, and a part already
  taken, are ignored; parts that disagree (another `of`, a section repeated that is not an array)
  fail the request as damaged.
- What a part may hold, checked by the host: section names are lowercase words of at most 24
  characters (letters, digits, `_`); `system`, `battery` and `link` are objects, other sections
  arrays or single values; values are numbers, `true`/`false`, `null`, printable ASCII text of at
  most 64 characters, and arrays and objects of them at most three levels deep with at most 400
  items each. A part outside these limits is dropped. The host reads no field inside a section: what
  the device reports is its own, listed below for the firmware of HUD-059.
- The firmware's sections (HUD-059):
  - `system`: `fw`, `reset` (why it last started: `power_on`, `software`, `panic`, `watchdog`,
    `deep_sleep`, `brownout`, `other`), `uptime_s`, `heap_k`, `heap_min_k`, `psram_k`,
    `stack_used` and `stack_size` (the display task's stack, the most used since boot and its
    size, bytes; firmware from HUD-071, AH-371), `refreshes_full`, `refreshes_partial` (since boot).
  - `battery`: `percent`, `mv`, `ma` (the fuel gauge's average current, negative while it
    discharges), `external` (on the cable), `charging` (on the cable and eco charge lets it
    charge; false on battery, firmware from HUD-064), `run` (the last run on battery, as About
    shows it).
  - `link`: `link` (`usb`, `wifi` or `none`), `token` (whether one is set, never its value), `rssi`
    (dBm while joined, else `null`), `poll_age_s` (since the last poll aHerald answered, else `null`).
  - `problems`: `[time, text]` for each problem kept, oldest first; `time` is Unix seconds, 0 while
    the clock was unknown, and `text` a stage and an error's name, never a password, a token, a URL
    or snapshot content. `problems_total` counts all since the log was cleared.
  - `power_fields` names the columns of `power`; `power` holds one row of whole numbers for each
    period of about 5 minutes, oldest first, kept through deep sleep and restarts other than a power
    loss: `t` (Unix seconds at its end, 0 unknown), `up` (seconds since that boot), `flags` (1 on the
    cable, 2 on the cable with charging allowed, 4 Wi-Fi joined, 8 the first row after a start, 16
    the last before deep sleep), `ma` and `mah` (average current and remaining capacity from the gauge), `mv`, `pct`,
    `still` (% of the period lying still), `held` (% with the CPU held awake for a refresh or a
    beep), `wakes` (times the display loop woke), `full` and `partial` (refreshes), `polls` and
    `failed` (answered and failed polls), `touch` (touch interrupts), `rssi` (dBm, 0 not joined).
- The host keeps one request in flight and waits 15 s for all parts.

Fixtures: [`tests/fixtures/hud/diag/`](../tests/fixtures/hud/diag/) holds a request
(`request.txt`) and a three-part answer (`reply.txt`).

### The debug log

`aherald --hud-log PATH [--since N]` reads the device's debug log: events kept in its ordinary
memory, so a restart other than a power loss keeps them but deep sleep clears them (the problem log
and the power log above keep what matters across sleep). It needs `"log"` in the hello's `caps`.

- Host to device: `{"log":{"id":6,"from":0}}`, `from` the first event's sequence number wanted (0
  for all kept).
- Device to host: one page of the log in parts, checked and put together as the diagnostics' are:

  ```json
  {"log":{"id":6,"part":0,"of":2,"first":1,"next":4,"more":false,"events":[[1,1796713000,1200,3,"start: power_on"],…]}}
  {"log":{"id":6,"part":1,"of":2,"events":[[3,1796713070,71000,3,"poll: 204 in 120 ms"]]}}
  ```

  `first` is the oldest event the device still keeps, `next` the number after the last one sent,
  `more` whether more follow. Each event is `[sequence, Unix seconds (0 unknown), milliseconds since
  its boot, boot, text]`; the text is a stage and what happened, under the same rule as the problem
  log: never a password, a token, a URL, a network's name or snapshot content.
- The host asks page after page from `next` while `more` is true and the page moved on, at most 64
  pages, and writes the events as JSON Lines; `--since` takes up where an earlier run said.

Fixtures: [`tests/fixtures/hud/log/`](../tests/fixtures/hud/log/) holds a request and a two-part
page.

## Wi-Fi (HTTP on the `[remote]` listener)

```text
GET /v1/hud?rev=<last rev seen, 0 at first>
Authorization: Bearer <hud-token>
```

| Reply | When |
| --- | --- |
| `200` with the snapshot (`Content-Type: application/json`) | `rev` differs from the current one |
| `204` | Nothing changed; it also counts as a heartbeat |
| `401` | Missing or wrong token, compared in constant time. The device stops and shows "re-provision". |
| `404` | `[hud]` is off, or switched off in the tray menu |
| `503` | Too many connections, or a relay whose upstream went quiet; retry after the poll interval |

- `hud-token` is separate from the hook token (`remote-token`). It is valid only for `GET /v1/hud`, and
  the hook token is not valid there.
- The poll interval is chosen by the device: 10–15 s on external power, longer on battery.
- No TLS. Bind `[remote]` to loopback or a private address only, as `docs/privacy.md` says for the
  listener today.

## Relay

A relaying aHerald polls `GET /v1/hud` on its `upstream` every 10 s (5 s timeout) with that host's
`hud-token`. It passes the snapshot on unchanged except for:

- `rev`, which it numbers itself (it changes only when the content does);
- `now`, which is the upstream's clock moved on by the time passed since the reply, so `since` and
  `resets` stay consistent across hosts with different clocks.
- `utc_offset`, which is the relaying host's own: the device stands at its desk, not at the
  upstream's.

It serves the result over USB and its own `/v1/hud`, and shows no local sessions. A reply over 2048
bytes, of another `v` or not JSON is refused and the last snapshot kept.

When the upstream stops answering, the relay keeps serving the last snapshot until `stale_after`
seconds have passed since the upstream last confirmed it (`200` or `204`). After that it sends nothing
over USB, not even a heartbeat, and answers `503` on `/v1/hud`, so the device marks its data stale.

## Provisioning (cable only)

- Host to device: `AHUD1 <crc32> {"provision":{"ssid":"…","psk":"…","url":"http://192.168.1.10:47821","token":"…"}}`.
  The user types the SSID and password at the `aherald --hud-provision` prompt; nothing is read from
  saved networks or credential stores.
- The device stores the values in NVS and replies `{"provisioned":true}` or
  `{"provisioned":false,"reason":"…"}`. A device with the `"networks"` cap (AH-356) keeps a list of
  networks: the record adds the network with its `url`, or replaces the one with the same SSID, and
  sets the device's one `token`; it joins the strongest saved network in range. An older device keeps
  only the last one.
- The device never accepts this record over Wi-Fi.
- aHerald checks the values before sending: SSID 1–32 bytes; password empty (open network) or 8–63
  characters; `url` is `http://HOST:PORT`, not loopback; token 64 hex characters. It waits 15 s for the
  answer.
- The port is opened exclusively, so a running resident that holds it must be stopped first
  (`aherald --quit`).

### Saved networks (cable only, AH-356)

A device with the `"networks"` cap answers two more records, on the cable only; aHerald sends them
without waiting for a hello (opening the port on Linux does not reset the device) and says the
firmware is too old when no answer comes within 10 s. An older device ignores them.

- `{"networks":{}}` → `{"networks":[{"ssid":"Home","url":"http://192.168.1.10:47821","open":false},…]}`:
  each saved network's name, the address it polls there and whether it is open. Never a password.
  `aherald --hud-networks` prints them.
- `{"forget":{"ssid":"Home"}}` → `{"forgotten":true}`, or `{"forgotten":false,"reason":"…"}` when the
  device keeps no such network. `aherald --hud-forget-wifi SSID` sends it; the SSID is checked as for
  provisioning. A network the device is joined to is left at once.
