//! 拖放到回收站图标 → 回收（IFileOperation，保留系统确认与进度）

use std::rc::Rc;

use windows::core::{implement, Interface, Ref, Result, PSTR};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Ole::*;
use windows::Win32::System::SystemServices::MODIFIERKEYS_FLAGS;
use windows::Win32::UI::Shell::*;

use crate::util::{pcw, w};

pub enum DropEvent {
    Enter { ok: bool },
    Leave,
    Drop { ok: bool, error: Option<String> },
}

pub type DropSink = Rc<dyn Fn(DropEvent)>;

/// 从数据对象回收；返回使用的路径名（便于日志）
pub unsafe fn recycle_data_object(data: &IDataObject) -> Result<&'static str> {
    // 真实资源管理器拖拽通常带 Shell IDList Array，优先用它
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

    // 兜底：CF_HDROP（Phase 0 实测剪贴板来源只能走这条路）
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

fn can_drop(data: &IDataObject) -> bool {
    let via_array = unsafe {
        SHCreateShellItemArrayFromDataObject::<_, IShellItemArray>(data).is_ok()
    };
    if via_array {
        return true;
    }
    unsafe {
        let fmt = FORMATETC {
            cfFormat: CF_HDROP.0,
            ptd: std::ptr::null_mut(),
            dwAspect: DVASPECT_CONTENT.0,
            lindex: -1,
            tymed: TYMED_HGLOBAL.0 as u32,
        };
        data.QueryGetData(&fmt).is_ok()
    }
}

#[implement(IDropTarget)]
pub struct BinDropTarget {
    sink: DropSink,
}

impl BinDropTarget {
    pub fn create(sink: DropSink) -> IDropTarget {
        BinDropTarget { sink }.into()
    }
}

impl IDropTarget_Impl for BinDropTarget_Impl {
    fn DragEnter(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let ok = pdataobj
            .as_ref()
            .map(can_drop)
            .unwrap_or(false);
        unsafe {
            *pdweffect = if ok { DROPEFFECT_MOVE } else { DROPEFFECT_NONE };
        }
        (self.sink)(DropEvent::Enter { ok });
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
        (self.sink)(DropEvent::Leave);
        Ok(())
    }

    fn Drop(
        &self,
        pdataobj: Ref<'_, IDataObject>,
        _grfkeystate: MODIFIERKEYS_FLAGS,
        _pt: &POINTL,
        pdweffect: *mut DROPEFFECT,
    ) -> Result<()> {
        let result = match pdataobj.as_ref() {
            Some(data) => unsafe { recycle_data_object(data) },
            None => Err(windows::core::Error::from(E_POINTER)),
        };
        match result {
            Ok(via) => {
                crate::logi!("拖放回收成功 via {via}");
                unsafe { *pdweffect = DROPEFFECT_MOVE };
                (self.sink)(DropEvent::Drop { ok: true, error: None });
                Ok(())
            }
            Err(e) => {
                crate::logw!("拖放回收失败: {e:?}");
                unsafe { *pdweffect = DROPEFFECT_NONE };
                (self.sink)(DropEvent::Drop {
                    ok: false,
                    error: Some(format!("{e:?}")),
                });
                Err(e)
            }
        }
    }
}

#[allow(dead_code)]
fn _unused(_: PSTR) {}
