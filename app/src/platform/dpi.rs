//! Per-Monitor V2 DPI 换算

use windows::Win32::Foundation::HWND;
use windows::Win32::UI::HiDpi::GetDpiForWindow;

pub fn of_window(hwnd: HWND) -> u32 {
    let d = unsafe { GetDpiForWindow(hwnd) };
    if d == 0 {
        96
    } else {
        d
    }
}

pub fn scale(dpi: u32) -> f32 {
    dpi as f32 / 96.0
}

/// 逻辑像素 → 物理像素
pub fn px(logical: f32, dpi: u32) -> i32 {
    (logical * scale(dpi)).round() as i32
}
