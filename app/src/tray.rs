//! 托盘图标与气泡提示

use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::shell::recycle_state;

pub const TRAY_UID: u32 = 1;

pub struct Tray {
    nid: NOTIFYICONDATAW,
    hicon: HICON,
}

fn set_text(dst: &mut [u16], text: &str) {
    let src: Vec<u16> = text.encode_utf16().take(dst.len() - 1).collect();
    for (i, c) in src.iter().enumerate() {
        dst[i] = *c;
    }
    dst[src.len()] = 0;
}

impl Tray {
    pub fn create(hwnd: HWND, callback_msg: u32, tip: &str) -> Option<Self> {
        let hicon = recycle_state::load_tray_icon(16)?;
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: TRAY_UID,
            uFlags: NIF_MESSAGE | NIF_ICON | NIF_TIP,
            uCallbackMessage: callback_msg,
            hIcon: hicon,
            ..Default::default()
        };
        set_text(&mut nid.szTip, tip);

        if unsafe { Shell_NotifyIconW(NIM_ADD, &nid) }.as_bool() {
            Some(Tray { nid, hicon })
        } else {
            crate::logw!("Shell_NotifyIconW(NIM_ADD) 失败");
            unsafe {
                let _ = DestroyIcon(hicon);
            }
            None
        }
    }

    /// 资源管理器重启后重新挂上托盘图标
    pub fn readd(&self) -> bool {
        unsafe { Shell_NotifyIconW(NIM_ADD, &self.nid).as_bool() }
    }

    pub fn balloon(&self, title: &str, text: &str, warning: bool) {
        let mut nid = self.nid;
        nid.uFlags = NIF_INFO;
        set_text(&mut nid.szInfoTitle, title);
        set_text(&mut nid.szInfo, text);
        nid.dwInfoFlags = if warning {
            NIIF_WARNING
        } else {
            NIIF_INFO
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn remove(&mut self) {
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &self.nid);
            if !self.hicon.is_invalid() {
                let _ = DestroyIcon(self.hicon);
            }
        }
        self.hicon = HICON::default();
    }
}

impl Drop for Tray {
    fn drop(&mut self) {
        if !self.hicon.is_invalid() {
            self.remove();
        }
    }
}
