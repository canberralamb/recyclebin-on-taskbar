use std::time::Instant;

use windows::core::{Result, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoCreateInstance, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;
use windows::Win32::UI::Shell::{SHAppBarMessage, ABM_GETTASKBARPOS, APPBARDATA};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::common::*;

fn capture(x: i32, y: i32, cw: i32, ch: i32) -> Result<Vec<u8>> {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: cw,
                biHeight: -ch,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)?;
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        BitBlt(mem, 0, 0, cw, ch, Some(screen), x, y, SRCCOPY)?;
        let out = std::slice::from_raw_parts(bits as *const u8, (cw * ch * 4) as usize).to_vec();
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(None, screen);
        Ok(out)
    }
}

fn crop(src: &[u8], sw: i32, x: i32, y: i32, w: i32, h: i32) -> Vec<u8> {
    let mut out = vec![0u8; (w * h * 4) as usize];
    for row in 0..h {
        for col in 0..w {
            let sx = (x + col).clamp(0, sw - 1);
            let sy = (y + row).clamp(0, 10_000);
            let si = ((sy * sw + sx) * 4) as usize;
            let di = ((row * w + col) * 4) as usize;
            if si + 3 < src.len() {
                out[di..di + 4].copy_from_slice(&src[si..si + 4]);
            }
        }
    }
    out
}

/// 双线性插值放大（32bpp BGRA）
fn scale_bilinear(src: &[u8], sw: i32, sh: i32, dw: i32, dh: i32) -> Vec<u8> {
    let mut out = vec![0u8; (dw * dh * 4) as usize];
    let fx = (sw as f32 - 1.0) / (dw as f32 - 1.0).max(1.0);
    let fy = (sh as f32 - 1.0) / (dh as f32 - 1.0).max(1.0);
    for y in 0..dh {
        let sy = y as f32 * fy;
        let y0 = sy.floor() as i32;
        let y1 = (y0 + 1).min(sh - 1);
        let wy = sy - y0 as f32;
        for x in 0..dw {
            let sx = x as f32 * fx;
            let x0 = sx.floor() as i32;
            let x1 = (x0 + 1).min(sw - 1);
            let wx = sx - x0 as f32;
            let mut px = [0u8; 4];
            for c in 0..4usize {
                let p00 = src[((y0 * sw + x0) * 4) as usize + c] as f32;
                let p10 = src[((y0 * sw + x1) * 4) as usize + c] as f32;
                let p01 = src[((y1 * sw + x0) * 4) as usize + c] as f32;
                let p11 = src[((y1 * sw + x1) * 4) as usize + c] as f32;
                let top = p00 * (1.0 - wx) + p10 * wx;
                let bot = p01 * (1.0 - wx) + p11 * wx;
                px[c] = (top * (1.0 - wy) + bot * wy).round().clamp(0.0, 255.0) as u8;
            }
            let di = ((y * dw + x) * 4) as usize;
            out[di..di + 4].copy_from_slice(&px);
        }
    }
    out
}

pub fn run() -> Result<()> {
    let mut log = Log::new("s5_uia");

    let tb = unsafe { FindWindowW(pcw(&w("Shell_TrayWnd")), PCWSTR::null())? };
    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) };
    let (tx, ty) = (abd.rc.left, abd.rc.top);
    let (tw, th) = (abd.rc.right - abd.rc.left, abd.rc.bottom - abd.rc.top);
    log.kv("taskbar rect", format!("({tx},{ty}) {tw}x{th}"));

    let uia: IUIAutomation = unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER)? };
    log.kv("CoCreateInstance(CUIAutomation)", "ok");

    let cache = unsafe { uia.CreateCacheRequest()? };
    unsafe {
        cache.AddProperty(UIA_BoundingRectanglePropertyId)?;
        cache.AddProperty(UIA_NamePropertyId)?;
        cache.AddProperty(UIA_AutomationIdPropertyId)?;
        cache.AddProperty(UIA_ControlTypePropertyId)?;
    }
    let cond = unsafe {
        uia.CreatePropertyCondition(
            UIA_ControlTypePropertyId,
            &VARIANT::from(UIA_ButtonControlTypeId.0),
        )?
    };

    // 预热一次，避免把首次 COM 激活成本算进平均值
    let _ = unsafe { uia.ElementFromHandle(tb).and_then(|r| r.FindAllBuildCache(TreeScope_Descendants, &cond, &cache)) };

    let mut samples = vec![];
    let mut last_count = 0i32;
    for _ in 0..10 {
        let t = Instant::now();
        let arr = unsafe {
            uia.ElementFromHandle(tb)?
                .FindAllBuildCache(TreeScope_Descendants, &cond, &cache)?
        };
        last_count = unsafe { arr.Length()? };
        samples.push(t.elapsed().as_secs_f64() * 1000.0);
    }
    let min = samples.iter().cloned().fold(f64::MAX, f64::min);
    let max = samples.iter().cloned().fold(0.0, f64::max);
    let avg = samples.iter().sum::<f64>() / samples.len() as f64;
    log.kv("UIA buttons found", last_count);
    log.kv(
        "ElementFromHandle+FindAllBuildCache (ms)",
        format!("min={min:.2} avg={avg:.2} max={max:.2}"),
    );

    // 列出按钮
    let arr = unsafe {
        uia.ElementFromHandle(tb)?
            .FindAllBuildCache(TreeScope_Descendants, &cond, &cache)?
    };
    let n = unsafe { arr.Length()? };
    let t_props = Instant::now();
    let mut buttons = vec![];
    for i in 0..n {
        let el = unsafe { arr.GetElement(i)? };
        let name = unsafe { el.CurrentName() }.map(|b| b.to_string()).unwrap_or_default();
        let aid = unsafe { el.CurrentAutomationId() }.map(|b| b.to_string()).unwrap_or_default();
        let r = unsafe { el.CurrentBoundingRectangle() }?;
        buttons.push((name, aid, r));
    }
    let props_ms = t_props.elapsed().as_secs_f64() * 1000.0;
    log.kv(
        &format!("fetch properties of {n} elements (ms)"),
        format!("{props_ms:.2} ({:.3} ms/elem)", props_ms / n.max(1) as f64),
    );
    for (i, (name, aid, r)) in buttons.iter().enumerate() {
        log.kv(
            &format!("button[{i}]"),
            format!(
                "name={name:?} id={aid:?} rect=({},{}) {}x{}",
                r.left,
                r.top,
                r.right - r.left,
                r.bottom - r.top
            ),
        );
    }

    // 截图任务栏并做一次切片+放大
    let shot = capture(tx, ty, tw, th)?;
    write_bmp("s5_taskbar.bmp", tw as u32, th as u32, &shot);

    // 选中一个宽度合理、位置靠中的按钮作为放大样例
    let pick = buttons
        .iter()
        .filter(|(_, _, r)| (r.right - r.left) >= 20 && (r.right - r.left) <= 64)
        .nth(buttons.len() / 4)
        .or_else(|| buttons.first());
    if let Some((name, _, r)) = pick {
        let bw = r.right - r.left;
        let bh = r.bottom - r.top;
        log.kv(
            "scaled sample",
            format!("name={name:?} {bw}x{bh} at ({},{})", r.left, r.top),
        );
        let sliced = crop(&shot, tw, r.left - tx, r.top - ty, bw, bh);
        write_bmp("s5_icon_slice.bmp", bw as u32, bh as u32, &sliced);
        let (dw, dh) = ((bw as f32 * 1.6) as i32, (bh as f32 * 1.6) as i32);
        let scaled = scale_bilinear(&sliced, bw, bh, dw, dh);
        write_bmp("s5_icon_scaled.bmp", dw as u32, dh as u32, &scaled);
        log.kv("scaled size", format!("{dw}x{dh} (1.6x)"));
    }

    log.kv(
        "VERDICT: UIA enumeration usable",
        last_count > 0 && avg < 50.0,
    );
    log.finish();
    Ok(())
}
