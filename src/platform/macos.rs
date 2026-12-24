use crate::platform::native_keyring::KeyringProbePolicy;
use crate::platform::traits::Platform;
use crate::platform::unix::UnixPlatform;
use std::sync::Arc;

struct MacosUrlOpener;

impl crate::platform::traits::UrlOpener for MacosUrlOpener {
    fn open(&self, url: &str) -> Result<(), String> {
        crate::platform::unix::spawn_url_opener("open", url)
    }
}

pub fn platform() -> Arc<dyn Platform> {
    Arc::new(UnixPlatform::new(
        KeyringProbePolicy::RoundTrip,
        Box::new(MacosUrlOpener),
    ))
}
