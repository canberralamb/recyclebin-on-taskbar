//! 回收站相关动作

use windows::core::PCWSTR;
use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::ShellExecuteW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{pcw, w};

/// 打开回收站（与原版桌面图标一致）
pub fn open_recycle_bin() {
    let op = w("open");
    let file = w("shell:RecycleBinFolder");
    unsafe {
        let h = ShellExecuteW(
            None,
            pcw(&op),
            pcw(&file),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
        if h.0 as isize <= 32 {
            crate::logw!("ShellExecuteW(shell:RecycleBinFolder) 失败: {:?}", h.0);
        }
    }
}

/// 重启资源管理器（需要用户确认，会短暂闪屏）
pub fn restart_explorer() -> bool {
    use std::os::windows::process::CommandExt;
    const CREATE_NO_WINDOW: u32 = 0x0800_0000;

    let killed = std::process::Command::new("taskkill")
        .args(["/f", "/im", "explorer.exe"])
        .creation_flags(CREATE_NO_WINDOW)
        .status()
        .map(|s| s.success())
        .unwrap_or(false);

    std::thread::sleep(std::time::Duration::from_millis(800));

    let started = std::process::Command::new("explorer.exe")
        .creation_flags(CREATE_NO_WINDOW)
        .spawn()
        .is_ok();

    crate::logi!("restart_explorer: killed={killed} started={started}");
    started
}

pub fn open_folder(path: &std::path::Path) {
    let op = w("open");
    let p = w(&path.display().to_string());
    unsafe {
        let _ = ShellExecuteW(
            None,
            pcw(&op),
            pcw(&p),
            PCWSTR::null(),
            PCWSTR::null(),
            SW_SHOWNORMAL,
        );
    }
}

pub fn confirm(hwnd: HWND, text: &str, title: &str) -> bool {
    let t = w(text);
    let c = w(title);
    unsafe {
        MessageBoxW(
            Some(hwnd),
            pcw(&t),
            pcw(&c),
            MB_YESNO | MB_ICONWARNING | MB_DEFBUTTON2,
        ) == IDYES
    }
}

pub fn info(hwnd: HWND, text: &str, title: &str) {
    let t = w(text);
    let c = w(title);
    unsafe {
        MessageBoxW(Some(hwnd), pcw(&t), pcw(&c), MB_OK | MB_ICONINFORMATION);
    }
}
