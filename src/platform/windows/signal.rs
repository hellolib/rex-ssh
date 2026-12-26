use crate::platform::traits::SignalHandler;
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::TRUE;
use windows_sys::Win32::System::Console::SetConsoleCtrlHandler;

static SHUTDOWN_REQUESTED: AtomicBool = AtomicBool::new(false);

unsafe extern "system" fn handle_ctrl(_ctrl_type: u32) -> windows_sys::core::BOOL {
    SHUTDOWN_REQUESTED.store(true, Ordering::SeqCst);
    TRUE
}

pub struct WindowsSignalHandler;

impl WindowsSignalHandler {
    pub fn new() -> Self {
        Self
    }
}

impl SignalHandler for WindowsSignalHandler {
    fn install_shutdown_handlers(&self) {
        SHUTDOWN_REQUESTED.store(false, Ordering::SeqCst);
        unsafe {
            SetConsoleCtrlHandler(Some(handle_ctrl), 1);
        }
    }

    fn shutdown_requested(&self) -> bool {
        SHUTDOWN_REQUESTED.load(Ordering::SeqCst)
    }
}
