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
use clipboard::WindowsClipboard;
use fs::WindowsFileSystem;
use ipc::WindowsLocalIpc;
use process::WindowsProcessManager;
use signal::WindowsSignalHandler;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use terminal::WindowsTerminal;

struct WindowsUrlOpener;

impl UrlOpener for WindowsUrlOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        let mut cmd = std::process::Command::new("cmd");
        cmd.args(["/C", "start", "", url]);
        cmd.creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW);
        let mut child = cmd.spawn().map_err(|e| e.to_string())?;
        std::thread::spawn(move || {
            let _ = child.wait();
        });
        Ok(())
    }
}

pub(crate) fn runtime_dir(_xdg_runtime_dir: Option<&Path>, home: &Path) -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(|| home.join("AppData").join("Local"));
    base.join("Temp").join("rex-ssh")
}

pub struct WindowsPlatform {
    credentials: NativeCredentialStore,
    fs: WindowsFileSystem,
    processes: WindowsProcessManager,
    terminal: WindowsTerminal,
    ipc: WindowsLocalIpc,
    urls: WindowsUrlOpener,
    clipboard: WindowsClipboard,
    signals: WindowsSignalHandler,
}

impl WindowsPlatform {
    pub fn new() -> Self {
        Self {
            credentials: NativeCredentialStore::new(KeyringProbePolicy::RoundTrip),
            fs: WindowsFileSystem::new(),
            processes: WindowsProcessManager::new(),
            terminal: WindowsTerminal::new(),
            ipc: WindowsLocalIpc::new(),
            urls: WindowsUrlOpener,
            clipboard: WindowsClipboard::new(),
            signals: WindowsSignalHandler::new(),
        }
    }
}

impl Platform for WindowsPlatform {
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
        &self.urls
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

pub fn platform() -> Arc<dyn Platform> {
    Arc::new(WindowsPlatform::new())
}
