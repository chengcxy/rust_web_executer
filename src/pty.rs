use std::ffi::{CStr, CString};
use std::io;
use std::os::raw::{c_char, c_int, c_short, c_uint, c_ulong, c_void};

const O_RDWR: c_int = 2;
const O_NOCTTY: c_int = 0x100;
const O_CLOEXEC: c_int = 0x80000;
const TCSANOW: c_int = 0;
const ECHO: u32 = 0o0000010;
const POLLIN: c_short = 0x001;
const POLLHUP: c_short = 0x010;
const POLLERR: c_short = 0x008;
pub const SIGINT: c_int = 2;
pub const SIGKILL: c_int = 9;

#[repr(C)]
struct Termios {
    c_iflag: c_uint,
    c_oflag: c_uint,
    c_cflag: c_uint,
    c_lflag: c_uint,
    c_line: u8,
    c_cc: [u8; 32],
    c_ispeed: c_uint,
    c_ospeed: c_uint,
}

#[repr(C)]
struct PollFd {
    fd: c_int,
    events: c_short,
    revents: c_short,
}

extern "C" {
    fn posix_openpt(flags: c_int) -> c_int;
    fn grantpt(fd: c_int) -> c_int;
    fn unlockpt(fd: c_int) -> c_int;
    fn ptsname_r(fd: c_int, buf: *mut c_char, buflen: usize) -> c_int;
    fn open(path: *const c_char, oflag: c_int, ...) -> c_int;
    fn close(fd: c_int) -> c_int;
    fn read(fd: c_int, buf: *mut c_void, count: usize) -> isize;
    fn write(fd: c_int, buf: *const c_void, count: usize) -> isize;
    fn tcgetattr(fd: c_int, termios_p: *mut Termios) -> c_int;
    fn tcsetattr(fd: c_int, optional_actions: c_int, termios_p: *const Termios) -> c_int;
    fn poll(fds: *mut PollFd, nfds: c_ulong, timeout: c_int) -> c_int;
    fn kill(pid: c_int, sig: c_int) -> c_int;
}

/// Manages a Linux pseudoterminal pair so inferior Rust programs have
/// clean, unbuffered stdout/stderr and interactive stdin completely separated
/// from GDB/MI protocol streams.
pub struct Pty {
    master_fd: c_int,
    slave_fd: c_int,
    slave_path: String,
}

impl Pty {
    pub fn open() -> io::Result<Self> {
        unsafe {
            let master_fd = posix_openpt(O_RDWR | O_NOCTTY | O_CLOEXEC);
            if master_fd < 0 {
                return Err(io::Error::last_os_error());
            }
            if grantpt(master_fd) != 0 {
                let err = io::Error::last_os_error();
                close(master_fd);
                return Err(err);
            }
            if unlockpt(master_fd) != 0 {
                let err = io::Error::last_os_error();
                close(master_fd);
                return Err(err);
            }

            let mut buf = [0u8; 256];
            if ptsname_r(master_fd, buf.as_mut_ptr() as *mut c_char, buf.len()) != 0 {
                let err = io::Error::last_os_error();
                close(master_fd);
                return Err(err);
            }
            let slave_path = CStr::from_ptr(buf.as_ptr() as *const c_char)
                .to_string_lossy()
                .into_owned();

            // Hold an open slave handle so reading master_fd does not hit EIO
            // before GDB starts the inferior or after the inferior exits.
            let c_path = CString::new(slave_path.as_str())
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "invalid pts path"))?;
            let slave_fd = open(c_path.as_ptr(), O_RDWR | O_NOCTTY | O_CLOEXEC);
            if slave_fd < 0 {
                let err = io::Error::last_os_error();
                close(master_fd);
                return Err(err);
            }

            // Disable local echo on the PTY so stdin lines sent from the Web UI
            // are not echoed back as duplicate stdout.
            let mut termios: Termios = std::mem::zeroed();
            if tcgetattr(slave_fd, &mut termios) == 0 {
                termios.c_lflag &= !ECHO;
                let _ = tcsetattr(slave_fd, TCSANOW, &termios);
            }

            Ok(Pty {
                master_fd,
                slave_fd,
                slave_path,
            })
        }
    }

    pub fn slave_path(&self) -> &str {
        &self.slave_path
    }

    pub fn master_fd(&self) -> c_int {
        self.master_fd
    }

    pub fn write_input(&self, data: &[u8]) -> io::Result<()> {
        let mut written = 0;
        while written < data.len() {
            let n = unsafe {
                write(
                    self.master_fd,
                    data[written..].as_ptr() as *const c_void,
                    data.len() - written,
                )
            };
            if n < 0 {
                let err = io::Error::last_os_error();
                if err.kind() == io::ErrorKind::Interrupted {
                    continue;
                }
                return Err(err);
            }
            written += n as usize;
        }
        Ok(())
    }
}

impl Drop for Pty {
    fn drop(&mut self) {
        unsafe {
            close(self.slave_fd);
            close(self.master_fd);
        }
    }
}

/// Polls a raw file descriptor for readable data with a millisecond timeout.
/// Returns `Ok(Some(bytes))` if data was read, `Ok(None)` on timeout,
/// or `Err` if closed/hung up.
pub fn poll_read_fd(fd: c_int, timeout_ms: i32) -> Result<Option<Vec<u8>>, ()> {
    let mut pfd = PollFd {
        fd,
        events: POLLIN,
        revents: 0,
    };
    let ret = unsafe { poll(&mut pfd, 1, timeout_ms) };
    if ret < 0 {
        let err = io::Error::last_os_error();
        if err.kind() == io::ErrorKind::Interrupted {
            return Ok(None);
        }
        return Err(());
    }
    if ret == 0 {
        return Ok(None);
    }
    if (pfd.revents & POLLIN) != 0 {
        let mut buf = [0u8; 4096];
        let n = unsafe { read(fd, buf.as_mut_ptr() as *mut c_void, buf.len()) };
        if n > 0 {
            return Ok(Some(buf[..n as usize].to_vec()));
        }
        return Err(());
    }
    if (pfd.revents & (POLLHUP | POLLERR)) != 0 {
        return Err(());
    }
    Ok(None)
}

pub fn send_signal(pid: i32, sig: c_int) -> bool {
    if pid <= 0 {
        return false;
    }
    unsafe { kill(pid, sig) == 0 }
}
