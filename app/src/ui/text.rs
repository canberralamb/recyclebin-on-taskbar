//! 任务栏文字标签的 CPU 光栅化。
//!
//! 使用 GDI 的灰度抗锯齿把文字画进 32bpp DIB，再按主题颜色预乘 alpha。
//! 分层窗口（UpdateLayeredWindow）不适合 ClearType 子像素抗锯齿，所以这里
//! 明确使用 `ANTIALIASED_QUALITY`，避免文字边缘出现彩色描边。

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;

use crate::ui::surface::IconImage;
use crate::util::{pcw, w};

const FONT_FACES: [&str; 2] = ["Segoe UI Variable Text", "Segoe UI"];

/// 把一段文字渲染成预乘 BGRA 位图。`px_height` 是逻辑像素高度（已按 DPI 换算）。
pub fn render_label(text: &str, px_height: i32, rgb: [u8; 3], alpha: u8) -> Option<IconImage> {
    for face in FONT_FACES {
        if let Some(img) = render_with_face(text, px_height, rgb, alpha, face) {
            return Some(img);
        }
    }
    None
}

fn render_with_face(
    text: &str,
    px_height: i32,
    rgb: [u8; 3],
    alpha: u8,
    face: &str,
) -> Option<IconImage> {
    let px_height = px_height.max(1);
    let mut wide: Vec<u16> = text.encode_utf16().collect();
    if wide.is_empty() {
        return None;
    }

    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let face_w = w(face);
        let font = CreateFontW(
            -px_height,
            0,
            0,
            0,
            FW_NORMAL.0 as i32,
            0,
            0,
            0,
            DEFAULT_CHARSET,
            OUT_DEFAULT_PRECIS,
            CLIP_DEFAULT_PRECIS,
            ANTIALIASED_QUALITY,
            (DEFAULT_PITCH.0 as u32) | (FF_DONTCARE.0 as u32),
            pcw(&face_w),
        );
        if font.is_invalid() {
            let _ = DeleteDC(mem);
            let _ = ReleaseDC(None, screen);
            return None;
        }
        let old_font = SelectObject(mem, HGDIOBJ(font.0));

        let mut extent = SIZE::default();
        if !GetTextExtentPoint32W(mem, &wide, &mut extent).as_bool() || extent.cx <= 0 {
            SelectObject(mem, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = DeleteDC(mem);
            let _ = ReleaseDC(None, screen);
            return None;
        }

        // 左右各留 1px，避免斜体/抗锯齿边缘被裁掉（当前字重为正体，仅作保险）。
        let w_px = extent.cx + 2;
        let h_px = extent.cy.max(1);
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w_px,
                biHeight: -h_px,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let Ok(dib) = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) else {
            SelectObject(mem, old_font);
            let _ = DeleteObject(HGDIOBJ(font.0));
            let _ = DeleteDC(mem);
            let _ = ReleaseDC(None, screen);
            return None;
        };
        let old_bmp = SelectObject(mem, HGDIOBJ(dib.0));
        std::ptr::write_bytes(bits as *mut u8, 0, (w_px * h_px * 4) as usize);
        let _ = SetBkMode(mem, TRANSPARENT);
        let _ = SetTextColor(mem, COLORREF(0x00FF_FFFF));
        let mut rect = RECT {
            left: 0,
            top: 0,
            right: w_px,
            bottom: h_px,
        };
        let drawn = DrawTextW(
            mem,
            &mut wide,
            &mut rect,
            DT_CENTER | DT_VCENTER | DT_SINGLELINE | DT_NOPREFIX,
        );

        let mut bgra = vec![0u8; (w_px * h_px * 4) as usize];
        if drawn > 0 {
            let src = std::slice::from_raw_parts(bits as *const u8, bgra.len());
            for (dst, s) in bgra.chunks_exact_mut(4).zip(src.chunks_exact(4)) {
                // 白字黑底：RGB 的最大值就是灰度覆盖率。
                let coverage = s[0].max(s[1]).max(s[2]) as u32;
                let a = coverage * alpha as u32 / 255;
                dst[0] = (rgb[2] as u32 * a / 255) as u8;
                dst[1] = (rgb[1] as u32 * a / 255) as u8;
                dst[2] = (rgb[0] as u32 * a / 255) as u8;
                dst[3] = a as u8;
            }
        }

        SelectObject(mem, old_bmp);
        SelectObject(mem, old_font);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteObject(HGDIOBJ(font.0));
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(None, screen);

        if drawn > 0 {
            Some(IconImage {
                w: w_px,
                h: h_px,
                bgra,
            })
        } else {
            None
        }
    }
}
