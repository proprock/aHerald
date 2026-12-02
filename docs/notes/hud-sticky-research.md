# Desk HUD on the reTerminal Sticky — research (AH-323)

Research, 2026-12-02. No code was changed. This note answers four questions from the owner:

1. What does the Seeed reTerminal Sticky offer as a base for a HUD, over USB and Wi-Fi?
2. Could the device fetch quota itself if it only got a token from time to time?
3. What is the right shape of a full HUD for aHerald?
4. Can the HUD work when the Sticky sits next to a computer that reaches a cloud Windows workstation
   (running the agent and aHerald) over VPN and RDP?

The follow-up tickets are AH-324 to AH-331 in `TODO.md`. The draft wire format is
[docs/hud-protocol.md](../hud-protocol.md).

## Owner decisions (2026-12-02)

- The HUD builds on Seeed's official
  [OSHW-reTerminal-Sticky](https://github.com/Seeed-Projects/OSHW-reTerminal-Sticky) repository and no
  third-party Sticky firmware.
- The firmware lives in a **separate repository, in C++ on ESP-IDF**. aHerald keeps only the protocol
  specification, its fixtures and the host side.
- Transports: **USB serial**, and **Wi-Fi with the Sticky as the client**: it polls aHerald's
  `GET /v1/hud`.

## Sources

| Source | Revision | Licence | Read |
| --- | --- | --- | --- |
| [Seeed-Projects/OSHW-reTerminal-Sticky](https://github.com/Seeed-Projects/OSHW-reTerminal-Sticky) | `53b67d8`, 2026-11-25 | MIT (software), CC BY-SA 4.0 (schematic) | README files, `examples/esp-idf/`, `firmware/factory/versions.json` |
| [Seeed-Projects/reterminal-sticky-playground-registry](https://github.com/Seeed-Projects/reterminal-sticky-playground-registry) | `main`, 2026-12-02 | — | README |

## 1. Seeed's official repository

- ESP-IDF **v5.4** components shared by the examples:
  - `seeed_epaper`: SSD1677, SSD2677 and UC8179; mono full and partial refresh and 4-level grey; the
    panel is detected at boot;
  - `gt911` (touch), `bq27220` (fuel gauge), `pcf8563` (RTC);
  - `button`: Espressif's, Apache-2.0, patched locally;
  - `debug_logging`.
- Examples:
  - `peripherals`: a self-test of every peripheral;
  - `dashboard`: a six-page application with `board/devices/app/pages/ui` layers, a `Canvas`
    drawing API, swipe and button navigation, a once-a-minute partial refresh, and deep sleep that
    restores the page.
- **Missing:** networking, any host link, and the factory firmware's source. Factory images up to
  v1.2.0 are published as merged binaries only.
- Third-party firmware is published through the playground registry. The registry can build ESP-IDF,
  PlatformIO and Arduino projects from source in CI and offers browser flashing.

Conclusion: the HUD needs its own firmware. Seeed's MIT components and the `dashboard` structure are a
sound base for it.

## 2. A token on the device instead of a host process?

Possible, but not recommended.

- **Feasible.** An ESP32-S3 can call `GET https://api.anthropic.com/api/oauth/usage` with
  `esp_http_client` and the certificate bundle. That is the call `src/claude_usage.rs` makes.
- **Short-lived.** The access token expires within hours (`expiresAt`; aHerald already reports
  "Claude token expired"). "From time to time" would mean every few hours, and only while Claude Code
  runs and refreshes it.
- **Refresh token is out.** Rotating it on the device would log Claude Code out.
- **Exposure.** The access token can run inference on the user's account. In NVS without flash
  encryption anyone with the USB cable can read it.
- **Privacy contract.** `docs/privacy.md` sends the token only to `api.anthropic.com`. Handing it to a
  device is a new transmission of a credential and needs an owner decision.
- **Fragile endpoint.** It is undocumented, and a second poller doubles the chance of `429`.
- **Too little data.** Quota is all it yields: no sessions, no "needs you", no Codex (Codex quota
  comes from `codex app-server`).
- **Unnecessary.** aHerald already holds normalized quota: percentages and reset times. A few hundred
  bytes of finished numbers are simpler and safer than a token, and the device counts down to the
  reset by itself between updates.

## 3. Recommended HUD shape

### aHerald (Rust, `[hud]`, off by default)

1. **A pure `hud` model.** It builds one snapshot from what the resident already has: session states
   from hook activity, and quota from `src/claude_usage.rs`, `src/statusline.rs` and
   `src/usage_service.rs`.
   - It carries a revision that changes only when the content changes.
   - Session labels appear only under the existing opt-ins (`include_folder`,
     `include_session_name`).
   - No I/O; tested on every platform.
2. **Protocol "aHerald HUD v1".** One full snapshot per message, no deltas: an e-paper screen redraws
   anyway. See [docs/hud-protocol.md](../hud-protocol.md).
   - The device sends only `hello`.
   - The protocol has **no** permission, answer or command records.
   - The specification and fixtures live in aHerald; the firmware tests against them.
3. **USB serial on all three OSes, with no new crate.**
   - `termios` through the existing `libc` on macOS and Linux.
   - Win32 comm APIs through the existing `windows` crate (feature `Win32_Devices_Communication`).
   - The port is set in the configuration; DTR and RTS are held low.
   - A worker thread with a bounded queue writes, so hooks never wait.
4. **Wi-Fi: the device polls `GET /v1/hud?rev=N`** on the `[remote]` listener (`src/remote.rs`).
   - It gets `204` when nothing changed, otherwise the snapshot.
   - A short poll fits the listener's 1 s request deadline and 8-connection cap. No long-lived
     connections, and no TLS client on the host.
   - A separate **read-only `hud-token`**: a token taken from the device cannot post hook events.
   - Reaching the device means binding `[remote]` to a private LAN address. There is no TLS, as today.
     This must be documented in `docs/privacy.md`.
5. **Provisioning over the cable.** `aherald --hud-provision` sends the host address, the `hud-token`
   and the Wi-Fi name and password, which the user types. aHerald never reads saved networks or the
   Keychain.
6. **Relay mode.** `[hud] upstream` makes one aHerald poll another's `/v1/hud` and serve the result as
   its own, over USB or `/v1/hud`. Needed for section 4.

### Firmware (separate repository, C++, ESP-IDF v5.4, MIT)

- Base: Seeed's components from `examples/esp-idf/components` and the `dashboard` layering.
- Pages: sessions (state and how long), Claude and Codex quota with a local countdown to reset, and
  "needs you".
- "Stale" and "no link" states after the snapshot's `stale_after`.
- Transports: USB takes priority while the cable carries data; Wi-Fi polls with `esp_http_client`
  every 10–15 s on external power and less often on battery, with light sleep in between.
- Settings in NVS; a buzzer cue on a new `needs_you`.
- Publication through the playground registry is a later, separate step.

## 4. Sticky at the local computer, agent and aHerald in the cloud (VPN + RDP)

Quota belongs to the account, but sessions and "needs you" exist only on the cloud workstation, so data
has to travel from there.

1. **USB through RDP COM-port redirection.** `redirectcomports:i:1` in mstsc, `/serial` in FreeRDP;
   Azure Virtual Desktop and Windows 365 support it too. The Sticky's port on the local computer appears
   as a COM port inside the cloud session, and the cloud aHerald opens it like a local one. No extra
   component.
   - Limits: Microsoft's Windows App on macOS does not redirect serial ports, and corporate policy often
     disables device redirection.
   - To check on hardware: DTR/RTS behaviour through the redirector, and latency. That is AH-330.
2. **Wi-Fi through a local relay.**
   - The Sticky on the local LAN cannot reach the cloud machine: the VPN runs on the computer, not on
     the router.
   - The local aHerald runs in relay mode. It polls the cloud aHerald's `/v1/hud` over the VPN, in the
     same direction as RDP, so it works whenever RDP does. It then serves the Sticky over USB or its own
     `/v1/hud`.
   - The cloud workstation pushing to the local computer usually fails, because there is no return route
     through NAT and the VPN.
3. **Not recommended:** a third-party broker such as ntfy or MQTT (data leaves to a third party), and a
   custom RDP virtual-channel plugin (Windows client only, expensive).

## Risks and open questions

- **USB-serial chip.** The schematic in Seeed's repository
  (`hardware/schematics/reTerminal_Sticky_Schematic_diagram_260609.pdf`, block diagram) shows a WCH
  CH343P bridge on the ESP32-S3R8's UART0. Whether Windows needs WCH's driver, and whether DTR/RTS reset
  the ESP32, must still be confirmed on the board (AH-331).
- **Publishing.** Seeed's
  [Playground registry](https://github.com/Seeed-Projects/reterminal-sticky-playground-registry) builds
  community firmware from source (`build.system: esp-idf`, `version: v5.4`, `target: esp32s3`,
  `CONFIG_APP_REPRODUCIBLE_BUILD=y`) and needs a physical-device test record, so the firmware vendors
  Seeed's components instead of using a submodule (AH-332).
- **No TLS on the LAN.** Session labels and the read-only token are visible on the network when
  `/v1/hud` is bound to a LAN address. TLS can be revisited if the owner wants it.
- **Battery.** Polling cost on the 750 mAh battery is unmeasured; the poll interval is a firmware setting.
- **Session state.** The model can only show what hooks report. "Working" for harnesses without activity
  hooks is limited as on the cards.
