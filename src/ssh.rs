use crate::keyring_store;
use crate::model::HostRecord;
use crate::paths::Paths;
use crate::validation::quote_ssh_value;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::io::Read;
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

pub fn ssh_bin() -> String {
    std::env::var("REX_SSH_SSH_BIN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| "ssh".to_string())
}

pub fn ensure_askpass_link(paths: &Paths) -> Result<(), String> {
    if paths.askpass_path.exists() {
        return Ok(());
    }
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    if let Some(parent) = paths.askpass_path.parent() {
        std::fs::create_dir_all(parent).map_err(|e| format!("create {} failed: {e}", parent.display()))?;
    }
    #[cfg(unix)]
    {
        std::os::unix::fs::symlink(&exe, &paths.askpass_path)
            .map_err(|e| format!("create askpass link failed: {e}"))?;
    }
    Ok(())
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
    env.insert("SSH_ASKPASS".into(), paths.askpass_path.to_string_lossy().into_owned());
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
    env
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
    // Form values are passed as CLI -o options, which take precedence over the
    // user's config and preserve unaffected `Host *` defaults.
    cmd.arg("-o").arg(format!("HostName={}", quote_ssh_value(&host.hostname)));
    if let Some(user) = host.user.as_deref().filter(|s| !s.is_empty()) {
        cmd.arg("-o").arg(format!("User={}", quote_ssh_value(user)));
    }
    if let Some(port) = host.port {
        cmd.arg("-o").arg(format!("Port={port}"));
    }
    if let Some(identity) = host.identity_file.as_deref().filter(|s| !s.is_empty()) {
        cmd.arg("-o").arg(format!("IdentityFile={}", quote_ssh_value(identity)));
    }
    if let Some(proxy) = host.proxy_jump.as_deref().filter(|s| !s.is_empty()) {
        cmd.arg("-o").arg(format!("ProxyJump={}", quote_ssh_value(proxy)));
    }
    for line in &host.extra_options {
        let trimmed = line.trim();
        if !trimmed.is_empty() {
            cmd.arg("-o").arg(trimmed);
        }
    }
    cmd.arg(&probe_alias);
    (cmd, probe_alias)
}

/// Resolve the effective SSH configuration with `ssh -G` before connecting.
/// This catches unknown/bad options and bad port values without touching the network.
pub fn validate_host_config_with_ssh(paths: &Paths, host: &HostRecord) -> Result<(), String> {
    let (mut cmd, _alias) = base_test_command(paths, host, true);
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
    let output = cmd.output().map_err(|e| format!("无法启动 ssh: {e}"))?;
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
            format!("ssh -G 校验失败 (exit {:?})", output.status.code())
        } else {
            detail
        })
    }
}

pub fn build_test_command(paths: &Paths, host: &HostRecord) -> Command {
    let (mut cmd, _alias) = base_test_command(paths, host, false);
    cmd.arg("true");

    let has_saved = host.credentials.password_saved || host.credentials.passphrase_saved;
    let keyring_ok = has_saved && keyring_store::probe_keyring().available;
    if keyring_ok && ensure_askpass_link(paths).is_ok() {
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
        cmd.env("REX_SSH_ASKPASS_ALLOW_TTY", "0");
    } else {
        // Never let the test hang on a tty password prompt.
        cmd.env("SSH_ASKPASS", false_program());
        cmd.env("SSH_ASKPASS_REQUIRE", "force");
        cmd.env("REX_SSH_ASKPASS_ALLOW_TTY", "0");
    }
    cmd.stdin(Stdio::null());
    cmd.stdout(Stdio::piped());
    cmd.stderr(Stdio::piped());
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
    cmd
}

pub fn classify_ssh_error(stderr: &str, timed_out: bool) -> (String, String) {
    let lower = stderr.to_ascii_lowercase();
    let detail = stderr.trim().lines().last().unwrap_or("").trim().to_string();
    if timed_out {
        return (
            "连接超时（10 秒）".into(),
            detail.if_empty("测试连接超过 10 秒，已终止"),
        );
    }
    let summary = if lower.contains("host key verification failed")
        || lower.contains("no ") && lower.contains("host key is known")
    {
        "主机指纹未确认：请先正常连接并确认指纹".to_string()
    } else if lower.contains("connection refused") {
        "连接被拒绝".to_string()
    } else if lower.contains("could not resolve hostname") || lower.contains("name or service not known") {
        "无法解析主机名".to_string()
    } else if lower.contains("permission denied") {
        "认证失败（Permission denied）".to_string()
    } else if lower.contains("connection timed out") || lower.contains("operation timed out") {
        "连接超时".to_string()
    } else if lower.contains("network is unreachable") || lower.contains("no route to host") {
        "网络不可达".to_string()
    } else if lower.contains("bad configuration option") || lower.contains("bad port") {
        "配置无效".to_string()
    } else if lower.contains("connection closed") {
        "连接被关闭".to_string()
    } else {
        detail
            .lines()
            .last()
            .unwrap_or("SSH 测试失败")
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
    let start = Instant::now();
    if let Err(err) = validate_host_config_with_ssh(paths, host) {
        let (summary, detail) = classify_ssh_error(&err, false);
        return TestResult {
            ok: false,
            summary: if summary == "配置无效" { summary } else { "配置无效".to_string() },
            detail,
            timed_out: false,
            elapsed_ms: start.elapsed().as_millis() as u64,
        };
    }
    let mut cmd = build_test_command(paths, host);
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            return TestResult {
                ok: false,
                summary: format!("无法启动 ssh: {e}"),
                detail: String::new(),
                timed_out: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
            }
        }
    };
    let mut stdout = child.stdout.take();
    let mut stderr = child.stderr.take();
    let stdout_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stdout.take() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let stderr_thread = std::thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(mut s) = stderr.take() {
            let _ = s.read_to_end(&mut buf);
        }
        buf
    });
    let pid = child.id() as i32;
    let mut timed_out = false;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Some(status),
            Ok(None) => {
                if start.elapsed() >= timeout {
                    timed_out = true;
                    unsafe {
                        libc::kill(-pid, libc::SIGKILL);
                        libc::kill(pid, libc::SIGKILL);
                    }
                    let _ = child.wait();
                    break None;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
            Err(_) => {
                let _ = child.kill();
                let _ = child.wait();
                break None;
            }
        }
    };
    let out_bytes = stdout_thread.join().unwrap_or_default();
    let err_bytes = stderr_thread.join().unwrap_or_default();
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
            summary: "连接成功".into(),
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
        assert!(classify_ssh_error("Host key verification failed.", false)
            .0
            .contains("指纹"));
        assert!(classify_ssh_error("ssh: connect to host x port 22: Connection refused", false)
            .0
            .contains("拒绝"));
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
            ("REX_SSH_SSH_CONFIG".into(), root.join("ssh_config").to_string_lossy().into_owned()),
            ("REX_SSH_DATA_DIR".into(), root.join("data").to_string_lossy().into_owned()),
        ];
        let paths = Paths::resolve(&vars);
        let mut h = HostRecord::new("alias", "10.1.2.3");
        h.user = Some("deploy".into());
        h.port = Some(2200);
        h.extra_options = vec!["ServerAliveInterval 30".into()];
        let cmd = build_test_command(&paths, &h);
        let args: Vec<String> = cmd.get_args().map(|a| a.to_string_lossy().into_owned()).collect();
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
            ("REX_SSH_SSH_CONFIG".into(), root.join("ssh_config").to_string_lossy().into_owned()),
            ("REX_SSH_DATA_DIR".into(), root.join("data").to_string_lossy().into_owned()),
        ];
        let paths = Paths::resolve(&vars);
        let mut h = HostRecord::new("alias", "10.1.2.3");
        h.extra_options = vec!["DefinitelyNotARealOption yes".into()];
        assert!(validate_host_config_with_ssh(&paths, &h).is_err());
    }
}

