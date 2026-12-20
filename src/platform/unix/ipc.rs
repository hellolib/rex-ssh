use crate::platform::traits::{IpcListener, IpcStream, LocalIpc};
use std::io;
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::time::Duration;

pub struct UnixLocalIpc;

impl UnixLocalIpc {
    pub fn new() -> Self {
        Self
    }
}

impl LocalIpc for UnixLocalIpc {
    fn prepare_runtime_dir(&self, dir: &Path) -> Result<(), String> {
        std::fs::create_dir_all(dir)
            .map_err(|e| format!("create {} failed: {e}", dir.display()))?;
        let meta = std::fs::symlink_metadata(dir)
            .map_err(|e| format!("inspect {} failed: {e}", dir.display()))?;
        if meta.file_type().is_symlink() || !meta.is_dir() {
            return Err(format!(
                "runtime path is not a real directory: {}",
                dir.display()
            ));
        }
        if meta.uid() != unsafe { libc::geteuid() } {
            return Err(format!(
                "runtime directory is not owned by current user: {}",
                dir.display()
            ));
        }
        if meta.mode() & 0o077 != 0 {
            std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))
                .map_err(|e| format!("chmod {} failed: {e}", dir.display()))?;
        }
        Ok(())
    }

    fn connect(&self, socket: &Path) -> io::Result<Box<dyn IpcStream>> {
        UnixStream::connect(socket).map(|s| Box::new(s) as Box<dyn IpcStream>)
    }

    fn bind_listener(&self, socket: &Path) -> io::Result<Box<dyn IpcListener>> {
        match std::fs::symlink_metadata(socket) {
            Ok(meta) => {
                if !meta.file_type().is_socket() {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        format!(
                            "socket path exists and is not a socket: {}",
                            socket.display()
                        ),
                    ));
                }
                if UnixStream::connect(socket).is_ok() {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!("bridge is already running at {}", socket.display()),
                    ));
                }
                std::fs::remove_file(socket).map_err(|e| {
                    io::Error::new(
                        e.kind(),
                        format!("remove stale socket {} failed: {e}", socket.display()),
                    )
                })?;
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(io::Error::new(
                    e.kind(),
                    format!("inspect {} failed: {e}", socket.display()),
                ))
            }
        }
        let listener = UnixListener::bind(socket).map_err(|e| {
            io::Error::new(e.kind(), format!("bind {} failed: {e}", socket.display()))
        })?;
        if let Err(e) = std::fs::set_permissions(socket, std::fs::Permissions::from_mode(0o600)) {
            drop(listener);
            let _ = std::fs::remove_file(socket);
            return Err(io::Error::new(
                e.kind(),
                format!("chmod {} failed: {e}", socket.display()),
            ));
        }
        Ok(Box::new(UnixIpcListener(listener)))
    }
}

struct UnixIpcListener(UnixListener);

impl IpcListener for UnixIpcListener {
    fn accept_stream(&self) -> io::Result<Box<dyn IpcStream>> {
        let (stream, _addr) = self.0.accept()?;
        Ok(Box::new(stream))
    }

    fn set_nonblocking_listener(&self, nonblocking: bool) -> io::Result<()> {
        self.0.set_nonblocking(nonblocking)
    }
}

impl IpcStream for UnixStream {
    fn clone_stream(&self) -> io::Result<Box<dyn IpcStream>> {
        self.try_clone().map(|s| Box::new(s) as Box<dyn IpcStream>)
    }

    fn set_nonblocking_mode(&self, nonblocking: bool) -> io::Result<()> {
        UnixStream::set_nonblocking(self, nonblocking)
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_read_timeout(self, timeout)
    }

    fn set_write_timeout(&self, timeout: Option<Duration>) -> io::Result<()> {
        UnixStream::set_write_timeout(self, timeout)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    #[test]
    fn prepare_runtime_dir_tightens_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        std::fs::create_dir(&runtime).unwrap();
        std::fs::set_permissions(&runtime, std::fs::Permissions::from_mode(0o755)).unwrap();
        let ipc = UnixLocalIpc::new();
        ipc.prepare_runtime_dir(&runtime).unwrap();
        let mode = std::fs::metadata(&runtime).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, 0o700);
    }

    #[test]
    fn bind_sets_socket_mode_and_replaces_stale_socket() {
        let dir = tempfile::tempdir().unwrap();
        let runtime = dir.path().join("runtime");
        let ipc = UnixLocalIpc::new();
        ipc.prepare_runtime_dir(&runtime).unwrap();
        let socket = runtime.join("bridge.sock");
        let listener = ipc.bind_listener(&socket).unwrap();
        let mode = std::fs::symlink_metadata(&socket)
            .unwrap()
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600);
        drop(listener);
        assert!(UnixStream::connect(&socket).is_err());
        let _listener = ipc.bind_listener(&socket).unwrap();
    }

    #[test]
    fn bind_rejects_non_socket_path() {
        let dir = tempfile::tempdir().unwrap();
        let socket = dir.path().join("bridge.sock");
        std::fs::write(&socket, "x").unwrap();
        let err = UnixLocalIpc::new().bind_listener(&socket).err().unwrap();
        assert_eq!(err.kind(), io::ErrorKind::InvalidInput);
        assert_eq!(std::fs::read_to_string(&socket).unwrap(), "x");
    }
}
