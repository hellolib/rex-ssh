use crate::platform::native_keyring::KeyringProbePolicy;
use crate::platform::traits::Platform;
use crate::platform::unix::UnixPlatform;
use std::sync::Arc;

struct LinuxUrlOpener;

impl crate::platform::traits::UrlOpener for LinuxUrlOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        crate::platform::unix::spawn_url_opener("xdg-open", url)
    }
}

pub fn platform() -> Arc<dyn Platform> {
    Arc::new(UnixPlatform::new(
        KeyringProbePolicy::ReadOnly,
        Box::new(LinuxUrlOpener),
    ))
}
