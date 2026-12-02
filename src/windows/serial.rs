//! A serial port for the desk HUD on Windows: raw 115200 8N1, DTR and RTS cleared, overlapped
//! I/O so a wait ends on data, on a [`Waker`] or at a timeout, and the worker never polls.
use crate::local::{Handle, wide};
use std::{
    io,
    time::{Duration, Instant},
};
use windows::{
    Win32::{
        Devices::Communication::*,
        Foundation::*,
        Storage::FileSystem::*,
        System::{IO::*, Threading::*},
    },
    core::PCWSTR,
};

/// What ended a [`Port::wait`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    Readable,
    Woken,
    Timeout,
}

fn os_error(e: windows::core::Error) -> io::Error {
    io::Error::from_raw_os_error(e.code().0 & 0xffff)
}

fn millis(timeout: Duration) -> u32 {
    timeout.as_millis().min(u128::from(INFINITE - 1)) as u32
}

fn new_event() -> io::Result<Handle> {
    // SAFETY: plain manual-reset event creation; the handle is owned and closed by `Handle`.
    unsafe { CreateEventW(None, true, false, None) }
        .map(Handle)
        .map_err(os_error)
}

/// Wakes a thread blocked in [`Port::wait`] or [`Waker::wait`] from any other thread.
pub struct Waker(Handle);
// SAFETY: an event handle may be signalled and waited on from any thread.
unsafe impl Send for Waker {}
// SAFETY: as for Send; the handle is only signalled, reset and waited on.
unsafe impl Sync for Waker {}

impl Waker {
    pub fn new() -> io::Result<Self> {
        new_event().map(Self)
    }

    /// Makes the next or current wait return [`Ready::Woken`]. Never blocks.
    pub fn wake(&self) {
        // SAFETY: the owned event handle is valid for the lifetime of `self`.
        unsafe {
            let _ = SetEvent(self.0.0);
        }
    }

    fn reset(&self) {
        // SAFETY: the owned event handle is valid for the lifetime of `self`.
        unsafe {
            let _ = ResetEvent(self.0.0);
        }
    }

    /// Waits for a wake-up or the timeout; `None` waits for a wake-up only.
    pub fn wait(&self, timeout: Option<Duration>) -> Ready {
        let timeout = timeout.map_or(INFINITE, millis);
        // SAFETY: waits on the owned, valid event handle.
        let woken = unsafe { WaitForSingleObject(self.0.0, timeout) } == WAIT_OBJECT_0;
        if woken {
            self.reset();
            Ready::Woken
        } else {
            Ready::Timeout
        }
    }
}

/// A read kept pending across waits: its buffer and OVERLAPPED live in a box, so their addresses
/// stay fixed while Windows writes to them.
struct Pending {
    overlapped: OVERLAPPED,
    buffer: [u8; 256],
    event: Handle,
    active: bool,
    /// Bytes of a completed read not yet handed out.
    ready: usize,
}

pub struct Port {
    handle: Handle,
    read: Box<Pending>,
}
// SAFETY: the port is used by one thread at a time; its handles may move between threads.
unsafe impl Send for Port {}

impl Port {
    /// Opens `name` (`COM5`, or a `\\.\` path) as a raw 115200 8N1 port with DTR and RTS cleared.
    pub fn open(name: &str) -> io::Result<Self> {
        let path = if name.starts_with(r"\\") {
            name.to_owned()
        } else {
            format!(r"\\.\{name}")
        };
        let path = wide(&path);
        // SAFETY: `path` is a NUL-terminated wide string that outlives the call; no security
        // attributes or template.
        let handle = unsafe {
            CreateFileW(
                PCWSTR(path.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_MODE(0),
                None,
                OPEN_EXISTING,
                FILE_FLAG_OVERLAPPED,
                None,
            )
        }
        .map(Handle)
        .map_err(os_error)?;
        // SAFETY: `dcb` and `timeouts` are live locals passed by pointer to calls on the open
        // port handle.
        unsafe {
            let mut dcb = DCB {
                DCBlength: std::mem::size_of::<DCB>() as u32,
                ..Default::default()
            };
            GetCommState(handle.0, &mut dcb).map_err(os_error)?;
            dcb.BaudRate = 115_200;
            dcb.ByteSize = 8;
            dcb.Parity = NOPARITY;
            dcb.StopBits = ONESTOPBIT;
            // fBinary on; parity check, CTS/DSR flow, DTR and RTS control, XON/XOFF all off.
            dcb._bitfield = 1;
            SetCommState(handle.0, &dcb).map_err(os_error)?;
            // A read returns as soon as any byte is there and otherwise stays pending.
            let timeouts = COMMTIMEOUTS {
                ReadIntervalTimeout: 0,
                ReadTotalTimeoutMultiplier: 0,
                ReadTotalTimeoutConstant: 0,
                WriteTotalTimeoutMultiplier: 0,
                WriteTotalTimeoutConstant: 0,
            };
            SetCommTimeouts(handle.0, &timeouts).map_err(os_error)?;
            let _ = EscapeCommFunction(handle.0, CLRDTR);
            let _ = EscapeCommFunction(handle.0, CLRRTS);
        }
        let event = new_event()?;
        let read = Box::new(Pending {
            overlapped: OVERLAPPED {
                hEvent: event.0,
                ..Default::default()
            },
            buffer: [0; 256],
            event,
            active: false,
            ready: 0,
        });
        Ok(Self { handle, read })
    }

    /// Starts a read if none is pending. A read that completes at once is kept as `ready`.
    fn arm(&mut self) -> io::Result<()> {
        if self.read.active || self.read.ready > 0 {
            return Ok(());
        }
        let pending = &mut *self.read;
        pending.overlapped = OVERLAPPED {
            hEvent: pending.event.0,
            ..Default::default()
        };
        let mut count = 0;
        // SAFETY: the buffer and OVERLAPPED live in the box owned by `self`, which cancels and
        // drains the read before dropping them.
        match unsafe {
            ReadFile(
                self.handle.0,
                Some(&mut pending.buffer),
                Some(&mut count),
                Some(&mut pending.overlapped),
            )
        } {
            Ok(()) => pending.ready = count as usize,
            Err(e) if e.code() == windows::core::HRESULT::from_win32(ERROR_IO_PENDING.0) => {
                pending.active = true;
            }
            Err(e) => return Err(os_error(e)),
        }
        Ok(())
    }

    /// Waits until the port has data, the waker is woken or `timeout` passes.
    pub fn wait(&mut self, waker: &Waker, timeout: Duration) -> io::Result<Ready> {
        self.arm()?;
        if self.read.ready > 0 {
            return Ok(Ready::Readable);
        }
        // SAFETY: both handles are owned and valid for the duration of the wait.
        let signalled = unsafe {
            WaitForMultipleObjects(&[self.read.event.0, waker.0.0], false, millis(timeout))
        };
        if signalled == WAIT_OBJECT_0 {
            Ok(Ready::Readable)
        } else if signalled.0 == WAIT_OBJECT_0.0 + 1 {
            waker.reset();
            Ok(Ready::Woken)
        } else if signalled == WAIT_TIMEOUT {
            Ok(Ready::Timeout)
        } else {
            Err(io::Error::last_os_error())
        }
    }

    /// Hands out what a completed read brought; `Ok(0)` when it has not completed.
    pub fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        if self.read.active {
            let mut count = 0;
            // SAFETY: asks, without waiting, about the read whose OVERLAPPED lives in `self.read`.
            match unsafe {
                GetOverlappedResult(self.handle.0, &self.read.overlapped, &mut count, false)
            } {
                Ok(()) => {
                    self.read.active = false;
                    self.read.ready = count as usize;
                }
                Err(e) if e.code() == windows::core::HRESULT::from_win32(ERROR_IO_INCOMPLETE.0) => {
                    return Ok(0);
                }
                Err(e) => {
                    self.read.active = false;
                    return Err(os_error(e));
                }
            }
        }
        let n = self.read.ready.min(buffer.len());
        buffer[..n].copy_from_slice(&self.read.buffer[..n]);
        self.read.buffer.copy_within(n..self.read.ready, 0);
        self.read.ready -= n;
        Ok(n)
    }

    /// Writes all of `bytes` within `limit`.
    pub fn write_all(&mut self, bytes: &[u8], limit: Duration) -> io::Result<()> {
        let deadline = Instant::now() + limit;
        let event = new_event()?;
        let mut offset = 0;
        while offset < bytes.len() {
            let mut overlapped = OVERLAPPED {
                hEvent: event.0,
                ..Default::default()
            };
            let mut count = 0;
            // SAFETY: `overlapped`, `count` and `bytes` outlive the write: a write still pending at
            // the deadline is cancelled and drained before this frame returns.
            unsafe {
                match WriteFile(
                    self.handle.0,
                    Some(&bytes[offset..]),
                    Some(&mut count),
                    Some(&mut overlapped),
                ) {
                    Ok(()) => {}
                    Err(e)
                        if e.code() == windows::core::HRESULT::from_win32(ERROR_IO_PENDING.0) =>
                    {
                        let left = deadline.saturating_duration_since(Instant::now());
                        if WaitForSingleObject(event.0, millis(left)) != WAIT_OBJECT_0 {
                            let _ = CancelIoEx(self.handle.0, Some(&overlapped));
                            let _ =
                                GetOverlappedResult(self.handle.0, &overlapped, &mut count, true);
                            return Err(io::Error::from(io::ErrorKind::TimedOut));
                        }
                        GetOverlappedResult(self.handle.0, &overlapped, &mut count, false)
                            .map_err(os_error)?;
                    }
                    Err(e) => return Err(os_error(e)),
                }
            }
            if count == 0 {
                return Err(io::Error::from(io::ErrorKind::WriteZero));
            }
            offset += count as usize;
        }
        Ok(())
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        if self.read.active {
            let mut count = 0;
            // SAFETY: cancels the pending read and waits for it to finish, so Windows no longer
            // refers to the boxed buffer and OVERLAPPED when they are freed.
            unsafe {
                let _ = CancelIoEx(self.handle.0, Some(&self.read.overlapped));
                let _ = GetOverlappedResult(self.handle.0, &self.read.overlapped, &mut count, true);
            }
        }
    }
}
