# AH-337: the `serialport` crate for the HUD's port

Date: 2026-12-02. Compared against `serialport` 4.10.1 (latest on crates.io that day), built with
`default-features = false`.

The decision: keep aHerald's own port code. The owner agreed on 2026-12-02.

## What the current code does

`src/unix/serial.rs` (macOS and Linux) and `src/windows/serial.rs` each:

1. Open the port raw at 115200 8N1, without flow control.
2. Hold it exclusively: `flock` and `TIOCEXCL` on unix, and on Windows a handle that is not shared.
   On drop, `TIOCNXCL` frees the port at once.
3. Keep DTR and RTS low from the first moment, so the open never pulses the lines.
4. Wait until data arrives, the hub's `Waker` fires or a timeout passes, so the worker never polls.
   Unix uses `poll` on the port and a pipe; Windows keeps an overlapped read pending and calls
   `WaitForMultipleObjects` on its event and the waker's event.

Step 4 is most of the per-OS code and the reason the two files exist.

## What `serialport` would cover

| | Current code | `serialport` 4.10.1 |
| --- | --- | --- |
| Raw 8N1 at a set speed | yes | yes |
| Exclusive access | `flock` and `TIOCEXCL`; Windows exclusive handle | the same by default (`set_exclusive`) |
| DTR and RTS low on open | yes | `dtr_on_open(false)`, but its own documentation says Linux still raises DTR for a moment on open |
| A wait that a waker can end | yes | no: reads block up to a timeout; unix exposes the raw fd, Windows opens without `FILE_FLAG_OVERLAPPED` |
| License | the project's | MPL-2.0, not in `deny.toml`'s allowed list |
| New crates | none | `nix` 0.26, a second `windows-sys` (0.52 next to 0.61), `io-kit-sys`, `core-foundation`, `mach2`, `unescaper`, `scopeguard` |
| MSRV | 1.88 | 1.59 |
| Release size, Linux x86_64 | none | +16 KB (a probe program with the project's release profile: opt-level `z`, LTO, one codegen unit, strip, abort) |
| Linux `libudev` | not used | default feature; off with `default-features = false` |

## Conclusion

The crate would replace only steps 1–3, about 60 lines per OS. The wait in step 4 would stay per-OS
code, so the per-OS branches the owner wants to avoid would remain. Switching would also:

- add a license outside the agreed list;
- add a second `windows-sys` major version;
- bring a short DTR pulse on Linux that the current code avoids.

Nothing changes in the code. `tests/hud_serial.rs` stays the contract for the port.
