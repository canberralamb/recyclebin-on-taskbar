//! 内置自检：用真实的 CF_HDROP 数据对象驱动生产删除链路（Phase 1 验收用）

use windows::core::BOOL;
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{OleGetClipboard, CF_HDROP};
use windows::Win32::UI::Shell::DROPFILES;

use crate::shell::{drop_target, recycle_state};
use crate::util::{pcw, w};

const MARKER: &[u8] = b"better-taskbar selftest payload";

/// 供外部脚本构造同内容测试文件
pub fn test_marker() -> &'static [u8] {
    MARKER
}

fn set_hdrop_clipboard(path: &str) -> bool {
    let mut payload: Vec<u16> = path.encode_utf16().collect();
    payload.push(0);
    payload.push(0);
    let header = std::mem::size_of::<DROPFILES>();
    let total = header + payload.len() * 2;

    unsafe {
        let Ok(h) = GlobalAlloc(GMEM_MOVEABLE, total) else {
            return false;
        };
        let ptr = GlobalLock(h);
        if ptr.is_null() {
            return false;
        }
        let df = DROPFILES {
            pFiles: header as u32,
            pt: POINT { x: 0, y: 0 },
            fNC: BOOL(0),
            fWide: BOOL(1),
        };
        std::ptr::write(ptr as *mut DROPFILES, df);
        std::ptr::copy_nonoverlapping(
            payload.as_ptr(),
            (ptr as *mut u8).add(header) as *mut u16,
            payload.len(),
        );
        let _ = GlobalUnlock(h);

        if OpenClipboard(None).is_err() {
            return false;
        }
        let _ = EmptyClipboard();
        let ok = SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(h.0))).is_ok();
        let _ = CloseClipboard();
        ok
    }
}

/// 按 $R/$I 配对清理本次自检放入回收站的那一项
fn purge_pairs() -> usize {
    let mut removed = 0usize;
    for letter in b'C'..=b'Z' {
        let root = format!("{}:\\$Recycle.Bin", letter as char);
        let Ok(sids) = std::fs::read_dir(&root) else {
            continue;
        };
        for sid in sids.flatten() {
            if !sid.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let Ok(files) = std::fs::read_dir(sid.path()) else {
                continue;
            };
            for f in files.flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                if !name.starts_with("$R") {
                    continue;
                }
                let Ok(meta) = f.metadata() else { continue };
                if meta.len() != MARKER.len() as u64 {
                    continue;
                }
                let Ok(content) = std::fs::read(f.path()) else {
                    continue;
                };
                if content != MARKER {
                    continue;
                }
                let ipath = f.path().with_file_name(format!("$I{}", &name[2..]));
                let _ = std::fs::remove_file(&ipath);
                if std::fs::remove_file(f.path()).is_ok() {
                    removed += 1;
                }
            }
        }
    }
    removed
}

pub fn run_menu_selftest() {
    use windows::Win32::UI::WindowsAndMessaging::*;

    crate::logi!("=== 自检：原生右键菜单 ===");
    let Ok(cm) = crate::shell::context_menu::context_menu() else {
        crate::loge!("IContextMenu 获取失败");
        return;
    };
    let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
        crate::loge!("CreatePopupMenu 失败");
        return;
    };
    let hr = unsafe { cm.QueryContextMenu(hmenu, 0, 1, 0x6FFF, 0) };
    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    crate::logi!("QueryContextMenu hr=0x{:08x} items={count}", hr.0);

    for i in 0..count {
        let id = unsafe { GetMenuItemID(hmenu, i) };
        if id == u32::MAX || id == 0 {
            crate::logi!("  [{i}] (separator)");
            continue;
        }
        let mut buf = [0u16; 256];
        let n = unsafe { GetMenuStringW(hmenu, id, Some(&mut buf[..]), MF_BYCOMMAND) };
        let text = if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        };
        crate::logi!("  [{i}] id={id} {text}");
    }
    unsafe {
        let _ = DestroyMenu(hmenu);
    }
    crate::logi!(
        "自检结论: {}",
        if hr.is_ok() && count > 0 { "PASS" } else { "FAIL" }
    );
}

/// 清理所有匹配自检标记的 $R/$I 配对（供外部测试收尾）
pub fn purge_test_items() -> usize {
    purge_pairs()
}

pub fn run_drop_selftest() {
    crate::logi!("=== 自检：拖放删除链路 ===");

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join("bt-selftest");
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(format!("bt-selftest-{stamp}.txt"));
    if std::fs::write(&file, MARKER).is_err() {
        crate::loge!("无法创建测试文件: {}", file.display());
        return;
    }
    let path = file.display().to_string();
    crate::logi!("测试文件: {path}");

    let before = recycle_state::item_count().unwrap_or(-1);
    crate::logi!("回收站条目（前）: {before}");

    if !set_hdrop_clipboard(&path) {
        crate::loge!("写入剪贴板 CF_HDROP 失败");
        return;
    }
    let data = unsafe { OleGetClipboard() };
    let Ok(data) = data else {
        crate::loge!("OleGetClipboard 失败");
        return;
    };

    let result = unsafe { drop_target::recycle_data_object(&data) };
    let gone = !file.exists();
    let after = recycle_state::item_count().unwrap_or(-1);

    let purged = purge_pairs();
    let final_count = recycle_state::item_count().unwrap_or(-1);

    match result {
        Ok(via) => crate::logi!("recycle_data_object 成功 via {via}"),
        Err(e) => crate::loge!("recycle_data_object 失败: {e:?}"),
    }
    crate::logi!("文件已消失: {gone}");
    crate::logi!("回收站条目（后）: {after} (delta {})", after - before);
    crate::logi!("清理测试条目: {purged}，最终条目: {final_count}");
    crate::logi!(
        "自检结论: {}",
        if gone
            && after == before + 1
            && purged == 1
            && final_count == before
        {
            "PASS"
        } else {
            "FAIL"
        }
    );

    // 收尾：释放剪贴板所有权，避免影响后续拖放
    unsafe {
        let _ = windows::Win32::System::Ole::OleSetClipboard(
            None::<&windows::Win32::System::Com::IDataObject>,
        );
        if OpenClipboard(None).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }

    let _ = pcw(&w(""));
    let _ = BOOL(0);
}
