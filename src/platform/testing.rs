use crate::keyring_store::{CredentialKind, KeyringError, KeyringStatus};
use crate::platform::traits::{
    CredentialStore, FileSystem, LocalIpc, Platform, ProcessManager, SignalHandler, TerminalInput,
    UrlOpener,
};
use crate::platform::unix::fs::UnixFileSystem;
use crate::platform::unix::ipc::UnixLocalIpc;
use crate::platform::unix::process::UnixProcessManager;
use crate::platform::unix::signal::UnixSignalHandler;
use crate::platform::unix::terminal::UnixTerminal;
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

struct TestPlatform {
    credentials: MemoryCredentialStore,
    fs: UnixFileSystem,
    processes: UnixProcessManager,
    terminal: UnixTerminal,
    ipc: UnixLocalIpc,
    urls: TestUrlOpener,
    signals: UnixSignalHandler,
}

impl TestPlatform {
    fn new() -> Self {
        Self {
            credentials: MemoryCredentialStore::new(),
            fs: UnixFileSystem::new(),
            processes: UnixProcessManager::new(),
            terminal: UnixTerminal::new(),
            ipc: UnixLocalIpc::new(),
            urls: TestUrlOpener,
            signals: UnixSignalHandler::new(),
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

    fn signals(&self) -> &dyn SignalHandler {
        &self.signals
    }

    fn runtime_dir(&self, xdg_runtime_dir: Option<&Path>, home: &Path) -> PathBuf {
        crate::platform::unix::runtime_dir(xdg_runtime_dir, home)
    }
}

pub fn test_platform() -> Arc<dyn Platform> {
    Arc::new(TestPlatform::new())
}
