use windows::core::{Interface, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::common::*;

fn hbitmap_to_bgra(hbmp: HBITMAP, cw: i32, ch: i32) -> Result<Vec<u8>> {
    unsafe {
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
        let mut buf = vec![0u8; (cw * ch * 4) as usize];
        let got = GetDIBits(
            HDC::default(),
            hbmp,
            0,
            ch as u32,
            Some(buf.as_mut_ptr() as *mut _),
            &bmi as *const _ as *mut _,
            DIB_RGB_COLORS,
        );
        if got == 0 {
            return Err(windows::core::Error::from_thread());
        }
        Ok(buf)
    }
}

fn icon_to_bgra(hicon: HICON, size: i32) -> Result<Vec<u8>> {
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: size,
                biHeight: -size,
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
        std::ptr::write_bytes(bits as *mut u8, 0, (size * size * 4) as usize);
        let _ = DrawIconEx(mem, 0, 0, hicon, size, size, 0, None, DI_NORMAL);
        let out = std::slice::from_raw_parts(bits as *const u8, (size * size * 4) as usize).to_vec();
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(None, screen);
        Ok(out)
    }
}

fn parse_icon_location(loc: &str) -> Option<(String, i32)> {
    let s = expand_env(loc);
    let (path, idx) = match s.rfind(',') {
        Some(i) => (&s[..i], s[i + 1..].trim().parse::<i32>().unwrap_or(0)),
        None => (s.as_str(), 0),
    };
    Some((path.trim().trim_matches('"').to_string(), idx))
}

fn load_icon_from_location(loc: &str, size: i32) -> Result<Vec<u8>> {
    let (path, idx) = parse_icon_location(loc)
        .ok_or_else(|| windows::core::Error::from(windows::Win32::Foundation::E_FAIL))?;
    let pathw = w(&path);
    unsafe {
        let mut hicon = HICON::default();
        SHDefExtractIconW(
            pcw(&pathw),
            idx,
            0,
            Some(&mut hicon),
            None,
            (size as u32) | ((size as u32) << 16),
        )
        .ok()?;
        let px = icon_to_bgra(hicon, size)?;
        let _ = DestroyIcon(hicon);
        Ok(px)
    }
}

fn query_bin() -> Result<(i64, i64)> {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    unsafe {
        SHQueryRecycleBinW(PCWSTR::null(), &mut info)?;
    }
    Ok((info.i64NumItems, info.i64Size))
}

pub fn run() -> Result<()> {
    let mut log = Log::new("s2_recycle");

    let (items, size) = query_bin()?;
    log.kv("SHQueryRecycleBinW(all drives)", format!("items={items} size={size} bytes"));
    log.kv("recycler state", if items == 0 { "EMPTY" } else { "NOT EMPTY" });

    // ---- 路径 A：Shell 图标接口 ----
    let sz = 64i32;
    let shell_res: Result<Vec<u8>> = (|| {
        let item = unsafe {
            SHGetKnownFolderItem::<IShellItem>(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?
        };
        let fac: IShellItemImageFactory = item.cast()?;
        let hbmp = unsafe {
            fac.GetImage(
                SIZE { cx: sz, cy: sz },
                SIIGBF_ICONONLY | SIIGBF_BIGGERSIZEOK,
            )?
        };
        let px = hbitmap_to_bgra(hbmp, sz, sz);
        unsafe {
            let _ = DeleteObject(HGDIOBJ(hbmp.0));
        }
        px
    })();

    match &shell_res {
        Ok(px) => {
            let st = stats_bgra(px);
            log.kv(
                "A) IShellItemImageFactory::GetImage(shell:RecycleBinFolder)",
                format!(
                    "OK {sz}x{sz} opaque={} mean_rgb=({},{},{}) checksum={:x}",
                    st.opaque, st.mean[0], st.mean[1], st.mean[2], st.sum
                ),
            );
            write_bmp("s2_icon_shell.bmp", sz as u32, sz as u32, px);
        }
        Err(e) => log.kv("A) IShellItemImageFactory::GetImage", format!("FAILED {e:?}")),
    }

    // ---- 路径 B：注册表 DefaultIcon 的 Empty / Full ----
    let def = reg_string(RECYCLE_CLSID, "");
    let empty_loc = reg_string(RECYCLE_CLSID, "Empty");
    let full_loc = reg_string(RECYCLE_CLSID, "Full");
    log.kv("B) DefaultIcon (Default)", format!("{def:?}"));
    log.kv("B) DefaultIcon Empty", format!("{empty_loc:?}"));
    log.kv("B) DefaultIcon Full", format!("{full_loc:?}"));

    let mut sums = std::collections::HashMap::new();
    for (tag, loc) in [("empty", &empty_loc), ("full", &full_loc), ("default", &def)] {
        let Some(loc) = loc else { continue };
        match load_icon_from_location(loc, sz) {
            Ok(px) => {
                let st = stats_bgra(&px);
                log.kv(
                    &format!("B) extract {tag}"),
                    format!(
                        "OK opaque={} mean_rgb=({},{},{}) checksum={:x}",
                        st.opaque, st.mean[0], st.mean[1], st.mean[2], st.sum
                    ),
                );
                sums.insert(tag, st.sum);
                write_bmp(&format!("s2_icon_{tag}.bmp"), sz as u32, sz as u32, &px);
            }
            Err(e) => log.kv(&format!("B) extract {tag}"), format!("FAILED {e:?}")),
        }
    }
    if let (Some(a), Some(b)) = (sums.get("empty"), sums.get("full")) {
        log.kv("empty vs full differ", a != b);
    }
    if let (Some(a), Some(b)) = (sums.get("empty"), sums.get("default")) {
        log.kv("empty == default", a == b);
    }
    if let (Some(a), Some(b)) = (sums.get("full"), sums.get("default")) {
        log.kv("full == default", a == b);
    }
    if let (Ok(px), Some(full_sum)) = (&shell_res, sums.get("full")) {
        let st = stats_bgra(px);
        log.kv("shell icon == full", st.sum == *full_sum);
    }
    if let (Ok(px), Some(empty_sum)) = (&shell_res, sums.get("empty")) {
        let st = stats_bgra(px);
        log.kv("shell icon == empty", st.sum == *empty_sum);
    }

    // ---- SHChangeNotifyRegister ----
    let hwnd = unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            pcw(&w("STATIC")),
            PCWSTR::null(),
            WINDOW_STYLE(0),
            0,
            0,
            0,
            0,
            Some(HWND_MESSAGE),
            None,
            None,
            None,
        )?
    };
    let entry = SHChangeNotifyEntry {
        pidl: std::ptr::null_mut(),
        fRecursive: BOOL(1),
    };
    let reg = unsafe {
        SHChangeNotifyRegister(
            hwnd,
            SHCNRF_ShellLevel,
            (SHCNE_UPDATEDIR.0 | SHCNE_UPDATEITEM.0) as i32,
            0x8000 + 1,
            1,
            &entry,
        )
    };
    log.kv(
        "SHChangeNotifyRegister",
        format!("{reg} (>0 表示可监听回收站变化)"),
    );
    unsafe {
        if reg != 0 {
            let _ = SHChangeNotifyDeregister(reg);
        }
        let _ = DestroyWindow(hwnd);
    }

    log.finish();
    Ok(())
}
