use crate::keyring_store::{CredentialKind, KeyringError, KeyringStatus};
use crate::platform::traits::{
    Clipboard, CredentialStore, FileSystem, LocalIpc, Platform, ProcessManager, SignalHandler,
    TerminalInput, UrlOpener,
};
#[cfg(unix)]
use crate::platform::unix::fs::UnixFileSystem as PlatformFileSystem;
#[cfg(unix)]
use crate::platform::unix::ipc::UnixLocalIpc as PlatformLocalIpc;
#[cfg(unix)]
use crate::platform::unix::process::UnixProcessManager as PlatformProcessManager;
#[cfg(unix)]
use crate::platform::unix::signal::UnixSignalHandler as PlatformSignalHandler;
#[cfg(unix)]
use crate::platform::unix::terminal::UnixTerminal as PlatformTerminal;
#[cfg(target_os = "windows")]
use crate::platform::windows::fs::WindowsFileSystem as PlatformFileSystem;
#[cfg(target_os = "windows")]
use crate::platform::windows::ipc::WindowsLocalIpc as PlatformLocalIpc;
#[cfg(target_os = "windows")]
use crate::platform::windows::process::WindowsProcessManager as PlatformProcessManager;
#[cfg(target_os = "windows")]
use crate::platform::windows::signal::WindowsSignalHandler as PlatformSignalHandler;
#[cfg(target_os = "windows")]
use crate::platform::windows::terminal::WindowsTerminal as PlatformTerminal;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct MemoryCredentialStore {
    entries: Mutex<HashMap<(String, CredentialKind), String>>,
}

impl MemoryCredentialStore {
    fn new() -> Self {
        Self {
            entries: Mutex::new(HashMap::new()),
        }
    }
}

impl CredentialStore for MemoryCredentialStore {
    fn get(&self, host_id: &str, kind: &CredentialKind) -> Result<Option<String>, KeyringError> {
        Ok(self
            .entries
            .lock()
            .unwrap()
            .get(&(host_id.to_string(), kind.clone()))
            .cloned())
    }

    fn set(&self, host_id: &str, kind: &CredentialKind, value: &str) -> Result<(), KeyringError> {
        self.entries
            .lock()
            .unwrap()
            .insert((host_id.to_string(), kind.clone()), value.to_string());
        Ok(())
    }

    fn delete(&self, host_id: &str, kind: &CredentialKind) -> Result<(), KeyringError> {
        self.entries
            .lock()
            .unwrap()
            .remove(&(host_id.to_string(), kind.clone()));
        Ok(())
    }

    fn probe(&self) -> KeyringStatus {
        KeyringStatus {
            available: true,
            message: "test keyring available".into(),
        }
    }
}

struct TestUrlOpener;

impl UrlOpener for TestUrlOpener {
    fn open(&self, _url: &str) -> Result<(), String> {
        Ok(())
    }
}

#[derive(Default)]
pub struct TestClipboard {
    last: Mutex<Option<String>>,
}

impl TestClipboard {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn last_written() -> Option<String> {
        TEST_CLIPBOARD_LAST.lock().unwrap().clone()
    }

    pub fn reset() {
        *TEST_CLIPBOARD_LAST.lock().unwrap() = None;
    }
}

static TEST_CLIPBOARD_LAST: Mutex<Option<String>> = Mutex::new(None);

impl Clipboard for TestClipboard {
    fn write(&self, text: &str) -> Result<(), String> {
        self.last.lock().unwrap().replace(text.to_string());
        TEST_CLIPBOARD_LAST
            .lock()
            .unwrap()
            .replace(text.to_string());
        Ok(())
    }
}

struct TestPlatform {
    credentials: MemoryCredentialStore,
    fs: PlatformFileSystem,
    processes: PlatformProcessManager,
    terminal: PlatformTerminal,
    ipc: PlatformLocalIpc,
    urls: TestUrlOpener,
    clipboard: TestClipboard,
    signals: PlatformSignalHandler,
}

impl TestPlatform {
    fn new() -> Self {
        Self {
            credentials: MemoryCredentialStore::new(),
            fs: PlatformFileSystem::new(),
            processes: PlatformProcessManager::new(),
            terminal: PlatformTerminal::new(),
            ipc: PlatformLocalIpc::new(),
            urls: TestUrlOpener,
            clipboard: TestClipboard::new(),
            signals: PlatformSignalHandler::new(),
        }
    }
}

impl Platform for TestPlatform {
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
        #[cfg(unix)]
        {
            crate::platform::unix::runtime_dir(xdg_runtime_dir, home)
        }
        #[cfg(target_os = "windows")]
        {
            crate::platform::windows::runtime_dir(xdg_runtime_dir, home)
        }
    }
}

pub fn test_platform() -> Arc<dyn Platform> {
    Arc::new(TestPlatform::new())
}
