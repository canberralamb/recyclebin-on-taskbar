//! 回收站状态与图标

use windows::core::PCWSTR;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::{DestroyIcon, DrawIconEx, HICON, DI_NORMAL};

use crate::ui::surface::IconImage;
use crate::util::{expand_env, pcw, reg_string, w};

const CLSID_ICON_KEY: &str =
    r"Software\Microsoft\Windows\CurrentVersion\Explorer\CLSID\{645FF040-5081-101B-9F08-00AA002F954E}\DefaultIcon";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BinStatus {
    pub empty: bool,
    pub count: i64,
    pub size: i64,
}

/// 回收站状态（全部驱动器）。失败返回 None。
///
/// 注意：`SHQueryRecycleBinW(NULL)` 会遍历所有驱动器，机械盘休眠/刚开机时可能阻塞数秒，
/// 因此**只允许在后台线程调用**，不要放在消息循环里。
pub fn query() -> Option<BinStatus> {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    let hr = unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info) };
    if hr.is_err() {
        return None;
    }
    Some(BinStatus {
        empty: info.i64NumItems == 0,
        count: info.i64NumItems,
        size: info.i64Size.max(0),
    })
}

/// 回收站条目数（全部驱动器）。失败返回 None。
pub fn item_count() -> Option<i64> {
    query().map(|s| s.count)
}

fn icon_location(state: &str) -> Option<String> {
    // 先按状态取（Empty / Full），缺失回退到 (Default)
    let loc = reg_string(HKEY_CURRENT_USER, CLSID_ICON_KEY, state)
        .or_else(|| reg_string(HKEY_CURRENT_USER, CLSID_ICON_KEY, ""));
    loc.map(|s| expand_env(&s))
}

fn parse_location(loc: &str) -> (String, i32) {
    match loc.rfind(',') {
        Some(i) => {
            let idx = loc[i + 1..].trim().parse::<i32>().unwrap_or(0);
            (loc[..i].trim().trim_matches('"').to_string(), idx)
        }
        None => (loc.trim().trim_matches('"').to_string(), 0),
    }
}

fn hicon_to_image(hicon: HICON, px: i32) -> Option<IconImage> {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: px,
                biHeight: -px,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        std::ptr::write_bytes(bits as *mut u8, 0, (px * px * 4) as usize);
        let _ = DrawIconEx(mem, 0, 0, hicon, px, px, 0, None, DI_NORMAL);
        // DrawIconEx 写入的是直通 alpha；这里一次性转成预乘 BGRA，
        // 之后每帧合成只需整数拷贝，不再做浮点重采样。
        let mut bgra =
            std::slice::from_raw_parts(bits as *const u8, (px * px * 4) as usize).to_vec();
        for p in bgra.chunks_exact_mut(4) {
            let a = p[3] as u32;
            p[0] = (p[0] as u32 * a / 255) as u8;
            p[1] = (p[1] as u32 * a / 255) as u8;
            p[2] = (p[2] as u32 * a / 255) as u8;
        }
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(None, screen);
        Some(IconImage { w: px, h: px, bgra })
    }
}

fn load_one(state: &str, px: i32) -> Option<IconImage> {
    let loc = icon_location(state)?;
    let (path, index) = parse_location(&loc);
    let path_w = w(&path);
    unsafe {
        let mut hicon = HICON::default();
        let hr = SHDefExtractIconW(
            pcw(&path_w),
            index,
            0,
            Some(&mut hicon),
            None,
            (px as u32) | ((px as u32) << 16),
        );
        if hr.is_err() {
            return None;
        }
        let img = hicon_to_image(hicon, px);
        let _ = DestroyIcon(hicon);
        img
    }
}

/// (空, 满)
pub fn load_icons(px: i32) -> Option<(IconImage, IconImage)> {
    let empty = load_one("Empty", px)?;
    let full = load_one("Full", px).unwrap_or_else(|| {
        IconImage {
            w: empty.w,
            h: empty.h,
            bgra: empty.bgra.clone(),
        }
    });
    Some((empty, full))
}

/// 托盘用 16px 图标（空桶形状）
pub fn load_tray_icon(px: i32) -> Option<HICON> {
    let loc = icon_location("Empty")?;
    let (path, index) = parse_location(&loc);
    let path_w = w(&path);
    unsafe {
        let mut hicon = HICON::default();
        let hr = SHDefExtractIconW(
            pcw(&path_w),
            index,
            0,
            Some(&mut hicon),
            None,
            (px as u32) | ((px as u32) << 16),
        );
        if hr.is_err() {
            return None;
        }
        Some(hicon)
    }
}

/// 图标提取失败时的兜底：一个预乘 BGRA 的实心圆，保证仍能看到可点击的图标。
pub fn fallback_icon(px: i32) -> IconImage {
    let px = px.max(1);
    let mut bgra = vec![0u8; (px * px * 4) as usize];
    let c = px as f32 / 2.0;
    let r = px as f32 * 0.4;
    for y in 0..px {
        for x in 0..px {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            let cov = (r - d + 0.5).clamp(0.0, 1.0);
            let a = (cov * 255.0).round() as u32;
            let i = ((y * px + x) * 4) as usize;
            bgra[i] = (40 * a / 255) as u8;
            bgra[i + 1] = (90 * a / 255) as u8;
            bgra[i + 2] = (160 * a / 255) as u8;
            bgra[i + 3] = a as u8;
        }
    }
    IconImage { w: px, h: px, bgra }
}
