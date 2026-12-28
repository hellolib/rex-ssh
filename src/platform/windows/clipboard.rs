use crate::platform::traits::Clipboard;
use std::io::Write;
use std::process::{Command, Stdio};

/// Clipboard writer for Windows: pipes the text into PowerShell's
/// `Set-Clipboard` without spawning a console window.
pub struct WindowsClipboard;

impl WindowsClipboard {
    pub fn new() -> Self {
        Self
    }
}

impl Default for WindowsClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Clipboard for WindowsClipboard {
    fn write(&self, text: &str) -> Result<(), String> {
        use std::os::windows::process::CommandExt;
        let mut child = Command::new("powershell")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-Command",
                "$input | Set-Clipboard",
            ])
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(windows_sys::Win32::System::Threading::CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("clipboard: {e}"))?;
        if let Some(mut stdin) = child.stdin.take() {
            stdin
                .write_all(text.as_bytes())
                .map_err(|e| format!("clipboard: {e}"))?;
        }
        let status = child.wait().map_err(|e| format!("clipboard: {e}"))?;
        if status.success() {
            Ok(())
        } else {
            Err("clipboard: Set-Clipboard failed".to_string())
        }
    }
}
