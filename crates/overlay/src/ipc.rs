//! The endpoint the overlay listens on and its clients connect to (ADR 0057): a named pipe whose ACL
//! names only the current user (Windows), or a socket in a private directory (elsewhere), built as the
//! extension's native-host endpoint is. Both sides check who is at the other end: a client that the
//! endpoint is its user's, and the server that the peer is.
//!
//! The name follows `SSOXY_HOME` when it is set (a test's own home gets its own overlay), and is the
//! user's otherwise.
#[cfg(windows)]
use std::sync::{Arc, Mutex, PoisonError};
use std::{
    io::{self, Read, Write},
    time::Duration,
};

/// A connection, either way round: lines of JSON in each direction ([`crate::protocol`]).
pub struct Conn {
    #[cfg(unix)]
    inner: std::os::unix::net::UnixStream,
    #[cfg(windows)]
    inner: std::fs::File,
    /// How long a read or a write may wait (Windows; a socket has its own, set on it).
    #[cfg(windows)]
    read_timeout: Option<Duration>,
    #[cfg(windows)]
    write_timeout: Option<Duration>,
    /// Set by `shutdown` and shared by the clones: `CancelIoEx` ends only what already waits.
    #[cfg(windows)]
    over: Arc<Mutex<bool>>,
}

impl Conn {
    #[cfg(unix)]
    fn new(inner: std::os::unix::net::UnixStream) -> Self {
        Self { inner }
    }

    #[cfg(windows)]
    fn new(inner: std::fs::File) -> Self {
        Self {
            inner,
            read_timeout: None,
            write_timeout: None,
            over: Arc::default(),
        }
    }

    /// A second handle to the same connection, for a reader and a writer on two threads.
    pub fn try_clone(&self) -> io::Result<Self> {
        #[cfg(unix)]
        return Ok(Self::new(self.inner.try_clone()?));
        #[cfg(windows)]
        return Ok(Self {
            inner: self.inner.try_clone()?,
            read_timeout: self.read_timeout,
            write_timeout: self.write_timeout,
            over: self.over.clone(),
        });
    }

    /// How long a read waits before it fails with `TimedOut`; `None` is for ever. On a socket the
    /// timeout belongs to the socket, and so to every handle to it.
    pub fn set_read_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        #[cfg(unix)]
        return self.inner.set_read_timeout(timeout);
        #[cfg(windows)]
        {
            self.read_timeout = timeout;
            Ok(())
        }
    }

    /// How long a write waits before it fails with `TimedOut`; `None` is for ever.
    pub fn set_write_timeout(&mut self, timeout: Option<Duration>) -> io::Result<()> {
        #[cfg(unix)]
        return self.inner.set_write_timeout(timeout);
        #[cfg(windows)]
        {
            self.write_timeout = timeout;
            Ok(())
        }
    }

    /// Ends the connection for both directions, which wakes a reader blocked on it.
    pub fn shutdown(&self) {
        #[cfg(unix)]
        let _ = self.inner.shutdown(std::net::Shutdown::Both);
        // A pipe has no shutdown: cancel what waits on it, and the last handle closed ends it.
        #[cfg(windows)]
        windows::cancel(self);
    }
}

impl Read for Conn {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        #[cfg(windows)]
        return windows::read(self, buf);
        #[cfg(unix)]
        return (&self.inner).read(buf);
    }
}

impl Write for Conn {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        #[cfg(windows)]
        return windows::write(self, buf);
        #[cfg(unix)]
        return (&self.inner).write(buf);
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

/// A short, stable tag of `SSOXY_HOME` (FNV-1a), empty when it is not set.
fn home_tag() -> String {
    std::env::var("SSOXY_HOME")
        .ok()
        .filter(|h| !h.is_empty())
        .map(|h| {
            let hash = h.bytes().fold(0xcbf2_9ce4_8422_2325_u64, |a, b| {
                (a ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
            });
            format!("-{hash:016x}")
        })
        .unwrap_or_default()
}

#[cfg(unix)]
pub use unix::{Cleanup, Listener, connect, endpoint_dir, listening};
#[cfg(windows)]
pub use windows::{Cleanup, Listener, connect, listening};

#[cfg(unix)]
mod unix {
    use super::*;
    use std::fs::TryLockError;
    use std::os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    };
    use std::path::PathBuf;

    fn uid() -> u32 {
        // SAFETY: getuid has no preconditions and cannot fail.
        unsafe { libc::getuid() }
    }

    /// The directory of the socket: the user's runtime directory when they own it (`/run/user/<uid>`,
    /// as logind makes), else their cache directory. Not `XDG_RUNTIME_DIR`: a program started from a
    /// browser, cron or an IDE can have another environment, and both sides must pick the same path.
    pub fn endpoint_dir() -> io::Result<PathBuf> {
        let run = PathBuf::from(format!("/run/user/{}", uid()));
        let ours = std::fs::metadata(&run).is_ok_and(|m| m.is_dir() && m.uid() == uid());
        let base = if ours {
            run
        } else {
            #[cfg(target_os = "macos")]
            let cache = dirs_home().map(|h| h.join("Library/Caches"));
            #[cfg(not(target_os = "macos"))]
            let cache = dirs_home().map(|h| h.join(".cache"));
            cache.ok_or_else(|| io::Error::other("no runtime or home directory for this user"))?
        };
        Ok(base.join("ssoxy-overlay"))
    }

    fn dirs_home() -> Option<PathBuf> {
        std::env::var_os("HOME")
            .map(PathBuf::from)
            .filter(|h| h.is_absolute())
    }

    fn socket_path() -> io::Result<PathBuf> {
        Ok(endpoint_dir()?.join(format!("overlay{}.sock", home_tag())))
    }

    /// The lock file an overlay holds for as long as it runs. The kernel lets go of the lock when
    /// the process ends, however it ends.
    fn lock_path() -> io::Result<PathBuf> {
        Ok(socket_path()?.with_extension("lock"))
    }

    fn same_user(conn: &UnixStream) -> io::Result<()> {
        if ssoxy_endpoint::peer_uid(conn)? == uid() {
            Ok(())
        } else {
            Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "the ssoxy overlay belongs to another user",
            ))
        }
    }

    pub struct Listener {
        listener: UnixListener,
        /// Held, with its lock, for as long as this overlay runs: of two that start at once, one
        /// takes the lock and the other finds the endpoint taken.
        _lock: std::fs::File,
    }

    /// Takes the socket's file away when it is dropped, so an overlay that exits leaves none behind.
    pub struct Cleanup(Option<PathBuf>);

    impl Drop for Cleanup {
        fn drop(&mut self) {
            if let Some(p) = self.0.take() {
                let _ = std::fs::remove_file(p);
            }
        }
    }

    impl Listener {
        /// Starts listening. `AddrInUse` when another overlay of this user is already listening.
        pub fn bind() -> io::Result<Self> {
            let dir = endpoint_dir()?;
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&dir)?;
            let meta = std::fs::metadata(&dir)?;
            // A directory somebody else made (or opened to others) could hold their socket.
            if meta.uid() != uid() || meta.mode() & 0o077 != 0 {
                std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).map_err(
                    |_| {
                        io::Error::new(
                            io::ErrorKind::PermissionDenied,
                            "the overlay's directory is not private",
                        )
                    },
                )?;
            }
            let path = socket_path()?;
            let lock = std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .mode(0o600)
                .open(lock_path()?)?;
            // `listening` holds this lock for an instant, to see whether another overlay does: look
            // again before saying one does.
            for attempt in 0..3 {
                match lock.try_lock() {
                    Ok(()) => break,
                    Err(TryLockError::WouldBlock) if attempt < 2 => {
                        std::thread::sleep(std::time::Duration::from_millis(5));
                    }
                    Err(TryLockError::WouldBlock) => {
                        return Err(io::Error::new(
                            io::ErrorKind::AddrInUse,
                            "an overlay is starting or running",
                        ));
                    }
                    Err(TryLockError::Error(e)) => return Err(e),
                }
            }
            match UnixStream::connect(&path) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        "an overlay is already running",
                    ));
                }
                // Nobody listens on what is left of a crashed one: take its place.
                Err(e) if e.kind() == io::ErrorKind::ConnectionRefused => {
                    let _ = std::fs::remove_file(&path);
                }
                Err(_) => {}
            }
            let listener = UnixListener::bind(&path)?;
            std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
            Ok(Self {
                listener,
                _lock: lock,
            })
        }

        /// What takes the socket away when it is dropped.
        pub fn cleanup(&self) -> Cleanup {
            Cleanup(socket_path().ok())
        }

        /// The next client of this user. One of another user is dropped, and the next waited for.
        pub fn accept(&mut self) -> io::Result<Conn> {
            loop {
                let (stream, _) = self.listener.accept()?;
                if same_user(&stream).is_ok() {
                    return Ok(Conn::new(stream));
                }
            }
        }
    }

    /// Whether an overlay of this user listens, told without connecting to it: a connection is a
    /// client, which keeps the overlay from its idle exit. The overlay holds its lock for as long as
    /// it runs, so a lock that is taken says it does, and an overlay that was killed (and left its
    /// socket file) is told as gone.
    pub fn listening() -> bool {
        let Ok(path) = lock_path() else { return false };
        // No file: no overlay has run for this user.
        let Ok(file) = std::fs::File::open(path) else {
            return false;
        };
        matches!(file.try_lock_shared(), Err(TryLockError::WouldBlock))
    }

    /// Connects to the overlay of this user, if one listens.
    pub fn connect() -> io::Result<Conn> {
        let stream = UnixStream::connect(socket_path()?)?;
        // Another user who can write to the directory could have put their own socket there.
        same_user(&stream)?;
        Ok(Conn::new(stream))
    }
}

#[cfg(windows)]
mod windows {
    use super::*;
    use ssoxy_endpoint::{PipeSecurity, UserSid, check_owner, wide};
    use std::{
        os::windows::{
            fs::OpenOptionsExt,
            io::{AsRawHandle, FromRawHandle},
        },
        ptr,
    };
    use windows_sys::Win32::{
        Foundation::{
            CloseHandle, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_NO_DATA,
            ERROR_OPERATION_ABORTED, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
            ERROR_PIPE_NOT_CONNECTED, GetLastError, HANDLE, INVALID_HANDLE_VALUE, WAIT_TIMEOUT,
        },
        Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX, ReadFile,
            WriteFile,
        },
        System::{
            IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED},
            Pipes::{
                ConnectNamedPipe, CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS,
                PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT, WaitNamedPipeW,
            },
            Threading::{CreateEventW, WaitForSingleObject},
        },
    };

    /// One overlapped operation, waited for. A pipe opened for overlapped I/O lets one thread read
    /// while another writes on the same connection; a synchronous handle would make the write wait
    /// for the read, which waits for the peer.
    fn overlapped(
        conn: &Conn,
        timeout: Option<Duration>,
        start: impl FnOnce(*mut OVERLAPPED) -> i32,
    ) -> io::Result<usize> {
        let pipe = conn.inner.as_raw_handle();
        // SAFETY: `event` and `ov` live until the operation is over, which `GetOverlappedResult` waits for.
        unsafe {
            let event = CreateEventW(ptr::null(), 1, 0, ptr::null());
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = event;
            let mut n = 0u32;
            // Under the lock `cancel` takes: it finds the operation waiting, or keeps it from
            // starting.
            let start_code = {
                let over = conn.over.lock().unwrap_or_else(PoisonError::into_inner);
                if *over {
                    ERROR_OPERATION_ABORTED
                } else if start(&mut ov) != 0 {
                    0
                } else {
                    GetLastError()
                }
            };
            let started = matches!(start_code, 0 | ERROR_IO_PENDING);
            // Past the timeout the operation is cancelled, and then waited for: it is over, one way
            // or the other, before `ov` and the buffer go.
            let mut timed_out = false;
            if started
                && let Some(t) = timeout
                && WaitForSingleObject(event, t.as_millis().min(u128::from(u32::MAX - 1)) as u32)
                    == WAIT_TIMEOUT
            {
                timed_out = true;
                CancelIoEx(pipe, &ov);
            }
            let code = if !started {
                start_code
            } else if GetOverlappedResult(pipe, &ov, &mut n, 1) != 0 {
                0
            } else {
                GetLastError()
            };
            CloseHandle(event);
            match code {
                0 => Ok(n as usize),
                ERROR_OPERATION_ABORTED if timed_out => Err(io::ErrorKind::TimedOut.into()),
                // The other end hung up: the end of the stream.
                ERROR_BROKEN_PIPE
                | ERROR_PIPE_NOT_CONNECTED
                | ERROR_NO_DATA
                | ERROR_OPERATION_ABORTED => Ok(0),
                c => Err(io::Error::from_raw_os_error(c as i32)),
            }
        }
    }

    /// Waits for a client on a pipe instance made for overlapped I/O.
    fn connect_instance(pipe: &std::fs::File) -> io::Result<()> {
        // SAFETY: as in `overlapped`; here a client that is already there is told by the error, and
        // then no operation was started to wait for.
        unsafe {
            let event = CreateEventW(ptr::null(), 1, 0, ptr::null());
            if event.is_null() {
                return Err(io::Error::last_os_error());
            }
            let mut ov: OVERLAPPED = std::mem::zeroed();
            ov.hEvent = event;
            let mut n = 0u32;
            let result = if ConnectNamedPipe(pipe.as_raw_handle(), &mut ov) != 0 {
                Ok(())
            } else {
                match GetLastError() {
                    ERROR_PIPE_CONNECTED => Ok(()),
                    ERROR_IO_PENDING
                        if GetOverlappedResult(pipe.as_raw_handle(), &ov, &mut n, 1) != 0 =>
                    {
                        Ok(())
                    }
                    c => Err(io::Error::from_raw_os_error(c as i32)),
                }
            };
            CloseHandle(event);
            result
        }
    }

    /// Ends a read that another thread waits in, or is about to start, so that thread lets go of
    /// the connection.
    pub(super) fn cancel(conn: &Conn) {
        let mut over = conn.over.lock().unwrap_or_else(PoisonError::into_inner);
        *over = true;
        // SAFETY: the handle is open for the call; no overlapped is named, so every operation on it ends.
        unsafe { CancelIoEx(conn.inner.as_raw_handle(), ptr::null()) };
    }

    pub(super) fn read(conn: &Conn, buf: &mut [u8]) -> io::Result<usize> {
        let len = buf.len().min(u32::MAX as usize) as u32;
        // SAFETY: `buf` outlives the call, which waits for the read.
        overlapped(conn, conn.read_timeout, |ov| unsafe {
            ReadFile(
                conn.inner.as_raw_handle(),
                buf.as_mut_ptr().cast(),
                len,
                ptr::null_mut(),
                ov,
            )
        })
    }

    pub(super) fn write(conn: &Conn, buf: &[u8]) -> io::Result<usize> {
        let len = buf.len().min(u32::MAX as usize) as u32;
        // SAFETY: `buf` outlives the call, which waits for the write.
        overlapped(conn, conn.write_timeout, |ov| unsafe {
            WriteFile(
                conn.inner.as_raw_handle(),
                buf.as_ptr().cast(),
                len,
                ptr::null_mut(),
                ov,
            )
        })
    }

    /// The current user's SID as a string, asked of Windows once: the dashboard asks for the pipe
    /// every second.
    fn user_sid() -> io::Result<&'static str> {
        static SID: std::sync::OnceLock<String> = std::sync::OnceLock::new();
        if let Some(sid) = SID.get() {
            return Ok(sid);
        }
        let sid = UserSid::current()?.string()?;
        Ok(SID.get_or_init(|| sid))
    }

    /// Pipe names are global to the machine; the SID keeps each user's apart.
    fn pipe_name() -> io::Result<String> {
        Ok(format!(
            r"\\.\pipe\ssoxy-overlay-{}{}",
            user_sid()?,
            home_tag()
        ))
    }

    pub struct Cleanup;

    pub struct Listener {
        name: Vec<u16>,
        security: PipeSecurity,
        /// The pipe instance the next client connects to.
        next: Option<HANDLE>,
    }

    // SAFETY: the handle is only used through `&mut self`, and the security descriptor is read-only.
    unsafe impl Send for Listener {}

    impl Listener {
        /// Starts listening. `AddrInUse` when another overlay of this user is already listening.
        pub fn bind() -> io::Result<Self> {
            let name = wide(pipe_name()?);
            let security = PipeSecurity::current_user_only()?;
            let first = Self::create(&name, &security, true).map_err(|e| {
                if e.kind() == io::ErrorKind::PermissionDenied {
                    io::Error::new(io::ErrorKind::AddrInUse, "an overlay is already running")
                } else {
                    e
                }
            })?;
            Ok(Self {
                name,
                security,
                next: Some(first),
            })
        }

        fn create(name: &[u16], security: &PipeSecurity, first: bool) -> io::Result<HANDLE> {
            let open = PIPE_ACCESS_DUPLEX
                | FILE_FLAG_OVERLAPPED
                | if first {
                    FILE_FLAG_FIRST_PIPE_INSTANCE
                } else {
                    0
                };
            // SAFETY: the name is NUL-terminated and the attributes outlive the call; Windows copies them.
            let h = unsafe {
                CreateNamedPipeW(
                    name.as_ptr(),
                    open,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    PIPE_UNLIMITED_INSTANCES,
                    8192,
                    8192,
                    0,
                    security.as_ptr().cast(),
                )
            };
            if h == INVALID_HANDLE_VALUE {
                Err(io::Error::last_os_error())
            } else {
                Ok(h)
            }
        }

        /// A pipe goes away with its last handle: nothing to take away.
        pub fn cleanup(&self) -> Cleanup {
            Cleanup
        }

        /// Waits for the next client. Another instance is made first, so a client never finds none.
        pub fn accept(&mut self) -> io::Result<Conn> {
            let h = match self.next.take() {
                Some(h) => h,
                None => Self::create(&self.name, &self.security, false)?,
            };
            // SAFETY: `h` is an open handle that nothing else owns.
            let pipe = unsafe { std::fs::File::from_raw_handle(h) };
            // A client that connected before this call is not an error.
            connect_instance(&pipe)?;
            self.next = Self::create(&self.name, &self.security, false).ok();
            Ok(Conn::new(pipe))
        }
    }

    impl Drop for Listener {
        fn drop(&mut self) {
            if let Some(h) = self.next.take() {
                // SAFETY: the pipe instance made for the next client, which nothing else owns.
                unsafe { CloseHandle(h) };
            }
        }
    }

    /// Whether an overlay of this user listens, told without connecting to it: a connection is a
    /// client, which keeps the overlay from its idle exit. Asks Windows whether the pipe has an
    /// instance to connect to; one that is busy still says there is an overlay.
    pub fn listening() -> bool {
        let Ok(name) = pipe_name() else { return false };
        let name = wide(name);
        // SAFETY: a NUL-ended name that lives through the call.
        unsafe { WaitNamedPipeW(name.as_ptr(), 1) != 0 || GetLastError() != ERROR_FILE_NOT_FOUND }
    }

    /// Connects to the overlay of this user, if one listens.
    pub fn connect() -> io::Result<Conn> {
        let name = pipe_name()?;
        let mut tries = 0;
        let pipe = loop {
            match std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .custom_flags(FILE_FLAG_OVERLAPPED)
                .open(&name)
            {
                // The overlay is between two pipe instances.
                Err(e) if e.raw_os_error() == Some(ERROR_PIPE_BUSY as i32) && tries < 20 => {
                    tries += 1
                }
                r => break r?,
            }
            std::thread::sleep(std::time::Duration::from_millis(25));
        };
        check_owner(&pipe)?;
        Ok(Conn::new(pipe))
    }
}
