use std::time::Duration;

pub const SERVICE: &str = "rex-ssh";
pub const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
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

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyringStatus {
    pub available: bool,
    pub message: String,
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
