//! A serial port for the desk HUD on macOS and Linux: raw 115200 8N1, DTR and RTS cleared, and a
//! wait that ends on data, on a [`Waker`] or at a timeout, so the worker never polls.
use std::{
    ffi::CString,
    io,
    os::fd::{AsRawFd, FromRawFd, OwnedFd},
    time::{Duration, Instant},
};

/// What ended a [`Port::wait`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Ready {
    Readable,
    Woken,
    Timeout,
}

/// Wakes a thread blocked in [`Port::wait`] or [`Waker::wait`] from any other thread.
pub struct Waker {
    read: OwnedFd,
    write: OwnedFd,
}

fn last_error() -> io::Error {
    io::Error::last_os_error()
}

fn set_flags(fd: &OwnedFd, add: libc::c_int) -> io::Result<()> {
    // SAFETY: `fd` is an open descriptor owned by the caller; F_GETFL/F_SETFL only read and set
    // its status flags.
    unsafe {
        let flags = libc::fcntl(fd.as_raw_fd(), libc::F_GETFL);
        if flags < 0 || libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | add) < 0 {
            return Err(last_error());
        }
        if libc::fcntl(fd.as_raw_fd(), libc::F_SETFD, libc::FD_CLOEXEC) < 0 {
            return Err(last_error());
        }
    }
    Ok(())
}

fn millis(timeout: Duration) -> libc::c_int {
    timeout.as_millis().min(libc::c_int::MAX as u128) as libc::c_int
}

impl Waker {
    pub fn new() -> io::Result<Self> {
        let mut fds = [0; 2];
        // SAFETY: `fds` has room for the two descriptors `pipe` writes.
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(last_error());
        }
        // SAFETY: `pipe` succeeded, so both are new descriptors that nothing else owns.
        let (read, write) = unsafe { (OwnedFd::from_raw_fd(fds[0]), OwnedFd::from_raw_fd(fds[1])) };
        set_flags(&read, libc::O_NONBLOCK)?;
        set_flags(&write, libc::O_NONBLOCK)?;
        Ok(Self { read, write })
    }

    /// Makes the next or current wait return [`Ready::Woken`]. Never blocks.
    pub fn wake(&self) {
        // SAFETY: writes one byte from a live buffer to the owned, non-blocking pipe; a full pipe
        // (EAGAIN) already holds a wake-up.
        unsafe {
            libc::write(self.write.as_raw_fd(), [1u8].as_ptr().cast(), 1);
        }
    }

    fn drain(&self) {
        let mut buffer = [0u8; 64];
        // SAFETY: reads into a live local buffer from the owned, non-blocking pipe until empty.
        while unsafe {
            libc::read(
                self.read.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        } > 0
        {}
    }

    /// Waits for a wake-up or the timeout; `None` waits for a wake-up only.
    pub fn wait(&self, timeout: Option<Duration>) -> Ready {
        let mut fds = [libc::pollfd {
            fd: self.read.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        }];
        let timeout = timeout.map_or(-1, millis);
        // SAFETY: `fds` is a live array of one entry for the duration of the call.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 1, timeout) };
        if n > 0 {
            self.drain();
            Ready::Woken
        } else {
            Ready::Timeout
        }
    }
}

pub struct Port {
    fd: OwnedFd,
}

impl Port {
    /// Opens `path` as a raw 115200 8N1 port with DTR and RTS cleared. A device that has no modem
    /// lines (a pseudo-terminal) is used as it is.
    pub fn open(path: &str) -> io::Result<Self> {
        let path = CString::new(path).map_err(|_| io::Error::from(io::ErrorKind::InvalidInput))?;
        // SAFETY: `path` is a NUL-terminated string that outlives the call.
        let raw = unsafe {
            libc::open(
                path.as_ptr(),
                libc::O_RDWR | libc::O_NOCTTY | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if raw < 0 {
            return Err(last_error());
        }
        // SAFETY: `open` succeeded, so `raw` is a new descriptor that nothing else owns.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        // SAFETY: `termios` is plain data filled by `tcgetattr` before use; every call gets the
        // open descriptor and a pointer to that live value.
        unsafe {
            let mut termios: libc::termios = std::mem::zeroed();
            if libc::tcgetattr(raw, &mut termios) != 0 {
                return Err(last_error());
            }
            libc::cfmakeraw(&mut termios);
            termios.c_cflag |= libc::CLOCAL | libc::CREAD;
            termios.c_cflag &= !(libc::HUPCL | libc::CRTSCTS | libc::CSTOPB | libc::PARENB);
            termios.c_cc[libc::VMIN] = 0;
            termios.c_cc[libc::VTIME] = 0;
            if libc::cfsetispeed(&mut termios, libc::B115200) != 0
                || libc::cfsetospeed(&mut termios, libc::B115200) != 0
                || libc::tcsetattr(raw, libc::TCSANOW, &termios) != 0
            {
                return Err(last_error());
            }
            // One holder at a time. An advisory lock refuses another aHerald on every Unix; a
            // macOS pseudo-terminal ignores TIOCEXCL, which only keeps other programs out.
            if libc::flock(raw, libc::LOCK_EX | libc::LOCK_NB) != 0 {
                let error = last_error();
                return Err(if error.kind() == io::ErrorKind::WouldBlock {
                    io::Error::from_raw_os_error(libc::EBUSY)
                } else {
                    error
                });
            }
            if libc::ioctl(raw, libc::TIOCEXCL as _) != 0 {
                return Err(last_error());
            }
            let lines: libc::c_int = libc::TIOCM_DTR | libc::TIOCM_RTS;
            // A pseudo-terminal has no modem lines; that is not an error here.
            libc::ioctl(raw, libc::TIOCMBIC as _, &lines);
        }
        Ok(Self { fd })
    }

    /// Waits until the port has data, the waker is woken or `timeout` passes.
    pub fn wait(&mut self, waker: &Waker, timeout: Duration) -> io::Result<Ready> {
        let mut fds = [
            libc::pollfd {
                fd: self.fd.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
            libc::pollfd {
                fd: waker.read.as_raw_fd(),
                events: libc::POLLIN,
                revents: 0,
            },
        ];
        // SAFETY: `fds` is a live array of two entries for the duration of the call.
        let n = unsafe { libc::poll(fds.as_mut_ptr(), 2, millis(timeout)) };
        if n < 0 {
            let error = last_error();
            return if error.kind() == io::ErrorKind::Interrupted {
                Ok(Ready::Timeout)
            } else {
                Err(error)
            };
        }
        if fds[1].revents != 0 {
            waker.drain();
            return Ok(Ready::Woken);
        }
        // A device unplugged (or a pseudo-terminal whose other end closed) hangs up.
        if fds[0].revents & (libc::POLLERR | libc::POLLNVAL | libc::POLLHUP) != 0 {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe));
        }
        Ok(if fds[0].revents != 0 {
            Ready::Readable
        } else {
            Ready::Timeout
        })
    }

    /// Reads what is there; `Ok(0)` when nothing is. With `VMIN` and `VTIME` at zero a terminal
    /// answers an empty read with 0, not EAGAIN, so a hang-up is found by [`Port::wait`] instead.
    pub fn read(&mut self, buffer: &mut [u8]) -> io::Result<usize> {
        // SAFETY: reads at most `buffer.len()` bytes into the live buffer from the owned port.
        let n = unsafe {
            libc::read(
                self.fd.as_raw_fd(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
            )
        };
        if n >= 0 {
            return Ok(n as usize);
        }
        let error = last_error();
        match error.kind() {
            io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted => Ok(0),
            _ => Err(error),
        }
    }

    /// Writes all of `bytes` within `limit`.
    pub fn write_all(&mut self, mut bytes: &[u8], limit: Duration) -> io::Result<()> {
        let deadline = Instant::now() + limit;
        while !bytes.is_empty() {
            // SAFETY: writes from the live slice to the owned port.
            let n = unsafe { libc::write(self.fd.as_raw_fd(), bytes.as_ptr().cast(), bytes.len()) };
            if n > 0 {
                bytes = &bytes[n as usize..];
                continue;
            }
            let error = last_error();
            if !matches!(
                error.kind(),
                io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
            ) {
                return Err(error);
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(io::Error::from(io::ErrorKind::TimedOut));
            }
            let mut fds = [libc::pollfd {
                fd: self.fd.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            }];
            // SAFETY: `fds` is a live array of one entry for the duration of the call.
            unsafe { libc::poll(fds.as_mut_ptr(), 1, millis(left)) };
        }
        Ok(())
    }
}

impl Drop for Port {
    fn drop(&mut self) {
        // Exclusive mode belongs to the terminal, not to this descriptor: it would outlive the
        // close while anything else keeps the terminal open, and keep the port busy.
        // SAFETY: an ioctl without arguments on the live, owned descriptor.
        unsafe {
            libc::ioctl(self.fd.as_raw_fd(), libc::TIOCNXCL as _);
        }
    }
}
