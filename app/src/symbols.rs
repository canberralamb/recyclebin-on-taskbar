//! Phase 3b 的符号解析：把 `Taskbar.View.dll` 的版本对到目标函数 RVA。
//!
//! 顺序是「内置偏移表 → 本地缓存 → 从 Microsoft 符号服务器下 PDB 再解析」（用户选的 hybrid）。
//! 之所以能自己解析：本机没有 `symsrv.dll`，dbghelp 下不了符号；而公开 PDB 里的
//! public symbol 表用纯 Rust 的 `pdb` crate 就能读，符号名虽然是 mangled 的但可以直接匹配。

use std::path::{Path, PathBuf};

pub const TASKBAR_VIEW_PATH: &str =
    r"C:\Windows\SystemApps\MicrosoftWindows.Client.Core_cw5n1h2txyewy\Taskbar.View.dll";

/// 目标函数在 `Taskbar.View.dll` 里的偏移
#[derive(Clone, Copy, Debug)]
pub struct TargetRvas {
    pub frame: u32,
    pub icon_ts: u32,
    pub icon_d: u32,
}

/// PDB 里的 mangled 名字片段（用片段而不是全名，避免命名微调就失效）
const SYM_FRAME: &str =
    "GetFrameSize@TaskbarConfiguration@implementation@Taskbar@winrt@@SANW4TaskbarSize";
const SYM_ICON_TS: &str =
    "GetIconHeightInViewPixels@TaskbarConfiguration@implementation@Taskbar@winrt@@SANW4TaskbarSize";
const SYM_ICON_D: &str =
    "GetIconHeightInViewPixels@TaskbarConfiguration@implementation@Taskbar@winrt@@SANN@Z";

pub fn taskbar_view_path() -> PathBuf {
    PathBuf::from(TASKBAR_VIEW_PATH)
}

/// 读 `Taskbar.View.dll` 的版本号（如 `2124.16705.20.0`）
pub fn taskbar_view_version() -> Option<String> {
    use windows::core::PCWSTR;
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    let path = crate::util::w(TASKBAR_VIEW_PATH);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(path.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(path.as_ptr()), None, size, buf.as_mut_ptr() as *mut _).ok()?;
        let mut info: *mut core::ffi::c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(
            buf.as_ptr() as *const _,
            PCWSTR(crate::util::w("\\").as_ptr()),
            &mut info,
            &mut len,
        )
        .as_bool()
        {
            return None;
        }
        let ffi = info as *const u32;
        let ms = *ffi.add(2);
        let ls = *ffi.add(3);
        Some(format!(
            "{}.{}.{}.{}",
            ms >> 16,
            ms & 0xFFFF,
            ls >> 16,
            ls & 0xFFFF
        ))
    }
}

/// 从 PE 的调试目录里取 PDB 文件名与符号服务器用的 key（GUID+Age）
pub fn pdb_signature(dll: &Path) -> Option<(String, String)> {
    let b = std::fs::read(dll).ok()?;
    let e_lfanew = u32::from_le_bytes(b.get(0x3C..0x40)?.try_into().ok()?) as usize;
    let magic = u16::from_le_bytes(b.get(e_lfanew + 24..e_lfanew + 26)?.try_into().ok()?);
    let pe32plus = magic == 0x20b;
    let opt = e_lfanew + 24;
    let dd = if pe32plus { opt + 112 } else { opt + 96 };
    let dbg_rva = u32::from_le_bytes(b.get(dd + 6 * 8..dd + 6 * 8 + 4)?.try_into().ok()?) as usize;
    if dbg_rva == 0 {
        return None;
    }
    let n_sec = u16::from_le_bytes(b.get(e_lfanew + 6..e_lfanew + 8)?.try_into().ok()?) as usize;
    let opt_size = u16::from_le_bytes(b.get(e_lfanew + 20..e_lfanew + 22)?.try_into().ok()?) as usize;
    let sec_off = opt + opt_size;
    let rva_to_off = |rva: usize| -> Option<usize> {
        for i in 0..n_sec {
            let s = sec_off + i * 40;
            let va = u32::from_le_bytes(b.get(s + 12..s + 16)?.try_into().ok()?) as usize;
            let vs = u32::from_le_bytes(b.get(s + 8..s + 12)?.try_into().ok()?) as usize;
            let pr = u32::from_le_bytes(b.get(s + 20..s + 24)?.try_into().ok()?) as usize;
            if rva >= va && rva < va + vs {
                return Some(rva - va + pr);
            }
        }
        None
    };
    let dir = rva_to_off(dbg_rva)?;
    let size = u32::from_le_bytes(b.get(dir + 4..dir + 8)?.try_into().ok()?) as usize;
    for i in 0..(size / 28) {
        let d = dir + i * 28;
        let ty = u32::from_le_bytes(b.get(d + 12..d + 16)?.try_into().ok()?);
        let raw = u32::from_le_bytes(b.get(d + 24..d + 28)?.try_into().ok()?) as usize;
        if ty != 2 || raw == 0 {
            continue;
        }
        if b.get(raw..raw + 4)? != b"RSDS" {
            continue;
        }
        let guid = format!(
            "{:08X}{:04X}{:04X}",
            u32::from_le_bytes(b.get(raw + 4..raw + 8)?.try_into().ok()?),
            u16::from_le_bytes(b.get(raw + 8..raw + 10)?.try_into().ok()?),
            u16::from_le_bytes(b.get(raw + 10..raw + 12)?.try_into().ok()?),
        );
        let mut key = guid;
        for k in 12..20 {
            key.push_str(&format!("{:02X}", b.get(raw + k)?));
        }
        let age = u32::from_le_bytes(b.get(raw + 20..raw + 24)?.try_into().ok()?);
        key.push_str(&format!("{age:X}"));
        let name_bytes = &b[raw + 24..];
        let end = name_bytes.iter().position(|&c| c == 0)?;
        let full = String::from_utf8_lossy(&name_bytes[..end]).to_string();
        let name = full.rsplit('\\').next().unwrap_or(&full).to_string();
        return Some((name, key));
    }
    None
}

pub fn symbol_cache_dir() -> PathBuf {
    let dir = crate::util::data_dir().join("symbols");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

/// 用 WinHTTP 把 PDB 下到本地（一次几十 MB，按版本缓存）
fn download(url_host: &str, url_path: &str, dest: &Path) -> Result<u64, String> {
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{CloseHandle, GetLastError};
    use windows::Win32::Networking::WinHttp::*;
    use windows::Win32::Storage::FileSystem::*;
    use windows::Win32::Storage::FileSystem::WriteFile;

    let agent = crate::util::w("better-taskbar/0.1 (symbol resolver)");
    let host = crate::util::w(url_host);
    let verb = crate::util::w("GET");
    let obj = crate::util::w(url_path);
    let tmp_path = crate::util::w(&dest.with_extension("part").to_string_lossy());

    unsafe {
        let last_err = |what: &str| -> String { format!("{what}（Win32 错误 {}）", GetLastError().0) };
        let session = WinHttpOpen(
            PCWSTR(agent.as_ptr()),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            PCWSTR::null(),
            PCWSTR::null(),
            0,
        );
        if session.is_null() {
            return Err(last_err("WinHttpOpen 失败"));
        }
        let conn = WinHttpConnect(session, PCWSTR(host.as_ptr()), 443, 0);
        if conn.is_null() {
            let _ = WinHttpCloseHandle(session);
            return Err(last_err("WinHttpConnect 失败（没联网？）"));
        }
        let req = WinHttpOpenRequest(
            conn,
            PCWSTR(verb.as_ptr()),
            PCWSTR(obj.as_ptr()),
            PCWSTR::null(),
            PCWSTR::null(),
            std::ptr::null(),
            WINHTTP_FLAG_SECURE,
        );
        if req.is_null() {
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
            return Err(last_err("WinHttpOpenRequest 失败"));
        }

        let cleanup = |req, conn, session| {
            let _ = WinHttpCloseHandle(req);
            let _ = WinHttpCloseHandle(conn);
            let _ = WinHttpCloseHandle(session);
        };

        if let Err(e) = WinHttpSendRequest(req, None, None, 0, 0, 0) {
            cleanup(req, conn, session);
            return Err(format!("WinHttpSendRequest 失败: {e}"));
        }
        if let Err(e) = WinHttpReceiveResponse(req, std::ptr::null_mut()) {
            cleanup(req, conn, session);
            return Err(format!("WinHttpReceiveResponse 失败: {e}"));
        }
        let mut status = 0u32;
        let mut len = std::mem::size_of::<u32>() as u32;
        let _ = WinHttpQueryHeaders(
            req,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            PCWSTR::null(),
            Some(&mut status as *mut u32 as *mut core::ffi::c_void),
            &mut len,
            std::ptr::null_mut(),
        );
        if status != 200 {
            cleanup(req, conn, session);
            return Err(format!("符号服务器返回 HTTP {status}"));
        }

        let file = match CreateFileW(
            PCWSTR(tmp_path.as_ptr()),
            FILE_GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            None,
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        ) {
            Ok(h) => h,
            Err(e) => {
                cleanup(req, conn, session);
                return Err(format!("创建临时文件失败: {e}"));
            }
        };

        let mut total = 0u64;
        let mut buf = vec![0u8; 256 * 1024];
        loop {
            let mut read = 0u32;
            if WinHttpReadData(
                req,
                buf.as_mut_ptr() as *mut core::ffi::c_void,
                buf.len() as u32,
                &mut read,
            )
            .is_err()
            {
                let _ = CloseHandle(file);
                let _ = std::fs::remove_file(dest.with_extension("part"));
                cleanup(req, conn, session);
                return Err("下载中断".into());
            }
            if read == 0 {
                break;
            }
            let mut written = 0u32;
            if let Err(e) = WriteFile(file, Some(&buf[..read as usize]), Some(&mut written), None) {
                let _ = CloseHandle(file);
                cleanup(req, conn, session);
                return Err(format!("写文件失败: {e}"));
            }
            total += read as u64;
        }
        let _ = CloseHandle(file);
        cleanup(req, conn, session);
        std::fs::rename(dest.with_extension("part"), dest).map_err(|e| format!("落盘失败: {e}"))?;
        Ok(total)
    }
}
/// 下载并解析本机 `Taskbar.View.dll` 对应的 PDB，返回三个 RVA
pub fn fetch_from_symbol_server(progress: impl Fn(&str)) -> Result<TargetRvas, String> {
    let (pdb_name, key) = pdb_signature(&taskbar_view_path())
        .ok_or("取不到 Taskbar.View.dll 的 PDB 签名（不是标准 PE？）")?;
    let dest = symbol_cache_dir().join(format!("{pdb_name}_{key}.pdb"));
    if !dest.is_file() {
        let path = format!("/download/symbols/{pdb_name}/{key}/{pdb_name}");
        progress(&format!(
            "正在从 Microsoft 符号服务器下载 {pdb_name}（几十 MB，只需一次）…"
        ));
        let bytes = download("msdl.microsoft.com", &path, &dest)?;
        crate::logi!("已下载符号 {pdb_name} {:.1} MB", bytes as f64 / 1048576.0);
    }
    progress("正在解析符号…");
    let rvas = parse_pdb(&dest)?;
    crate::logi!(
        "符号解析完成: frame={:#x} icon_ts={:#x} icon_d={:#x}",
        rvas.frame,
        rvas.icon_ts,
        rvas.icon_d
    );
    Ok(rvas)
}

fn parse_pdb(path: &Path) -> Result<TargetRvas, String> {
    use pdb::FallibleIterator;

    let file = std::fs::File::open(path).map_err(|e| format!("打开 PDB 失败: {e}"))?;
    let mut pdb = pdb::PDB::open(file).map_err(|e| format!("解析 PDB 头失败: {e}"))?;
    let address_map = pdb.address_map().map_err(|e| format!("读地址表失败: {e}"))?;
    let table = pdb.global_symbols().map_err(|e| format!("读符号表失败: {e}"))?;
    let mut iter = table.iter();
    let (mut frame, mut icon_ts, mut icon_d) = (None, None, None);
    while let Some(sym) = iter.next().map_err(|e| format!("遍历符号失败: {e}"))? {
        let Ok(pdb::SymbolData::Public(p)) = sym.parse() else {
            continue;
        };
        let name = p.name.to_string();
        let slot = if name.contains(SYM_FRAME) {
            &mut frame
        } else if name.contains(SYM_ICON_TS) {
            &mut icon_ts
        } else if name.contains(SYM_ICON_D) {
            &mut icon_d
        } else {
            continue;
        };
        if let Some(rva) = p.offset.to_rva(&address_map) {
            *slot = Some(rva.0);
        }
    }
    match (frame, icon_ts, icon_d) {
        (Some(frame), Some(icon_ts), Some(icon_d)) => Ok(TargetRvas {
            frame,
            icon_ts,
            icon_d,
        }),
        _ => Err(format!(
            "PDB 里没找齐目标符号（frame={}, icon_ts={}, icon_d={}）",
            frame.is_some(),
            icon_ts.is_some(),
            icon_d.is_some()
        )),
    }
}
