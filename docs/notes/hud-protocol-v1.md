# aHerald HUD protocol v1 — draft (AH-323)

Status: **draft**, nothing implemented. AH-324 freezes it, with fixtures, when the model lands. The
background is in [hud-sticky-research.md](hud-sticky-research.md).

The protocol carries one read-only snapshot of aHerald's state to a desk device. The device can only
announce itself and read. It can never answer an agent, dismiss a card or send a command.

## Snapshot

One JSON object, UTF-8, at most 2048 bytes encoded. Example:

```json
{
  "v": 1,
  "rev": 42,
  "now": 1764672000,
  "stale_after": 60,
  "sessions": [
    {"id": "a1b2c3d4", "harness": "claude", "label": "aHerald", "state": "needs_you", "since": 1764671950},
    {"id": "e5f6a7b8", "harness": "codex", "state": "working", "since": 1764671800}
  ],
  "usage": {
    "claude": {"five_hour": {"used": 23, "resets": 1764680000}, "seven_day": {"used": 41, "resets": 1765000000}},
    "codex": {"five_hour": {"used": 7, "resets": 1764690000}, "seven_day": {"used": 12, "resets": 1765100000}}
  }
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
| `sessions[].label` | Optional, at most 40 characters: the folder name only with `include_folder = true`, the session name only with `include_session_name = true` (the same switches as forwarding). |
| `sessions[].state` | `working`, `needs_you` (permission or input wait), `done` (turn ended) or `idle`. |
| `sessions[].since` | Unix seconds when the state began. |
| `usage.<agent>.<window>` | `used` in whole percent, 0–100; `resets` in Unix seconds. A window aHerald does not know is absent. An agent with no quota source is absent. |

A sender keeps the snapshot within 2048 bytes: it orders sessions `needs_you`, `working`, `done`, `idle`,
then by most recent `since`, and drops sessions from the end. The number dropped goes in
`"more": <n>`.

## USB serial

- Default port settings: 115200 baud, 8N1, no flow control. The host keeps DTR and RTS low.
- One frame per line: `AHUD1 <crc32> <json>\n`. `<crc32>` is the IEEE CRC-32 of the JSON bytes, as 8
  lowercase hex digits. A frame whose CRC or JSON fails is dropped. Lines without the `AHUD1 ` prefix
  are the device's log and are ignored.
- Device to host: `AHUD1 <crc32> {"hello":{"fw":"0.1.0","proto":[1],"w":480,"h":800}}` at boot, and
  again when 3 heartbeats are missed. The host answers with the current snapshot.
- Host to device:
  - the snapshot on every change of `rev`;
  - `AHUD1 <crc32> {"hb":<now>}` every 20 s otherwise.
- Nothing else exists. The host ignores anything it receives except `hello`, and `provisioned` while
  `--hud-provision` waits for it (see Provisioning).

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
| `404` | `[hud]` is off |
| `503` | Too many connections; retry after the poll interval |

- `hud-token` is separate from the hook token (`remote-token`). It is valid only for `GET /v1/hud`, and
  the hook token is not valid there.
- The poll interval is chosen by the device: 10–15 s on external power, longer on battery.
- No TLS. Bind `[remote]` to loopback or a private address only, as `docs/privacy.md` says for the
  listener today.

## Relay

A relaying aHerald polls `GET /v1/hud` on its `upstream` with that host's `hud-token`. It passes the
snapshot on unchanged except for `rev`, which it numbers itself. It serves the result over USB and its
own `/v1/hud`. When the upstream is unreachable it keeps serving the last snapshot, so `stale_after`
marks it stale on the device.

## Provisioning (cable only)

- Host to device: `AHUD1 <crc32> {"provision":{"ssid":"…","psk":"…","url":"http://192.168.1.10:47821","token":"…"}}`.
  The user types the SSID and password at the `aherald --hud-provision` prompt; nothing is read from
  saved networks or credential stores.
- The device stores the values in NVS and replies `{"provisioned":true}` or
  `{"provisioned":false,"reason":"…"}`.
- The device never accepts this record over Wi-Fi.
