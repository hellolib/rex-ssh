use crate::keyring_store::{
    user_key, CredentialKind, KeyringError, KeyringStatus, DEFAULT_TIMEOUT, SERVICE,
};
use crate::platform::traits::CredentialStore;
use keyring::Entry;
use std::sync::mpsc;
use std::time::Duration;
use zeroize::Zeroize;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyringProbePolicy {
    /// Linux: avoid writing transient items on every probe.
    ReadOnly,
    /// macOS: verify persistence with a real write/read/delete round trip.
    RoundTrip,
}

pub struct NativeCredentialStore {
    probe_policy: KeyringProbePolicy,
}

impl NativeCredentialStore {
    pub fn new(probe_policy: KeyringProbePolicy) -> Self {
        Self { probe_policy }
    }
}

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

fn probe_read_only() -> KeyringStatus {
    let user = "__rex_ssh_healthcheck__".to_string();
    match run_blocking(DEFAULT_TIMEOUT, "keyring probe", move || {
        let entry = Entry::new(SERVICE, &user)?;
        match entry.get_password() {
            Ok(_) | Err(keyring::Error::NoEntry) => Ok(()),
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

/// Probes the credential store with a real write/read/delete round trip.
///
/// Checking only that a missing entry reports `NoEntry` is not enough: keyring
/// falls back to an in-memory mock store on targets without an enabled native
/// backend, and that mock reports `NoEntry` for entries it never saw. Separate
/// `Entry` instances are used so a non-persistent store cannot pass the probe.
fn probe_round_trip() -> KeyringStatus {
    let user = format!("__rex_ssh_healthcheck__:{}", uuid::Uuid::new_v4());
    let expected = uuid::Uuid::new_v4().to_string();
    let value = expected.clone();
    match run_blocking(DEFAULT_TIMEOUT, "keyring probe", move || {
        let writer = Entry::new(SERVICE, &user)?;
        writer.set_password(&value)?;
        let reader = Entry::new(SERVICE, &user)?;
        let read_result = reader.get_password();
        let deleter = Entry::new(SERVICE, &user)?;
        let delete_result = deleter.delete_credential();
        let stored = match read_result {
            Ok(v) if v == expected => Ok(()),
            Ok(_) => Err(keyring::Error::PlatformFailure(
                "keyring probe read back a different value".into(),
            )),
            Err(e) => Err(e),
        };
        let deleted = match delete_result {
            Ok(()) | Err(keyring::Error::NoEntry) => Ok(()),
            Err(e) => Err(e),
        };
        stored.and(deleted)
    }) {
        Ok(()) => KeyringStatus {
            available: true,
            message: "keyring available".into(),
        },
        Err(KeyringError::NoEntry) => KeyringStatus {
            available: false,
            message: "keyring probe: credential store is not persistent".into(),
        },
        Err(e) => KeyringStatus {
            available: false,
            message: e.to_string(),
        },
    }
}

impl CredentialStore for NativeCredentialStore {
    fn set(&self, host_id: &str, kind: &CredentialKind, value: &str) -> Result<(), KeyringError> {
        let user = user_key(host_id, kind);
        let mut value = value.to_string();
        run_blocking(DEFAULT_TIMEOUT, "store credential", move || {
            let entry = Entry::new(SERVICE, &user)?;
            let r = entry.set_password(&value);
            value.zeroize();
            r
        })
    }

    fn get(&self, host_id: &str, kind: &CredentialKind) -> Result<Option<String>, KeyringError> {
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

    fn delete(&self, host_id: &str, kind: &CredentialKind) -> Result<(), KeyringError> {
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

    fn probe(&self) -> KeyringStatus {
        match self.probe_policy {
            KeyringProbePolicy::ReadOnly => probe_read_only(),
            KeyringProbePolicy::RoundTrip => probe_round_trip(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn probe_rejects_non_persistent_mock_store() {
        keyring::set_default_credential_builder(keyring::mock::default_credential_builder());
        let status = probe_round_trip();
        assert!(!status.available, "mock store must not look available");
    }
}
