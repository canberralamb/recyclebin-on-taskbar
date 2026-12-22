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

/// 预乘 BGRA 的图标像素（已按目标尺寸提取，绘制时不再缩放/重采样）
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

    /// 合成一帧。
    ///
    /// - `mask`：圆角底板的抗锯齿覆盖率（0..=255），长度必须为 `w*h`；
    /// - `plate`：预乘 BGRA 的底板颜色；
    /// - `icon`：预乘 BGRA 图标，左上角位于 `(icon_x, icon_y)`。
    /// - `label`：可选的预乘 BGRA 文字位图，左上角位于 `(label_x, label_y)`。
    ///
    /// 全程整数运算，不分配内存，也不对图标做逐帧重采样。
    pub fn compose(
        &mut self,
        mask: &[u8],
        plate: [u8; 4],
        icon: Option<&IconImage>,
        icon_x: i32,
        icon_y: i32,
        label: Option<(&IconImage, i32, i32)>,
    ) {
        let n = (self.w * self.h) as usize;
        debug_assert_eq!(mask.len(), n);
        if plate[3] == 0 {
            self.pixels.fill(0);
        } else {
            let p = [
                plate[0] as u32,
                plate[1] as u32,
                plate[2] as u32,
                plate[3] as u32,
            ];
            for (i, &m) in mask.iter().enumerate() {
                let m = m as u32;
                let d = &mut self.pixels[i * 4..i * 4 + 4];
                d[0] = (p[0] * m / 255) as u8;
                d[1] = (p[1] * m / 255) as u8;
                d[2] = (p[2] * m / 255) as u8;
                d[3] = (p[3] * m / 255) as u8;
            }
        }

        if let Some(icon) = icon {
            self.blend_image(icon, icon_x, icon_y);
        }
        if let Some((label, label_x, label_y)) = label {
            self.blend_image(label, label_x, label_y);
        }

        // 透明区域给 1/255 alpha，让整块区域都能收到鼠标消息
        for px in self.pixels.chunks_exact_mut(4) {
            if px[3] == 0 {
                px[3] = 1;
            }
        }
    }

    fn blend_image(&mut self, image: &IconImage, image_x: i32, image_y: i32) {
        let x0 = image_x.max(0);
        let y0 = image_y.max(0);
        let x1 = (image_x + image.w).min(self.w);
        let y1 = (image_y + image.h).min(self.h);
        for y in y0..y1 {
            for x in x0..x1 {
                let si = (((y - image_y) * image.w + (x - image_x)) * 4) as usize;
                let sa = image.bgra[si + 3] as u32;
                if sa == 0 {
                    continue;
                }
                let inv = 255 - sa;
                let di = ((y * self.w + x) * 4) as usize;
                for c in 0..4 {
                    let s = image.bgra[si + c] as u32;
                    let d = self.pixels[di + c] as u32;
                    self.pixels[di + c] = (s + (d * inv + 127) / 255).min(255) as u8;
                }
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
