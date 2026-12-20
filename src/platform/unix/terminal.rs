use crate::platform::traits::TerminalInput;
use rust_i18n::t;
use std::io::{Read, Write};
use std::os::unix::io::AsRawFd;
use zeroize::Zeroize;

pub struct UnixTerminal;

impl UnixTerminal {
    pub fn new() -> Self {
        Self
    }
}

impl TerminalInput for UnixTerminal {
    fn read_secret_from_tty(&self, prompt: &str) -> Result<String, String> {
        let mut tty = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open("/dev/tty")
            .map_err(|e| t!("askpass.tty_open_failed", error = e).to_string())?;
        let fd = tty.as_raw_fd();
        let mut original = unsafe { std::mem::zeroed::<libc::termios>() };
        if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
            return Err(t!("askpass.tty_tcgetattr_failed").to_string());
        }
        let mut hidden = original;
        hidden.c_lflag &= !libc::ECHO;
        if unsafe { libc::tcsetattr(fd, libc::TCSANOW, &hidden) } != 0 {
            return Err(t!("askpass.tty_tcsetattr_failed").to_string());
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
                    } else if byte[0] == 0x03 {
                        line.zeroize();
                        break Err(t!("askpass.cancelled").to_string());
                    } else {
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
        if let Err(e) = read_result {
            line.zeroize();
            return Err(e);
        }
        let mut s = String::from_utf8_lossy(&line).into_owned();
        line.zeroize();
        s = s.trim_end_matches(['\r', '\n']).to_string();
        if s.is_empty() {
            s.zeroize();
            return Err(t!("askpass.empty_input").to_string());
        }
        Ok(s)
    }
}
