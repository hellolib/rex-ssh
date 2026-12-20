use crate::platform::traits::{FileLock, FileSystem};
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

pub struct UnixFileSystem;

struct UnixFileLock {
    file: File,
}

impl FileLock for UnixFileLock {}

impl Drop for UnixFileLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

impl UnixFileSystem {
    pub fn new() -> Self {
        Self
    }
}

impl FileSystem for UnixFileSystem {
    fn read_to_string(&self, path: &Path) -> std::io::Result<String> {
        let mut f = File::open(path)?;
        let mut s = String::new();
        f.read_to_string(&mut s)?;
        Ok(s)
    }

    fn read_to_string_if_exists(&self, path: &Path) -> std::io::Result<Option<String>> {
        match File::open(path) {
            Ok(mut f) => {
                let meta = f.metadata()?;
                if meta.len() > 16 * 1024 * 1024 {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        format!("file too large: {}", path.display()),
                    ));
                }
                let mut s = String::new();
                f.read_to_string(&mut s)?;
                Ok(Some(s))
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(e),
        }
    }

    fn write_atomic(&self, path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
        let resolved = self.resolve_symlink_target(path);
        let path = resolved.as_path();
        let parent = path.parent().ok_or_else(|| {
            std::io::Error::new(std::io::ErrorKind::InvalidInput, "path has no parent")
        })?;
        std::fs::create_dir_all(parent)?;
        let tmp_name = format!(
            ".{}.tmp-{}-{}",
            path.file_name().and_then(|n| n.to_str()).unwrap_or("file"),
            std::process::id(),
            uuid::Uuid::new_v4()
        );
        let tmp_path = parent.join(tmp_name);
        let result = (|| -> std::io::Result<()> {
            let mut f = OpenOptions::new()
                .create_new(true)
                .write(true)
                .mode(mode)
                .open(&tmp_path)?;
            self.set_mode(&tmp_path, mode)?;
            f.write_all(data)?;
            f.sync_all()?;
            drop(f);
            std::fs::rename(&tmp_path, path)?;
            if let Ok(dir) = File::open(parent) {
                let _ = dir.sync_all();
            }
            Ok(())
        })();
        if result.is_err() {
            let _ = std::fs::remove_file(&tmp_path);
        }
        result
    }

    fn append_file(&self, path: &Path, data: &[u8], create_mode: u32) -> std::io::Result<()> {
        let existed = path.exists();
        let mut file = OpenOptions::new().create(true).append(true).open(path)?;
        if !existed {
            self.set_mode(path, create_mode)?;
        }
        file.write_all(data)?;
        file.flush()
    }

    fn ensure_dir(&self, path: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(path)
    }

    fn ensure_private_dir(&self, path: &Path) -> std::io::Result<()> {
        std::fs::create_dir_all(path)?;
        self.set_mode(path, 0o700)
    }

    fn set_mode(&self, path: &Path, mode: u32) -> std::io::Result<()> {
        let mut perms = std::fs::metadata(path)?.permissions();
        perms.set_mode(mode);
        std::fs::set_permissions(path, perms)
    }

    fn mode(&self, path: &Path) -> Option<u32> {
        std::fs::metadata(path)
            .ok()
            .map(|m| m.permissions().mode() & 0o777)
    }

    fn exists(&self, path: &Path) -> bool {
        path.exists()
    }

    fn is_file(&self, path: &Path) -> bool {
        std::fs::metadata(path)
            .map(|m| m.is_file())
            .unwrap_or(false)
    }

    fn remove_file(&self, path: &Path) -> std::io::Result<()> {
        std::fs::remove_file(path)
    }

    fn read_dir_paths(&self, path: &Path) -> std::io::Result<Vec<PathBuf>> {
        let entries = std::fs::read_dir(path)?;
        Ok(entries
            .filter_map(|entry| entry.ok())
            .map(|entry| entry.path())
            .collect())
    }

    fn remove_dir_all(&self, path: &Path) -> std::io::Result<()> {
        std::fs::remove_dir_all(path)
    }

    fn canonicalize(&self, path: &Path) -> std::io::Result<PathBuf> {
        std::fs::canonicalize(path)
    }

    fn lock_exclusive(
        &self,
        lock_path: &Path,
        timeout: Duration,
    ) -> std::io::Result<Box<dyn FileLock>> {
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)?;
            let _ = self.set_mode(parent, 0o700);
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(lock_path)?;
        let _ = self.set_mode(lock_path, 0o600);
        let start = Instant::now();
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                return Ok(Box::new(UnixFileLock { file }));
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::WouldBlock {
                return Err(err);
            }
            if start.elapsed() >= timeout {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out waiting for data lock",
                ));
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }

    fn resolve_symlink_target(&self, path: &Path) -> PathBuf {
        let mut current = path.to_path_buf();
        for _ in 0..16 {
            match std::fs::symlink_metadata(&current) {
                Ok(meta) if meta.file_type().is_symlink() => match std::fs::read_link(&current) {
                    Ok(target) => {
                        current = if target.is_absolute() {
                            target
                        } else {
                            current.parent().map(|p| p.join(&target)).unwrap_or(target)
                        };
                    }
                    Err(_) => break,
                },
                _ => break,
            }
        }
        current
    }

    fn ensure_symlink(&self, target: &Path, link: &Path) -> Result<(), String> {
        match std::fs::symlink_metadata(link) {
            Ok(meta) => {
                if meta.file_type().is_symlink() {
                    if std::fs::read_link(link).ok().as_deref() == Some(target) {
                        return Ok(());
                    }
                    std::fs::remove_file(link)
                        .map_err(|e| format!("remove stale askpass link failed: {e}"))?;
                } else {
                    return Err(format!(
                        "askpass path exists and is not a symlink: {}",
                        link.display()
                    ));
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => return Err(format!("inspect askpass path failed: {e}")),
        }
        if let Some(parent) = link.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("create {} failed: {e}", parent.display()))?;
        }
        std::os::unix::fs::symlink(target, link)
            .map_err(|e| format!("create askpass link failed: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::symlink;

    #[test]
    fn write_atomic_preserves_symlink_and_mode() {
        let dir = tempfile::tempdir().unwrap();
        let target = dir.path().join("target");
        std::fs::write(&target, "old").unwrap();
        let link = dir.path().join("link");
        symlink(&target, &link).unwrap();
        let fs = UnixFileSystem::new();
        fs.write_atomic(&link, b"new", 0o600).unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "new");
        assert_eq!(fs.mode(&target), Some(0o600));
    }

    #[test]
    fn ensure_dir_preserves_existing_mode() {
        let dir = tempfile::tempdir().unwrap();
        let custom = dir.path().join("custom");
        std::fs::create_dir(&custom).unwrap();
        let fs = UnixFileSystem::new();
        fs.set_mode(&custom, 0o755).unwrap();
        fs.ensure_dir(&custom).unwrap();
        assert_eq!(fs.mode(&custom), Some(0o755));
        fs.ensure_private_dir(&custom).unwrap();
        assert_eq!(fs.mode(&custom), Some(0o700));
    }

    #[test]
    fn exists_ignores_dangling_symlink() {
        let dir = tempfile::tempdir().unwrap();
        let link = dir.path().join("dangling");
        symlink(dir.path().join("missing"), &link).unwrap();
        let fs = UnixFileSystem::new();
        assert!(!fs.exists(&link));
        assert!(fs.ensure_symlink(&dir.path().join("target"), &link).is_ok());
    }

    #[test]
    fn append_file_sets_mode_only_when_created() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("known_hosts");
        let fs = UnixFileSystem::new();
        fs.append_file(&path, b"a\n", 0o600).unwrap();
        assert_eq!(fs.mode(&path), Some(0o600));
        assert_eq!(fs.read_to_string(&path).unwrap(), "a\n");
        fs.set_mode(&path, 0o644).unwrap();
        fs.append_file(&path, b"b\n", 0o600).unwrap();
        assert_eq!(fs.mode(&path), Some(0o644));
        assert_eq!(fs.read_to_string(&path).unwrap(), "a\nb\n");
    }

    #[test]
    fn lock_exclusive_times_out_and_recovers() {
        let dir = tempfile::tempdir().unwrap();
        let lock_path = dir.path().join("data.lock");
        let fs = UnixFileSystem::new();
        let held = fs
            .lock_exclusive(&lock_path, Duration::from_millis(100))
            .unwrap();
        let err = fs
            .lock_exclusive(&lock_path, Duration::from_millis(60))
            .err()
            .unwrap();
        assert_eq!(err.kind(), std::io::ErrorKind::TimedOut);
        drop(held);
        fs.lock_exclusive(&lock_path, Duration::from_millis(100))
            .unwrap();
    }
}
