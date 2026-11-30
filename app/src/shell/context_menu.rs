//! 原生右键菜单（直接使用系统回收站的 IContextMenu）

use std::cell::RefCell;

use windows::core::{Interface, PCWSTR, Result};
use windows::Win32::Foundation::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

thread_local! {
    /// 菜单打开期间用于转发 owner-draw 消息
    static ACTIVE_MENU: RefCell<Option<IContextMenu2>> = const { RefCell::new(None) };
    /// 隐藏的菜单宿主窗口（可激活，供 shell 绘制 owner-draw 菜单项）
    static MENU_HOST: RefCell<Option<HWND>> = const { RefCell::new(None) };
}

unsafe extern "system" fn host_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if handle_menu_msg(msg, wp, lp) {
        return LRESULT(0);
    }
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn menu_host() -> Option<HWND> {
    if let Some(h) = MENU_HOST.with(|h| *h.borrow()) {
        return Some(h);
    }
    unsafe {
        let hinst = windows::Win32::System::LibraryLoader::GetModuleHandleW(PCWSTR::null()).ok()?;
        let cls = crate::util::w("RecycleBinOnTaskbarMenuHost");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(host_proc),
            hInstance: HINSTANCE(hinst.0),
            lpszClassName: crate::util::pcw(&cls),
            ..Default::default()
        };
        RegisterClassW(&wc);
        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            crate::util::pcw(&cls),
            crate::util::pcw(&cls),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(hinst.0)),
            None,
        )
        .ok()?;
        MENU_HOST.with(|h| *h.borrow_mut() = Some(hwnd));
        Some(hwnd)
    }
}

/// 转发 WM_MEASUREITEM / WM_DRAWITEM / WM_INITMENUPOPUP 给 shell，才能画出图标与文字
pub fn handle_menu_msg(msg: u32, wp: WPARAM, lp: LPARAM) -> bool {
    match msg {
        WM_MEASUREITEM | WM_DRAWITEM | WM_INITMENUPOPUP | WM_MENUCHAR => {}
        _ => return false,
    }
    ACTIVE_MENU.with(|m| {
        if let Some(cm) = m.borrow().as_ref() {
            let _ = unsafe { cm.HandleMenuMsg(msg, wp, lp) };
            true
        } else {
            false
        }
    })
}

fn shell_item() -> Result<IShellItem> {
    unsafe {
        SHGetKnownFolderItem::<IShellItem>(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)
    }
}

pub fn context_menu() -> Result<IContextMenu> {
    let item = shell_item()?;
    unsafe { item.BindToHandler(None, &BHID_SFUIObject) }
}

fn invoke(cm: &IContextMenu, hwnd: HWND, cmd: u32, first_cmd: u32) {
    let mut info = CMINVOKECOMMANDINFO {
        cbSize: std::mem::size_of::<CMINVOKECOMMANDINFO>() as u32,
        fMask: 0,
        hwnd,
        lpVerb: windows::core::PCSTR::null(),
        lpParameters: windows::core::PCSTR::null(),
        lpDirectory: windows::core::PCSTR::null(),
        nShow: SW_SHOWNORMAL.0,
        dwHotKey: 0,
        hIcon: HANDLE::default(),
    };
    // 命令 id 用 MAKEINTRESOURCE 形式传递：低 16 位为相对 id
    info.lpVerb = windows::core::PCSTR((cmd - first_cmd) as *const u8);
    if let Err(e) = unsafe { cm.InvokeCommand(&info) } {
        crate::logw!("InvokeCommand 失败: {e:?}");
    } else {
        crate::logi!("菜单命令已执行: id={cmd}");
    }
}

/// 在屏幕坐标 pt 处弹出原生菜单
pub fn show(hwnd: HWND, pt: POINT) -> bool {
    let owner = menu_host().unwrap_or(hwnd);

    let Ok(cm) = context_menu() else {
        crate::logw!("IContextMenu 获取失败");
        return false;
    };
    let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
        return false;
    };

    let first_cmd = 1u32;
    let last_cmd = 0x6FFFu32;
    let hr = unsafe { cm.QueryContextMenu(hmenu, 0, first_cmd, last_cmd, 0) };
    if hr.is_err() {
        crate::logw!("QueryContextMenu 失败: 0x{:08x}", hr.0);
        unsafe {
            let _ = DestroyMenu(hmenu);
        }
        return false;
    }

    // shell 菜单是 owner-draw，需要可激活的前台 owner 才会收到 WM_DRAWITEM
    unsafe {
        let _ = SetForegroundWindow(owner);
    }

    ACTIVE_MENU.with(|m| {
        *m.borrow_mut() = cm.cast::<IContextMenu2>().ok();
    });

    let cmd = unsafe {
        TrackPopupMenuEx(
            hmenu,
            (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
            pt.x,
            pt.y,
            owner,
            None,
        )
    };

    ACTIVE_MENU.with(|m| {
        *m.borrow_mut() = None;
    });

    unsafe {
        let _ = PostMessageW(Some(owner), WM_NULL, WPARAM(0), LPARAM(0));
        let _ = DestroyMenu(hmenu);
    }

    let id = cmd.0 as u32;
    if (first_cmd..=last_cmd).contains(&id) {
        invoke(&cm, hwnd, id, first_cmd);
    }
    true
}

/// 触发"清空回收站"（走系统菜单命令，保留系统确认框）
pub fn empty_recycle_bin(hwnd: HWND) {
    let Ok(cm) = context_menu() else { return };
    let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
        return;
    };
    if unsafe { cm.QueryContextMenu(hmenu, 0, 1, 0x6FFF, 0) }.is_err() {
        unsafe {
            let _ = DestroyMenu(hmenu);
        }
        return;
    }

    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    for i in 0..count {
        let id = unsafe { GetMenuItemID(hmenu, i) };
        if id == u32::MAX || id == 0 {
            continue;
        }
        let mut buf = [0u8; 256];
        let ok = unsafe {
            cm.GetCommandString(
                id as usize,
                GCS_VERBA as u32,
                None,
                windows::core::PSTR(buf.as_mut_ptr()),
                buf.len() as u32,
            )
            .is_ok()
        };
        if !ok {
            continue;
        }
        let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
        let verb = String::from_utf8_lossy(&buf[..len]).to_lowercase();
        if verb.contains("empty") || verb.contains("delete") {
            invoke(&cm, hwnd, id, 1);
            crate::logi!("触发清空回收站: verb={verb}");
            break;
        }
    }

    unsafe {
        let _ = DestroyMenu(hmenu);
    }
}
