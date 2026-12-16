use crate::keyring_store;
use crate::model::HostRecord;
use crate::paths::Paths;
use crate::validation::quote_ssh_value;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::sync::mpsc;
use std::time::{Duration, Instant};
use zeroize::Zeroize;

pub fn ssh_bin() -> String {
    std::env::var("REX_SSH_SSH_BIN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "ssh".to_string())
}

pub fn ensure_askpass_link(paths: &Paths) -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    match std::fs::symlink_metadata(&paths.askpass_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() {
                if std::fs::read_link(&paths.askpass_path).ok().as_deref() == Some(exe.as_path()) {
                    return Ok(());
                }
                std::fs::remove_file(&paths.askpass_path)
                    .map_err(|e| format!("remove stale askpass link failed: {e}"))?;
            } else {
                return Err(format!(
                    "askpass path exists and is not a symlink: {}",
                    paths.askpass_path.display()
                ));
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("inspect askpass path failed: {e}")),
    }
    if let Some(parent) = paths.askpass_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("create {} failed: {e}", parent.display()))?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&exe, &paths.askpass_path)
            .map_err(|e| format!("create askpass link failed: {e}"))?;
    }
    Ok(())
}

fn credential_kinds_env(host: &HostRecord, secrets: &TestSecrets) -> String {
    let mut kinds = Vec::new();
    let password =
        secrets.password.is_some() || (host.credentials.password_saved && !secrets.clear_password);
    let passphrase = secrets.passphrase.is_some()
        || (host.credentials.passphrase_saved && !secrets.clear_passphrase);
    if password {
        kinds.push("password");
    }
    if passphrase {
        kinds.push("passphrase");
    }
    kinds.join(",")
}

fn apply_askpass_env(
    cmd: &mut Command,
    paths: &Paths,
    host: &HostRecord,
    kinds: &str,
    grant: Option<(&Path, &str)>,
    allow_tty: bool,
) {
    cmd.env("SSH_ASKPASS", paths.askpass_path.to_string_lossy().as_ref());
    cmd.env("SSH_ASKPASS_REQUIRE", "force");
    cmd.env("REX_SSH_HOST_ID", &host.id);
    cmd.env("REX_SSH_ASKPASS_HOST", &host.hostname);
    if let Some(user) = host.user.as_deref().filter(|s| !s.is_empty()) {
        cmd.env("REX_SSH_ASKPASS_USER", user);
    }
    if let Some(id) = host.identity_file.as_deref().filter(|s| !s.is_empty()) {
        cmd.env("REX_SSH_ASKPASS_IDENTITY", id);
    }
    cmd.env(
        "REX_SSH_ASKPASS_ALLOW_TTY",
        if allow_tty { "1" } else { "0" },
    );
    if !kinds.is_empty() {
        cmd.env("REX_SSH_ASKPASS_TYPES", kinds);
    }
    if let Some((path, nonce)) = grant {
        cmd.env("REX_SSH_GRANT_FILE", path);
        cmd.env("REX_SSH_GRANT_NONCE", nonce);
    }
}

/// Environment for a terminal `ssh <alias>` connection.
/// Returns empty when no saved credentials or keyring is unavailable, so ssh
/// falls back to its native tty prompt.
pub fn connection_askpass_env(paths: &Paths, host: &HostRecord) -> BTreeMap<String, String> {
    let mut env = BTreeMap::new();
    let has_saved = host.credentials.password_saved || host.credentials.passphrase_saved;
    if !has_saved {
        return env;
    }
    if !keyring_store::probe_keyring().available {
        return env;
    }
    if ensure_askpass_link(paths).is_err() {
        return env;
    }
    env.insert(
        "SSH_ASKPASS".into(),
        paths.askpass_path.to_string_lossy().into_owned(),
    );
    env.insert("SSH_ASKPASS_REQUIRE".into(), "force".into());
    env.insert("REX_SSH_HOST_ID".into(), host.id.clone());
    env.insert("REX_SSH_ASKPASS_HOST".into(), host.hostname.clone());
    if let Some(user) = host.user.as_deref().filter(|s| !s.is_empty()) {
        env.insert("REX_SSH_ASKPASS_USER".into(), user.to_string());
    }
    if let Some(id) = host.identity_file.as_deref().filter(|s| !s.is_empty()) {
        env.insert("REX_SSH_ASKPASS_IDENTITY".into(), id.to_string());
    }
    env.insert("REX_SSH_ASKPASS_ALLOW_TTY".into(), "1".into());
    let kinds = credential_kinds_env(host, &TestSecrets::default());
    if !kinds.is_empty() {
        env.insert("REX_SSH_ASKPASS_TYPES".into(), kinds);
    }
    env
}

#[derive(Debug, Clone, Default)]
pub struct TestSecrets {
    pub password: Option<String>,
    pub passphrase: Option<String>,
    pub clear_password: bool,
    pub clear_passphrase: bool,
}

impl Drop for TestSecrets {
    fn drop(&mut self) {
        if let Some(s) = &mut self.password {
            s.zeroize();
        }
        if let Some(s) = &mut self.passphrase {
            s.zeroize();
        }
    }
}

struct TempGrant {
    dir: PathBuf,
}

impl Drop for TempGrant {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.dir);
    }
}

fn create_grant(
    paths: &Paths,
    secrets: &TestSecrets,
) -> Result<Option<(TempGrant, PathBuf, String)>, String> {
    if secrets.password.is_none() && secrets.passphrase.is_none() {
        return Ok(None);
    }
    paths
        .ensure_data_dir()
        .map_err(|e| format!("create data dir failed: {e}"))?;
    let nonce = uuid::Uuid::new_v4().to_string();
    let dir = paths.data_dir.join(format!("test-grant-{nonce}"));
    std::fs::create_dir_all(&dir).map_err(|e| format!("create grant dir failed: {e}"))?;
    crate::paths::set_mode(&dir, 0o700).map_err(|e| format!("chmod grant dir failed: {e}"))?;
    let file = dir.join("grant.json");
    let mut value = serde_json::json!({"nonce": nonce});
    if let Some(p) = &secrets.password {
        value["password"] = serde_json::Value::String(p.clone());
    }
    if let Some(p) = &secrets.passphrase {
        value["passphrase"] = serde_json::Value::String(p.clone());
    }
    let bytes = serde_json::to_vec(&value).map_err(|e| format!("encode grant failed: {e}"))?;
    std::fs::write(&file, bytes).map_err(|e| format!("write grant failed: {e}"))?;
    crate::paths::set_mode(&file, 0o600).map_err(|e| format!("chmod grant failed: {e}"))?;
    Ok(Some((TempGrant { dir }, file, nonce)))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TestResult {
    pub ok: bool,
    pub summary: String,
    pub detail: String,
    pub timed_out: bool,
    pub elapsed_ms: u64,
}

fn config_path_for_ssh(paths: &Paths) -> String {
    if paths.ssh_config.exists() {
        paths.ssh_config.to_string_lossy().into_owned()
    } else {
        "/dev/null".to_string()
    }
}

fn false_program() -> String {
    for p in ["/bin/false", "/usr/bin/false"] {
        if Path::new(p).exists() {
            return p.to_string();
        }
    }
    "/bin/false".to_string()
}

fn base_test_command(paths: &Paths, host: &HostRecord, print_config: bool) -> (Command, String) {
    let probe_alias = format!("rex-ssh-probe-{}", &uuid::Uuid::new_v4().to_string()[..8]);
    let mut cmd = Command::new(ssh_bin());
    if print_config {
        cmd.arg("-G");
    }
    cmd.arg("-F").arg(config_path_for_ssh(paths));
    cmd.arg("-o").arg("ControlMaster=no");
    cmd.arg("-o").arg("ControlPath=none");
    cmd.arg("-o").arg("ControlPersist=no");
    cmd.arg("-o").arg("StrictHostKeyChecking=yes");
    cmd.arg("-o").arg("ConnectTimeout=5");
    cmd.arg("-o").arg(format!(
        "UserKnownHostsFile={}",
        quote_ssh_value(&paths.ssh_dir.join("known_hosts").to_string_lossy())
    ));
    // Form values are passed as CLI -o options, which take precedence over the
    // user's config and preserve unaffected `Host *` defaults.
    cmd.arg("-o")
        .arg(format!("HostName={}", quote_ssh_value(&host.hostname)));
    if let Some(user) = host.user.as_deref().filter(|s| !s.is_empty()) {
        cmd.arg("-o").arg(format!("User={}", quote_ssh_value(user)));
    }
    if let Some(port) = host.port {
        cmd.arg("-o").arg(format!("Port={port}"));
    }
    if let Some(identity) = host.identity_file.as_deref().filter(|s| !s.is_empty()) {
        cmd.arg("-o")
            .arg(format!("IdentityFile={}", quote_ssh_value(identity)));
    }
    if let Some(proxy) = host.proxy_jump.as_deref().filter(|s| !s.is_empty()) {
        cmd.arg("-o")
            .arg(format!("ProxyJump={}", quote_ssh_value(proxy)));
    }
    for line in &host.extra_options {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            cmd.arg("-o").arg(trimmed);
        }
    }
    cmd.arg(&probe_alias);
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        unsafe {
            cmd.pre_exec(|| {
                libc::setpgid(0, 0);
                Ok(())
            });
        }
    }
    (cmd, probe_alias)
}

fn kill_process_tree(pid: i32) {
    unsafe {
        libc::kill(-pid, libc::SIGKILL);
        libc::kill(pid, libc::SIGKILL);
    }
}

fn run_command_with_timeout(mut cmd: Command, timeout: Duration) -> Result<Output, String> {
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let mut child = cmd
        .spawn()
        .map_err(|e| t!("ssh.spawn_failed", error = e).to_string())?;
    let pid = child.id() as i32;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout.take() {
            let _ = s.read_to_end(&mut buf);
        }
        let _ = out_tx.send(buf);
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr.take() {
            let _ = s.read_to_end(&mut buf);
        }
        let _ = err_tx.send(buf);
    });
    let start = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if start.elapsed() >= timeout {
                    kill_process_tree(pid);
                    let _ = child.wait();
                    return Err(t!("ssh.process_timeout", seconds = timeout.as_secs()).to_string());
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                kill_process_tree(pid);
                let _ = child.wait();
                return Err(t!("ssh.wait_failed", error = e).to_string());
            }
        }
    };
    let stdout = out_rx
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    let stderr = err_rx
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    let _ = out_handle.join();
    let _ = err_handle.join();
    Ok(Output {
        status,
        stdout,
        stderr,
    })
}

/// Resolve the effective SSH configuration with `ssh -G` before connecting.
/// This catches unknown/bad options and bad port values without touching the network.
pub fn validate_host_config_with_ssh(paths: &Paths, host: &HostRecord) -> Result<(), String> {
    let (cmd, _alias) = base_test_command(paths, host, true);
    let output = run_command_with_timeout(cmd, Duration::from_secs(5))?;
    if output.status.success() {
        Ok(())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let detail = stderr
            .lines()
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .collect::<Vec<_>>()
            .join("; ");
        Err(if detail.is_empty() {
            t!(
                "ssh.ssh_g_failed",
                code = format!("{:?}", output.status.code())
            )
            .to_string()
        } else {
            detail
        })
    }
}

fn build_test_command_with_secrets(
    paths: &Paths,
    host: &HostRecord,
    secrets: &TestSecrets,
) -> Result<(Command, Option<(TempGrant, PathBuf, String)>), String> {
    let (mut cmd, _alias) = base_test_command(paths, host, false);
    cmd.arg("true");
    let kinds = credential_kinds_env(host, secrets);
    let grant = create_grant(paths, secrets)?;
    let keyring_ok = (host.credentials.password_saved && !secrets.clear_password
        || host.credentials.passphrase_saved && !secrets.clear_passphrase)
        && keyring_store::probe_keyring().available;
    let askpass_ok = ensure_askpass_link(paths).is_ok();
    if askpass_ok && (grant.is_some() || (!kinds.is_empty() && keyring_ok)) {
        let grant_ref = grant
            .as_ref()
            .map(|(_, path, nonce)| (path.as_path(), nonce.as_str()));
        apply_askpass_env(&mut cmd, paths, host, &kinds, grant_ref, false);
    } else {
        // Never let the test hang on a tty password prompt.
        cmd.env("SSH_ASKPASS", false_program());
        cmd.env("SSH_ASKPASS_REQUIRE", "force");
        cmd.env("REX_SSH_ASKPASS_ALLOW_TTY", "0");
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    Ok((cmd, grant))
}

pub fn build_test_command(paths: &Paths, host: &HostRecord) -> Command {
    build_test_command_with_secrets(paths, host, &TestSecrets::default())
        .expect("build test command without secrets cannot fail")
        .0
}

pub fn classify_ssh_error(stderr: &str, timed_out: bool) -> (String, String) {
    let lower = stderr.to_ascii_lowercase();
    let detail = stderr
        .trim()
        .lines()
        .last()
        .unwrap_or("")
        .trim()
        .to_string();
    if timed_out {
        return (
            t!("ssh.connection_timeout_summary").to_string(),
            detail.if_empty(&t!("ssh.connection_timeout_detail")),
        );
    }
    let summary = if lower.contains("host key verification failed")
        || lower.contains("no ") && lower.contains("host key is known")
    {
        t!("ssh.host_key_unconfirmed").to_string()
    } else if lower.contains("connection refused") {
        t!("ssh.connection_refused").to_string()
    } else if lower.contains("could not resolve hostname")
        || lower.contains("name or service not known")
    {
        t!("ssh.resolve_failed").to_string()
    } else if lower.contains("permission denied") {
        t!("ssh.permission_denied").to_string()
    } else if lower.contains("connection timed out") || lower.contains("operation timed out") {
        t!("ssh.connection_timed_out").to_string()
    } else if lower.contains("network is unreachable") || lower.contains("no route to host") {
        t!("ssh.network_unreachable").to_string()
    } else if lower.contains("bad configuration option") || lower.contains("bad port") {
        t!("ssh.invalid_config").to_string()
    } else if lower.contains("connection closed") {
        t!("ssh.connection_closed").to_string()
    } else {
        detail
            .lines()
            .last()
            .unwrap_or(&t!("ssh.test_failed"))
            .trim()
            .to_string()
    };
    (summary, detail)
}

trait IfEmpty {
    fn if_empty(self, fallback: &str) -> String;
}

impl IfEmpty for String {
    fn if_empty(self, fallback: &str) -> String {
        if self.is_empty() {
            fallback.to_string()
        } else {
            self
        }
    }
}

pub fn test_connection(paths: &Paths, host: &HostRecord, timeout: Duration) -> TestResult {
    test_connection_with_secrets(paths, host, timeout, &TestSecrets::default())
}

pub fn test_connection_with_secrets(
    paths: &Paths,
    host: &HostRecord,
    timeout: Duration,
    secrets: &TestSecrets,
) -> TestResult {
    let start = Instant::now();
    if let Err(err) = validate_host_config_with_ssh(paths, host) {
        let (_, detail) = classify_ssh_error(&err, false);
        return TestResult {
            ok: false,
            summary: t!("ssh.invalid_config").to_string(),
            detail,
            timed_out: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
        };
    }
    let (mut cmd, _grant) = match build_test_command_with_secrets(paths, host, secrets) {
        Ok(v) => v,
        Err(e) => {
            return TestResult {
                ok: false,
                summary: t!("ssh.invalid_config").to_string(),
                detail: e,
                timed_out: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
    };
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return TestResult {
                ok: false,
                summary: t!("ssh.spawn_failed", error = e).to_string(),
                detail: String::new(),
                timed_out: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
    };
    let pid = child.id() as i32;
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let (out_tx, out_rx) = mpsc::channel();
    let (err_tx, err_rx) = mpsc::channel();
    let out_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout.take() {
            let _ = s.read_to_end(&mut buf);
        }
        let _ = out_tx.send(buf);
    });
    let err_handle = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr.take() {
            let _ = s.read_to_end(&mut buf);
        }
        let _ = err_tx.send(buf);
    });
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    kill_process_tree(pid);
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                kill_process_tree(pid);
                let _ = child.wait();
                break None;
            }
        }
    };
    let out_bytes = out_rx
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    let err_bytes = err_rx
        .recv_timeout(Duration::from_secs(1))
        .unwrap_or_default();
    let _ = out_handle.join();
    let _ = err_handle.join();
    let _stdout = String::from_utf8_lossy(&out_bytes);
    let stderr = String::from_utf8_lossy(&err_bytes).into_owned();
    let elapsed_ms = start.elapsed().as_millis() as u64;
    if timed_out {
        let (summary, detail) = classify_ssh_error(&stderr, true);
        return TestResult {
            ok: false,
            summary,
            detail,
            timed_out: true,
            elapsed_ms,
        };
    }
    let ok = status.is_some_and(|s| s.success());
    if ok {
        TestResult {
            ok: true,
            summary: t!("ssh.test_success").to_string(),
            detail: String::new(),
            timed_out: false,
            elapsed_ms,
        }
    } else {
        let (summary, detail) = classify_ssh_error(&stderr, false);
        TestResult {
            ok: false,
            summary,
            detail,
            timed_out: false,
            elapsed_ms,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_classification() {
        rust_i18n::set_locale(crate::i18n::ZH_CN);
        assert!(classify_ssh_error("Host key verification failed.", false)
            .0
            .contains("指纹"));
        assert!(
            classify_ssh_error("ssh: connect to host x port 22: Connection refused", false)
                .0
                .contains("拒绝")
        );
        assert!(classify_ssh_error("Could not resolve hostname nope", false)
            .0
            .contains("解析"));
        assert!(classify_ssh_error("Permission denied (publickey)", false)
            .0
            .contains("认证"));
        assert!(classify_ssh_error("", true).0.contains("超时"));
    }

    #[test]
    fn test_command_applies_form_fields() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let vars = vec![
            ("HOME".into(), root.to_string_lossy().into_owned()),
            (
                "REX_SSH_SSH_CONFIG".into(),
                root.join("ssh_config").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_DATA_DIR".into(),
                root.join("data").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        let mut h = HostRecord::new("alias", "10.1.2.3");
        h.user = Some("deploy".into());
        h.port = Some(2200);
        h.extra_options = vec!["ServerAliveInterval 30".into()];
        let cmd = build_test_command(&paths, &h);
        let args: Vec<String> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.contains(&"HostName=10.1.2.3".to_string()));
        assert!(args.contains(&"User=deploy".to_string()));
        assert!(args.contains(&"Port=2200".to_string()));
        assert!(args.contains(&"ServerAliveInterval 30".to_string()));
        assert!(args.iter().any(|a| a.starts_with("rex-ssh-probe-")));
    }

    #[test]
    fn validate_host_config_catches_unknown_option() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let vars = vec![
            ("HOME".into(), root.to_string_lossy().into_owned()),
            (
                "REX_SSH_SSH_CONFIG".into(),
                root.join("ssh_config").to_string_lossy().into_owned(),
            ),
            (
                "REX_SSH_DATA_DIR".into(),
                root.join("data").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        let mut h = HostRecord::new("alias", "10.1.2.3");
        h.extra_options = vec!["DefinitelyNotARealOption yes".into()];
        assert!(validate_host_config_with_ssh(&paths, &h).is_err());
    }
}
