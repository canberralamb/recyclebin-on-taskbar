use std::time::Duration;

use windows::core::{BOOL, PCWSTR, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::HiDpi::GetDpiForWindow;
use windows::Win32::UI::Shell::{
    SHAppBarMessage, ABM_GETSTATE, ABM_GETTASKBARPOS, APPBARDATA,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::common::*;

struct Overlay {
    hwnd: HWND,
    mem_dc: HDC,
    dib: HBITMAP,
    old: HGDIOBJ,
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, wp, lp)
}

unsafe extern "system" fn enum_cb(hwnd: HWND, lparam: LPARAM) -> BOOL {
    let out = &mut *(lparam.0 as *mut Vec<isize>);
    let mut buf = [0u16; 256];
    let n = GetClassNameW(hwnd, &mut buf);
    if n > 0 {
        let cls = String::from_utf16_lossy(&buf[..n as usize]);
        if cls == "Shell_SecondaryTrayWnd" {
            out.push(hwnd.0 as isize);
        }
    }
    BOOL(1)
}

fn fill(bgra: &mut [u8], color: [u8; 4], w: i32, h: i32) {
    for y in 0..h {
        for x in 0..w {
            let i = ((y * w + x) * 4) as usize;
            // 1px 半透明边框，用来验证 alpha 通道确实生效
            let border = x == 0 || y == 0 || x == w - 1 || y == h - 1;
            let a = if border { 128 } else { color[3] };
            // UpdateLayeredWindow 要求预乘
            bgra[i] = (color[0] as u32 * a as u32 / 255) as u8;
            bgra[i + 1] = (color[1] as u32 * a as u32 / 255) as u8;
            bgra[i + 2] = (color[2] as u32 * a as u32 / 255) as u8;
            bgra[i + 3] = a;
        }
    }
}

fn create_overlay(x: i32, y: i32, cw: i32, ch: i32, color: [u8; 4]) -> Result<Overlay> {
    let hinst = unsafe { GetModuleHandleW(PCWSTR::null())? };
    let cls = w("BtSpikeOverlay");
    let wc = WNDCLASSW {
        lpfnWndProc: Some(wndproc),
        hInstance: HINSTANCE(hinst.0),
        lpszClassName: pcw(&cls),
        ..Default::default()
    };
    unsafe {
        RegisterClassW(&wc);
    }

    let hwnd = unsafe {
        CreateWindowExW(
            WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
            pcw(&cls),
            pcw(&cls),
            WS_POPUP,
            x,
            y,
            cw,
            ch,
            None,
            None,
            Some(HINSTANCE(hinst.0)),
            None,
        )?
    };

    let screen = unsafe { GetDC(None) };
    let mem_dc = unsafe { CreateCompatibleDC(Some(screen)) };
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
    let dib = unsafe { CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0)? };
    let old = unsafe { SelectObject(mem_dc, HGDIOBJ(dib.0)) };

    let buf = unsafe { std::slice::from_raw_parts_mut(bits as *mut u8, (cw * ch * 4) as usize) };
    fill(buf, color, cw, ch);

    let pt_dst = POINT { x, y };
    let size = SIZE { cx: cw, cy: ch };
    let pt_src = POINT { x: 0, y: 0 };
    let blend = BLENDFUNCTION {
        BlendOp: AC_SRC_OVER as u8,
        BlendFlags: 0,
        SourceConstantAlpha: 255,
        AlphaFormat: AC_SRC_ALPHA as u8,
    };
    unsafe {
        UpdateLayeredWindow(
            hwnd,
            Some(screen),
            Some(&pt_dst),
            Some(&size),
            Some(mem_dc),
            Some(&pt_src),
            COLORREF(0),
            Some(&blend),
            ULW_ALPHA,
        )?;
        let _ = ReleaseDC(None, screen);
    }

    Ok(Overlay { hwnd, mem_dc, dib, old })
}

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
        let out =
            std::slice::from_raw_parts(bits as *const u8, (cw * ch * 4) as usize).to_vec();
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(None, screen);
        Ok(out)
    }
}

pub fn run() -> Result<()> {
    let mut log = Log::new("s1_overlay");

    let tb = unsafe { FindWindowW(pcw(&w("Shell_TrayWnd")), PCWSTR::null())? };
    log.kv("FindWindowW(Shell_TrayWnd)", format!("ok {:?}", tb.0));

    let mut cls_buf = [0u16; 256];
    let n = unsafe { GetClassNameW(tb, &mut cls_buf) };
    log.kv("class", String::from_utf16_lossy(&cls_buf[..n as usize]));

    let mut tb_rect = RECT::default();
    unsafe { GetWindowRect(tb, &mut tb_rect)? };
    log.kv(
        "GetWindowRect",
        format!(
            "({}, {}) {}x{}",
            tb_rect.left,
            tb_rect.top,
            tb_rect.right - tb_rect.left,
            tb_rect.bottom - tb_rect.top
        ),
    );
    log.kv("IsWindowVisible", unsafe { IsWindowVisible(tb).as_bool() });

    let mut abd = APPBARDATA {
        cbSize: std::mem::size_of::<APPBARDATA>() as u32,
        ..Default::default()
    };
    let got_pos = unsafe { SHAppBarMessage(ABM_GETTASKBARPOS, &mut abd) } != 0;
    log.kv(
        "SHAppBarMessage(ABM_GETTASKBARPOS)",
        format!(
            "ok={} rect=({}, {}) {}x{} edge={}",
            got_pos,
            abd.rc.left,
            abd.rc.top,
            abd.rc.right - abd.rc.left,
            abd.rc.bottom - abd.rc.top,
            abd.uEdge
        ),
    );
    let state = unsafe { SHAppBarMessage(ABM_GETSTATE, &mut abd) };
    log.kv(
        "ABM_GETSTATE",
        format!("{state} (1=autohide, 2=alwaystontop)"),
    );

    let dpi = unsafe { GetDpiForWindow(tb) };
    log.kv("GetDpiForWindow(taskbar)", format!("{dpi}  (scale {}%)", dpi * 100 / 96));

    let mut secs: Vec<isize> = Vec::new();
    unsafe {
        let _ = EnumWindows(Some(enum_cb), LPARAM(&mut secs as *mut _ as isize));
    }
    log.kv("Shell_SecondaryTrayWnd count", secs.len());

    let created_msg = unsafe { RegisterWindowMessageW(pcw(&w("TaskbarCreated"))) };
    log.kv(
        "RegisterWindowMessageW(TaskbarCreated)",
        format!("{created_msg} (>0 表示可监听 explorer 重启)"),
    );

    log.kv("TaskbarAl (1=center,0=left)", format!("{:?}", reg_u32(ADVANCED_KEY, "TaskbarAl")));
    log.kv("TaskbarSi (0=small,1=med,2=large)", format!("{:?}", reg_u32(ADVANCED_KEY, "TaskbarSi")));
    log.kv("SystemUsesLightTheme", format!("{:?}", reg_u32(PERSONALIZE_KEY, "SystemUsesLightTheme")));
    log.kv(
        "AccentColor(ABGR)",
        format!(
            "{:?}",
            reg_u32(DWM_KEY, "AccentColor").map(|v| format!("#{:08X}", v))
        ),
    );

    // ---- 叠加层 ----
    let dpi_scale = dpi as f32 / 96.0;
    let icon_px = (32.0 * dpi_scale).round() as i32;
    let margin = (4.0 * dpi_scale).round() as i32;
    let x = abd.rc.left + margin;
    let y = abd.rc.top + ((abd.rc.bottom - abd.rc.top) - icon_px) / 2;
    log.kv("overlay target rect", format!("({x}, {y}) {icon_px}x{icon_px}"));

    let ov = create_overlay(x, y, icon_px, icon_px, [0, 200, 0, 255])?;
    unsafe {
        let _ = ShowWindow(ov.hwnd, SW_SHOWNOACTIVATE);
    }
    std::thread::sleep(Duration::from_millis(250));

    let mut wr = RECT::default();
    unsafe { GetWindowRect(ov.hwnd, &mut wr)? };
    log.kv(
        "overlay GetWindowRect",
        format!(
            "({}, {}) {}x{}",
            wr.left,
            wr.top,
            wr.right - wr.left,
            wr.bottom - wr.top
        ),
    );
    let ex = unsafe { GetWindowLongPtrW(ov.hwnd, GWL_EXSTYLE) };
    log.kv(
        "overlay WS_EX_LAYERED present",
        (ex as u32 & WS_EX_LAYERED.0) != 0,
    );
    let fg = unsafe { GetForegroundWindow() };
    log.kv(
        "foreground unchanged by overlay",
        format!("fg={:?} our hwnd={:?}", fg.0, ov.hwnd.0),
    );

    let shot = capture(x, y, icon_px, icon_px)?;
    let st = stats_bgra(&shot);
    log.kv(
        "screen capture of overlay region",
        format!(
            "mean_rgb=({},{},{}) opaque={}  (期望接近 (0,200,0))",
            st.mean[0], st.mean[1], st.mean[2], st.opaque
        ),
    );
    write_bmp("s1_overlay_capture.bmp", icon_px as u32, icon_px as u32, &shot);

    unsafe {
        let _ = DestroyWindow(ov.hwnd);
        SelectObject(ov.mem_dc, ov.old);
        let _ = DeleteObject(HGDIOBJ(ov.dib.0));
        let _ = DeleteDC(ov.mem_dc);
    }
    std::thread::sleep(Duration::from_millis(100));
    let after = capture(x, y, icon_px, icon_px)?;
    let st2 = stats_bgra(&after);
    log.kv(
        "after destroy (应恢复任务栏原样)",
        format!("mean_rgb=({},{},{})", st2.mean[0], st2.mean[1], st2.mean[2]),
    );

    log.finish();
    Ok(())
}
