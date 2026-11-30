use std::time::{SystemTime, UNIX_EPOCH};

use windows::core::{implement, Interface, Ref, Result, BOOL, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{
    CoCreateInstance, CoTaskMemFree, IDataObject, CLSCTX_ALL, DVASPECT_CONTENT, FORMATETC,
    STGMEDIUM, TYMED_HGLOBAL,
};
use windows::Win32::System::DataExchange::{
    CloseClipboard, EmptyClipboard, OpenClipboard, SetClipboardData,
};
use windows::Win32::System::Memory::{GlobalAlloc, GlobalLock, GlobalUnlock, GMEM_MOVEABLE};
use windows::Win32::System::Ole::{
    OleGetClipboard, RegisterDragDrop, ReleaseStgMedium, RevokeDragDrop, CF_HDROP, DROPEFFECT,
    DROPEFFECT_MOVE, DROPEFFECT_NONE, IDropTarget, IDropTarget_Impl,
};
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::Common::ITEMIDLIST;
use windows::Win32::UI::Shell::HDROP;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::common::*;

/// 把给定路径写入剪贴板 CF_HDROP，模拟"资源管理器拖出一个文件"的数据源。
fn set_hdrop_clipboard(paths: &[String]) -> Result<()> {
    let mut payload: Vec<u16> = Vec::new();
    for p in paths {
        payload.extend(p.encode_utf16());
        payload.push(0);
    }
    payload.push(0);

    let header = std::mem::size_of::<DROPFILES>();
    let total = header + payload.len() * 2;
    unsafe {
        let h = GlobalAlloc(GMEM_MOVEABLE, total)?;
        let ptr = GlobalLock(h);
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

        OpenClipboard(None)?;
        EmptyClipboard()?;
        SetClipboardData(CF_HDROP.0 as u32, Some(HANDLE(h.0)))?;
        CloseClipboard()?;
    }
    Ok(())
}

/// 从 IDataObject 里按 CF_HDROP 取出文件路径（真实拖拽的主路径）。
unsafe fn paths_from(data: &IDataObject) -> Result<Vec<String>> {
    let fmt = FORMATETC {
        cfFormat: CF_HDROP.0,
        ptd: std::ptr::null_mut(),
        dwAspect: DVASPECT_CONTENT.0,
        lindex: -1,
        tymed: TYMED_HGLOBAL.0 as u32,
    };
    let mut med: STGMEDIUM = data.GetData(&fmt)?;
    let hdrop = HDROP(med.u.hGlobal.0);
    let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
    let mut out = Vec::with_capacity(count as usize);
    for i in 0..count {
        let len = DragQueryFileW(hdrop, i, None);
        let mut buf = vec![0u16; len as usize + 1];
        DragQueryFileW(hdrop, i, Some(&mut buf));
        out.push(String::from_utf16_lossy(&buf[..len as usize]));
    }
    ReleaseStgMedium(&mut med);
    Ok(out)
}

/// 返回实际使用的处理路径，便于对比两种取法。
fn recycle(data: &IDataObject) -> Result<&'static str> {
    unsafe {
        // 路径 1：shell 提供的便捷转换（真实资源管理器拖拽带 Shell IDList Array 时可用）
        if let Ok(array) = SHCreateShellItemArrayFromDataObject::<_, IShellItemArray>(data) {
            if array.GetCount().unwrap_or(0) > 0 {
                let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
                op.SetOperationFlags(FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE)?;
                op.DeleteItems(&array)?;
                op.PerformOperations()?;
                if op.GetAnyOperationsAborted()?.as_bool() {
                    return Err(windows::core::Error::from(E_ABORT));
                }
                return Ok("shell-item-array");
            }
        }

        // 路径 2（兜底）：直接读 CF_HDROP
        let paths = paths_from(data)?;
        if paths.is_empty() {
            return Err(windows::core::Error::from(E_INVALIDARG));
        }
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE)?;
        for p in &paths {
            let item: IShellItem = SHCreateItemFromParsingName(pcw(&w(p)), None)?;
            op.DeleteItem(&item, None)?;
        }
        op.PerformOperations()?;
        if op.GetAnyOperationsAborted()?.as_bool() {
            return Err(windows::core::Error::from(E_ABORT));
        }
        Ok("cf-hdrop")
    }
}

#[implement(IDropTarget)]
struct BinDropTarget;

impl IDropTarget_Impl for BinDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<'_, windows::Win32::System::Com::IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let has_data = pdataobj.as_ref().is_some_and(|d| unsafe {
            SHCreateShellItemArrayFromDataObject::<_, IShellItemArray>(d).is_ok()
        });
        unsafe {
            *pdweffect = if has_data { DROPEFFECT_MOVE } else { DROPEFFECT_NONE };
        }
        println!("  [DragEnter] has_droppable_items={has_data}");
        Ok(())
    }

    fn DragOver(
        &self,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        unsafe { *pdweffect = DROPEFFECT_MOVE };
        Ok(())
    }

    fn DragLeave(&self) -> Result<()> {
        println!("  [DragLeave]");
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<'_, windows::Win32::System::Com::IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        println!("  [Drop] 收到数据对象，开始 IFileOperation");
        match pdataobj.as_ref().map(recycle) {
            Some(Ok(via)) => {
                unsafe { *pdweffect = DROPEFFECT_MOVE };
                println!("  [Drop] IFileOperation 完成 (via {via})");
                Ok(())
            }
            Some(Err(e)) => {
                unsafe { *pdweffect = DROPEFFECT_NONE };
                println!("  [Drop] IFileOperation 失败: {e:?}");
                Err(e)
            }
            None => {
                unsafe { *pdweffect = DROPEFFECT_NONE };
                Err(windows::core::Error::from(E_POINTER))
            }
        }
    }
}

fn bin_stats() -> Result<(i64, i64)> {
    let mut info = SHQUERYRBINFO {
        cbSize: std::mem::size_of::<SHQUERYRBINFO>() as u32,
        ..Default::default()
    };
    unsafe { SHQueryRecycleBinW(PCWSTR::null(), &mut info)? };
    Ok((info.i64NumItems, info.i64Size))
}

/// 枚举回收站项目，返回 (父 IShellFolder, [(显示名, 子 pidl)])。调用方负责 CoTaskMemFree。
fn list_bin_children(flags: u32) -> Result<(IShellFolder, Vec<(String, *mut ITEMIDLIST)>)> {
    let bin: IShellItem = unsafe {
        SHGetKnownFolderItem::<IShellItem>(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?
    };
    let psf: IShellFolder = unsafe { bin.BindToHandler(None, &BHID_SFObject)? };
    let mut en_opt: Option<IEnumIDList> = None;
    unsafe { psf.EnumObjects(HWND::default(), flags, &mut en_opt) }.ok()?;
    let en = en_opt.ok_or_else(|| windows::core::Error::from(E_POINTER))?;

    let mut out = Vec::new();
    loop {
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        let mut fetched = 0u32;
        unsafe { en.Next(&mut [pidl], Some(&mut fetched)) }.ok()?;
        if fetched == 0 || pidl.is_null() {
            break;
        }
        let mut name = String::new();
        unsafe {
            let mut strret = windows::Win32::UI::Shell::Common::STRRET::default();
            if psf.GetDisplayNameOf(pidl, SHGDN_NORMAL, &mut strret).is_ok() {
                let mut buf = [0u16; 512];
                if StrRetToBufW(&mut strret, Some(pidl), &mut buf).is_ok() {
                    let len = buf.iter().position(|&c| c == 0).unwrap_or(0);
                    name = String::from_utf16_lossy(&buf[..len]);
                }
            }
        }
        out.push((name, pidl));
    }
    Ok((psf, out))
}

/// 从回收站里精确删除我们刚放进去的那一项（永久删除，不影响用户其它内容）。
fn purge_from_bin(psf: &IShellFolder, pidl: *mut ITEMIDLIST) -> Result<()> {
    unsafe {
        let bin_pidl = SHGetKnownFolderIDList(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT.0 as u32, None)?;
        let item: IShellItem =
            SHCreateItemWithParent::<_, IShellItem>(Some(bin_pidl), psf, pidl)?;
        CoTaskMemFree(Some(bin_pidl as *const _));
        let op: IFileOperation = CoCreateInstance(&FileOperation, None, CLSCTX_ALL)?;
        op.SetOperationFlags(FOF_NOCONFIRMATION | FOF_SILENT | FOF_NOERRORUI)?;
        op.DeleteItem(&item, None)?;
        op.PerformOperations()?;
        Ok(())
    }
}

const MARKER: &[u8] = b"recyclebin-on-taskbar spike drop test";

/// 直接按 $R/$I 配对清理本次测试写入回收站的条目。
/// （shell 的 IShellFolder 在本机枚举回收站返回 0 项，见 s3 日志，因此走文件系统层）
fn purge_recycled_pair() -> usize {
    let mut removed = 0usize;
    for letter in b'C'..=b'Z' {
        let root = format!("{}:\\$Recycle.Bin", letter as char);
        let Ok(sids) = std::fs::read_dir(&root) else { continue };
        for sid in sids.flatten() {
            if !sid.file_type().map(|t| t.is_dir()).unwrap_or(false) {
                continue;
            }
            let Ok(files) = std::fs::read_dir(sid.path()) else { continue };
            for f in files.flatten() {
                let name = f.file_name().to_string_lossy().to_string();
                if !name.starts_with("$R") {
                    continue;
                }
                let Ok(meta) = f.metadata() else { continue };
                if meta.len() != MARKER.len() as u64 {
                    continue;
                }
                let Ok(content) = std::fs::read(f.path()) else { continue };
                if content != MARKER {
                    continue;
                }
                let ipath = f.path().with_file_name(format!("$I{}", &name[2..]));
                let _ = std::fs::remove_file(&ipath);
                if std::fs::remove_file(f.path()).is_ok() {
                    removed += 1;
                    println!("  [purge] removed {:?}", f.path());
                }
            }
        }
    }
    removed
}

fn count_children_of(folder: &windows::core::GUID, flags: u32) -> Result<usize> {
    let item: IShellItem =
        unsafe { SHGetKnownFolderItem::<IShellItem>(folder, KF_FLAG_DEFAULT, None)? };
    let psf: IShellFolder = unsafe { item.BindToHandler(None, &BHID_SFObject)? };
    let mut en_opt: Option<IEnumIDList> = None;
    unsafe { psf.EnumObjects(HWND::default(), flags, &mut en_opt) }.ok()?;
    let Some(en) = en_opt else { return Ok(0) };
    let mut n = 0usize;
    loop {
        let mut pidl: *mut ITEMIDLIST = std::ptr::null_mut();
        let mut fetched = 0u32;
        unsafe { en.Next(&mut [pidl], Some(&mut fetched)) }.ok()?;
        if fetched == 0 || pidl.is_null() {
            break;
        }
        n += 1;
        unsafe { CoTaskMemFree(Some(pidl as *const _)) };
    }
    Ok(n)
}

pub fn run() -> Result<()> {
    let mut log = Log::new("s3_drop");

    let (items_before, size_before) = bin_stats()?;
    log.kv("bin before", format!("items={items_before} size={size_before}"));

    // 1) 准备一个测试文件
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap()
        .as_secs();
    let dir = std::env::temp_dir().join("bt-spike");
    std::fs::create_dir_all(&dir).ok();
    let file = dir.join(format!("bt-spike-drop-{stamp}.txt"));
    std::fs::write(&file, b"recyclebin-on-taskbar spike drop test").ok();
    let file_str = file.display().to_string();
    log.kv("temp file", &file_str);
    log.kv("temp file exists", file.exists());

    // 2) 写入剪贴板 CF_HDROP → 取 IDataObject（等价于拖拽源）
    set_hdrop_clipboard(&[file_str.clone()])?;
    let data = unsafe { OleGetClipboard()? };
    log.kv("OleGetClipboard", "ok");

    // 3) 注册 DropTarget（真实链路：explorer 拖放时由 OLE 调用本对象）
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
    let target: IDropTarget = BinDropTarget.into();
    unsafe { RegisterDragDrop(hwnd, &target)? };
    log.kv("RegisterDragDrop", "ok");

    // 4) 触发 Drop（自动化代替人工拖拽）
    let mut effect = DROPEFFECT_NONE;
    let r = unsafe {
        target.Drop(
            &data,
            MODIFIERKEYS_FLAGS(0),
            POINTL { x: 0, y: 0 },
            &mut effect,
        )
    };
    log.kv(
        "Drop() result",
        format!("ok={:?} effect=0x{:x}", r.is_ok(), effect.0),
    );

    unsafe {
        let _ = RevokeDragDrop(hwnd);
        let _ = DestroyWindow(hwnd);
    }

    let still_there = file.exists();
    log.kv("temp file exists after drop", still_there);

    let (items_after, size_after) = bin_stats()?;
    log.kv(
        "bin after drop",
        format!(
            "items={items_after} (+{}) size={size_after}",
            items_after - items_before
        ),
    );
    log.kv(
        "VERDICT: file recycled",
        !still_there && items_after == items_before + 1,
    );

    // 5) 清理：只删除我们刚放入回收站的那一项
    //    对照实验：同一段枚举代码在桌面文件夹是否正常
    for (tag, folder, flags) in [
        ("Desktop", &FOLDERID_Desktop, 0x60u32),
        ("RecycleBin", &FOLDERID_RecycleBinFolder, 0x60u32),
        ("RecycleBin+STORAGE", &FOLDERID_RecycleBinFolder, 0x860u32),
        ("RecycleBin+NAVIGATION", &FOLDERID_RecycleBinFolder, 0x1060u32),
    ] {
        match count_children_of(folder, flags) {
            Ok(n) => log.kv(&format!("IShellFolder::EnumObjects [{tag}] flags=0x{flags:x}"), n),
            Err(e) => log.kv(
                &format!("IShellFolder::EnumObjects [{tag}] flags=0x{flags:x}"),
                format!("FAILED {e:?}"),
            ),
        }
    }

    let purged = purge_recycled_pair();
    log.kv("purged $R/$I pairs", purged);

    let (items_final, _) = bin_stats()?;
    log.kv("bin final", items_final);
    log.kv(
        "VERDICT: bin restored to original count",
        items_final == items_before,
    );

    // 释放 OLE 剪贴板所有权，避免留下指向本进程的僵死数据
    unsafe {
        let _ = windows::Win32::System::Ole::OleSetClipboard(None::<&windows::Win32::System::Com::IDataObject>);
        if OpenClipboard(None).is_ok() {
            let _ = EmptyClipboard();
            let _ = CloseClipboard();
        }
    }

    log.finish();
    Ok(())
}
