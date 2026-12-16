use std::env;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct Paths {
    pub home: PathBuf,
    pub rex_config_dir: PathBuf,
    pub code_dir: PathBuf,
    pub data_dir: PathBuf,
    pub ssh_dir: PathBuf,
    pub ssh_config: PathBuf,
    pub managed_ssh_config: PathBuf,
    pub hosts_file: PathBuf,
    pub recent_file: PathBuf,
    pub settings_file: PathBuf,
    pub lock_file: PathBuf,
    pub backups_dir: PathBuf,
    pub init_lua: PathBuf,
    pub bin_path: PathBuf,
    pub askpass_path: PathBuf,
    pub runtime_dir: PathBuf,
}

fn env_nonempty(name: &str) -> Option<String> {
    env::var(name).ok().filter(|v| !v.trim().is_empty())
}

fn expand_tilde(raw: &str, home: &Path) -> PathBuf {
    if raw == "~" {
        return home.to_path_buf();
    }
    if let Some(rest) = raw.strip_prefix("~/") {
        return home.join(rest);
    }
    PathBuf::from(raw)
}

impl Paths {
    pub fn from_env() -> Self {
        Self::resolve(&env::vars().collect::<Vec<_>>())
    }

    pub fn resolve(vars: &[(String, String)]) -> Self {
        let get = |name: &str| -> Option<String> {
            vars.iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
                .filter(|v| !v.trim().is_empty())
        };
        let home = PathBuf::from(get("HOME").unwrap_or_else(|| "/".to_string()));

        let xdg_config = get("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".config"));
        let xdg_data = get("XDG_DATA_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home.join(".local/share"));

        let rex_config_dir = if let Some(rc) = get("REX_CONFIG") {
            let p = expand_tilde(&rc, &home);
            if p.extension().and_then(|e| e.to_str()) == Some("lua") {
                p.parent()
                    .map(Path::to_path_buf)
                    .unwrap_or_else(|| xdg_config.join("rex"))
            } else {
                p
            }
        } else {
            xdg_config.join("rex")
        };

        let code_dir = get("REX_SSH_CODE_DIR")
            .map(|v| expand_tilde(&v, &home))
            .unwrap_or_else(|| rex_config_dir.join("rex-ssh"));
        let data_dir = get("REX_SSH_DATA_DIR")
            .map(|v| expand_tilde(&v, &home))
            .unwrap_or_else(|| xdg_data.join("rex-ssh"));
        let ssh_dir = get("REX_SSH_SSH_DIR")
            .map(|v| expand_tilde(&v, &home))
            .unwrap_or_else(|| home.join(".ssh"));
        let ssh_config = get("REX_SSH_SSH_CONFIG")
            .map(|v| expand_tilde(&v, &home))
            .unwrap_or_else(|| ssh_dir.join("config"));
        let init_lua = get("REX_SSH_INIT_LUA")
            .map(|v| expand_tilde(&v, &home))
            .unwrap_or_else(|| rex_config_dir.join("init.lua"));
        let bin_path = get("REX_SSH_BIN")
            .map(|v| expand_tilde(&v, &home))
            .unwrap_or_else(|| home.join(".local/bin/rex-ssh"));
        let askpass_path = get("REX_SSH_ASKPASS")
            .map(|v| expand_tilde(&v, &home))
            .unwrap_or_else(|| {
                bin_path
                    .parent()
                    .map(|d| d.join("rex-ssh-askpass"))
                    .unwrap_or_else(|| PathBuf::from("rex-ssh-askpass"))
            });
        let runtime_dir = get("XDG_RUNTIME_DIR")
            .map(|v| expand_tilde(&v, &home).join("rex-ssh"))
            .unwrap_or_else(|| {
                env::temp_dir().join(format!("rex-ssh-{}", unsafe { libc::getuid() }))
            });

        Self {
            home,
            rex_config_dir,
            code_dir,
            ssh_dir,
            ssh_config,
            managed_ssh_config: data_dir.join("ssh_config"),
            hosts_file: data_dir.join("hosts.json"),
            recent_file: data_dir.join("recent.json"),
            settings_file: data_dir.join("settings.json"),
            lock_file: data_dir.join(".lock"),
            backups_dir: data_dir.join("backups"),
            data_dir,
            init_lua,
            bin_path,
            askpass_path,
            runtime_dir,
        }
    }

    pub fn ensure_data_dir(&self) -> std::io::Result<()> {
        std::fs::create_dir_all(&self.data_dir)?;
        set_mode(&self.data_dir, 0o700)?;
        std::fs::create_dir_all(&self.backups_dir)?;
        set_mode(&self.backups_dir, 0o700)?;
        Ok(())
    }

    pub fn expand_home(&self, raw: &str) -> PathBuf {
        expand_tilde(raw, &self.home)
    }
}

pub fn set_mode(path: &Path, mode: u32) -> std::io::Result<()> {
    use std::os::unix::fs::PermissionsExt;
    let mut perms = std::fs::metadata(path)?.permissions();
    perms.set_mode(mode);
    std::fs::set_permissions(path, perms)
}
