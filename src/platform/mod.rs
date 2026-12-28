pub mod traits;

pub mod native_keyring;

#[cfg(unix)]
mod unix;

#[cfg(target_os = "linux")]
mod linux;
#[cfg(target_os = "macos")]
mod macos;
#[cfg(target_os = "windows")]
mod windows;

#[cfg(test)]
pub(crate) mod testing;

pub use traits::*;

use std::sync::{Arc, OnceLock};

static PLATFORM: OnceLock<Arc<dyn Platform>> = OnceLock::new();

/// Installs the process-wide platform implementation.
///
/// Returns the already installed platform as an error when initialization has
/// happened already. Production uses [`current`]'s lazy OS-default platform,
/// while tests use the OS-default test platform selected by `cfg(test)`.
pub fn init(platform: Arc<dyn Platform>) -> Result<(), Arc<dyn Platform>> {
    PLATFORM.set(platform)
}

pub fn current() -> &'static dyn Platform {
    PLATFORM.get_or_init(default_platform).as_ref()
}

fn default_platform() -> Arc<dyn Platform> {
    #[cfg(test)]
    {
        testing::test_platform()
    }
    #[cfg(all(not(test), target_os = "linux"))]
    {
        linux::platform()
    }
    #[cfg(all(not(test), target_os = "macos"))]
    {
        macos::platform()
    }
    #[cfg(all(not(test), target_os = "windows"))]
    {
        windows::platform()
    }
    #[cfg(all(
        not(test),
        not(any(target_os = "linux", target_os = "macos", target_os = "windows"))
    ))]
    {
        compile_error!("rex-ssh currently supports Linux, macOS and Windows only")
    }
}
