//! 基础工具：宽字符串、日志、注册表读写。

use std::io::Write;
use std::path::PathBuf;

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Registry::*;
use windows::Win32::System::SystemInformation::GetLocalTime;

pub fn w(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn pcw(v: &[u16]) -> PCWSTR {
    PCWSTR(v.as_ptr())
}

/// 取 NUL 结尾之前的字符串
pub fn from_wide(buf: &[u16]) -> String {
    let len = buf.iter().position(|&c| c == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

pub fn expand_env(s: &str) -> String {
    use windows::Win32::System::Environment::ExpandEnvironmentStringsW;
    let src = w(s);
    let mut buf = vec![0u16; 1024];
    let n = unsafe { ExpandEnvironmentStringsW(pcw(&src), Some(&mut buf[..])) };
    if n == 0 || n as usize > buf.len() {
        return s.to_string();
    }
    from_wide(&buf[..(n as usize).saturating_sub(1)])
}

pub fn data_dir() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("BetterTaskbar");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn log_path() -> PathBuf {
    data_dir().join("better-taskbar.log")
}

/// 追加一行日志；超过 512 KB 时滚动一次。
pub fn log_line(level: &str, msg: &str) {
    let path = log_path();
    if let Ok(md) = std::fs::metadata(&path) {
        if md.len() > 512 * 1024 {
            let _ = std::fs::rename(&path, data_dir().join("better-taskbar.old.log"));
        }
    }

    let st = unsafe { GetLocalTime() };
    let line = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}.{:03} [{}] {}\r\n",
        st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds, level, msg
    );

    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = f.write_all(line.as_bytes());
    }
}

#[macro_export]
macro_rules! logi {
    ($($arg:tt)*) => { $crate::util::log_line("INFO", &format!($($arg)*)) };
}

#[macro_export]
macro_rules! logw {
    ($($arg:tt)*) => { $crate::util::log_line("WARN", &format!($($arg)*)) };
}

#[macro_export]
macro_rules! loge {
    ($($arg:tt)*) => { $crate::util::log_line("ERROR", &format!($($arg)*)) };
}

pub fn reg_u32(root: HKEY, sub: &str, name: &str) -> Option<u32> {
    let sub_w = w(sub);
    let name_w = w(name);
    let mut data: u32 = 0;
    let mut cb: u32 = 4;
    let rc = unsafe {
        RegGetValueW(
            root,
            pcw(&sub_w),
            pcw(&name_w),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut _),
            Some(&mut cb),
        )
    };
    rc.is_ok().then_some(data)
}

pub fn reg_string(root: HKEY, sub: &str, name: &str) -> Option<String> {
    let sub_w = w(sub);
    let name_w = w(name);
    let mut cb: u32 = 0;
    let rc = unsafe {
        RegGetValueW(
            root,
            pcw(&sub_w),
            pcw(&name_w),
            RRF_RT_REG_SZ,
            None,
            None,
            Some(&mut cb),
        )
    };
    if rc.is_err() || cb == 0 {
        return None;
    }
    let mut buf = vec![0u16; (cb as usize / 2) + 2];
    let mut cb2 = (buf.len() * 2) as u32;
    let rc = unsafe {
        RegGetValueW(
            root,
            pcw(&sub_w),
            pcw(&name_w),
            RRF_RT_REG_SZ,
            None,
            Some(buf.as_mut_ptr() as *mut _),
            Some(&mut cb2),
        )
    };
    rc.is_ok().then(|| from_wide(&buf))
}

pub fn reg_set_u32(root: HKEY, sub: &str, name: &str, value: u32) -> Result<()> {
    unsafe {
        let sub_w = w(sub);
        let name_w = w(name);
        let bytes = value.to_le_bytes();
        RegSetKeyValueW(
            root,
            pcw(&sub_w),
            pcw(&name_w),
            REG_DWORD.0,
            Some(bytes.as_ptr() as *const _),
            bytes.len() as u32,
        )
        .ok()
    }
}

pub fn reg_set_string(root: HKEY, sub: &str, name: &str, value: &str) -> Result<()> {
    unsafe {
        let sub_w = w(sub);
        let name_w = w(name);
        let value_w = w(value);
        let bytes = std::slice::from_raw_parts(value_w.as_ptr() as *const u8, value_w.len() * 2);
        RegSetKeyValueW(
            root,
            pcw(&sub_w),
            pcw(&name_w),
            REG_SZ.0,
            Some(bytes.as_ptr() as *const _),
            bytes.len() as u32,
        )
        .ok()
    }
}

pub fn reg_delete_value(root: HKEY, sub: &str, name: &str) {
    unsafe {
        let mut key = HKEY::default();
        let sub_w = w(sub);
        if RegOpenKeyExW(root, pcw(&sub_w), None, KEY_SET_VALUE, &mut key).is_ok() {
            let name_w = w(name);
            let _ = RegDeleteValueW(key, pcw(&name_w));
            let _ = RegCloseKey(key);
        }
    }
}

pub fn current_exe_string() -> String {
    std::env::current_exe()
        .map(|p| p.display().to_string())
        .unwrap_or_default()
}
