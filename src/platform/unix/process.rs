use crate::platform::traits::{ProcessError, ProcessManager, ProcessOutput, TimedProcessOutput};
use std::io::{self, Read, Write};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver, TryRecvError};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

pub struct UnixProcessManager;

impl UnixProcessManager {
    pub fn new() -> Self {
        Self
    }
}

fn configure_process_group(cmd: &mut Command) {
    use std::os::unix::process::CommandExt;
    unsafe {
        cmd.pre_exec(|| {
            if libc::setpgid(0, 0) != 0 {
                return Err(io::Error::last_os_error());
            }
            Ok(())
        });
    }
}

fn kill_process_tree(pid: i32) {
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
        libc::kill(pid, libc::SIGKILL);
    }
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
) -> Result<(Child, i32, CapturedIo), ProcessError> {
    configure_process_group(command);
    command.stdin(if stdin.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    });
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command.spawn().map_err(ProcessError::Spawn)?;
    let pid = child.id() as i32;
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
        pid,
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
    let result = rx.try_recv();
    match result {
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

impl ProcessManager for UnixProcessManager {
    fn run(
        &self,
        mut command: Command,
        stdin: Option<&[u8]>,
    ) -> Result<ProcessOutput, ProcessError> {
        let (mut child, pid, mut io) =
            spawn_with_pipes(&mut command, stdin.map(|data| data.to_vec()))?;
        let mut writer_state = None;
        let status = loop {
            poll_writer(&mut io, &mut writer_state);
            if let Some(Err(_)) = writer_state {
                kill_process_tree(pid);
                let _ = child.wait();
                return Err(ProcessError::Io(match writer_state {
                    Some(Err(e)) => e,
                    _ => unreachable!(),
                }));
            }
            match child.try_wait() {
                Ok(Some(status)) => break status,
                Ok(None) => std::thread::sleep(Duration::from_millis(10)),
                Err(e) => {
                    kill_process_tree(pid);
                    let _ = child.wait();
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
        let (mut child, pid, io) = spawn_with_pipes(&mut command, None)?;
        let start = Instant::now();
        let mut timed_out = false;
        let status = loop {
            match child.try_wait() {
                Ok(Some(status)) => break Some(status),
                Ok(None) => {
                    if start.elapsed() >= timeout {
                        timed_out = true;
                        kill_process_tree(pid);
                        let _ = child.wait();
                        break None;
                    }
                    std::thread::sleep(Duration::from_millis(20));
                }
                Err(e) => {
                    kill_process_tree(pid);
                    let _ = child.wait();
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_stdin_does_not_deadlock() {
        let data: Vec<u8> = (0..512 * 1024).map(|i| (i % 251) as u8).collect();
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "cat"]);
        let out = UnixProcessManager::new().run(cmd, Some(&data)).unwrap();
        assert!(out.success);
        assert_eq!(out.stdout, data);
    }

    #[test]
    fn timeout_kills_process_tree_and_returns() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "sleep 5"]);
        let start = Instant::now();
        let out = UnixProcessManager::new()
            .run_with_timeout(cmd, Duration::from_millis(100))
            .unwrap();
        assert!(out.timed_out);
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "timeout took {:?}",
            start.elapsed()
        );
    }

    #[test]
    fn run_reaps_child_on_stdin_failure() {
        let mut cmd = Command::new("sh");
        cmd.args(["-c", "exec 0<&-; sleep 5"]);
        let data = vec![b'x'; 1024 * 1024];
        let start = Instant::now();
        let out = UnixProcessManager::new().run(cmd, Some(&data));
        assert!(out.is_err());
        assert!(
            start.elapsed() < Duration::from_secs(2),
            "stdin failure took {:?}",
            start.elapsed()
        );
    }
}
