use crate::platform::traits::{IpcListener, IpcStream, LocalIpc};
use std::ffi::OsStr;
use std::io::{self, Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::path::Path;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::{
    CloseHandle, DuplicateHandle, GetLastError, ERROR_BROKEN_PIPE, ERROR_FILE_NOT_FOUND,
    ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_PIPE_BUSY, ERROR_PIPE_CONNECTED,
    ERROR_PIPE_NOT_CONNECTED, GENERIC_READ, GENERIC_WRITE, HANDLE, INVALID_HANDLE_VALUE,
    WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::Security::Authorization::{
    ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows_sys::Win32::Security::{PSECURITY_DESCRIPTOR, SECURITY_ATTRIBUTES};
use windows_sys::Win32::Storage::FileSystem::{
    CreateFileW, ReadFile, WriteFile, FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED,
    OPEN_EXISTING, PIPE_ACCESS_DUPLEX,
};
use windows_sys::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, SetNamedPipeHandleState, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_UNLIMITED_INSTANCES, PIPE_WAIT,
};
use windows_sys::Win32::System::Threading::{
    CreateEventW, GetCurrentProcess, GetCurrentThread, WaitForSingleObject, INFINITE,
};
use windows_sys::Win32::System::IO::{
    CancelIoEx, CancelSynchronousIo, GetOverlappedResult, OVERLAPPED,
};

struct SendHandle(HANDLE);
unsafe impl Send for SendHandle {}

const PIPE_PREFIX: &str = r"\\.\pipe\";

pub struct WindowsLocalIpc;

impl WindowsLocalIpc {
    pub fn new() -> Self {
        Self
    }
}

fn to_wide(s: &OsStr) -> Vec<u16> {
    s.encode_wide().chain(std::iter::once(0)).collect()
}

fn pipe_name(path: &Path) -> String {
    let raw = path.to_string_lossy();
    if raw.starts_with(PIPE_PREFIX) {
        raw.into_owned()
    } else {
        let sanitized: String = raw
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        format!("{PIPE_PREFIX}rex-ssh-{sanitized}")
    }
}

fn last_error() -> io::Error {
    io::Error::from_raw_os_error(unsafe { GetLastError() } as i32)
}

fn io_error_from(code: u32) -> io::Error {
    io::Error::from_raw_os_error(code as i32)
}

fn make_security_attributes() -> (SECURITY_ATTRIBUTES, PSECURITY_DESCRIPTOR) {
    // Restrict the pipe to the current user, LocalSystem and Administrators.
    let sddl = to_wide(OsStr::new("D:P(A;;GA;;;SY)(A;;GA;;;BA)(A;;GA;;;IU)"));
    let mut sd: PSECURITY_DESCRIPTOR = std::ptr::null_mut();
    let ok = unsafe {
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            sddl.as_ptr(),
            SDDL_REVISION_1,
            &mut sd,
            std::ptr::null_mut(),
        )
    };
    if ok == 0 {
        return (
            SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: std::ptr::null_mut(),
                bInheritHandle: 0,
            },
            std::ptr::null_mut(),
        );
    }
    (
        SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd,
            bInheritHandle: 0,
        },
        sd,
    )
}

fn create_pipe_instance(name: &str, first: bool) -> io::Result<OwnedHandle> {
    let wide = to_wide(OsStr::new(name));
    let (attrs, sd) = make_security_attributes();
    let mut mode = PIPE_ACCESS_DUPLEX | FILE_FLAG_OVERLAPPED;
    if first {
        mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let handle = unsafe {
        CreateNamedPipeW(
            wide.as_ptr(),
            mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            PIPE_UNLIMITED_INSTANCES,
            64 * 1024,
            64 * 1024,
            0,
            &attrs,
        )
    };
    if !sd.is_null() {
        unsafe {
            windows_sys::Win32::Foundation::LocalFree(sd as _);
        }
    }
    if handle == INVALID_HANDLE_VALUE {
        return Err(last_error());
    }
    Ok(unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) })
}

fn duplicate_current_thread() -> HANDLE {
    let mut dup: HANDLE = std::ptr::null_mut();
    let ok = unsafe {
        DuplicateHandle(
            GetCurrentProcess(),
            GetCurrentThread(),
            GetCurrentProcess(),
            &mut dup,
            0,
            0,
            windows_sys::Win32::Foundation::DUPLICATE_SAME_ACCESS,
        )
    };
    if ok == 0 {
        std::ptr::null_mut()
    } else {
        dup
    }
}

impl LocalIpc for WindowsLocalIpc {
    fn prepare_runtime_dir(&self, dir: &Path) -> Result<(), String> {
        let raw = dir.to_string_lossy();
        if raw.starts_with(PIPE_PREFIX) || raw == r"\\.\pipe" {
            return Ok(());
        }
        std::fs::create_dir_all(dir).map_err(|e| format!("create {} failed: {e}", dir.display()))
    }

    fn connect(&self, socket: &Path) -> io::Result<Box<dyn IpcStream>> {
        let name = pipe_name(socket);
        let wide = to_wide(OsStr::new(&name));
        let mut last_err = None;
        for attempt in 0..20 {
            let handle = unsafe {
                CreateFileW(
                    wide.as_ptr(),
                    GENERIC_READ | GENERIC_WRITE,
                    0,
                    std::ptr::null(),
                    OPEN_EXISTING,
                    FILE_FLAG_OVERLAPPED,
                    std::ptr::null_mut(),
                )
            };
            if handle != INVALID_HANDLE_VALUE {
                let mode = PIPE_READMODE_BYTE;
                unsafe {
                    SetNamedPipeHandleState(handle, &mode, std::ptr::null(), std::ptr::null());
                }
                let owned = unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) };
                return Ok(Box::new(WindowsPipeStream::new(owned)));
            }
            let err = last_error();
            let code = err.raw_os_error().unwrap_or(0) as u32;
            if code == ERROR_PIPE_BUSY || code == ERROR_FILE_NOT_FOUND {
                last_err = Some(err);
            } else {
                return Err(err);
            }
            if attempt < 19 {
                std::thread::sleep(Duration::from_millis(50));
            }
        }
        Err(last_err.unwrap_or_else(|| io::Error::new(io::ErrorKind::NotFound, "pipe not found")))
    }

    fn bind_listener(&self, socket: &Path) -> io::Result<Box<dyn IpcListener>> {
        let name = pipe_name(socket);
        let first = create_pipe_instance(&name, true).map_err(|err| {
            let code = err.raw_os_error().unwrap_or(0) as u32;
            if code == ERROR_PIPE_BUSY || code == ERROR_PIPE_CONNECTED || code == 5 {
                io::Error::new(
                    io::ErrorKind::AddrInUse,
                    format!("bridge is already running at {}", socket.display()),
                )
            } else {
                err
            }
        })?;
        let (tx, rx) = mpsc::channel();
        let (thread_tx, thread_rx) = mpsc::channel::<usize>();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_thread = stop.clone();
        let accept_name = name.clone();
        let join = std::thread::Builder::new()
            .name("rex-ssh-ipc-accept".into())
            .spawn(move || {
                let _ = thread_tx.send(duplicate_current_thread() as usize);
                let mut current = Some(first);
                loop {
                    if stop_thread.load(Ordering::SeqCst) {
                        break;
                    }
                    let handle = match current.take() {
                        Some(h) => h,
                        None => match create_pipe_instance(&accept_name, false) {
                            Ok(h) => h,
                            Err(_) => break,
                        },
                    };
                    let mut overlapped: OVERLAPPED = unsafe { std::mem::zeroed() };
                    let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
                    if event.is_null() {
                        break;
                    }
                    let event = unsafe { OwnedHandle::from_raw_handle(event as RawHandle) };
                    overlapped.hEvent = event.as_raw_handle() as HANDLE;
                    let connected = unsafe {
                        ConnectNamedPipe(handle.as_raw_handle() as HANDLE, &mut overlapped)
                    };
                    if connected == 0 {
                        let code = unsafe { GetLastError() };
                        if code == ERROR_IO_PENDING {
                            let wait = unsafe {
                                WaitForSingleObject(event.as_raw_handle() as HANDLE, INFINITE)
                            };
                            if wait != WAIT_OBJECT_0 {
                                if stop_thread.load(Ordering::SeqCst) {
                                    break;
                                }
                                continue;
                            }
                        } else if code != ERROR_PIPE_CONNECTED {
                            if stop_thread.load(Ordering::SeqCst) {
                                break;
                            }
                            continue;
                        }
                    }
                    if tx.send(Ok(WindowsPipeStream::new(handle))).is_err() {
                        break;
                    }
                }
            })?;
        let thread_handle = SendHandle(thread_rx.recv().unwrap_or(0) as HANDLE);
        Ok(Box::new(WindowsIpcListener {
            rx: Mutex::new(rx),
            nonblocking: AtomicBool::new(false),
            stop,
            thread_handle,
            join: Some(join),
        }))
    }
}

struct WindowsIpcListener {
    rx: Mutex<Receiver<io::Result<WindowsPipeStream>>>,
    nonblocking: AtomicBool,
    stop: Arc<AtomicBool>,
    thread_handle: SendHandle,
    join: Option<JoinHandle<()>>,
}

impl Drop for WindowsIpcListener {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if !self.thread_handle.0.is_null() {
            unsafe {
                CancelSynchronousIo(self.thread_handle.0);
            }
        }
        if let Some(join) = self.join.take() {
            let _ = join.join();
        }
        if !self.thread_handle.0.is_null() {
            unsafe {
                CloseHandle(self.thread_handle.0);
            }
        }
    }
}

impl IpcListener for WindowsIpcListener {
    fn accept_stream(&self) -> io::Result<Box<dyn IpcStream>> {
        let rx = self.rx.lock().unwrap();
        let result = if self.nonblocking.load(Ordering::SeqCst) {
            match rx.try_recv() {
                Ok(r) => r,
                Err(TryRecvError::Empty) => {
                    return Err(io::Error::new(io::ErrorKind::WouldBlock, "no client yet"));
                }
                Err(TryRecvError::Disconnected) => {
                    return Err(io::Error::new(
                        io::ErrorKind::BrokenPipe,
                        "pipe listener stopped",
                    ));
                }
            }
        } else {
            rx.recv()
                .map_err(|_| io::Error::new(io::ErrorKind::BrokenPipe, "pipe listener stopped"))?
        };
        match result {
            Ok(stream) => Ok(Box::new(stream)),
            Err(e) => Err(e),
        }
    }

    fn set_nonblocking_listener(&self, nonblocking: bool) -> io::Result<()> {
        self.nonblocking.store(nonblocking, Ordering::SeqCst);
        Ok(())
    }
}

pub struct WindowsPipeStream {
    handle: Arc<OwnedHandle>,
    read_timeout: Arc<Mutex<Option<Duration>>>,
    write_timeout: Arc<Mutex<Option<Duration>>>,
    closed: AtomicBool,
}

impl WindowsPipeStream {
    fn new(handle: OwnedHandle) -> Self {
        Self {
            handle: Arc::new(handle),
            read_timeout: Arc::new(Mutex::new(None)),
            write_timeout: Arc::new(Mutex::new(None)),
            closed: AtomicBool::new(false),
        }
    }

    fn raw(&self) -> HANDLE {
        self.handle.as_raw_handle() as HANDLE
    }
}

impl Read for WindowsPipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.closed.load(Ordering::SeqCst) {
            return Ok(0);
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let timeout = *self.read_timeout.lock().unwrap();
        let mut overlapped = Box::new(unsafe { std::mem::zeroed::<OVERLAPPED>() });
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(last_error());
        }
        let event = unsafe { OwnedHandle::from_raw_handle(event as RawHandle) };
        overlapped.hEvent = event.as_raw_handle() as HANDLE;
        let mut read = 0u32;
        let ok = unsafe {
            ReadFile(
                self.raw(),
                buf.as_mut_ptr(),
                buf.len().min(u32::MAX as usize) as u32,
                &mut read,
                overlapped.as_mut(),
            )
        };
        if ok == 0 {
            let code = unsafe { GetLastError() };
            if code == 997 {
                match timeout {
                    Some(limit) => {
                        let wait = unsafe {
                            WaitForSingleObject(
                                event.as_raw_handle() as HANDLE,
                                limit.as_millis().min(u32::MAX as u128) as u32,
                            )
                        };
                        if wait == WAIT_TIMEOUT {
                            unsafe {
                                CancelIoEx(self.raw(), overlapped.as_mut());
                                // Wait for cancellation to finish before the
                                // stack/box overlapped storage goes away.
                                let _ = GetOverlappedResult(
                                    self.raw(),
                                    overlapped.as_mut(),
                                    &mut read,
                                    1,
                                );
                            }
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "pipe read timed out",
                            ));
                        }
                        if wait != WAIT_OBJECT_0 {
                            return Err(last_error());
                        }
                    }
                    None => {
                        let wait = unsafe {
                            WaitForSingleObject(event.as_raw_handle() as HANDLE, INFINITE)
                        };
                        if wait != WAIT_OBJECT_0 {
                            return Err(last_error());
                        }
                    }
                }
                let ok =
                    unsafe { GetOverlappedResult(self.raw(), overlapped.as_mut(), &mut read, 0) };
                if ok == 0 {
                    let code = unsafe { GetLastError() };
                    if code == ERROR_BROKEN_PIPE
                        || code == ERROR_PIPE_NOT_CONNECTED
                        || code == ERROR_NO_DATA
                    {
                        self.closed.store(true, Ordering::SeqCst);
                        return Ok(0);
                    }
                    return Err(io_error_from(code));
                }
                return Ok(read as usize);
            }
            if code == ERROR_BROKEN_PIPE
                || code == ERROR_PIPE_NOT_CONNECTED
                || code == ERROR_NO_DATA
            {
                self.closed.store(true, Ordering::SeqCst);
                return Ok(0);
            }
            return Err(io_error_from(code));
        }
        Ok(read as usize)
    }
}

impl Write for WindowsPipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if self.closed.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
        }
        if buf.is_empty() {
            return Ok(0);
        }
        let timeout = *self.write_timeout.lock().unwrap();
        let mut overlapped = Box::new(unsafe { std::mem::zeroed::<OVERLAPPED>() });
        let event = unsafe { CreateEventW(std::ptr::null(), 1, 0, std::ptr::null()) };
        if event.is_null() {
            return Err(last_error());
        }
        let event = unsafe { OwnedHandle::from_raw_handle(event as RawHandle) };
        overlapped.hEvent = event.as_raw_handle() as HANDLE;
        let mut written = 0u32;
        let ok = unsafe {
            WriteFile(
                self.raw(),
                buf.as_ptr(),
                buf.len().min(u32::MAX as usize) as u32,
                &mut written,
                overlapped.as_mut(),
            )
        };
        if ok != 0 {
            return Ok(written as usize);
        }
        let code = unsafe { GetLastError() };
        if code == 997 {
            let wait = unsafe {
                WaitForSingleObject(
                    event.as_raw_handle() as HANDLE,
                    timeout
                        .map(|t| t.as_millis().min(u32::MAX as u128) as u32)
                        .unwrap_or(INFINITE),
                )
            };
            if wait == WAIT_TIMEOUT {
                unsafe {
                    CancelIoEx(self.raw(), overlapped.as_mut());
                    let _ = GetOverlappedResult(
                        self.raw(),
                        overlapped.as_mut(),
                        &mut written,
                        1,
                    );
                }
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pipe write timed out",
                ));
            }
            if wait != WAIT_OBJECT_0 {
                return Err(last_error());
            }
            let ok = unsafe { GetOverlappedResult(self.raw(), overlapped.as_mut(), &mut written, 0) };
            if ok == 0 {
                let code = unsafe { GetLastError() };
                if code == ERROR_BROKEN_PIPE
                    || code == ERROR_PIPE_NOT_CONNECTED
                    || code == ERROR_NO_DATA
                {
                    self.closed.store(true, Ordering::SeqCst);
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
                }
                return Err(io_error_from(code));
            }
            return Ok(written as usize);
        }
        if code == ERROR_BROKEN_PIPE || code == ERROR_PIPE_NOT_CONNECTED || code == ERROR_NO_DATA {
            self.closed.store(true, Ordering::SeqCst);
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
        }
        Err(io_error_from(code))
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

impl IpcStream for WindowsPipeStream {
    fn clone_stream(&self) -> io::Result<Box<dyn IpcStream>> {
        Ok(Box::new(Self {
            handle: self.handle.clone(),
            read_timeout: self.read_timeout.clone(),
            write_timeout: self.write_timeout.clone(),
            closed: AtomicBool::new(false),
        }))
    }

    fn set_nonblocking_mode(&self, nonblocking: bool) -> io::Result<()> {
        if nonblocking {
            Ok(())
        } else {
            Ok(())
        }
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        *self.read_timeout.lock().unwrap() = timeout;
        Ok(())
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        *self.write_timeout.lock().unwrap() = timeout;
        Ok(())
    }
}
