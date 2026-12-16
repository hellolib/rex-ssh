use keyring::Entry;
use std::sync::mpsc;
use std::time::Duration;
use zeroize::Zeroize;

pub const SERVICE: &str = "rex-ssh";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CredentialKind {
    Password,
    Passphrase,
}

impl CredentialKind {
    pub fn suffix(&self) -> &'static str {
        match self {
            CredentialKind::Password => "password",
            CredentialKind::Passphrase => "passphrase",
        }
    }

    pub fn prompt_kind(prompt: &str) -> Option<Self> {
        let lower = prompt.to_ascii_lowercase();
        let passphrase = lower.contains("passphrase")
            || lower.contains("enter pin")
            || lower.contains("pin for");
        let password = lower.contains("password") || lower.contains("please enter your password");
        if passphrase && !password {
            Some(CredentialKind::Passphrase)
        } else if password && !passphrase {
            Some(CredentialKind::Password)
        } else if passphrase && password {
            // OpenSSH asks "Enter passphrase for key ..." for encrypted keys,
            // "user@host's password:" for password authentication.
            if lower.starts_with("enter passphrase") || lower.contains("passphrase for") {
                Some(CredentialKind::Passphrase)
            } else {
                Some(CredentialKind::Password)
            }
        } else {
            None
        }
    }
}

pub fn user_key(host_id: &str, kind: &CredentialKind) -> String {
    format!("host:{}:{}", host_id, kind.suffix())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeyringError {
    Unavailable(String),
    NoEntry,
    Other(String),
}

impl std::fmt::Display for KeyringError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            KeyringError::Unavailable(m) => write!(f, "{}", m),
            KeyringError::NoEntry => write!(f, "no entry"),
            KeyringError::Other(m) => write!(f, "{}", m),
        }
    }
}

impl std::error::Error for KeyringError {}

fn run_blocking<T, F>(timeout: Duration, what: &str, f: F) -> Result<T, KeyringError>
where
    T: Send + 'static,
    F: FnOnce() -> Result<T, keyring::Error> + Send + 'static,
{
    let (tx, rx) = mpsc::channel();
    std::thread::Builder::new()
        .name("rex-ssh-keyring".into())
        .spawn(move || {
            let result = f();
            let _ = tx.send(result);
        })
        .map_err(|e| KeyringError::Unavailable(format!("cannot start keyring thread: {e}")))?;
    match rx.recv_timeout(timeout) {
        Ok(Ok(v)) => Ok(v),
        Ok(Err(keyring::Error::NoEntry)) => Err(KeyringError::NoEntry),
        Ok(Err(e)) => Err(KeyringError::Unavailable(format!("{what}: {e}"))),
        Err(_) => Err(KeyringError::Unavailable(format!(
            "{what}: timed out after {}s (keyring service may be unavailable)",
            timeout.as_secs()
        ))),
    }
}

pub fn set_secret(host_id: &str, kind: &CredentialKind, value: &str) -> Result<(), KeyringError> {
    let user = user_key(host_id, kind);
    let mut value = value.to_string();
    let result = run_blocking(DEFAULT_TIMEOUT, "store credential", move || {
        let entry = Entry::new(SERVICE, &user)?;
        let r = entry.set_password(&value);
        value.zeroize();
        r
    });
    result
}

/// Returns Ok(None) when no credential is stored.
pub fn get_secret(host_id: &str, kind: &CredentialKind) -> Result<Option<String>, KeyringError> {
    let user = user_key(host_id, kind);
    match run_blocking(DEFAULT_TIMEOUT, "read credential", move || {
        let entry = Entry::new(SERVICE, &user)?;
        entry.get_password()
    }) {
        Ok(v) => Ok(Some(v)),
        Err(KeyringError::NoEntry) => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn delete_secret(host_id: &str, kind: &CredentialKind) -> Result<(), KeyringError> {
    let user = user_key(host_id, kind);
    match run_blocking(DEFAULT_TIMEOUT, "delete credential", move || {
        let entry = Entry::new(SERVICE, &user)?;
        entry.delete_credential()
    }) {
        Ok(()) => Ok(()),
        Err(KeyringError::NoEntry) => Ok(()),
        Err(e) => Err(e),
    }
}

pub fn delete_host_credentials(host_id: &str) -> Result<(), KeyringError> {
    let mut first_err: Option<KeyringError> = None;
    for kind in [CredentialKind::Password, CredentialKind::Passphrase] {
        if let Err(e) = delete_secret(host_id, &kind) {
            if first_err.is_none() {
                first_err = Some(e);
            }
        }
    }
    match first_err {
        Some(e) => Err(e),
        None => Ok(()),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringStatus {
    pub available: bool,
    pub message: String,
}

pub fn probe_keyring() -> KeyringStatus {
    let user = "__rex_ssh_healthcheck__".to_string();
    match run_blocking(DEFAULT_TIMEOUT, "keyring probe", move || {
        let entry = Entry::new(SERVICE, &user)?;
        match entry.get_password() {
            Ok(_) => Ok(()),
            Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e),
        }
    }) {
        Ok(()) => KeyringStatus {
            available: true,
            message: "keyring available".into(),
        },
        Err(e) => KeyringStatus {
            available: false,
            message: e.to_string(),
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prompt_kind_matches_openssh_prompts() {
        assert_eq!(
            CredentialKind::prompt_kind("ut005657@127.0.0.1's password: "),
            Some(CredentialKind::Password)
        );
        assert_eq!(
            CredentialKind::prompt_kind("Enter passphrase for key '/tmp/id_test': "),
            Some(CredentialKind::Passphrase)
        );
        assert_eq!(
            CredentialKind::prompt_kind("Enter PIN for authenticator: "),
            Some(CredentialKind::Passphrase)
        );
        assert_eq!(
            CredentialKind::prompt_kind("Permission denied, please try again."),
            None
        );
    }

    #[test]
    fn user_key_format() {
        assert_eq!(
            user_key("abc", &CredentialKind::Password),
            "host:abc:password"
        );
        assert_eq!(
            user_key("abc", &CredentialKind::Passphrase),
            "host:abc:passphrase"
        );
    }
}
