use crate::keyring_store::{get_secret, CredentialKind, KeyringError};
use rust_i18n::t;
use std::io::{Read, Write};
use zeroize::Zeroize;

#[derive(Debug, Clone, Default)]
pub struct AskpassContext {
    pub host_id: String,
    pub expected_host: Option<String>,
    pub expected_user: Option<String>,
    pub expected_identity: Option<String>,
    pub allow_tty_fallback: bool,
    pub allowed_kinds: Vec<String>,
    pub grant_file: Option<String>,
    pub nonce: Option<String>,
}

impl AskpassContext {
    pub fn from_env() -> Self {
        let get = |name: &str| {
            std::env::var(name)
                .ok()
                .map(|v| v.trim().to_string())
                .filter(|v| !v.is_empty())
        };
        Self {
            host_id: get("REX_SSH_HOST_ID").unwrap_or_default(),
            expected_host: get("REX_SSH_ASKPASS_HOST"),
            expected_user: get("REX_SSH_ASKPASS_USER"),
            expected_identity: get("REX_SSH_ASKPASS_IDENTITY"),
            allow_tty_fallback: get("REX_SSH_ASKPASS_ALLOW_TTY")
                .map(|v| v != "0")
                .unwrap_or(true),
            allowed_kinds: get("REX_SSH_ASKPASS_TYPES")
                .map(|v| {
                    v.split(',')
                        .map(|s| s.trim().to_ascii_lowercase())
                        .filter(|s| !s.is_empty())
                        .collect()
                })
                .unwrap_or_default(),
            grant_file: get("REX_SSH_GRANT_FILE"),
            nonce: get("REX_SSH_GRANT_NONCE"),
        }
    }
}

fn extract_quoted_key(prompt: &str) -> Option<&str> {
    let lower = prompt.to_ascii_lowercase();
    let marker = "for key '";
    let start = lower.find(marker)? + marker.len();
    let rest = &prompt[start..];
    let end = rest.find('\'')?;
    Some(&rest[..end])
}

fn password_prompt_target(prompt: &str) -> Option<&str> {
    let trimmed = prompt.trim().trim_end_matches(':').trim_end();
    let lower = trimmed.to_ascii_lowercase();
    if let Some(pos) = lower.find("'s password") {
        return Some(trimmed[..pos].trim());
    }
    if let Some(pos) = lower.find("password for ") {
        return Some(trimmed[pos + "password for ".len()..].trim());
    }
    None
}

fn target_matches(target: &str, ctx: &AskpassContext) -> bool {
    let (user_part, host_part) = match target.rsplit_once('@') {
        Some((u, h)) => (Some(u), h),
        None => (None, target),
    };
    if let Some(expected_host) = &ctx.expected_host {
        if !host_part.eq_ignore_ascii_case(expected_host) {
            return false;
        }
    } else {
        return false;
    }
    match (&ctx.expected_user, user_part) {
        (Some(expected), Some(actual)) => actual == expected,
        (Some(_), None) => false,
        (None, Some(_)) => false,
        (None, None) => true,
    }
}

pub fn prompt_matches(prompt: &str, ctx: &AskpassContext, kind: &CredentialKind) -> bool {
    let lower = prompt.to_ascii_lowercase();
    let kind_name = match kind {
        CredentialKind::Password => "password",
        CredentialKind::Passphrase => "passphrase",
    };
    if !ctx.allowed_kinds.is_empty() && !ctx.allowed_kinds.iter().any(|k| k == kind_name) {
        return false;
    }
    match kind {
        CredentialKind::Passphrase => {
            if !lower.contains("passphrase")
                && !lower.contains("enter pin")
                && !lower.contains("pin for")
            {
                return false;
            }
            let Some(id) = &ctx.expected_identity else {
                return true;
            };
            let Some(asked) = extract_quoted_key(prompt) else {
                return false;
            };
            if asked == id {
                return true;
            }
            let asked_base = std::path::Path::new(asked)
                .file_name()
                .and_then(|n| n.to_str());
            let expected_base = std::path::Path::new(id)
                .file_name()
                .and_then(|n| n.to_str());
            asked_base.is_some() && asked_base == expected_base && !asked.contains('/')
        }
        CredentialKind::Password => {
            if !lower.contains("password") || lower.contains("passphrase") {
                return false;
            }
            let Some(target) = password_prompt_target(prompt) else {
                return false;
            };
            target_matches(target, ctx)
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AskpassOutcome {
    Secret(String),
    NeedTtyFallback(String),
    Failed(String),
}

pub fn resolve_askpass<F>(ctx: &AskpassContext, prompt: &str, fetch: F) -> AskpassOutcome
where
    F: FnOnce(&CredentialKind) -> Result<Option<String>, KeyringError>,
{
    if ctx.host_id.is_empty() && ctx.grant_file.is_none() {
        return AskpassOutcome::Failed(t!("askpass.host_id_unset").to_string());
    }
    let Some(kind) = CredentialKind::prompt_kind(prompt) else {
        return AskpassOutcome::NeedTtyFallback(t!("askpass.unmatched_prompt").to_string());
    };
    if !prompt_matches(prompt, ctx, &kind) {
        return AskpassOutcome::NeedTtyFallback(t!("askpass.prompt_mismatch").to_string());
    }
    if let Some(path) = &ctx.grant_file {
        let Some(expected_nonce) = ctx.nonce.as_deref().filter(|s| !s.is_empty()) else {
            return AskpassOutcome::Failed(t!("askpass.grant_nonce_unset").to_string());
        };
        let raw = match std::fs::read_to_string(path) {
            Ok(v) => v,
            Err(e) => {
                return AskpassOutcome::Failed(
                    t!("askpass.grant_read_failed", error = e).to_string(),
                )
            }
        };
        let grant: serde_json::Value = match serde_json::from_str(&raw) {
            Ok(v) => v,
            Err(e) => {
                return AskpassOutcome::Failed(t!("askpass.grant_invalid", error = e).to_string())
            }
        };
        if grant.get("nonce").and_then(|v| v.as_str()) != Some(expected_nonce) {
            return AskpassOutcome::Failed(t!("askpass.grant_nonce_mismatch").to_string());
        }
        let field = match kind {
            CredentialKind::Password => "password",
            CredentialKind::Passphrase => "passphrase",
        };
        if let Some(secret) = grant
            .get(field)
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
        {
            return AskpassOutcome::Secret(secret.to_string());
        }
        // Missing field in the grant falls through to keyring for mixed saved/unsaved credentials.
    }
    match fetch(&kind) {
        Ok(Some(secret)) if !secret.is_empty() => AskpassOutcome::Secret(secret),
        Ok(_) => AskpassOutcome::NeedTtyFallback(t!("askpass.no_saved_credential").to_string()),
        Err(e) => AskpassOutcome::NeedTtyFallback(
            t!("askpass.keyring_unavailable", error = e).to_string(),
        ),
    }
}

/// Read a secret from the controlling terminal with echo disabled.
pub fn read_from_tty(prompt: &str) -> Result<String, String> {
    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|e| t!("askpass.tty_open_failed", error = e).to_string())?;
    let fd = {
        use std::os::unix::io::AsRawFd;
        tty.as_raw_fd()
    };
    let mut original = unsafe { std::mem::zeroed::<libc::termios>() };
    if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
        return Err(t!("askpass.tty_tcgetattr_failed").to_string());
    }
    let mut hidden = original;
    hidden.c_lflag &= !libc::ECHO;
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &hidden) } != 0 {
        return Err(t!("askpass.tty_tcsetattr_failed").to_string());
    }
    let _ = tty.write_all(prompt.as_bytes());
    let _ = tty.flush();
    let mut line = Vec::new();
    let mut byte = [0u8; 1];
    let read_result = loop {
        match tty.read(&mut byte) {
            Ok(0) => break Ok(()),
            Ok(_) => {
                if byte[0] == b'\n' || byte[0] == b'\r' {
                    break Ok(());
                }
                if byte[0] == 0x7f || byte[0] == 0x08 {
                    line.pop();
                } else if byte[0] == 0x03 {
                    line.zeroize();
                    break Err(t!("askpass.cancelled").to_string());
                } else {
                    line.push(byte[0]);
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
            Err(e) => break Err(e.to_string()),
        }
    };
    unsafe {
        libc::tcsetattr(fd, libc::TCSANOW, &original);
    }
    let _ = tty.write_all(b"\n");
    let _ = tty.flush();
    if let Err(e) = read_result {
        line.zeroize();
        return Err(e);
    }
    let mut s = String::from_utf8_lossy(&line).into_owned();
    line.zeroize();
    s = s.trim_end_matches(['\r', '\n']).to_string();
    if s.is_empty() {
        s.zeroize();
        return Err(t!("askpass.empty_input").to_string());
    }
    Ok(s)
}

pub fn run_askpass_main(args: &[String]) -> i32 {
    let prompt = if let Some(p) = args.get(1) {
        p.clone()
    } else {
        let mut buf = String::new();
        let _ = std::io::stdin().read_to_string(&mut buf);
        buf
    };
    let ctx = AskpassContext::from_env();
    let outcome = resolve_askpass(&ctx, &prompt, |kind| get_secret(&ctx.host_id, kind));
    match outcome {
        AskpassOutcome::Secret(mut secret) => {
            let mut out = std::io::stdout().lock();
            let _ = writeln!(out, "{secret}");
            let _ = out.flush();
            secret.zeroize();
            0
        }
        AskpassOutcome::NeedTtyFallback(reason) => {
            if !ctx.allow_tty_fallback {
                eprintln!("rex-ssh-askpass: {reason}");
                return 1;
            }
            match read_from_tty(&prompt) {
                Ok(mut secret) => {
                    let mut out = std::io::stdout().lock();
                    let _ = writeln!(out, "{secret}");
                    let _ = out.flush();
                    secret.zeroize();
                    0
                }
                Err(_) => {
                    eprintln!("{}", t!("askpass.tty_fallback_failed", reason = reason));
                    1
                }
            }
        }
        AskpassOutcome::Failed(reason) => {
            eprintln!("rex-ssh-askpass: {reason}");
            1
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::keyring_store::KeyringError;

    fn ctx() -> AskpassContext {
        AskpassContext {
            host_id: "h1".into(),
            expected_host: Some("127.0.0.1".into()),
            expected_user: Some("ut005657".into()),
            expected_identity: None,
            allow_tty_fallback: true,
            allowed_kinds: Vec::new(),
            grant_file: None,
            nonce: None,
        }
    }

    #[test]
    fn matches_password_prompt_for_expected_host_and_user() {
        let p = "ut005657@127.0.0.1's password: ";
        assert!(prompt_matches(p, &ctx(), &CredentialKind::Password));
        assert!(!prompt_matches(
            "root@evil.com's password: ",
            &ctx(),
            &CredentialKind::Password
        ));
        assert!(!prompt_matches(p, &ctx(), &CredentialKind::Passphrase));
    }

    #[test]
    fn matches_passphrase_prompt_with_identity() {
        let mut c = ctx();
        c.expected_identity = Some("/tmp/id_test".into());
        let p = "Enter passphrase for key '/tmp/id_test': ";
        assert!(prompt_matches(p, &c, &CredentialKind::Passphrase));
        assert!(!prompt_matches(
            "Enter passphrase for key '/tmp/other': ",
            &c,
            &CredentialKind::Passphrase
        ));
    }

    #[test]
    fn prompt_matching_is_exact_not_substring() {
        let mut c = ctx();
        c.expected_host = Some("10.0.0.1".into());
        c.expected_user = Some("deploy".into());
        assert!(prompt_matches(
            "deploy@10.0.0.1's password: ",
            &c,
            &CredentialKind::Password
        ));
        assert!(!prompt_matches(
            "deploy@10.0.0.10's password: ",
            &c,
            &CredentialKind::Password
        ));
        assert!(!prompt_matches(
            "deploy2@10.0.0.1's password: ",
            &c,
            &CredentialKind::Password
        ));
        assert!(!prompt_matches(
            "deploy@10.0.0.1's password: ",
            &c,
            &CredentialKind::Passphrase
        ));
        c.expected_identity = Some("/home/u/.ssh/id_ed25519".into());
        assert!(prompt_matches(
            "Enter passphrase for key '/home/u/.ssh/id_ed25519': ",
            &c,
            &CredentialKind::Passphrase
        ));
        assert!(!prompt_matches(
            "Enter passphrase for key '/home/u/.ssh/id_ed25519_old': ",
            &c,
            &CredentialKind::Passphrase
        ));
    }

    #[test]
    fn allowed_kinds_and_grant_nonce_are_enforced() {
        let mut c = ctx();
        c.allowed_kinds = vec!["password".into()];
        let p = "ut005657@127.0.0.1's password: ";
        assert_eq!(
            resolve_askpass(&c, p, |_| Ok(Some("saved".into()))),
            AskpassOutcome::Secret("saved".into())
        );
        c.allowed_kinds = vec!["passphrase".into()];
        assert!(matches!(
            resolve_askpass(&c, p, |_| Ok(Some("saved".into()))),
            AskpassOutcome::NeedTtyFallback(_)
        ));

        let path =
            std::env::temp_dir().join(format!("rex-ssh-grant-test-{}.json", std::process::id()));
        std::fs::write(&path, r#"{"nonce":"n1","password":"from-grant"}"#).unwrap();
        c.allowed_kinds = vec!["password".into()];
        c.grant_file = Some(path.to_string_lossy().into_owned());
        c.nonce = Some("n1".into());
        assert_eq!(
            resolve_askpass(&c, p, |_| Ok(None)),
            AskpassOutcome::Secret("from-grant".into())
        );
        // Unsaved hosts have no host_id yet; the one-time grant is still valid.
        c.host_id.clear();
        assert_eq!(
            resolve_askpass(&c, p, |_| Ok(None)),
            AskpassOutcome::Secret("from-grant".into())
        );
        c.host_id = "h1".into();
        c.nonce = Some("wrong".into());
        assert!(matches!(
            resolve_askpass(&c, p, |_| Ok(None)),
            AskpassOutcome::Failed(_)
        ));
        let _ = std::fs::remove_file(&path);
    }

    #[test]
    fn resolve_uses_secret_or_fallback() {
        let c = ctx();
        let p = "ut005657@127.0.0.1's password: ";
        let out = resolve_askpass(&c, p, |k| {
            assert_eq!(*k, CredentialKind::Password);
            Ok(Some("s3cr3t".into()))
        });
        assert_eq!(out, AskpassOutcome::Secret("s3cr3t".into()));
        let out = resolve_askpass(&c, p, |_| Ok(None));
        assert!(matches!(out, AskpassOutcome::NeedTtyFallback(_)));
        let out = resolve_askpass(&c, p, |_| Err(KeyringError::Unavailable("no dbus".into())));
        assert!(matches!(out, AskpassOutcome::NeedTtyFallback(_)));
        let out = resolve_askpass(&c, "Password: ", |_| Ok(Some("x".into())));
        assert!(matches!(out, AskpassOutcome::NeedTtyFallback(_)));
    }
}
