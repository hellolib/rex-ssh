use crate::keyring_store::{CredentialKind, KeyringError, KeyringStatus};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

/// Credential persistence capability.
///
/// Implementations own platform-specific keyring behavior, including how the
/// backend is probed for availability.
pub trait CredentialStore: Send + Sync {
    fn get(&self, host_id: &str, kind: &CredentialKind) -> Result<Option<String>, KeyringError>;
    fn set(&self, host_id: &str, kind: &CredentialKind, value: &str) -> Result<(), KeyringError>;
    fn delete(&self, host_id: &str, kind: &CredentialKind) -> Result<(), KeyringError>;

    fn delete_host(&self, host_id: &str) -> Result<(), KeyringError> {
        let mut first_err = None;
        for kind in [CredentialKind::Password, CredentialKind::Passphrase] {
            if let Err(e) = self.delete(host_id, &kind) {
                if first_err.is_none() {
                    first_err = Some(e);
                }
            }
        }
        match first_err {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    fn probe(&self) -> KeyringStatus;
}

/// Opaque ownership token for a held file lock. Dropping it releases the lock.
pub trait FileLock: Send + Sync {}

/// Secure file-system operations used by persistent state and SSH config files.
pub trait FileSystem: Send + Sync {
    fn read_to_string(&self, path: &Path) -> std::io::Result<String>;
    fn read_to_string_if_exists(&self, path: &Path) -> std::io::Result<Option<String>>;
    fn write_atomic(&self, path: &Path, data: &[u8], mode: u32) -> std::io::Result<()>;
    fn append_file(&self, path: &Path, data: &[u8], create_mode: u32) -> std::io::Result<()>;
    fn ensure_dir(&self, path: &Path) -> std::io::Result<()>;
    fn ensure_private_dir(&self, path: &Path) -> std::io::Result<()>;
    fn set_mode(&self, path: &Path, mode: u32) -> std::io::Result<()>;
    fn mode(&self, path: &Path) -> Option<u32>;
    fn exists(&self, path: &Path) -> bool;
    fn is_file(&self, path: &Path) -> bool;
    fn remove_file(&self, path: &Path) -> std::io::Result<()>;
    fn read_dir_paths(&self, path: &Path) -> std::io::Result<Vec<PathBuf>>;
    fn remove_dir_all(&self, path: &Path) -> std::io::Result<()>;
    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf>;
    fn lock_exclusive(
        &self,
        lock_path: &Path,
        timeout: Duration,
    ) -> std::io::Result<Box<dyn FileLock>>;
    fn resolve_symlink_target(&self, path: &Path) -> PathBuf;
    fn ensure_symlink(&self, target: &Path, link: &Path) -> Result<(), String>;
}

#[derive(Debug, Clone)]
pub struct ProcessOutput {
    pub success: bool,
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

#[derive(Debug, Clone)]
pub struct TimedProcessOutput {
    pub output: ProcessOutput,
    pub timed_out: bool,
}

#[derive(Debug)]
pub enum ProcessError {
    Spawn(std::io::Error),
    Wait(std::io::Error),
    Io(std::io::Error),
}

impl std::fmt::Display for ProcessError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Spawn(e) | Self::Wait(e) | Self::Io(e) => write!(f, "{e}"),
        }
    }
}

impl std::error::Error for ProcessError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Spawn(e) | Self::Wait(e) | Self::Io(e) => Some(e),
        }
    }
}

/// Child-process execution capability.
pub trait ProcessManager: Send + Sync {
    fn run(&self, command: Command, stdin: Option<&[u8]>) -> Result<ProcessOutput, ProcessError>;
    fn run_with_timeout(
        &self,
        command: Command,
        timeout: Duration,
    ) -> Result<TimedProcessOutput, ProcessError>;
}

/// Controlling-terminal interaction capability (askpass fallback).
pub trait TerminalInput: Send + Sync {
    fn read_secret_from_tty(&self, prompt: &str) -> Result<String, String>;
}

pub trait IpcStream: Read + Write + Send {
    fn clone_stream(&self) -> std::io::Result<Box<dyn IpcStream>>;
    fn set_nonblocking_mode(&self, nonblocking: bool) -> std::io::Result<()>;
    fn set_read_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()>;
    fn set_write_timeout(&self, timeout: Option<Duration>) -> std::io::Result<()>;
}

pub trait IpcListener: Send {
    fn accept_stream(&self) -> std::io::Result<Box<dyn IpcStream>>;
    fn set_nonblocking_listener(&self, nonblocking: bool) -> std::io::Result<()>;
}

/// Local control socket capability used by the panel/bridge protocol.
pub trait LocalIpc: Send + Sync {
    fn prepare_runtime_dir(&self, dir: &Path) -> Result<(), String>;
    fn connect(&self, socket: &Path) -> std::io::Result<Box<dyn IpcStream>>;
    fn bind_listener(&self, socket: &Path) -> std::io::Result<Box<dyn IpcListener>>;
}

pub trait UrlOpener: Send + Sync {
    fn open(&self, url: &str) -> Result<(), String>;
}

/// Text clipboard writer used by the panel (e.g. copying a test error).
pub trait Clipboard: Send + Sync {
    fn write(&self, text: &str) -> Result<(), String>;
}

pub trait SignalHandler: Send + Sync {
    fn install_shutdown_handlers(&self);
    fn shutdown_requested(&self) -> bool;
}

/// Aggregate of all platform capabilities. Business modules depend on this
/// abstraction (or one of its narrower capabilities), never on a concrete OS.
pub trait Platform: Send + Sync {
    fn credentials(&self) -> &dyn CredentialStore;
    fn fs(&self) -> &dyn FileSystem;
    fn processes(&self) -> &dyn ProcessManager;
    fn terminal(&self) -> &dyn TerminalInput;
    fn ipc(&self) -> &dyn LocalIpc;
    fn urls(&self) -> &dyn UrlOpener;
    fn clipboard(&self) -> &dyn Clipboard;
    fn signals(&self) -> &dyn SignalHandler;
    fn runtime_dir(&self, xdg_runtime_dir: Option<&Path>, home: &Path) -> PathBuf;
}
