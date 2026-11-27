//! 任务栏发现与几何信息（主 + 副屏全部任务栏）

use windows::core::{BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETTASKBARPOS, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{from_wide, w};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct TaskbarInfo {
    pub hwnd: HWND,
    /// 任务栏"应处位置"（自动隐藏时也是展开态位置）
    pub appbar: RECT,
    /// 任务栏当前窗口矩形（自动隐藏收起时会移出屏幕）
    pub rect: RECT,
    pub dpi: u32,
    pub hidden: bool,
}

fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        from_wide(&buf[..n as usize])
    }
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<HWND>);
    let cls = class_of(hwnd);
    if cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd" {
        out.push(hwnd);
    }
    BOOL(1)
}

fn rect_intersection(a: &RECT, b: &RECT) -> (i32, i32) {
    let w = (a.right.min(b.right) - a.left.max(b.left)).max(0);
    let h = (a.bottom.min(b.bottom) - a.top.max(b.top)).max(0);
    (w, h)
}

fn info_for(hwnd: HWND) -> Option<TaskbarInfo> {
    let mut rect = RECT::default();
    unsafe { GetWindowRect(hwnd, &mut rect).ok()? };

    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        hWnd: hwnd,
        ..Default::default()
    };
    let ok = unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) } != 0;
    let appbar = if ok { abd.rc } else { rect };

    let dpi = unsafe { GetDpiForWindow(hwnd) };
    let dpi = if dpi == 0 { 96 } else { dpi };

    let monitor = unsafe { MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST) };
    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    let mon_rect = if unsafe { GetMonitorInfoW(monitor, &mut mi) }.as_bool() {
        mi.rcMonitor
    } else {
        RECT { left: 0, top: 0, right: 0, bottom: 0 }
    };

    // 自动隐藏收起时窗口移出屏幕：可见交集 ≤ 2px 即视为隐藏
    let (iw, ih) = rect_intersection(&rect, &mon_rect);
    let hidden = iw <= 2 || ih <= 2;

    Some(TaskbarInfo {
        hwnd,
        appbar,
        rect,
        dpi,
        hidden,
    })
}

pub fn enumerate() -> Vec<TaskbarInfo> {
    let mut hwnds: Vec<HWND> = Vec::new();

    // 主任务栏用 FindWindow：实测 24H2 上 Shell_TrayWnd 有时不出现在 EnumWindows 结果里
    if let Some(primary) = find_primary() {
        hwnds.push(primary);
    }

    // 副屏任务栏只能枚举
    let mut all: Vec<HWND> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut all as *mut _ as isize));
    }
    for h in all {
        if h != primary_hwnd() && !hwnds.contains(&h) {
            hwnds.push(h);
        }
    }

    let mut out = Vec::with_capacity(hwnds.len());
    for h in hwnds {
        if let Some(info) = info_for(h) {
            out.push(info);
        }
    }
    out
}

fn primary_hwnd() -> HWND {
    unsafe { FindWindowW(crate::util::pcw(&w("Shell_TrayWnd")), PCWSTR::null()).unwrap_or_default() }
}

/// 主任务栏（用于托盘回调、对齐提示）
pub fn find_primary() -> Option<HWND> {
    unsafe { FindWindowW(crate::util::pcw(&w("Shell_TrayWnd")), PCWSTR::null()).ok() }
}

/// 任务栏高度（用于计算图标尺寸）
pub fn taskbar_height(info: &TaskbarInfo) -> i32 {
    (info.appbar.bottom - info.appbar.top).max(1)
}

/// 自动隐藏收起判定：当前窗口矩形与"应处位置"几乎不相交
pub fn rect_is_hidden(appbar: &RECT, rect: &RECT) -> bool {
    let (iw, ih) = rect_intersection(appbar, rect);
    iw <= 2 || ih <= 2
}

/// 计算叠加图标的目标矩形：最左侧、垂直居中
pub fn icon_rect(info: &TaskbarInfo, icon_px: i32, margin_logical: f32) -> RECT {
    let margin = (margin_logical * info.dpi as f32 / 96.0).round() as i32;
    let height = taskbar_height(info);
    let top = info.appbar.top + (height - icon_px) / 2;
    RECT {
        left: info.appbar.left + margin,
        top,
        right: info.appbar.left + margin + icon_px,
        bottom: top + icon_px,
    }
}
