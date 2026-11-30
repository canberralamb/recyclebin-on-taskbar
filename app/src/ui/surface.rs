//! 32bpp 预乘 BGRA 绘制表面，直接投给 UpdateLayeredWindow（零显存）

use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::WindowsAndMessaging::{UpdateLayeredWindow, ULW_ALPHA};

pub struct Surface {
    pub w: i32,
    pub h: i32,
    pub pixels: Vec<u8>,
    dib: HBITMAP,
    mem_dc: HDC,
    old: HGDIOBJ,
    bits: *mut u8,
}

/// 直通 alpha 的图标像素（DrawIconEx 结果）
#[derive(Clone)]
pub struct IconImage {
    pub w: i32,
    pub h: i32,
    pub bgra: Vec<u8>,
}

impl Surface {
    pub fn new(w: i32, h: i32) -> Result<Self> {
        let w = w.max(1);
        let h = h.max(1);
        unsafe {
            let screen = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER {
                    biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                    biWidth: w,
                    biHeight: -h,
                    biPlanes: 1,
                    biBitCount: 32,
                    biCompression: BI_RGB.0,
                    ..Default::default()
                },
                ..Default::default()
            };
            let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
            let dib = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
            let old = SelectObject(mem_dc, HGDIOBJ(dib.0));
            let _ = ReleaseDC(None, screen);
            Ok(Self {
                w,
                h,
                pixels: vec![0u8; (w * h * 4) as usize],
                dib,
                mem_dc,
                old,
                bits: bits as *mut u8,
            })
        }
    }

    pub fn clear(&mut self) {
        self.pixels.fill(0);
    }

    /// 整块最低不透明度（保证鼠标能命中，同时几乎不可见）
    pub fn fill_min_alpha(&mut self) {
        for px in self.pixels.chunks_exact_mut(4) {
            px[3] = 1;
        }
    }

    pub fn fill_round_rect(&mut self, x: i32, y: i32, w: i32, h: i32, radius: f32, color: [u8; 4]) {
        let r = radius.max(0.0);
        for row in 0..h {
            let py = (y + row) as f32 + 0.5;
            for col in 0..w {
                let px_x = (x + col) as f32 + 0.5;
                // 圆角内外判定
                let cx = if px_x < x as f32 + r {
                    x as f32 + r
                } else if px_x > (x + w) as f32 - r {
                    (x + w) as f32 - r
                } else {
                    px_x
                };
                let cy = if py < y as f32 + r {
                    y as f32 + r
                } else if py > (y + h) as f32 - r {
                    (y + h) as f32 - r
                } else {
                    py
                };
                let dx = px_x - cx;
                let dy = py - cy;
                if dx * dx + dy * dy > r * r {
                    continue;
                }
                let i = ((y + row) * self.w + (x + col)) * 4;
                if i < 0 || i as usize + 4 > self.pixels.len() {
                    continue;
                }
                let dst = &mut self.pixels[i as usize..i as usize + 4];
                let inv = 255 - color[3] as u32;
                for c in 0..3 {
                    dst[c] = (color[c] as u32 + dst[c] as u32 * inv / 255).min(255) as u8;
                }
                dst[3] = (color[3] as u32 + dst[3] as u32 * inv / 255).min(255) as u8;
            }
        }
    }

    /// 把图标按目标矩形双线性缩放后叠加（over），opacity ∈ [0,1]
    pub fn blend_icon(&mut self, icon: &IconImage, x: i32, y: i32, dw: i32, dh: i32, opacity: f32) {
        if icon.w <= 0 || icon.h <= 0 || dw <= 0 || dh <= 0 {
            return;
        }
        let op = opacity.clamp(0.0, 1.0);
        let sx = icon.w as f32 / dw as f32;
        let sy = icon.h as f32 / dh as f32;

        for row in 0..dh {
            let syf = (row as f32 + 0.5) * sy - 0.5;
            let iy0 = syf.floor().max(0.0) as i32;
            let iy1 = (iy0 + 1).min(icon.h - 1);
            let fy = (syf - iy0 as f32).clamp(0.0, 1.0);
            for col in 0..dw {
                let sxf = (col as f32 + 0.5) * sx - 0.5;
                let ix0 = sxf.floor().max(0.0) as i32;
                let ix1 = (ix0 + 1).min(icon.w - 1);
                let fx = (sxf - ix0 as f32).clamp(0.0, 1.0);

                let p00 = ((iy0 * icon.w + ix0) * 4) as usize;
                let p10 = ((iy0 * icon.w + ix1) * 4) as usize;
                let p01 = ((iy1 * icon.w + ix0) * 4) as usize;
                let p11 = ((iy1 * icon.w + ix1) * 4) as usize;

                let mut src = [0u8; 4];
                for c in 0..4 {
                    let top = icon.bgra[p00 + c] as f32 * (1.0 - fx)
                        + icon.bgra[p10 + c] as f32 * fx;
                    let bot = icon.bgra[p01 + c] as f32 * (1.0 - fx)
                        + icon.bgra[p11 + c] as f32 * fx;
                    src[c] = (top * (1.0 - fy) + bot * fy).round().clamp(0.0, 255.0) as u8;
                }

                let a = (src[3] as f32 * op).round() as u32;
                if a == 0 {
                    continue;
                }
                // 直通 alpha → 预乘 BGRA（注意 src 顺序是 B,G,R,A）
                let sb = (src[0] as u32 * a / 255) as u8;
                let sg = (src[1] as u32 * a / 255) as u8;
                let sr = (src[2] as u32 * a / 255) as u8;

                let i = ((y + row) * self.w + (x + col)) * 4;
                if i < 0 || i as usize + 4 > self.pixels.len() {
                    continue;
                }
                let inv = 255 - a;
                let dst = &mut self.pixels[i as usize..i as usize + 4];
                dst[0] = (sb as u32 + dst[0] as u32 * inv / 255).min(255) as u8;
                dst[1] = (sg as u32 + dst[1] as u32 * inv / 255).min(255) as u8;
                dst[2] = (sr as u32 + dst[2] as u32 * inv / 255).min(255) as u8;
                dst[3] = (a + dst[3] as u32 * inv / 255).min(255) as u8;
            }
        }
    }

    /// 覆盖式填充矩形（用于背景补丁，直接写入，不与目标混合）
    pub fn fill_rect(&mut self, x: i32, y: i32, w: i32, h: i32, color: [u8; 4]) {
        for row in 0..h {
            let py = y + row;
            if py < 0 || py >= self.h {
                continue;
            }
            for col in 0..w {
                let px = x + col;
                if px < 0 || px >= self.w {
                    continue;
                }
                let i = ((py * self.w + px) * 4) as usize;
                self.pixels[i] = color[0];
                self.pixels[i + 1] = color[1];
                self.pixels[i + 2] = color[2];
                self.pixels[i + 3] = color[3];
            }
        }
    }

    pub fn commit(&mut self) {
        unsafe {
            std::ptr::copy_nonoverlapping(self.pixels.as_ptr(), self.bits, self.pixels.len());
        }
    }

    pub fn upload(&mut self, hwnd: HWND, x: i32, y: i32) -> Result<()> {
        self.commit();
        unsafe {
            let screen = GetDC(None);
            let pt_dst = POINT { x, y };
            let size = SIZE { cx: self.w, cy: self.h };
            let pt_src = POINT { x: 0, y: 0 };
            let blend = BLENDFUNCTION {
                BlendOp: AC_SRC_OVER as u8,
                BlendFlags: 0,
                SourceConstantAlpha: 255,
                AlphaFormat: AC_SRC_ALPHA as u8,
            };
            let r = UpdateLayeredWindow(
                hwnd,
                Some(screen),
                Some(&pt_dst),
                Some(&size),
                Some(self.mem_dc),
                Some(&pt_src),
                COLORREF(0),
                Some(&blend),
                ULW_ALPHA,
            );
            let _ = ReleaseDC(None, screen);
            r
        }
    }
}

impl Drop for Surface {
    fn drop(&mut self) {
        unsafe {
            SelectObject(self.mem_dc, self.old);
            let _ = DeleteObject(HGDIOBJ(self.dib.0));
            let _ = DeleteDC(self.mem_dc);
        }
    }
}
