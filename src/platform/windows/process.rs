use crate::platform::traits::{ProcessError, ProcessManager, ProcessOutput, TimedProcessOutput};
use std::io::{self, Read, Write};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle, RawHandle};
use std::os::windows::process::CommandExt;
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use windows_sys::Win32::Foundation::HANDLE;
use windows_sys::Win32::System::JobObjects::{
    AssignProcessToJobObject, CreateJobObjectW, JobObjectExtendedLimitInformation,
    SetInformationJobObject, TerminateJobObject, JOBOBJECT_EXTENDED_LIMIT_INFORMATION,
    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE,
};
use windows_sys::Win32::System::Threading::{
    CREATE_NO_WINDOW, PROCESS_SET_QUOTA, PROCESS_TERMINATE,
};

pub struct WindowsProcessManager;

impl WindowsProcessManager {
    pub fn new() -> Self {
        Self
    }
}

struct JobHandle {
    handle: OwnedHandle,
}

impl JobHandle {
    fn create() -> Option<Self> {
        let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
        if handle.is_null() {
            return None;
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) };
        let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = unsafe { std::mem::zeroed() };
        info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = unsafe {
            SetInformationJobObject(
                handle.as_raw_handle() as HANDLE,
                JobObjectExtendedLimitInformation,
                &info as *const _ as *const std::ffi::c_void,
                std::mem::size_of::<JOBOBJECT_EXTENDED_LIMIT_INFORMATION>() as u32,
            )
        };
        if ok == 0 {
            return None;
        }
        Some(Self { handle })
    }

    fn assign(&self, child: &Child) -> bool {
        let process = open_process_for_job(child);
        let Some(process) = process else {
            return false;
        };
        let ok = unsafe {
            AssignProcessToJobObject(
                self.handle.as_raw_handle() as HANDLE,
                process.as_raw_handle() as HANDLE,
            )
        };
        ok != 0
    }

    fn terminate(&self) {
        unsafe {
            TerminateJobObject(self.handle.as_raw_handle() as HANDLE, 1);
        }
    }
}

fn open_process_for_job(child: &Child) -> Option<OwnedHandle> {
    let handle = child.as_raw_handle() as HANDLE;
    let process = unsafe {
        windows_sys::Win32::System::Threading::OpenProcess(
            PROCESS_SET_QUOTA | PROCESS_TERMINATE,
            0,
            child.id(),
        )
    };
    if process.is_null() {
        // Fall back to duplicating the child handle we already own.
        let mut dup: HANDLE = std::ptr::null_mut();
        let ok = unsafe {
            windows_sys::Win32::Foundation::DuplicateHandle(
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
                handle,
                windows_sys::Win32::System::Threading::GetCurrentProcess(),
                &mut dup,
                0,
                0,
                windows_sys::Win32::Foundation::DUPLICATE_SAME_ACCESS,
            )
        };
        if ok == 0 {
            return None;
        }
        return Some(unsafe { OwnedHandle::from_raw_handle(dup as RawHandle) });
    }
    Some(unsafe { OwnedHandle::from_raw_handle(process as RawHandle) })
}

struct CapturedIo {
    out_rx: Receiver<Vec<u8>>,
    err_rx: Receiver<Vec<u8>>,
    out_handle: JoinHandle<()>,
    err_handle: JoinHandle<()>,
    write_rx: Option<Receiver<io::Result<()>>>,
    write_handle: Option<JoinHandle<()>>,
}

fn spawn_with_pipes(
    command: &mut Command,
    stdin: Option<Vec<u8>>,
) -> Result<(Child, JobHandle, CapturedIo), ProcessError> {
    command.creation_flags(CREATE_NO_WINDOW);
    command.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command.spawn().map_err(ProcessError::Spawn)?;
    let job = JobHandle::create();
    if let Some(job) = &job {
        let _ = job.assign(&child);
    }
    let stdout = child.stdout.take();
    let stderr = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout {
            let _ = s.read_to_end(&mut buf);
        }
        let _ = out_tx.send(buf);
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr {
            let _ = s.read_to_end(&mut buf);
        }
        let _ = err_tx.send(buf);
    });
    let (write_rx, write_handle) = match stdin {
        Some(data) => {
            let pipe = child.stdin.take();
            let (tx, rx) = mpsc::channel();
            let handle = std::thread::spawn(move || {
                let result = match pipe {
                    Some(mut pipe) => pipe.write_all(&data).and_then(|_| pipe.flush()),
                    None => Ok(()),
                };
                let _ = tx.send(result);
            });
            (Some(rx), Some(handle))
        }
        None => (None, None),
    };
    Ok((
        child,
        job.unwrap_or_else(|| {
            // No job object available; fall back to a no-op handle.
            let handle = unsafe { CreateJobObjectW(std::ptr::null(), std::ptr::null()) };
            JobHandle {
                handle: unsafe { OwnedHandle::from_raw_handle(handle as RawHandle) },
            }
        }),
        CapturedIo {
            out_rx,
            err_rx,
            out_handle,
            err_handle,
            write_rx,
            write_handle,
        },
    ))
}

fn poll_writer(io: &mut CapturedIo, state: &mut Option<io::Result<()>>) {
    if state.is_some() {
        return;
    }
    let Some(rx) = io.write_rx.as_ref() else {
        return;
    };
    match rx.try_recv() {
        Ok(res) => {
            io.write_rx = None;
            *state = Some(res);
            if let Some(handle) = io.write_handle.take() {
                let _ = handle.join();
            }
        }
        Err(TryRecvError::Empty) => {}
        Err(TryRecvError::Disconnected) => {
            io.write_rx = None;
            *state = Some(Err(io::Error::other(
                "stdin writer thread terminated unexpectedly",
            )));
            if let Some(handle) = io.write_handle.take() {
                let _ = handle.join();
            }
        }
    }
}

fn finish_writer(io: &mut CapturedIo, deadline: Instant) -> Option<io::Result<()>> {
    let rx = io.write_rx.take()?;
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .unwrap_or_default();
    match rx.recv_timeout(remaining) {
        Ok(result) => {
            if let Some(handle) = io.write_handle.take() {
                let _ = handle.join();
            }
            Some(result)
        }
        Err(_) => {
            if let Some(handle) = io.write_handle.take() {
                drop(handle);
            }
            None
        }
    }
}

fn recv_output(rx: Receiver<Vec<u8>>, handle: JoinHandle<()>, deadline: Instant) -> Vec<u8> {
    let remaining = deadline
        .checked_duration_since(Instant::now())
        .unwrap_or_default();
    match rx.recv_timeout(remaining) {
        Ok(buf) => {
            let _ = handle.join();
            buf
        }
        Err(_) => {
            drop(handle);
            Vec::new()
        }
    }
}

fn output_from(
    status: std::process::ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
) -> ProcessOutput {
    ProcessOutput {
        success: status.success(),
        code: status.code(),
        stdout,
        stderr,
    }
}

fn kill_job(job: &JobHandle, child: &mut Child) {
    job.terminate();
    let _ = child.kill();
    let _ = child.wait();
}

impl ProcessManager for WindowsProcessManager {
    fn run(
        &self,
        mut command: Command,
        stdin: Option<&[u8]>,
    ) -> Result<ProcessOutput, ProcessError> {
        let (mut child, job, mut io) =
            spawn_with_pipes(&mut command, stdin.map(|data| data.to_vec()))?;
        let mut writer_state = None;
        let status = loop {
            poll_writer(&mut io, &mut writer_state);
            if let Some(Err(_)) = writer_state {
                kill_job(&job, &mut child);
                return Err(ProcessError::Io(match writer_state {
                    Some(Err(e)) => e,
                    _ => unreachable!(),
                }));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => {
                    kill_job(&job, &mut child);
                    return Err(ProcessError::Wait(e));
                }
            }
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        let write_result = if writer_state.is_some() {
            writer_state
        } else {
            finish_writer(&mut io, deadline)
        };
        if let Some(Err(e)) = write_result {
            return Err(ProcessError::Io(e));
        }
        let CapturedIo {
            out_rx,
            err_rx,
            out_handle,
            err_handle,
            ..
        } = io;
        let stdout = recv_output(out_rx, out_handle, deadline);
        let stderr = recv_output(err_rx, err_handle, deadline);
        Ok(output_from(status, stdout, stderr))
    }

    fn run_with_timeout(
        &self,
        mut command: Command,
        timeout: Duration,
    ) -> Result<TimedProcessOutput, ProcessError> {
        let (mut child, job, io) = spawn_with_pipes(&mut command, None)?;
        let start = Instant::now();
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        timed_out = true;
                        kill_job(&job, &mut child);
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    kill_job(&job, &mut child);
                    return Err(ProcessError::Wait(e));
                }
            }
        };
        let deadline = Instant::now() + Duration::from_secs(1);
        let stdout = recv_output(io.out_rx, io.out_handle, deadline);
        let stderr = recv_output(io.err_rx, io.err_handle, deadline);
        let output = match status {
            Some(status) => output_from(status, stdout, stderr),
            None => ProcessOutput {
                success: false,
                code: None,
                stdout,
                stderr,
            },
        };
        Ok(TimedProcessOutput { output, timed_out })
    }
}
