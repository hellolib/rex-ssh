use crate::model::{HostsFile, RecentEntry, RecentFile, SettingsPatch};
use crate::paths::{set_mode, Paths};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::io::AsRawFd;
use std::path::{Path, PathBuf};

pub struct DataLock {
    file: File,
}

impl Drop for DataLock {
    fn drop(&mut self) {
        unsafe {
            libc::flock(self.file.as_raw_fd(), libc::LOCK_UN);
        }
    }
}

impl DataLock {
    pub fn acquire(lock_path: &Path) -> std::io::Result<Self> {
        if let Some(parent) = lock_path.parent() {
            std::fs::create_dir_all(parent)?;
            let _ = set_mode(parent, 0o700);
        }
        let file = OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .mode(0o600)
            .open(lock_path)?;
        let _ = set_mode(lock_path, 0o600);
        let start = std::time::Instant::now();
        loop {
            let rc = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) };
            if rc == 0 {
                return Ok(Self { file });
            }
            let err = std::io::Error::last_os_error();
            if err.kind() != std::io::ErrorKind::WouldBlock {
                return Err(err);
            }
            if start.elapsed() >= std::time::Duration::from_secs(3) {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::TimedOut,
                    "timed out waiting for data lock",
                ));
            }
            std::thread::sleep(std::time::Duration::from_millis(20));
        }
    }
}

pub fn read_to_string_if_exists(path: &Path) -> std::io::Result<Option<String>> {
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

pub fn atomic_write(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    let resolved = resolve_symlink_target(path);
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
        set_mode(&tmp_path, mode)?;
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

pub fn json_atomic_write<T: serde::Serialize>(path: &Path, value: &T) -> Result<(), String> {
    let mut bytes =
        serde_json::to_vec_pretty(value).map_err(|e| format!("serialize failed: {e}"))?;
    bytes.push(b'\n');
    atomic_write(path, &bytes, 0o600).map_err(|e| format!("write {} failed: {e}", path.display()))
}

pub fn load_hosts(paths: &Paths) -> Result<HostsFile, String> {
    let text = read_to_string_if_exists(&paths.hosts_file)
        .map_err(|e| format!("read {} failed: {e}", paths.hosts_file.display()))?;
    match text {
        Some(t) if !t.trim().is_empty() => {
            let mut hosts: HostsFile = serde_json::from_str(&t)
                .map_err(|e| format!("parse {} failed: {e}", paths.hosts_file.display()))?;
            if hosts.version == 0 {
                hosts.version = 1;
            }
            Ok(hosts)
        }
        _ => Ok(HostsFile::default()),
    }
}

pub fn save_hosts(paths: &Paths, hosts: &HostsFile) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| format!("create data dir failed: {e}"))?;
    json_atomic_write(&paths.hosts_file, hosts)
}

pub fn load_recent(paths: &Paths) -> Result<RecentFile, String> {
    let text = read_to_string_if_exists(&paths.recent_file)
        .map_err(|e| format!("read {} failed: {e}", paths.recent_file.display()))?;
    match text {
        Some(t) if !t.trim().is_empty() => {
            let recent: RecentFile = serde_json::from_str(&t)
                .map_err(|e| format!("parse {} failed: {e}", paths.recent_file.display()))?;
            Ok(recent)
        }
        _ => Ok(RecentFile::default()),
    }
}

pub fn record_recent(paths: &Paths, entry: RecentEntry) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| format!("create data dir failed: {e}"))?;
    let _lock = DataLock::acquire(&paths.lock_file).map_err(|e| format!("lock failed: {e}"))?;
    let mut recent = load_recent(paths)?;
    if let Some(last) = recent.recent.last() {
        let same_location = last.host_id == entry.host_id
            && last.session_id == entry.session_id
            && last.window_id == entry.window_id;
        let fresh = std::fs::metadata(&paths.recent_file)
            .and_then(|m| m.modified())
            .ok()
            .and_then(|t| t.elapsed().ok())
            .is_some_and(|d| d < std::time::Duration::from_secs(2));
        if same_location && fresh {
            return Ok(());
        }
    }
    recent.push(entry);
    json_atomic_write(&paths.recent_file, &recent)
}

pub fn remove_recent_for_host(paths: &Paths, host_id: &str) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| format!("create data dir failed: {e}"))?;
    let _lock = DataLock::acquire(&paths.lock_file).map_err(|e| format!("lock failed: {e}"))?;
    let mut recent = load_recent(paths)?;
    let before = recent.recent.len();
    recent.recent.retain(|e| e.host_id != host_id);
    if recent.recent.len() != before {
        json_atomic_write(&paths.recent_file, &recent)?;
    }
    Ok(())
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct ExternalStateFile {
    #[serde(default)]
    hidden: Vec<String>,
    #[serde(default)]
    scanned: bool,
}

fn external_state_path(paths: &Paths) -> PathBuf {
    paths.data_dir.join("external_hidden.json")
}

pub fn load_external_state(paths: &Paths) -> Result<(BTreeSet<String>, bool), String> {
    let path = external_state_path(paths);
    let text = read_to_string_if_exists(&path)
        .map_err(|e| format!("read {} failed: {e}", path.display()))?;
    match text {
        Some(t) if !t.trim().is_empty() => {
            let file: ExternalStateFile = serde_json::from_str(&t)
                .map_err(|e| format!("parse {} failed: {e}", path.display()))?;
            Ok((file.hidden.into_iter().collect(), file.scanned))
        }
        _ => Ok((BTreeSet::new(), false)),
    }
}

pub fn save_external_state(
    paths: &Paths,
    hidden: &BTreeSet<String>,
    scanned: bool,
) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| format!("create data dir failed: {e}"))?;
    let _lock = DataLock::acquire(&paths.lock_file).map_err(|e| format!("lock failed: {e}"))?;
    let file = ExternalStateFile {
        hidden: hidden.iter().cloned().collect(),
        scanned,
    };
    json_atomic_write(&external_state_path(paths), &file)
}

pub fn load_settings_patch(paths: &Paths) -> Result<SettingsPatch, String> {
    let text = read_to_string_if_exists(&paths.settings_file)
        .map_err(|e| format!("read {} failed: {e}", paths.settings_file.display()))?;
    match text {
        Some(t) if !t.trim().is_empty() => serde_json::from_str(&t)
            .map_err(|e| format!("parse {} failed: {e}", paths.settings_file.display())),
        _ => Ok(SettingsPatch::default()),
    }
}

pub fn save_settings_patch(paths: &Paths, patch: &SettingsPatch) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| format!("create data dir failed: {e}"))?;
    let _lock = DataLock::acquire(&paths.lock_file).map_err(|e| format!("lock failed: {e}"))?;
    json_atomic_write(&paths.settings_file, patch)
}

/// Resolve existing symlinks for a path that may not exist yet.
pub fn resolve_symlink_target(path: &Path) -> PathBuf {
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

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_paths() -> (tempfile::TempDir, Paths) {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let vars = vec![
            ("HOME".to_string(), root.to_string_lossy().into_owned()),
            (
                "REX_SSH_DATA_DIR".to_string(),
                root.join("data").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_CODE_DIR".to_string(),
                root.join("code").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_SSH_CONFIG".to_string(),
                root.join("ssh_config").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_INIT_LUA".to_string(),
                root.join("init.lua").to_string_lossy().into_owned(),
            ),
        ];
        (dir, Paths::resolve(&vars))
    }

    #[test]
    fn atomic_write_and_hosts_roundtrip() {
        let (_dir, paths) = temp_paths();
        let mut hosts = HostsFile::default();
        let h = crate::model::HostRecord::new("prod", "10.0.0.1");
        hosts.hosts.insert(h.id.clone(), h);
        save_hosts(&paths, &hosts).unwrap();
        let loaded = load_hosts(&paths).unwrap();
        assert_eq!(loaded.hosts.len(), 1);
        let meta = std::fs::metadata(&paths.hosts_file).unwrap();
        use std::os::unix::fs::PermissionsExt;
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);
        let content = std::fs::read_to_string(&paths.hosts_file).unwrap();
        assert!(!content.contains(".tmp-"));
    }

    #[test]
    fn recent_deduplicates_and_caps() {
        let (_dir, paths) = temp_paths();
        for i in 0..25 {
            record_recent(
                &paths,
                RecentEntry {
                    host_id: format!("h{i}"),
                    alias: format!("a{i}"),
                    connected_at: "2026-01-01T00:00:00Z".into(),
                    server_endpoint: String::new(),
                    session_id: String::new(),
                    window_id: String::new(),
                },
            )
            .unwrap();
        }
        let recent = load_recent(&paths).unwrap();
        assert_eq!(recent.recent.len(), 20);
        assert_eq!(recent.recent[0].host_id, "h24");
    }
}
