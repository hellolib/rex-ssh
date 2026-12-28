use crate::model::HostRecord;
use crate::paths::Paths;
use crate::platform::current;
use crate::platform::traits::{ProcessError, ProcessOutput};
use crate::validation::quote_ssh_value;
use rust_i18n::t;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use zeroize::Zeroize;

pub fn ssh_bin() -> String {
    std::env::var("REX_SSH_SSH_BIN")
        .ok()
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| {
            #[cfg(target_os = "windows")]
            {
                let system = std::path::Path::new(r"C:\Windows\System32\OpenSSH\ssh.exe");
                if system.exists() {
                    return system.to_string_lossy().into_owned();
                }
                "ssh.exe".to_string()
            }
            #[cfg(not(target_os = "windows"))]
            {
                "ssh".to_string()
            }
        })
}

fn ssh_sibling_tool(name: &str) -> String {
    let ssh = ssh_bin();
    let path = Path::new(&ssh);
    if path.components().count() > 1 {
        if let Some(parent) = path.parent() {
            #[cfg(target_os = "windows")]
            let candidate = parent.join(format!("{name}.exe"));
            #[cfg(not(target_os = "windows"))]
            let candidate = parent.join(name);
            if candidate.exists() {
                return candidate.to_string_lossy().into_owned();
            }
        }
    }
    #[cfg(target_os = "windows")]
    {
        let system =
            std::path::Path::new(r"C:\Windows\System32\OpenSSH").join(format!("{name}.exe"));
        if system.exists() {
            return system.to_string_lossy().into_owned();
        }
        format!("{name}.exe")
    }
    #[cfg(not(target_os = "windows"))]
    {
        name.to_string()
    }
}

pub fn askpass_program(paths: &Paths) -> Result<String, String> {
    if paths.askpass_override {
        return Ok(paths.askpass_path.to_string_lossy().into_owned());
    }
    let exe = std::env::current_exe().map_err(|e| format!("current_exe failed: {e}"))?;
    Ok(exe.to_string_lossy().into_owned())
}

pub fn ensure_askpass_ready(paths: &Paths) -> Result<(), String> {
    if paths.askpass_override {
        if !current().fs().is_file(&paths.askpass_path) {
            return Err(format!(
                "REX_SSH_ASKPASS is not a file: {}",
                paths.askpass_path.display()
            ));
        }
        return Ok(());
    }
    askpass_program(paths).map(|_| ())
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
    let program = askpass_program(paths).unwrap_or_default();
    cmd.env("SSH_ASKPASS", program);
    if !paths.askpass_override {
        cmd.env("REX_SSH_ASKPASS_MODE", "1");
    }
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
    if !current().credentials().probe().available {
        return env;
    }
    if ensure_askpass_ready(paths).is_err() {
        return env;
    }
    let program = askpass_program(paths).unwrap_or_default();
    env.insert("SSH_ASKPASS".into(), program);
    if !paths.askpass_override {
        env.insert("REX_SSH_ASKPASS_MODE".into(), "1".into());
    }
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
        let _ = current().fs().remove_dir_all(&self.dir);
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
    let fs = current().fs();
    fs.ensure_private_dir(&dir)
        .map_err(|e| format!("create grant dir failed: {e}"))?;
    let file = dir.join("grant.json");
    let mut value = serde_json::json!({"nonce": nonce});
    if let Some(p) = &secrets.password {
        value["password"] = serde_json::Value::String(p.clone());
    }
    if let Some(p) = &secrets.passphrase {
        value["passphrase"] = serde_json::Value::String(p.clone());
    }
    let bytes = serde_json::to_vec(&value).map_err(|e| format!("encode grant failed: {e}"))?;
    fs.write_atomic(&file, &bytes, 0o600)
        .map_err(|e| format!("write grant failed: {e}"))?;
    Ok(Some((TempGrant { dir }, file, nonce)))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostKeyEntry {
    pub key_type: String,
    pub fingerprint: String,
    pub known_hosts_line: String,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct HostKeyPrompt {
    pub host_label: String,
    pub entries: Vec<HostKeyEntry>,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct TestResult {
    pub ok: bool,
    pub summary: String,
    pub detail: String,
    pub timed_out: bool,
    pub elapsed_ms: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_key: Option<HostKeyPrompt>,
}

fn config_path_for_ssh(paths: &Paths) -> String {
    if current().fs().exists(&paths.ssh_config) {
        paths.ssh_config.to_string_lossy().into_owned()
    } else {
        #[cfg(target_os = "windows")]
        {
            "NUL".to_string()
        }
        #[cfg(not(target_os = "windows"))]
        {
            "/dev/null".to_string()
        }
    }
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
    (cmd, probe_alias)
}

fn process_error_message(error: ProcessError) -> String {
    match error {
        ProcessError::Spawn(_) => t!("ssh.spawn_failed", error = error).to_string(),
        ProcessError::Wait(_) | ProcessError::Io(_) => {
            t!("ssh.wait_failed", error = error).to_string()
        }
    }
}

fn run_command_with_timeout(cmd: Command, timeout: Duration) -> Result<ProcessOutput, String> {
    let timed = current()
        .processes()
        .run_with_timeout(cmd, timeout)
        .map_err(process_error_message)?;
    if timed.timed_out {
        return Err(t!("ssh.process_timeout", seconds = timeout.as_secs()).to_string());
    }
    Ok(timed.output)
}

/// Resolve the effective SSH configuration with `ssh -G` before connecting.
/// This catches unknown/bad options and bad port values without touching the network.
pub fn validate_host_config_with_ssh(paths: &Paths, host: &HostRecord) -> Result<(), String> {
    let (cmd, _alias) = base_test_command(paths, host, true);
    let output = run_command_with_timeout(cmd, Duration::from_secs(5))?;
    if output.success {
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
            t!("ssh.ssh_g_failed", code = format!("{:?}", output.code)).to_string()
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
        && current().credentials().probe().available;
    let askpass_ok = ensure_askpass_ready(paths).is_ok();
    if askpass_ok && (grant.is_some() || (!kinds.is_empty() && keyring_ok)) {
        let grant_ref = grant
            .as_ref()
            .map(|(_, path, nonce)| (path.as_path(), nonce.as_str()));
        apply_askpass_env(&mut cmd, paths, host, &kinds, grant_ref, false);
    } else {
        // Never let the test hang on a tty password prompt.
        cmd.env("SSH_ASKPASS", askpass_program(paths).unwrap_or_default());
        if !paths.askpass_override {
            cmd.env("REX_SSH_ASKPASS_MODE", "1");
        }
        cmd.env("REX_SSH_ASKPASS_FAIL", "1");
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

fn is_host_key_error(stderr: &str) -> bool {
    let lower = stderr.to_ascii_lowercase();
    lower.contains("host key verification failed")
        || (lower.contains("no ") && lower.contains("host key is known"))
}

fn valid_host_key_type(key_type: &str) -> bool {
    key_type == "ssh-ed25519"
        || key_type == "ssh-rsa"
        || key_type.starts_with("ecdsa-sha2-")
        || key_type == "ssh-dss"
}

fn ssh_keygen_fingerprint(key_type: &str, key_data: &str) -> Result<String, String> {
    let mut cmd = Command::new(ssh_sibling_tool("ssh-keygen"));
    cmd.args(["-lf", "-"]);
    let input = format!("{key_type} {key_data}\n");
    let output = current()
        .processes()
        .run(cmd, Some(input.as_bytes()))
        .map_err(|e| t!("ssh.host_key_scan_failed", error = e).to_string())?;
    if !output.success {
        let stderr = String::from_utf8_lossy(&output.stderr);
        return Err(t!(
            "ssh.host_key_scan_failed",
            error = stderr.trim().to_string()
        )
        .to_string());
    }
    let stdout = String::from_utf8_lossy(&output.stdout);
    let line = stdout.lines().next().unwrap_or("");
    let fingerprint = line
        .split_whitespace()
        .nth(1)
        .filter(|fp| fp.starts_with("SHA256:"))
        .unwrap_or("");
    if fingerprint.is_empty() {
        return Err(t!(
            "ssh.host_key_scan_failed",
            error = "missing SHA256 fingerprint"
        )
        .to_string());
    }
    Ok(fingerprint.to_string())
}

/// Fetch the host's public keys and compute their SHA256 fingerprints using
/// `ssh-keyscan` + `ssh-keygen`. Nothing is written to `known_hosts` here.
pub fn scan_host_keys(host: &HostRecord) -> Result<HostKeyPrompt, String> {
    let hostname = host.hostname.trim();
    if hostname.is_empty() {
        return Err(t!("ssh.host_key_scan_failed", error = "empty hostname").to_string());
    }
    let port = host.port.unwrap_or(22);
    let mut cmd = Command::new(ssh_sibling_tool("ssh-keyscan"));
    cmd.arg("-T")
        .arg("5")
        .arg("-p")
        .arg(port.to_string())
        .arg(hostname);
    let output = run_command_with_timeout(cmd, Duration::from_secs(7))?;
    let stdout = String::from_utf8_lossy(&output.stdout);
    let mut entries: Vec<HostKeyEntry> = Vec::new();
    for line in stdout.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with('#') {
            continue;
        }
        let fields: Vec<&str> = trimmed.split_whitespace().collect();
        if fields.len() < 3 {
            continue;
        }
        let (host_token, key_type, key_data) = (fields[0], fields[1], fields[2]);
        if !valid_host_key_type(key_type) {
            continue;
        }
        let known_hosts_line = format!("{host_token} {key_type} {key_data}");
        if entries
            .iter()
            .any(|e| e.known_hosts_line == known_hosts_line)
        {
            continue;
        }
        let fingerprint = ssh_keygen_fingerprint(key_type, key_data)?;
        entries.push(HostKeyEntry {
            key_type: key_type.to_string(),
            fingerprint,
            known_hosts_line,
        });
    }
    if entries.is_empty() {
        let stderr = String::from_utf8_lossy(&output.stderr);
        let reason = stderr.trim();
        return Err(t!(
            "ssh.host_key_scan_failed",
            error = if reason.is_empty() {
                format!("no host keys returned for {hostname}:{port}")
            } else {
                reason.to_string()
            }
        )
        .to_string());
    }
    entries.sort_by_key(|e| match e.key_type.as_str() {
        "ssh-ed25519" => 0,
        k if k.starts_with("ecdsa-sha2-") => 1,
        "ssh-rsa" => 2,
        _ => 3,
    });
    Ok(HostKeyPrompt {
        host_label: format!("{hostname}:{port}"),
        entries,
    })
}

/// Append user-confirmed host keys to `~/.ssh/known_hosts`.
/// Existing lines are preserved and duplicate lines are skipped.
pub fn trust_host_keys(paths: &Paths, prompt: &HostKeyPrompt) -> Result<(), String> {
    if prompt.entries.is_empty() {
        return Err(t!("ssh.host_key_empty").to_string());
    }
    for entry in &prompt.entries {
        let line = entry.known_hosts_line.trim();
        if line.contains(['\n', '\r', '\0']) {
            return Err(t!("ssh.host_key_invalid").to_string());
        }
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() != 3 || !valid_host_key_type(fields[1]) {
            return Err(t!("ssh.host_key_invalid").to_string());
        }
    }
    let fs = current().fs();
    fs.ensure_dir(&paths.ssh_dir)
        .map_err(|e| t!("ssh.host_key_write_failed", error = e).to_string())?;
    let known_hosts = paths.ssh_dir.join("known_hosts");
    let existing = fs.read_to_string(&known_hosts).unwrap_or_default();
    let mut to_append = String::new();
    for entry in &prompt.entries {
        let line = entry.known_hosts_line.trim();
        let already = existing.lines().any(|l| l.trim() == line)
            || to_append.lines().any(|l| l.trim() == line);
        if already {
            continue;
        }
        to_append.push_str(line);
        to_append.push('\n');
    }
    if to_append.is_empty() {
        return Ok(());
    }
    let mut payload = String::new();
    if !existing.is_empty() && !existing.ends_with('\n') {
        payload.push('\n');
    }
    payload.push_str(&to_append);
    fs.append_file(&known_hosts, payload.as_bytes(), 0o600)
        .map_err(|e| t!("ssh.host_key_write_failed", error = e).to_string())?;
    Ok(())
}

/// Maximum number of stderr lines kept in `TestResult.detail`.
const DETAIL_MAX_LINES: usize = 20;
/// Maximum number of characters kept in `TestResult.detail`.
const DETAIL_MAX_CHARS: usize = 2000;

/// Trim stderr and keep it multi-line (bounded) so the panel can show and copy
/// the full failure reason instead of a single truncated line.
fn bounded_detail(stderr: &str) -> String {
    let lines: Vec<&str> = stderr
        .lines()
        .map(str::trim)
        .filter(|l| !l.is_empty())
        // The known-hosts advisory is noise; the real failure follows it.
        .filter(|l| !l.starts_with("Warning: Permanently added"))
        .collect();
    if lines.is_empty() {
        return String::new();
    }
    let mut kept: Vec<&str> = lines;
    if kept.len() > DETAIL_MAX_LINES {
        kept = kept[kept.len() - DETAIL_MAX_LINES..].to_vec();
    }
    let mut out = kept.join("\n");
    if out.chars().count() > DETAIL_MAX_CHARS {
        let cut: String = out.chars().take(DETAIL_MAX_CHARS).collect();
        out = cut;
    }
    out
}

pub fn classify_ssh_error(stderr: &str, timed_out: bool) -> (String, String) {
    let lower = stderr.to_ascii_lowercase();
    let detail = bounded_detail(stderr);
    if timed_out {
        return (
            t!("ssh.connection_timeout_summary").to_string(),
            detail.if_empty(&t!("ssh.connection_timeout_detail")),
        );
    }
    let summary = if is_host_key_error(stderr) {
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
            host_key: None,
        };
    }
    let (cmd, _grant) = match build_test_command_with_secrets(paths, host, secrets) {
        Ok(v) => v,
        Err(e) => {
            return TestResult {
                ok: false,
                summary: t!("ssh.invalid_config").to_string(),
                detail: e,
                timed_out: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
                host_key: None,
            }
        }
    };
    let timed = match current().processes().run_with_timeout(cmd, timeout) {
        Ok(t) => t,
        Err(e) => {
            return TestResult {
                ok: false,
                summary: process_error_message(e),
                detail: String::new(),
                timed_out: false,
                elapsed_ms: start.elapsed().as_millis() as u64,
                host_key: None,
            }
        }
    };
    let stderr = String::from_utf8_lossy(&timed.output.stderr).into_owned();
    let elapsed_ms = start.elapsed().as_millis() as u64;
    if timed.timed_out {
        let (summary, detail) = classify_ssh_error(&stderr, true);
        return TestResult {
            ok: false,
            summary,
            detail,
            timed_out: true,
            elapsed_ms,
            host_key: None,
        };
    }
    let ok = timed.output.success;
    if ok {
        TestResult {
            ok: true,
            summary: t!("ssh.test_success").to_string(),
            detail: String::new(),
            timed_out: false,
            elapsed_ms,
            host_key: None,
        }
    } else {
        let (summary, mut detail) = classify_ssh_error(&stderr, false);
        let host_key = if is_host_key_error(&stderr) {
            match scan_host_keys(host) {
                Ok(prompt) => Some(prompt),
                Err(scan_err) => {
                    if !detail.is_empty() {
                        detail.push_str("; ");
                    }
                    detail.push_str(&scan_err);
                    None
                }
            }
        } else {
            None
        };
        TestResult {
            ok: false,
            summary,
            detail,
            timed_out: false,
            elapsed_ms,
            host_key,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_classification() {
        assert_eq!(
            classify_ssh_error("Host key verification failed.", false).0,
            t!("ssh.host_key_unconfirmed").to_string()
        );
        assert_eq!(
            classify_ssh_error("ssh: connect to host x port 22: Connection refused", false).0,
            t!("ssh.connection_refused").to_string()
        );
        assert_eq!(
            classify_ssh_error("Could not resolve hostname nope", false).0,
            t!("ssh.resolve_failed").to_string()
        );
        assert_eq!(
            classify_ssh_error("Permission denied (publickey)", false).0,
            t!("ssh.permission_denied").to_string()
        );
        assert_eq!(
            classify_ssh_error("", true).0,
            t!("ssh.connection_timeout_summary").to_string()
        );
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

    #[test]
    fn computes_sha256_fingerprint_from_public_key() {
        let fp = ssh_keygen_fingerprint(
            "ssh-ed25519",
            "AAAAC3NzaC1lZDI1NTE5AAAAIPcYKyu/1XYRkatgtiAxkl1X2a9HeSeRisvYlI41rXYX",
        )
        .unwrap();
        assert!(fp.starts_with("SHA256:"), "{fp}");
    }

    #[test]
    fn trust_host_keys_appends_once_and_preserves_existing() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let vars = vec![
            ("HOME".into(), root.to_string_lossy().into_owned()),
            (
                "REX_SSH_SSH_DIR".into(),
                root.join("ssh").to_string_lossy().into_owned(),
            ),
        ];
        let paths = Paths::resolve(&vars);
        std::fs::create_dir_all(&paths.ssh_dir).unwrap();
        let known_hosts = paths.ssh_dir.join("known_hosts");
        std::fs::write(&known_hosts, "existing.example ssh-ed25519 AAAAEXIST").unwrap();
        let prompt = HostKeyPrompt {
            host_label: "example.com:22".into(),
            entries: vec![HostKeyEntry {
                key_type: "ssh-ed25519".into(),
                fingerprint: "SHA256:test".into(),
                known_hosts_line: "example.com ssh-ed25519 AAAAEXAMPLE".into(),
            }],
        };
        trust_host_keys(&paths, &prompt).unwrap();
        trust_host_keys(&paths, &prompt).unwrap();
        let text = std::fs::read_to_string(&known_hosts).unwrap();
        assert!(text.contains("existing.example ssh-ed25519 AAAAEXIST"));
        assert_eq!(
            text.matches("example.com ssh-ed25519 AAAAEXAMPLE").count(),
            1
        );
        let bad = HostKeyPrompt {
            host_label: "bad".into(),
            entries: vec![HostKeyEntry {
                key_type: "ssh-ed25519".into(),
                fingerprint: "SHA256:test".into(),
                known_hosts_line: "bad ssh-ed25519 AAAA\nssh-rsa AAAA".into(),
            }],
        };
        assert!(trust_host_keys(&paths, &bad).is_err());
    }
}
