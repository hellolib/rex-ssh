use crate::keyring_store::{get_secret, CredentialKind, KeyringError};
use std::io::{Read, Write};
use zeroize::Zeroize;

#[derive(Debug, Clone, Default)]
pub struct AskpassContext {
    pub host_id: String,
    pub expected_host: Option<String>,
    pub expected_user: Option<String>,
    pub expected_identity: Option<String>,
    pub allow_tty_fallback: bool,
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
            allow_tty_fallback: get("REX_SSH_ASKPASS_ALLOW_TTY").map(|v| v != "0").unwrap_or(true),
        }
    }
}

pub fn prompt_matches(prompt: &str, ctx: &AskpassContext, kind: &CredentialKind) -> bool {
    let lower = prompt.to_ascii_lowercase();
    match kind {
        CredentialKind::Passphrase => {
            if !lower.contains("passphrase") && !lower.contains("enter pin") && !lower.contains("pin for") {
                return false;
            }
            if let Some(id) = &ctx.expected_identity {
                let id_lower = id.to_ascii_lowercase();
                let base = std::path::Path::new(id)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or(id)
                    .to_ascii_lowercase();
                return lower.contains(&id_lower) || lower.contains(&base);
            }
            true
        }
        CredentialKind::Password => {
            let is_password_prompt = lower.contains("password") || lower.contains("password for");
            if !is_password_prompt {
                return false;
            }
            if let Some(host) = &ctx.expected_host {
                if !lower.contains(&host.to_ascii_lowercase()) {
                    return false;
                }
            }
            if let Some(user) = &ctx.expected_user {
                if !lower.contains(&user.to_ascii_lowercase()) {
                    return false;
                }
            }
            true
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
    if ctx.host_id.is_empty() {
        return AskpassOutcome::Failed("REX_SSH_HOST_ID is not set".into());
    }
    let Some(kind) = CredentialKind::prompt_kind(prompt) else {
        return AskpassOutcome::NeedTtyFallback("unsupported or unmatched ssh prompt".into());
    };
    if !prompt_matches(prompt, ctx, &kind) {
        return AskpassOutcome::NeedTtyFallback("prompt does not match this connection's credentials".into());
    }
    match fetch(&kind) {
        Ok(Some(secret)) if !secret.is_empty() => AskpassOutcome::Secret(secret),
        Ok(_) => AskpassOutcome::NeedTtyFallback("no saved credential".into()),
        Err(e) => AskpassOutcome::NeedTtyFallback(format!("keyring unavailable: {e}")),
    }
}

/// Read a secret from the controlling terminal with echo disabled.
pub fn read_from_tty(prompt: &str) -> Result<String, String> {
    let mut tty = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .map_err(|e| format!("cannot open /dev/tty: {e}"))?;
    let fd = {
        use std::os::unix::io::AsRawFd;
        tty.as_raw_fd()
    };
    let mut original = unsafe { std::mem::zeroed::<libc::termios>() };
    if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
        return Err("tcgetattr failed".into());
    }
    let mut hidden = original;
    hidden.c_lflag &= !libc::ECHO;
    if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &hidden) } != 0 {
        return Err("tcsetattr failed".into());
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
                } else if byte[0] != 0x03 {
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
    read_result?;
    let mut s = String::from_utf8_lossy(&line).into_owned();
    // Strip trailing CR/LF if any.
    s = s.trim_end_matches(['\r', '\n']).to_string();
    if s.is_empty() {
        s.zeroize();
        return Err("empty input".into());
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
                    eprintln!("rex-ssh-askpass: {reason}; tty fallback failed");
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
        }
    }

    #[test]
    fn matches_password_prompt_for_expected_host_and_user() {
        let p = "ut005657@127.0.0.1's password: ";
        assert!(prompt_matches(p, &ctx(), &CredentialKind::Password));
        assert!(!prompt_matches("root@evil.com's password: ", &ctx(), &CredentialKind::Password));
        assert!(!prompt_matches(p, &ctx(), &CredentialKind::Passphrase));
    }

    #[test]
    fn matches_passphrase_prompt_with_identity() {
        let mut c = ctx();
        c.expected_identity = Some("/tmp/id_test".into());
        let p = "Enter passphrase for key '/tmp/id_test': ";
        assert!(prompt_matches(p, &c, &CredentialKind::Passphrase));
        assert!(!prompt_matches("Enter passphrase for key '/tmp/other': ", &c, &CredentialKind::Passphrase));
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
