//! 内置自检：用真实的 CF_HDROP 数据对象驱动生产删除链路（Phase 1 验收用）

use windows::core::BOOL;
use windows::Win32::Foundation::*;
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{OleGetClipboard, CF_HDROP};
use windows::Win32::UI::Shell::DROPFILES;

use windows::Win32::UI::WindowsAndMessaging::*;

use crate::shell::{cleanup, drop_target, recycle_state};
use crate::util::{pcw, w};

const MARKER: &[u8] = b"recyclebin-on-taskbar selftest payload";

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

// ---------- 托盘菜单结构自检 ----------
//
// 用途：改菜单代码后跑 `recyclebin-on-taskbar.exe --selftest-tray-menu`，
// 直接打印菜单树，避免"忘了加菜单项/加错分支"这类回归
// （历史上就出现过：用户看到的菜单里没有尺寸相关项）。

fn dump_menu(h: HMENU, depth: usize, out: &mut Vec<String>) {
    let pad = "  ".repeat(depth);
    let count = unsafe { GetMenuItemCount(Some(h)) };
    for i in 0..count.max(0) {
        let mut buf = [0u16; 256];
        let n = unsafe { GetMenuStringW(h, i as u32, Some(&mut buf[..]), MF_BYPOSITION) };
        let text = crate::util::from_wide(&buf[..n.max(0) as usize]);
        let state = unsafe { GetMenuState(h, i as u32, MF_BYPOSITION) };
        let flags = MENU_ITEM_FLAGS(state);
        let mut marks = String::new();
        if flags & MF_POPUP != MENU_ITEM_FLAGS(0) {
            marks.push_str("[子菜单]");
        }
        if flags & MF_CHECKED != MENU_ITEM_FLAGS(0) {
            marks.push_str("[已选]");
        }
        if flags & MF_GRAYED != MENU_ITEM_FLAGS(0) {
            marks.push_str("[置灰]");
        }
        if flags & MF_SEPARATOR != MENU_ITEM_FLAGS(0) {
            marks.push_str("[分隔线]");
        }
        if !text.is_empty() || !marks.is_empty() {
            out.push(format!("{pad}{text} {marks}"));
        }
        if flags & MF_POPUP != MENU_ITEM_FLAGS(0) {
            let sub = unsafe { GetSubMenu(h, i) };
            if !sub.is_invalid() {
                dump_menu(sub, depth + 1, out);
            }
        }
    }
}

pub fn run_tray_menu_selftest() -> bool {
    let cfg = crate::config::Config::load();
    let Some(menu) =
        crate::app::build_tray_menu(&cfg, crate::platform::startup::is_enabled())
    else {
        crate::loge!("FAIL: build_tray_menu 返回 None");
        return false;
    };
    let mut out = Vec::new();
    dump_menu(menu, 0, &mut out);
    unsafe {
        let _ = DestroyMenu(menu);
    }
    crate::logi!("=== 自检：托盘菜单结构 ===");
    for line in &out {
        crate::logi!("  {line}");
    }
    let all = out.join("\n");
    let checks = [
        ("显示回收站图标", "设置：显示图标"),
        ("显示回收站占用空间", "设置：显示占用空间"),
        ("开机自启", "设置：开机自启"),
        ("自动清理", "设置：自动清理"),
        ("保留 7 天", "自动清理选项"),
        ("保留 30 天", "自动清理选项"),
        ("保留 90 天", "自动清理选项"),
        ("任务栏对齐守护", "设置：对齐守护"),
        ("关闭", "对齐守护选项"),
        ("提示", "对齐守护选项"),
        ("自动修复", "对齐守护选项"),
        ("立即设置任务栏居中", "对齐守护动作"),
        ("打开回收站", "常用命令"),
        ("重启资源管理器", "维护"),
        ("打开日志文件夹", "维护"),
        ("导出诊断", "维护"),
        ("关于 recyclebin-on-taskbar", "关于"),
        ("退出", "退出"),
    ];
    // 设置窗口已移除：菜单里不应再出现独立的「设置…」入口
    let forbidden = ["设置…"];
    let mut ok = true;
    for (needle, what) in checks {
        let found = all.contains(needle);
        crate::logi!("  {} {what}（{needle}）", if found { "OK  " } else { "MISS" });
        ok &= found;
    }
    for needle in forbidden {
        let found = all.contains(needle);
        crate::logi!(
            "  {} 不保留独立设置窗口入口（{needle}）",
            if found { "DUP " } else { "OK  " }
        );
        ok &= !found;
    }

    // 自动清理启用时还应出现“立即清理一次…”与上次结果。
    let mut enabled_cfg = cfg.clone();
    enabled_cfg.cleanup_days = 7;
    enabled_cfg.last_cleanup_date = 20261222;
    enabled_cfg.last_cleanup_deleted = 2;
    enabled_cfg.last_cleanup_failed = 0;
    if let Some(menu) = crate::app::build_tray_menu(&enabled_cfg, false) {
        let mut enabled_out = Vec::new();
        dump_menu(menu, 0, &mut enabled_out);
        unsafe {
            let _ = DestroyMenu(menu);
        }
        let enabled_all = enabled_out.join("\n");
        for (needle, what) in [
            ("立即清理一次", "自动清理动作"),
            ("上次清理：2026-12-22", "自动清理结果"),
        ] {
            let found = enabled_all.contains(needle);
            crate::logi!("  {} {what}（{needle}）", if found { "OK  " } else { "MISS" });
            ok &= found;
        }
    } else {
        crate::logi!("  MISS 自动清理启用态菜单构建失败");
        ok = false;
    }
    crate::logi!("自检结论: {}", if ok { "PASS" } else { "FAIL" });
    ok
}

/// 自检：把一个带标记的临时文件放进回收站，再用自动清理的删除链路删掉它。
/// 只操作本次自检创建的项目，不会碰回收站里的其他内容。
pub fn run_cleanup_selftest() {
    crate::logi!("=== 自检：回收站枚举与单项永久删除 ===");

    let stamp = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = std::env::temp_dir().join("bt-selftest");
    let _ = std::fs::create_dir_all(&dir);
    let file = dir.join(format!("bt-cleanup-selftest-{stamp}.txt"));
    if std::fs::write(&file, MARKER).is_err() {
        crate::loge!("无法创建测试文件: {}", file.display());
        return;
    }
    let path = file.display().to_string();
    let needle = file
        .file_name()
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_default();
    crate::logi!("测试文件: {path}");

    let before = recycle_state::item_count().unwrap_or(-1);
    if !set_hdrop_clipboard(&path) {
        crate::loge!("写入剪贴板 CF_HDROP 失败");
        return;
    }
    let data = unsafe { OleGetClipboard() };
    let Ok(data) = data else {
        crate::loge!("OleGetClipboard 失败");
        return;
    };
    let recycled = unsafe { drop_target::recycle_data_object(&data) };
    let after_recycle = recycle_state::item_count().unwrap_or(-1);
    crate::logi!(
        "放入回收站: {:?}，条目 {} -> {}",
        recycled.as_ref().map(|s| *s),
        before,
        after_recycle
    );

    // 与生产自动清理一样，枚举和 shell 删除都放到独立 STA 工作线程执行。
    let worker_needle = needle.clone();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let result: Result<(usize, String, (usize, usize, bool)), String> = (|| {
            let items = cleanup::items_for_test()?;
            let len = items.len();
            let (name, item) = items
                .into_iter()
                .find(|(name, _)| name.contains(&worker_needle))
                .ok_or_else(|| format!("未找到测试项目: {worker_needle}"))?;
            let deleted = cleanup::delete_items_for_test(std::slice::from_ref(&item));
            Ok((len, name, deleted))
        })();
        if com.is_ok() {
            unsafe { CoUninitialize() };
        }
        let _ = tx.send(result);
    });
    let (items_len, found_name, (deleted, failed, aborted)) = match rx.recv() {
        Ok(Ok(v)) => v,
        Ok(Err(e)) => {
            crate::loge!("工作线程清理失败: {e}");
            crate::logi!("自检结论: FAIL");
            let purged = purge_pairs();
            crate::logi!("失败兜底：清理测试条目 {purged} 个");
            return;
        }
        Err(_) => {
            crate::loge!("工作线程未返回结果");
            crate::logi!("自检结论: FAIL");
            return;
        }
    };
    crate::logi!("枚举到 {items_len} 个回收站项目，找到测试项目: {found_name}");
    let after = recycle_state::item_count().unwrap_or(-1);
    let still_present = cleanup::items_for_test()
        .map(|v| v.iter().any(|(n, _)| n.contains(&needle)))
        .unwrap_or(true);
    crate::logi!(
        "永久删除: deleted={deleted} failed={failed} aborted={aborted}，条目 {} -> {}，仍存在={}",
        after_recycle,
        after,
        still_present
    );

    let ok = recycled.is_ok()
        && after_recycle == before + 1
        && deleted == 1
        && failed == 0
        && !still_present
        && after == before;
    crate::logi!("自检结论: {}", if ok { "PASS" } else { "FAIL" });

    // 失败时兜底清掉本次自检的 $R/$I 配对，避免留下测试垃圾。
    if still_present {
        let purged = purge_pairs();
        crate::logi!("失败兜底：清理测试条目 {purged} 个");
    }

    unsafe {
        let _ = windows::Win32::System::Ole::OleSetClipboard(
            None::<&windows::Win32::System::Com::IDataObject>,
        );
        if OpenClipboard(None).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }
}
