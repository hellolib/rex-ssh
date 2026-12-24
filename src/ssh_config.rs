use crate::model::{HostRecord, HostsFile};
use crate::paths::Paths;
use crate::platform::current;
use crate::validation::{quote_ssh_value, validate_extra_option_line, validate_host};
use rust_i18n::t;
use std::path::{Path, PathBuf};

pub const FRAGMENT_HEADER: &str =
    "# Managed by rex-ssh. Generated from hosts.json; do not edit manually.\n";
pub const INCLUDE_START: &str = "# >>> rex-ssh managed include >>>";
pub const INCLUDE_END: &str = "# <<< rex-ssh managed include <<<";

pub fn render_host_block(host: &HostRecord) -> Result<String, String> {
    validate_host(host)?;
    let mut out = String::new();
    out.push_str(&format!("Host {}\n", host.alias));
    out.push_str(&format!("  HostName {}\n", quote_ssh_value(&host.hostname)));
    if let Some(user) = host.user.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("  User {}\n", quote_ssh_value(user)));
    }
    if let Some(port) = host.port {
        out.push_str(&format!("  Port {}\n", port));
    }
    if let Some(identity) = host.identity_file.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("  IdentityFile {}\n", quote_ssh_value(identity)));
    }
    if let Some(proxy) = host.proxy_jump.as_deref().filter(|s| !s.is_empty()) {
        out.push_str(&format!("  ProxyJump {}\n", quote_ssh_value(proxy)));
    }
    for line in &host.extra_options {
        let (keyword, value) = validate_extra_option_line(line)?;
        out.push_str(&format!("  {} {}\n", keyword, value));
    }
    Ok(out)
}

pub fn render_fragment(hosts: &HostsFile) -> Result<String, String> {
    let mut out = String::from(FRAGMENT_HEADER);
    let mut list: Vec<&HostRecord> = hosts.hosts.values().collect();
    list.sort_by(|a, b| {
        a.alias
            .to_lowercase()
            .cmp(&b.alias.to_lowercase())
            .then(a.alias.cmp(&b.alias))
    });
    for host in list {
        out.push('\n');
        out.push_str(&render_host_block(host)?);
    }
    Ok(out)
}

fn ssh_bin() -> String {
    std::env::var("REX_SSH_SSH_BIN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "ssh".to_string())
}

pub fn validate_fragment_with_ssh(fragment: &str, hosts: &HostsFile) -> Result<(), String> {
    if hosts.hosts.is_empty() {
        return Ok(());
    }
    let tmp = std::env::temp_dir().join(format!(
        "rex-ssh-fragment-{}-{}.config",
        std::process::id(),
        uuid::Uuid::new_v4()
    ));
    let platform = current();
    let fs = platform.fs();
    fs.write_atomic(&tmp, fragment.as_bytes(), 0o600)
        .map_err(|e| t!("ssh_config.write_validation_config_failed", error = e).to_string())?;
    let mut result = Ok(());
    for host in hosts.hosts.values() {
        let mut command = std::process::Command::new(ssh_bin());
        command.arg("-G").arg("-F").arg(&tmp).arg(&host.alias);
        let output = platform.processes().run(command, None);
        match output {
            Ok(out) if out.success => {}
            Ok(out) => {
                let stderr = String::from_utf8_lossy(&out.stderr);
                let detail = stderr
                    .trim()
                    .lines()
                    .last()
                    .map(|s| s.to_string())
                    .unwrap_or_else(|| t!("ssh_config.unknown_error").to_string());
                result = Err(t!(
                    "ssh_config.ssh_g_failed",
                    alias = host.alias,
                    detail = detail
                )
                .to_string());
                break;
            }
            Err(e) => {
                result = Err(t!("ssh_config.validate_failed", error = e).to_string());
                break;
            }
        }
    }
    let _ = fs.remove_file(&tmp);
    result
}

/// Write managed ssh_config fragment from hosts.json. Returns whether changed.
pub fn write_managed_config(paths: &Paths, hosts: &HostsFile) -> Result<bool, String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("ssh_config.create_data_dir_failed", error = e).to_string())?;
    let fragment = render_fragment(hosts)?;
    validate_fragment_with_ssh(&fragment, hosts)?;
    let fs = current().fs();
    let existing = fs
        .read_to_string_if_exists(&paths.managed_ssh_config)
        .map_err(|e| {
            t!(
                "ssh_config.read_failed",
                path = paths.managed_ssh_config.display().to_string(),
                error = e
            )
            .to_string()
        })?;
    if existing.as_deref() == Some(fragment.as_str()) {
        return Ok(false);
    }
    fs.write_atomic(&paths.managed_ssh_config, fragment.as_bytes(), 0o600)
        .map_err(|e| {
            t!(
                "ssh_config.write_failed",
                path = paths.managed_ssh_config.display().to_string(),
                error = e
            )
            .to_string()
        })?;
    Ok(true)
}

pub fn include_line(managed_path: &Path) -> String {
    let raw = managed_path.to_string_lossy().replace('\\', "/");
    let home_env = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE"));
    if let Some(home) = home_env {
        let home = PathBuf::from(home);
        if let Ok(rest) = managed_path.strip_prefix(&home) {
            return format!("Include ~/{}", rest.to_string_lossy().replace('\\', "/"));
        }
    }
    format!("Include {}", quote_ssh_value(&raw))
}

pub fn marker_block(paths: &Paths) -> String {
    format!(
        "{}\n{}\n{}\n",
        INCLUDE_START,
        include_line(&paths.managed_ssh_config),
        INCLUDE_END
    )
}

/// Remove all managed marker blocks from content, returning (cleaned_content, removed_any).
pub fn strip_marker_blocks(content: &str) -> Result<(String, bool), String> {
    let mut out = Vec::new();
    let mut in_block = false;
    let mut removed = false;
    for line in content.split_inclusive('\n') {
        let trimmed = line.trim_end_matches(['\r', '\n']);
        if trimmed.trim() == INCLUDE_START {
            if in_block {
                return Err(t!("ssh_config.unclosed_marker").to_string());
            }
            in_block = true;
            removed = true;
            continue;
        }
        if in_block {
            if trimmed.trim() == INCLUDE_END {
                in_block = false;
            }
            continue;
        }
        out.push(line);
    }
    if in_block {
        return Err(t!("ssh_config.unclosed_marker").to_string());
    }
    Ok((out.concat(), removed))
}

fn backup_ssh_config(paths: &Paths, original: &str, mode: u32) -> Result<Option<PathBuf>, String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("ssh_config.create_data_dir_failed", error = e).to_string())?;
    let ts = time::OffsetDateTime::now_utc()
        .format(&time::format_description::well_known::Rfc3339)
        .unwrap_or_else(|_| "now".into());
    let safe_ts = ts.replace([':', '+'], "-");
    let path = paths.backups_dir.join(format!(
        "ssh-config-{}-{}.bak",
        safe_ts,
        &uuid::Uuid::new_v4().to_string()[..8]
    ));
    let fs = current().fs();
    fs.write_atomic(&path, original.as_bytes(), mode)
        .map_err(|e| t!("ssh_config.backup_failed", error = e).to_string())?;
    let _ = fs.set_mode(&path, mode);
    prune_backups(&paths.backups_dir, 5);
    Ok(Some(path))
}

fn prune_backups(dir: &Path, keep: usize) {
    let fs = current().fs();
    let Ok(entries) = fs.read_dir_paths(dir) else {
        return;
    };
    let mut files: Vec<PathBuf> = entries
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("ssh-config-") && n.ends_with(".bak"))
        })
        .collect();
    files.sort();
    while files.len() > keep {
        let oldest = files.remove(0);
        let _ = fs.remove_file(&oldest);
    }
}

pub fn ensure_include(paths: &Paths) -> Result<bool, String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("ssh_config.create_data_dir_failed", error = e).to_string())?;
    let fs = current().fs();
    let target = fs.resolve_symlink_target(&paths.ssh_config);
    let existing = fs.read_to_string_if_exists(&target).map_err(|e| {
        t!(
            "ssh_config.read_failed",
            path = target.display().to_string(),
            error = e
        )
        .to_string()
    })?;
    let original = existing.clone().unwrap_or_default();
    let (cleaned, _) = strip_marker_blocks(&original)?;
    let block = marker_block(paths);
    let mut desired = String::new();
    desired.push_str(&block);
    let rest = cleaned.trim_start_matches('\n');
    if !rest.is_empty() {
        desired.push('\n');
        desired.push_str(rest);
    }
    if existing.as_deref() == Some(desired.as_str()) {
        return Ok(false);
    }
    if let Some(parent) = target.parent() {
        fs.ensure_dir(parent)
            .map_err(|e| format!("create {} failed: {e}", parent.display()))?;
        if parent.ends_with(".ssh") {
            let _ = fs.set_mode(parent, 0o700);
        }
    }
    if existing.is_some() {
        let mode = fs.mode(&target).unwrap_or(0o600);
        backup_ssh_config(paths, &original, mode)?;
        fs.write_atomic(&target, desired.as_bytes(), mode)
            .map_err(|e| format!("write {} failed: {e}", target.display()))?;
    } else {
        fs.write_atomic(&target, desired.as_bytes(), 0o600)
            .map_err(|e| format!("write {} failed: {e}", target.display()))?;
    }
    Ok(true)
}

pub fn remove_include(paths: &Paths) -> Result<bool, String> {
    let fs = current().fs();
    let target = fs.resolve_symlink_target(&paths.ssh_config);
    let Some(original) = fs
        .read_to_string_if_exists(&target)
        .map_err(|e| format!("read {} failed: {e}", target.display()))?
    else {
        return Ok(false);
    };
    let (cleaned, removed) = strip_marker_blocks(&original)?;
    if !removed {
        return Ok(false);
    }
    let desired = cleaned.trim_start_matches('\n').to_string();
    let mode = fs.mode(&target).unwrap_or(0o600);
    backup_ssh_config(paths, &original, mode)?;
    fs.write_atomic(&target, desired.as_bytes(), mode)
        .map_err(|e| format!("write {} failed: {e}", target.display()))?;
    Ok(true)
}

fn include_target_matches(paths: &Paths, raw: &str) -> bool {
    let value = raw.trim().trim_matches('"');
    if value.is_empty() {
        return false;
    }
    let expanded = if let Some(rest) = value
        .strip_prefix("~/")
        .or_else(|| value.strip_prefix("~\\"))
    {
        Some(paths.home.join(rest))
    } else {
        Some(PathBuf::from(value))
    };
    let Some(expanded) = expanded else {
        return false;
    };
    let fs = current().fs();
    let expected = fs.resolve_symlink_target(&paths.managed_ssh_config);
    let actual = fs.resolve_symlink_target(&expanded);
    path_eq(&actual, &expected)
}

fn path_eq(a: &Path, b: &Path) -> bool {
    #[cfg(target_os = "windows")]
    {
        let normalize = |path: &Path| {
            path.components()
                .map(|component| component.as_os_str().to_string_lossy().to_ascii_lowercase())
                .collect::<Vec<_>>()
        };
        normalize(a) == normalize(b)
    }
    #[cfg(not(target_os = "windows"))]
    {
        a == b
    }
}

pub fn include_is_active(paths: &Paths) -> bool {
    let fs = current().fs();
    let target = fs.resolve_symlink_target(&paths.ssh_config);
    let Ok(Some(content)) = fs.read_to_string_if_exists(&target) else {
        return false;
    };
    let mut saw_start = false;
    let mut saw_end = false;
    let mut include_ok = false;
    for line in content.lines() {
        let t = line.trim();
        if !saw_start {
            if t == INCLUDE_START {
                saw_start = true;
                continue;
            }
            if t.starts_with("Host") || t.starts_with("Match") {
                return false;
            }
        } else if t == INCLUDE_END {
            saw_end = true;
            break;
        } else {
            let lower = t.to_ascii_lowercase();
            if let Some(rest) = lower.strip_prefix("include ") {
                let original = &t[8..];
                let _ = rest;
                if include_target_matches(paths, original) {
                    include_ok = true;
                }
            }
        }
    }
    saw_start && saw_end && include_ok && fs.is_file(&paths.managed_ssh_config)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::model::HostRecord;
    use crate::model::HostsFile;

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
                "REX_SSH_SSH_CONFIG".to_string(),
                root.join("ssh/config").to_string_lossy().into_owned(),
            ),
        ];
        (dir, Paths::resolve(&vars))
    }

    #[test]
    fn render_and_generate_fragment() {
        let mut h = HostRecord::new("prod", "10.0.0.1");
        h.user = Some("deploy".into());
        h.port = Some(2222);
        h.proxy_jump = Some("bastion".into());
        h.extra_options = vec!["ServerAliveInterval 30".into()];
        let mut hosts = HostsFile::default();
        hosts.hosts.insert(h.id.clone(), h);
        let frag = render_fragment(&hosts).unwrap();
        assert!(frag.contains("Host prod"));
        assert!(frag.contains("HostName 10.0.0.1"));
        assert!(frag.contains("Port 2222"));
        assert!(frag.contains("ServerAliveInterval 30"));
        validate_fragment_with_ssh(&frag, &hosts).unwrap();
    }

    #[test]
    fn include_is_idempotent_and_removed() {
        let (dir, paths) = temp_paths();
        let ssh_cfg = dir.path().join("ssh/config");
        std::fs::create_dir_all(ssh_cfg.parent().unwrap()).unwrap();
        std::fs::write(&ssh_cfg, "Host personal\n  HostName example.com\n").unwrap();
        assert!(ensure_include(&paths).unwrap());
        let first = std::fs::read_to_string(&ssh_cfg).unwrap();
        assert!(first.starts_with(INCLUDE_START));
        assert!(first.contains("Host personal"));
        assert!(!ensure_include(&paths).unwrap());
        let second = std::fs::read_to_string(&ssh_cfg).unwrap();
        assert_eq!(first, second);
        // Backup created
        let backups: Vec<_> = std::fs::read_dir(&paths.backups_dir).unwrap().collect();
        assert_eq!(backups.len(), 1);
        assert!(remove_include(&paths).unwrap());
        let after = std::fs::read_to_string(&ssh_cfg).unwrap();
        assert!(!after.contains(INCLUDE_START));
        assert!(after.contains("Host personal"));
        assert!(!remove_include(&paths).unwrap());
    }

    #[test]
    fn include_handles_symlink() {
        let (dir, paths) = temp_paths();
        let real = dir.path().join("real_config");
        std::fs::write(&real, "Host personal\n  HostName example.com\n").unwrap();
        let link = dir.path().join("ssh/config");
        std::fs::create_dir_all(link.parent().unwrap()).unwrap();
        current().fs().ensure_symlink(&real, &link).unwrap();
        ensure_include(&paths).unwrap();
        assert!(std::fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink());
        let content = std::fs::read_to_string(&real).unwrap();
        assert!(content.starts_with(INCLUDE_START));
    }

    #[test]
    fn unclosed_marker_is_rejected() {
        let (dir, paths) = temp_paths();
        let ssh_cfg = dir.path().join("ssh/config");
        std::fs::create_dir_all(ssh_cfg.parent().unwrap()).unwrap();
        std::fs::write(
            &ssh_cfg,
            format!("{INCLUDE_START}\nInclude somewhere\nHost keep\n"),
        )
        .unwrap();
        assert!(ensure_include(&paths).is_err());
        assert!(remove_include(&paths).is_err());
        let after = std::fs::read_to_string(&ssh_cfg).unwrap();
        assert!(after.contains("Host keep"));
    }

    #[test]
    fn include_is_active_requires_exact_managed_target() {
        let (dir, paths) = temp_paths();
        let ssh_cfg = dir.path().join("ssh/config");
        std::fs::create_dir_all(ssh_cfg.parent().unwrap()).unwrap();
        let wrong = format!(
            "{INCLUDE_START}\nInclude {}\n{INCLUDE_END}\n",
            dir.path().join("other").display()
        );
        std::fs::write(&ssh_cfg, wrong).unwrap();
        paths.ensure_data_dir().unwrap();
        std::fs::write(
            &paths.managed_ssh_config,
            "Host prod\n  HostName 10.0.0.1\n",
        )
        .unwrap();
        assert!(!include_is_active(&paths));
        std::fs::write(
            &ssh_cfg,
            format!("Host block-first\n{INCLUDE_START}\n{INCLUDE_END}\n"),
        )
        .unwrap();
        assert!(!include_is_active(&paths));
        assert!(ensure_include(&paths).unwrap());
        assert!(include_is_active(&paths));
    }

    #[test]
    fn include_preserves_custom_parent_permissions() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join("custom-config");
        std::fs::create_dir_all(&parent).unwrap();
        current().fs().set_mode(&parent, 0o755).unwrap();
        let vars = vec![
            (
                "HOME".to_string(),
                dir.path().to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_DATA_DIR".to_string(),
                dir.path().join("data").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_SSH_CONFIG".to_string(),
                parent.join("config").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        ensure_include(&paths).unwrap();
        assert_eq!(current().fs().mode(&parent), Some(0o755));
    }

    #[test]
    fn include_secures_dot_ssh_parent() {
        let dir = tempfile::tempdir().unwrap();
        let parent = dir.path().join(".ssh");
        std::fs::create_dir_all(&parent).unwrap();
        current().fs().set_mode(&parent, 0o755).unwrap();
        let vars = vec![
            (
                "HOME".to_string(),
                dir.path().to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_DATA_DIR".to_string(),
                dir.path().join("data").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_SSH_CONFIG".to_string(),
                parent.join("config").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        ensure_include(&paths).unwrap();
        assert_eq!(current().fs().mode(&parent), Some(0o700));
    }

    #[test]
    fn backup_retention_limited() {
        let (_dir, paths) = temp_paths();
        paths.ensure_data_dir().unwrap();
        for _ in 0..8 {
            let p = paths
                .backups_dir
                .join(format!("ssh-config-x{}-a.bak", uuid::Uuid::new_v4()));
            current().fs().write_atomic(&p, b"x", 0o600).unwrap();
        }
        prune_backups(&paths.backups_dir, 5);
        let count = std::fs::read_dir(&paths.backups_dir).unwrap().count();
        assert_eq!(count, 5);
    }
}
