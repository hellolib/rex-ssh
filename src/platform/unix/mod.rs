pub mod clipboard;
pub mod fs;
pub mod ipc;

pub mod process;
pub mod signal;
pub mod terminal;

use crate::platform::native_keyring::{KeyringProbePolicy, NativeCredentialStore};
use crate::platform::traits::{
    Clipboard, CredentialStore, FileSystem, LocalIpc, Platform, ProcessManager, SignalHandler,
    TerminalInput, UrlOpener,
};
use clipboard::UnixClipboard;
use fs::UnixFileSystem;
use ipc::UnixLocalIpc;
use process::UnixProcessManager;
use signal::UnixSignalHandler;
use std::path::{Path, PathBuf};
use terminal::UnixTerminal;

fn fallback_runtime_dir() -> PathBuf {
    std::env::temp_dir().join(format!("rex-ssh-{}", unsafe { libc::getuid() }))
}

pub(crate) fn runtime_dir(xdg_runtime_dir: Option<&Path>, _home: &Path) -> PathBuf {
    match xdg_runtime_dir {
        Some(dir) => dir.join("rex-ssh"),
        None => fallback_runtime_dir(),
    }
}

pub(crate) fn spawn_url_opener(program: &str, url: &str) -> Result<(), String> {
    let mut child = std::process::Command::new(program)
        .arg(url)
        .spawn()
        .map_err(|e| e.to_string())?;
    std::thread::spawn(move || {
        let _ = child.wait();
    });
    Ok(())
}

pub struct UnixPlatform {
    credentials: NativeCredentialStore,
    fs: UnixFileSystem,
    processes: UnixProcessManager,
    terminal: UnixTerminal,
    ipc: UnixLocalIpc,
    urls: Box<dyn UrlOpener>,
    clipboard: UnixClipboard,
    signals: UnixSignalHandler,
}

impl UnixPlatform {
    pub fn new(probe_policy: KeyringProbePolicy, urls: Box<dyn UrlOpener>) -> Self {
        Self {
            credentials: NativeCredentialStore::new(probe_policy),
            fs: UnixFileSystem::new(),
            processes: UnixProcessManager::new(),
            terminal: UnixTerminal::new(),
            ipc: UnixLocalIpc::new(),
            urls,
            clipboard: UnixClipboard::new(),
            signals: UnixSignalHandler::new(),
        }
    }
}

impl Platform for UnixPlatform {
    fn credentials(&self) -> &dyn CredentialStore {
        &self.credentials
    }

    fn fs(&self) -> &dyn FileSystem {
        &self.fs
    }

    fn processes(&self) -> &dyn ProcessManager {
        &self.processes
    }

    fn terminal(&self) -> &dyn TerminalInput {
        &self.terminal
    }

    fn ipc(&self) -> &dyn LocalIpc {
        &self.ipc
    }

    fn urls(&self) -> &dyn UrlOpener {
        self.urls.as_ref()
    }

    fn clipboard(&self) -> &dyn Clipboard {
        &self.clipboard
    }

    fn signals(&self) -> &dyn SignalHandler {
        &self.signals
    }

    fn runtime_dir(&self, xdg_runtime_dir: Option<&Path>, home: &Path) -> PathBuf {
        runtime_dir(xdg_runtime_dir, home)
    }
}
