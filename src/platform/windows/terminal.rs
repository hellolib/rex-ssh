use crate::platform::traits::TerminalInput;
use rust_i18n::t;
use std::io::Write;
use windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE;
use windows_sys::Win32::System::Console::{
    GetConsoleMode, GetStdHandle, ReadConsoleW, SetConsoleMode, WriteConsoleW, ENABLE_ECHO_INPUT,
    ENABLE_LINE_INPUT, ENABLE_PROCESSED_INPUT, STD_INPUT_HANDLE, STD_OUTPUT_HANDLE,
};
use zeroize::Zeroize;

pub struct WindowsTerminal;

impl WindowsTerminal {
    pub fn new() -> Self {
        Self
    }
}

fn write_prompt(prompt: &str) {
    let wide: Vec<u16> = prompt.encode_utf16().collect();
    let mut written = 0u32;
    unsafe {
        WriteConsoleW(
            GetStdHandle(STD_OUTPUT_HANDLE),
            wide.as_ptr(),
            wide.len() as u32,
            &mut written,
            std::ptr::null(),
        );
    }
}

impl TerminalInput for WindowsTerminal {
    fn read_secret_from_tty(&self, prompt: &str) -> Result<String, String> {
        let input = unsafe { GetStdHandle(STD_INPUT_HANDLE) };
        if input == INVALID_HANDLE_VALUE || input.is_null() {
            return Err(t!("askpass.tty_open_failed", error = "no console input").to_string());
        }
        let mut original = 0u32;
        if unsafe { GetConsoleMode(input, &mut original) } == 0 {
            return Err(t!("askpass.tty_tcgetattr_failed").to_string());
        }
        let hidden = original & !ENABLE_ECHO_INPUT & !ENABLE_LINE_INPUT & !ENABLE_PROCESSED_INPUT;
        if unsafe { SetConsoleMode(input, hidden) } == 0 {
            return Err(t!("askpass.tty_tcsetattr_failed").to_string());
        }
        write_prompt(prompt);
        let _ = std::io::stdout().flush();
        let mut buffer = vec![0u16; 1024];
        let mut read = 0u32;
        let ok = unsafe {
            ReadConsoleW(
                input,
                buffer.as_mut_ptr() as *mut std::ffi::c_void,
                buffer.len() as u32,
                &mut read,
                std::ptr::null(),
            )
        };
        unsafe {
            SetConsoleMode(input, original);
        }
        write_prompt("\n");
        if ok == 0 {
            buffer.zeroize();
            return Err(t!("askpass.tty_tcgetattr_failed").to_string());
        }
        let mut s = String::from_utf16_lossy(&buffer[..read as usize]);
        buffer.zeroize();
        s = s.trim_end_matches(['\r', '\n']).to_string();
        if s.is_empty() {
            s.zeroize();
            return Err(t!("askpass.empty_input").to_string());
        }
        Ok(s)
    }
}
