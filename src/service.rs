use crate::external::{scan_external_hosts, ExternalHost};
use crate::keyring_store::CredentialKind;
use crate::model::{HostRecord, SettingsPatch};
use crate::paths::Paths;
use crate::platform::current;
use crate::settings::ResolvedSettings;
use crate::ssh_config::{ensure_include, remove_include, write_managed_config};
use crate::storage::{load_hosts, save_hosts, save_settings_patch, DataLock};
use crate::validation::{normalize_identity_path, validate_group_name, validate_host};
use rust_i18n::t;

#[derive(Debug, Clone)]
pub enum HostSource {
    Managed,
    External,
}

#[derive(Debug, Clone)]
pub struct ListedHost {
    pub id: String,
    pub alias: String,
    pub hostname: String,
    pub user: Option<String>,
    pub port: Option<u16>,
    pub group: Option<String>,
    pub tags: Vec<String>,
    pub notes: String,
    pub source: HostSource,
    pub source_label: String,
    pub credentials: crate::model::CredentialsState,
    pub display_target: String,
}

impl ListedHost {
    pub fn target_string(&self) -> String {
        self.display_target.clone()
    }
}

#[derive(Debug, Clone, Default)]
pub struct HostList {
    pub managed: Vec<ListedHost>,
    pub external: Vec<ListedHost>,
}

impl HostList {
    pub fn all(&self) -> Vec<&ListedHost> {
        self.managed.iter().chain(self.external.iter()).collect()
    }
}

pub const INIT_LUA_START: &str = "-- >>> rex-ssh managed load >>>";
pub const INIT_LUA_END: &str = "-- <<< rex-ssh managed load <<<";
const INIT_LUA_BODY: &str = "require(\"rex-ssh\").setup{}";
const PLUGIN_INIT_LUA: &str = include_str!("../lua/init.lua");
const PLUGIN_BRIDGE_LUA: &str = include_str!("../lua/bridge.lua");

pub fn install_plugin_lua(paths: &Paths) -> Result<(), String> {
    let fs = current().fs();
    fs.ensure_dir(&paths.code_dir).map_err(|e| {
        t!(
            "service.create_data_dir_failed",
            error = format!("{}: {e}", paths.code_dir.display())
        )
        .to_string()
    })?;
    for (name, content) in [
        ("init.lua", PLUGIN_INIT_LUA),
        ("bridge.lua", PLUGIN_BRIDGE_LUA),
    ] {
        let target = paths.code_dir.join(name);
        let existing = fs.read_to_string_if_exists(&target).map_err(|e| {
            t!(
                "service.read_failed",
                path = target.display().to_string(),
                error = e
            )
            .to_string()
        })?;
        if existing.as_deref() == Some(content) {
            continue;
        }
        fs.write_atomic(&target, content.as_bytes(), 0o644)
            .map_err(|e| {
                t!(
                    "service.write_failed",
                    path = target.display().to_string(),
                    error = e
                )
                .to_string()
            })?;
    }
    Ok(())
}

pub fn ensure_init_lua(paths: &Paths) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("service.create_data_dir_failed", error = e).to_string())?;
    let _lock = DataLock::acquire(&paths.lock_file)
        .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
    let fs = current().fs();
    let actual = fs.resolve_symlink_target(&paths.init_lua);
    let existing = fs
        .read_to_string_if_exists(&actual)
        .map_err(|e| {
            t!(
                "service.read_failed",
                path = actual.display().to_string(),
                error = e
            )
            .to_string()
        })?
        .unwrap_or_default();
    if existing.contains(INIT_LUA_START) && existing.contains(INIT_LUA_END) {
        return Ok(());
    }
    let mode = fs.mode(&actual).unwrap_or(0o644);
    if existing.trim().is_empty() {
        let content = format!("{INIT_LUA_START}\n{INIT_LUA_BODY}\n{INIT_LUA_END}\n");
        fs.write_atomic(&actual, content.as_bytes(), mode)
            .map_err(|e| {
                t!(
                    "service.write_failed",
                    path = actual.display().to_string(),
                    error = e
                )
                .to_string()
            })?;
        return Ok(());
    }
    backup_init_lua(paths, &actual, &existing);
    let mut content = existing;
    if !content.ends_with('\n') {
        content.push('\n');
    }
    if !content.trim_end().ends_with('\n') {
        content.push('\n');
    }
    content.push_str(INIT_LUA_START);
    content.push('\n');
    content.push_str(INIT_LUA_BODY);
    content.push('\n');
    content.push_str(INIT_LUA_END);
    content.push('\n');
    fs.write_atomic(&actual, content.as_bytes(), mode)
        .map_err(|e| {
            t!(
                "service.write_failed",
                path = actual.display().to_string(),
                error = e
            )
            .to_string()
        })
}

fn backup_init_lua(paths: &Paths, _actual: &std::path::Path, content: &str) {
    let _ = paths.ensure_data_dir();
    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let bak = paths.backups_dir.join(format!("init.lua-{stamp}.bak"));
    let _ = current().fs().write_atomic(&bak, content.as_bytes(), 0o600);
    prune_init_backups(paths);
}

fn prune_init_backups(paths: &Paths) {
    let fs = current().fs();
    let Ok(entries) = fs.read_dir_paths(&paths.backups_dir) else {
        return;
    };
    let mut files: Vec<_> = entries
        .into_iter()
        .filter(|p| {
            p.file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("init.lua-") && n.ends_with(".bak"))
        })
        .collect();
    files.sort();
    while files.len() > 5 {
        let old = files.remove(0);
        let _ = fs.remove_file(&old);
    }
}

pub fn remove_init_lua_markers(paths: &Paths) -> Result<(), String> {
    let fs = current().fs();
    let actual = fs.resolve_symlink_target(&paths.init_lua);
    let Some(existing) = fs.read_to_string_if_exists(&actual).map_err(|e| {
        t!(
            "service.read_failed",
            path = actual.display().to_string(),
            error = e
        )
        .to_string()
    })?
    else {
        return Ok(());
    };
    if !existing.contains(INIT_LUA_START) || !existing.contains(INIT_LUA_END) {
        return Ok(());
    }
    backup_init_lua(paths, &actual, &existing);
    let mode = fs.mode(&actual).unwrap_or(0o644);
    let mut out = String::new();
    let mut skipping = false;
    for line in existing.lines() {
        if line.trim() == INIT_LUA_START {
            skipping = true;
            continue;
        }
        if line.trim() == INIT_LUA_END {
            skipping = false;
            continue;
        }
        if !skipping {
            out.push_str(line);
            out.push('\n');
        }
    }
    // Collapse excessive blank lines at the end left by block removal.
    while out.ends_with("\n\n\n") {
        out.pop();
    }
    fs.write_atomic(&actual, out.as_bytes(), mode).map_err(|e| {
        t!(
            "service.write_failed",
            path = actual.display().to_string(),
            error = e
        )
        .to_string()
    })
}

pub fn ensure_ready(paths: &Paths) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("service.create_data_dir_failed", error = e).to_string())?;
    let hosts = {
        let _lock = DataLock::acquire(&paths.lock_file)
            .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
        let hosts = load_hosts(paths)?;
        if !current().fs().exists(&paths.hosts_file) {
            save_hosts(paths, &hosts)?;
        }
        hosts
    };
    // Write managed fragment (even empty header) to keep Include target valid.
    write_managed_config(paths, &hosts)?;
    ensure_include(paths)?;
    ensure_init_lua(paths)?;
    install_plugin_lua(paths)?;
    retry_pending_cleanup(paths)?;
    Ok(())
}

pub fn list_hosts(paths: &Paths) -> Result<HostList, String> {
    let hosts = load_hosts(paths)?;
    let external = scan_external_hosts(paths);
    let mut managed: Vec<ListedHost> = hosts
        .hosts
        .values()
        .map(|h| ListedHost {
            id: h.id.clone(),
            alias: h.alias.clone(),
            hostname: h.hostname.clone(),
            user: h.user.clone(),
            port: h.port,
            group: h.group.clone(),
            tags: h.tags.clone(),
            notes: h.notes.clone(),
            source: HostSource::Managed,
            source_label: "managed".into(),
            credentials: h.credentials.clone(),
            display_target: h.display_target(),
        })
        .collect();
    sort_for_all(&mut managed);
    let external: Vec<ListedHost> = external
        .hosts
        .values()
        .filter(|h| !hosts.hosts.values().any(|m| m.alias == h.alias))
        .map(|h| ListedHost {
            id: format!("external:{}", h.alias),
            alias: h.alias.clone(),
            hostname: h.hostname.clone(),
            user: h.user.clone(),
            port: h.port,
            group: None,
            tags: Vec::new(),
            notes: String::new(),
            source: HostSource::External,
            source_label: h.source_file.clone(),
            credentials: Default::default(),
            display_target: h.display_target(),
        })
        .collect();
    Ok(HostList { managed, external })
}

fn sort_for_all(hosts: &mut Vec<ListedHost>) {
    hosts.sort_by(|a, b| {
        a.group
            .as_deref()
            .unwrap_or("")
            .cmp(b.group.as_deref().unwrap_or(""))
            .then_with(|| a.alias.to_lowercase().cmp(&b.alias.to_lowercase()))
            .then_with(|| a.alias.cmp(&b.alias))
    });
}

pub fn get_host(paths: &Paths, id: &str) -> Result<Option<HostRecord>, String> {
    Ok(load_hosts(paths)?.hosts.get(id).cloned())
}

#[derive(Debug, Clone)]
pub enum SaveError {
    Validation(String),
    AliasConflictManaged(String),
    AliasConflictExternal(String),
    NotFound(String),
    Io(String),
}

impl std::fmt::Display for SaveError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            SaveError::Validation(m) => write!(f, "{m}"),
            SaveError::AliasConflictManaged(a) => {
                write!(f, "{}", t!("service.alias_conflict_managed", alias = a))
            }
            SaveError::AliasConflictExternal(a) => {
                write!(f, "{}", t!("service.alias_conflict_external", alias = a))
            }
            SaveError::NotFound(m) => write!(f, "{m}"),
            SaveError::Io(m) => write!(f, "{m}"),
        }
    }
}

fn normalize_groups(groups: &mut Vec<String>) {
    *groups = groups
        .iter()
        .map(|g| g.trim().to_string())
        .filter(|g| !g.is_empty())
        .collect();
    groups.sort_by_key(|g| g.to_lowercase());
    groups.dedup();
}

pub fn create_group(paths: &Paths, group: &str) -> Result<(), String> {
    let group = group.trim();
    validate_group_name(group)?;
    paths
        .ensure_data_dir()
        .map_err(|e| t!("service.create_data_dir_failed", error = e).to_string())?;
    let _lock = DataLock::acquire(&paths.lock_file)
        .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
    let mut hosts = load_hosts(paths)?;
    if !hosts.groups.iter().any(|g| g == group) {
        hosts.groups.push(group.to_string());
        normalize_groups(&mut hosts.groups);
        save_hosts(paths, &hosts)?;
    }
    Ok(())
}

pub fn normalize_host_for_save(paths: &Paths, input: &HostRecord) -> HostRecord {
    let mut h = input.clone();
    h.alias = h.alias.trim().to_string();
    h.hostname = h.hostname.trim().to_string();
    h.user = h
        .user
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    h.identity_file = h
        .identity_file
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|p| normalize_identity_path(p, &paths.home));
    h.proxy_jump = h
        .proxy_jump
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    h.group = h
        .group
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let mut tags: Vec<String> = h
        .tags
        .iter()
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect();
    tags.sort();
    tags.dedup();
    h.tags = tags;
    h.extra_options = h
        .extra_options
        .iter()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    h.notes = h.notes.trim().to_string();
    h
}

pub fn create_host(paths: &Paths, input: &HostRecord) -> Result<HostRecord, SaveError> {
    create_host_internal(paths, input, false)
}

fn create_host_internal(
    paths: &Paths,
    input: &HostRecord,
    allow_external_alias: bool,
) -> Result<HostRecord, SaveError> {
    let mut record = normalize_host_for_save(paths, input);
    if record.id.trim().is_empty() || record.id.starts_with("new:") {
        record.id = uuid::Uuid::new_v4().to_string();
    }
    record.credentials = Default::default();
    upsert_host(paths, record, true, allow_external_alias)
}

pub fn update_host(paths: &Paths, input: &HostRecord) -> Result<HostRecord, SaveError> {
    let record = normalize_host_for_save(paths, input);
    if record.id.is_empty() {
        return Err(SaveError::NotFound(
            t!("service.missing_host_id").to_string(),
        ));
    }
    upsert_host(paths, record, false, false)
}

fn upsert_host(
    paths: &Paths,
    record: HostRecord,
    is_create: bool,
    allow_external_alias: bool,
) -> Result<HostRecord, SaveError> {
    validate_host(&record).map_err(SaveError::Validation)?;
    paths
        .ensure_data_dir()
        .map_err(|e| SaveError::Io(e.to_string()))?;
    let _lock = DataLock::acquire(&paths.lock_file)
        .map_err(|e| SaveError::Io(t!("service.lock_failed", error = e).to_string()))?;
    let old = load_hosts(paths).map_err(SaveError::Io)?;
    if !is_create && !old.hosts.contains_key(&record.id) {
        return Err(SaveError::NotFound(
            t!("service.host_not_found", id = record.id).to_string(),
        ));
    }
    if is_create && old.hosts.contains_key(&record.id) {
        return Err(SaveError::Validation(
            t!("service.host_id_exists", id = record.id).to_string(),
        ));
    }
    if record.id.is_empty() {
        return Err(SaveError::NotFound(
            t!("service.missing_host_id").to_string(),
        ));
    }
    for (id, h) in &old.hosts {
        if id != &record.id && h.alias == record.alias {
            return Err(SaveError::AliasConflictManaged(record.alias.clone()));
        }
    }
    if !allow_external_alias {
        let external = scan_external_hosts(paths);
        if external.hosts.contains_key(&record.alias) {
            return Err(SaveError::AliasConflictExternal(record.alias.clone()));
        }
    }
    let mut candidate = old.clone();
    if let Some(group) = &record.group {
        if !candidate.groups.iter().any(|g| g == group) {
            candidate.groups.push(group.clone());
            normalize_groups(&mut candidate.groups);
        }
    }
    candidate.hosts.insert(record.id.clone(), record.clone());
    // Validate generated fragment with `ssh -G` before committing either file.
    let fragment = crate::ssh_config::render_fragment(&candidate).map_err(SaveError::Validation)?;
    crate::ssh_config::validate_fragment_with_ssh(&fragment, &candidate)
        .map_err(SaveError::Validation)?;
    save_hosts(paths, &candidate).map_err(SaveError::Io)?;
    if let Err(e) = write_managed_config(paths, &candidate) {
        let _ = save_hosts(paths, &old);
        return Err(SaveError::Io(e));
    }
    Ok(record)
}

pub fn delete_host(paths: &Paths, host_id: &str) -> Result<Option<HostRecord>, SaveError> {
    paths
        .ensure_data_dir()
        .map_err(|e| SaveError::Io(t!("service.create_data_dir_failed", error = e).to_string()))?;
    let removed = {
        let _lock = DataLock::acquire(&paths.lock_file)
            .map_err(|e| SaveError::Io(t!("service.lock_failed", error = e).to_string()))?;
        let old = load_hosts(paths).map_err(SaveError::Io)?;
        let Some(removed) = old.hosts.get(host_id).cloned() else {
            return Ok(None);
        };
        let mut candidate = old.clone();
        candidate.hosts.remove(host_id);
        save_hosts(paths, &candidate).map_err(SaveError::Io)?;
        if let Err(e) = write_managed_config(paths, &candidate) {
            let _ = save_hosts(paths, &old);
            return Err(SaveError::Io(e));
        }
        removed
    };
    if let Err(_e) = current().credentials().delete_host(host_id) {
        // Keyring unavailable: queue cleanup for next start.
        let _lock = DataLock::acquire(&paths.lock_file)
            .map_err(|e| SaveError::Io(t!("service.lock_failed", error = e).to_string()))?;
        let mut hosts = load_hosts(paths).map_err(SaveError::Io)?;
        if !hosts.pending_cleanup.contains(&host_id.to_string()) {
            hosts.pending_cleanup.push(host_id.to_string());
            let _ = save_hosts(paths, &hosts);
        }
    }
    Ok(Some(removed))
}

pub fn retry_pending_cleanup(paths: &Paths) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("service.create_data_dir_failed", error = e).to_string())?;
    let _lock = DataLock::acquire(&paths.lock_file)
        .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
    let mut hosts = load_hosts(paths)?;
    if hosts.pending_cleanup.is_empty() {
        return Ok(());
    }
    let mut remaining = Vec::new();
    for id in &hosts.pending_cleanup {
        match current().credentials().delete_host(id) {
            Ok(()) => {}
            Err(_) => remaining.push(id.clone()),
        }
    }
    if remaining != hosts.pending_cleanup {
        hosts.pending_cleanup = remaining;
        save_hosts(paths, &hosts)?;
    }
    Ok(())
}

pub fn delete_group_and_hosts(paths: &Paths, group: &str) -> Result<usize, String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("service.create_data_dir_failed", error = e).to_string())?;
    let removed_ids: Vec<String> = {
        let _lock = DataLock::acquire(&paths.lock_file)
            .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
        let old = load_hosts(paths)?;
        let removed_ids: Vec<String> = old
            .hosts
            .values()
            .filter(|h| h.group.as_deref() == Some(group))
            .map(|h| h.id.clone())
            .collect();
        if removed_ids.is_empty() {
            return Ok(0);
        }
        let mut candidate = old.clone();
        candidate.groups.retain(|g| g != group);
        normalize_groups(&mut candidate.groups);
        for id in &removed_ids {
            candidate.hosts.remove(id);
        }
        save_hosts(paths, &candidate)?;
        if let Err(e) = write_managed_config(paths, &candidate) {
            let _ = save_hosts(paths, &old);
            return Err(e);
        }
        removed_ids
    };
    for host_id in &removed_ids {
        if current().credentials().delete_host(host_id).is_err() {
            let _lock = DataLock::acquire(&paths.lock_file)
                .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
            let mut hosts = load_hosts(paths)?;
            if !hosts.pending_cleanup.contains(host_id) {
                hosts.pending_cleanup.push(host_id.clone());
                let _ = save_hosts(paths, &hosts);
            }
        }
    }
    Ok(removed_ids.len())
}

pub fn rename_group(paths: &Paths, old: &str, new: &str) -> Result<usize, String> {
    let new = new.trim();
    validate_group_name(new)?;
    if old == new {
        return Ok(0);
    }
    paths
        .ensure_data_dir()
        .map_err(|e| t!("service.create_data_dir_failed", error = e).to_string())?;
    let _lock = DataLock::acquire(&paths.lock_file)
        .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
    let mut hosts = load_hosts(paths)?;
    let had_stored_group = hosts.groups.iter().any(|g| g == old);
    let mut changed = 0usize;
    for host in hosts.hosts.values_mut() {
        if host.group.as_deref() == Some(old) {
            host.group = Some(new.to_string());
            changed += 1;
        }
    }
    if had_stored_group || changed > 0 {
        hosts.groups.retain(|g| g != old);
        if !hosts.groups.iter().any(|g| g == new) {
            hosts.groups.push(new.to_string());
        }
        normalize_groups(&mut hosts.groups);
        save_hosts(paths, &hosts)?;
    }
    Ok(changed)
}

pub fn delete_group(paths: &Paths, group: &str) -> Result<usize, String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("service.create_data_dir_failed", error = e).to_string())?;
    let _lock = DataLock::acquire(&paths.lock_file)
        .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
    let mut hosts = load_hosts(paths)?;
    let had_stored_group = hosts.groups.iter().any(|g| g == group);
    let mut changed = 0usize;
    for host in hosts.hosts.values_mut() {
        if host.group.as_deref() == Some(group) {
            host.group = None;
            changed += 1;
        }
    }
    if had_stored_group || changed > 0 {
        hosts.groups.retain(|g| g != group);
        save_hosts(paths, &hosts)?;
    }
    Ok(changed)
}

pub fn set_host_secret(
    paths: &Paths,
    host_id: &str,
    kind: &CredentialKind,
    secret: &str,
) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("service.create_data_dir_failed", error = e).to_string())?;
    let _lock = DataLock::acquire(&paths.lock_file)
        .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
    let mut hosts = load_hosts(paths)?;
    if !hosts.hosts.contains_key(host_id) {
        return Err(t!("service.host_not_found", id = host_id).to_string());
    }
    current()
        .credentials()
        .set(host_id, kind, secret)
        .map_err(|e| e.to_string())?;
    let Some(host) = hosts.hosts.get_mut(host_id) else {
        let _ = current().credentials().delete(host_id, kind);
        return Err(t!("service.host_not_found", id = host_id).to_string());
    };
    match kind {
        CredentialKind::Password => host.credentials.password_saved = true,
        CredentialKind::Passphrase => host.credentials.passphrase_saved = true,
    }
    if let Err(e) = save_hosts(paths, &hosts) {
        let _ = current().credentials().delete(host_id, kind);
        return Err(e);
    }
    Ok(())
}

pub fn clear_host_secret(
    paths: &Paths,
    host_id: &str,
    kind: &CredentialKind,
) -> Result<(), String> {
    paths
        .ensure_data_dir()
        .map_err(|e| t!("service.create_data_dir_failed", error = e).to_string())?;
    let _lock = DataLock::acquire(&paths.lock_file)
        .map_err(|e| t!("service.lock_failed", error = e).to_string())?;
    let mut hosts = load_hosts(paths)?;
    if !hosts.hosts.contains_key(host_id) {
        return Err(t!("service.host_not_found", id = host_id).to_string());
    }
    current()
        .credentials()
        .delete(host_id, kind)
        .map_err(|e| e.to_string())?;
    let Some(host) = hosts.hosts.get_mut(host_id) else {
        return Err(t!("service.host_not_found", id = host_id).to_string());
    };
    match kind {
        CredentialKind::Password => host.credentials.password_saved = false,
        CredentialKind::Passphrase => host.credentials.passphrase_saved = false,
    }
    save_hosts(paths, &hosts)
}

pub fn copy_external_to_managed(
    paths: &Paths,
    ext: &ExternalHost,
    alias_override: Option<&str>,
) -> Result<HostRecord, SaveError> {
    let alias = alias_override.unwrap_or(&ext.alias).to_string();
    let mut record = HostRecord::new(alias, &ext.hostname);
    record.user = ext.user.clone();
    record.port = ext.port;
    record.identity_file = ext.identity_file.clone();
    record.proxy_jump = ext.proxy_jump.clone();
    if record.hostname.is_empty() {
        record.hostname = ext.alias.clone();
    }
    create_host_internal(paths, &record, true)
}

pub fn save_settings(paths: &Paths, patch: &SettingsPatch) -> Result<(), String> {
    let mut merged = crate::storage::load_settings_patch(paths)?;
    if patch.panel_layout.is_some() {
        merged.panel_layout = patch.panel_layout.clone();
    }
    if patch.panel_ratio.is_some() {
        merged.panel_ratio = patch.panel_ratio;
    }
    if patch.overlay_ratio.is_some() {
        merged.overlay_ratio = patch.overlay_ratio;
    }
    if patch.open_mode.is_some() {
        merged.open_mode = patch.open_mode.clone();
    }
    if patch.auto_import_external.is_some() {
        merged.auto_import_external = patch.auto_import_external;
    }
    if patch.jump_on_open.is_some() {
        merged.jump_on_open = patch.jump_on_open;
    }
    if patch.confirm_delete.is_some() {
        merged.confirm_delete = patch.confirm_delete;
    }
    if patch.show_key_hints.is_some() {
        merged.show_key_hints = patch.show_key_hints;
    }
    if patch.language.is_some() {
        merged.language = patch.language.clone();
    }
    // Validate effective result before save.
    let setup = crate::settings::setup_patch_from_env();
    let mut eff = crate::model::EffectiveSettings::default();
    eff.apply(&setup)?;
    eff.apply(&merged)?;
    save_settings_patch(paths, &merged)
}

pub fn load_effective_settings(paths: &Paths) -> Result<ResolvedSettings, String> {
    let setup = crate::settings::setup_patch_from_env();
    ResolvedSettings::load(paths, setup)
}

pub fn reset_settings(paths: &Paths) -> Result<(), String> {
    save_settingspatch_empty(paths)
}

fn save_settingspatch_empty(paths: &Paths) -> Result<(), String> {
    save_settings_patch(paths, &SettingsPatch::default())
}

pub fn uninstall_markers(paths: &Paths, purge: bool) -> Result<(), String> {
    remove_include(paths)?;
    remove_init_lua_markers(paths)?;
    if purge {
        let hosts = load_hosts(paths)?;
        let mut failed = Vec::new();
        for id in hosts.hosts.keys().chain(hosts.pending_cleanup.iter()) {
            if let Err(e) = current().credentials().delete_host(id) {
                failed.push(format!("{id}: {e}"));
            }
        }
        if !failed.is_empty() {
            return Err(t!(
                "service.keyring_cleanup_failed",
                data_dir = paths.data_dir.display().to_string(),
                failed = failed.join("; ")
            )
            .to_string());
        }
        match current().fs().remove_dir_all(&paths.data_dir) {
            Ok(()) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(e) => {
                return Err(t!(
                    "service.data_dir_remove_failed",
                    data_dir = paths.data_dir.display().to_string(),
                    error = e.to_string()
                )
                .to_string())
            }
        }
    }
    Ok(())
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
                "REX_SSH_SSH_DIR".to_string(),
                root.join("ssh").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_SSH_CONFIG".to_string(),
                root.join("ssh/config").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_INIT_LUA".to_string(),
                root.join("init.lua").to_string_lossy().into_owned(),
            ),
        ];
        (dir, Paths::resolve(&vars))
    }

    #[test]
    fn crud_generates_ssh_config_and_rejects_alias_conflicts() {
        let (_dir, paths) = temp_paths();
        ensure_ready(&paths).unwrap();
        let mut h = HostRecord::new("prod", "10.0.0.1");
        h.user = Some("deploy".into());
        h.port = Some(2222);
        let saved = create_host(&paths, &h).unwrap();
        let fragment = std::fs::read_to_string(&paths.managed_ssh_config).unwrap();
        assert!(fragment.contains("Host prod"));
        assert!(fragment.contains("HostName 10.0.0.1"));
        assert!(fragment.contains("User deploy"));
        let cfg = std::fs::read_to_string(&paths.ssh_config).unwrap();
        assert!(cfg.starts_with(crate::ssh_config::INCLUDE_START));
        assert!(crate::ssh_config::include_is_active(&paths));

        let mut dup = HostRecord::new("prod", "10.0.0.2");
        dup.id = "another".into();
        let err = create_host(&paths, &dup).unwrap_err();
        assert!(matches!(err, SaveError::AliasConflictManaged(_)));

        let mut edit = saved.clone();
        edit.alias = "prod2".into();
        let updated = update_host(&paths, &edit).unwrap();
        assert_eq!(updated.alias, "prod2");
        let fragment = std::fs::read_to_string(&paths.managed_ssh_config).unwrap();
        assert!(fragment.contains("Host prod2"));
        assert!(!fragment.contains("Host prod\n"));

        let removed = delete_host(&paths, &saved.id).unwrap();
        assert!(removed.is_some());
        let hosts = load_hosts(&paths).unwrap();
        assert!(hosts.hosts.is_empty());
    }

    #[test]
    fn invalid_extra_option_is_rejected_before_write() {
        let (_dir, paths) = temp_paths();
        ensure_ready(&paths).unwrap();
        let mut h = HostRecord::new("bad", "10.0.0.1");
        h.extra_options = vec!["ProxyCommand evil".into()];
        assert!(create_host(&paths, &h).is_err());
        let hosts = load_hosts(&paths).unwrap();
        assert!(hosts.hosts.is_empty());
    }
}
