use crate::platform::traits::Clipboard;
use std::io::Write;

/// Clipboard writer for Linux/macOS.
///
/// Tries native helpers in order (Wayland `wl-copy`, X11 `xclip`, `xsel`,
/// macOS `pbcopy`) and falls back to the OSC 52 terminal escape sequence,
/// which works over SSH and inside multiplexers.
pub struct UnixClipboard;

impl UnixClipboard {
    pub fn new() -> Self {
        Self
    }

    fn try_helper(program: &str, args: &[&str], text: &str) -> bool {
        use std::process::{Command, Stdio};
        let Ok(mut child) = Command::new(program)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        else {
            return false;
        };
        if let Some(mut stdin) = child.stdin.take() {
            if stdin.write_all(text.as_bytes()).is_err() {
                let _ = child.wait();
                return false;
            }
        }
        matches!(child.wait(), Ok(status) if status.success())
    }

    fn osc52(text: &str) -> Result<(), String> {
        let encoded = base64_encode(text.as_bytes());
        let seq = format!("\x1b]52;c;{encoded}\x07");
        let mut tty = std::fs::OpenOptions::new()
            .write(true)
            .open("/dev/tty")
            .map_err(|e| format!("clipboard: {e}"))?;
        tty.write_all(seq.as_bytes())
            .and_then(|_| tty.flush())
            .map_err(|e| format!("clipboard: {e}"))
    }
}

impl Default for UnixClipboard {
    fn default() -> Self {
        Self::new()
    }
}

impl Clipboard for UnixClipboard {
    fn write(&self, text: &str) -> Result<(), String> {
        let candidates: &[(&str, &[&str])] = if cfg!(target_os = "macos") {
            &[("pbcopy", &[])]
        } else {
            &[
                ("wl-copy", &[]),
                ("xclip", &["-selection", "clipboard"]),
                ("xsel", &["--clipboard", "--input"]),
            ]
        };
        for (program, args) in candidates {
            if Self::try_helper(program, args, text) {
                return Ok(());
            }
        }
        Self::osc52(text)
    }
}

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] =
        b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = chunk.get(1).copied().unwrap_or(0) as u32;
        let b2 = chunk.get(2).copied().unwrap_or(0) as u32;
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::base64_encode;

    #[test]
    fn base64_matches_known_vectors() {
        assert_eq!(base64_encode(b""), "");
        assert_eq!(base64_encode(b"f"), "Zg==");
        assert_eq!(base64_encode(b"fo"), "Zm8=");
        assert_eq!(base64_encode(b"foo"), "Zm9v");
        assert_eq!(base64_encode(b"hello\nworld"), "aGVsbG8Kd29ybGQ=");
    }
}
