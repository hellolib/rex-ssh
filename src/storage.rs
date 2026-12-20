use crate::model::{HostsFile, SettingsPatch};
use crate::paths::Paths;
use crate::platform::current;
use crate::platform::traits::FileLock;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub struct DataLock {
    _lock: Box<dyn FileLock>,
}

impl DataLock {
    pub fn acquire(lock_path: &Path) -> std::io::Result<Self> {
        let lock = current()
            .fs()
            .lock_exclusive(lock_path, Duration::from_secs(3))?;
        Ok(Self { _lock: lock })
    }
}

pub fn read_to_string_if_exists(path: &Path) -> std::io::Result<Option<String>> {
    current().fs().read_to_string_if_exists(path)
}

pub fn atomic_write(path: &Path, data: &[u8], mode: u32) -> std::io::Result<()> {
    current().fs().write_atomic(path, data, mode)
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
    current().fs().resolve_symlink_target(path)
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
        assert_eq!(
            current().fs().mode(&paths.hosts_file).map(|m| m & 0o777),
            Some(0o600)
        );
        let content = std::fs::read_to_string(&paths.hosts_file).unwrap();
        assert!(!content.contains(".tmp-"));
    }
}
