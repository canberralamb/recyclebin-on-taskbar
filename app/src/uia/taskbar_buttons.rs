//! 通过 UI Automation 读取任务栏按钮的位置。
//!
//! 实测（Phase 0, 2560×1440 / 26 个按钮）：一次 `FindAllBuildCache` 需要 15–47 ms，
//! 所以**只在进入任务栏时枚举一次并缓存**，绝不逐帧调用。

use std::cell::Cell;
use std::rc::Rc;

use windows::core::{implement, Ref, Result};
use windows::Win32::Foundation::{HWND, RECT};
use windows::Win32::System::Com::{CoCreateInstance, SAFEARRAY, CLSCTX_INPROC_SERVER};
use windows::Win32::System::Variant::VARIANT;
use windows::Win32::UI::Accessibility::*;

#[derive(Clone, Debug)]
pub struct TaskbarButton {
    pub rect: RECT,
    pub automation_id: String,
    pub name: String,
}

pub struct Snapshot {
    pub buttons: Vec<TaskbarButton>,
    pub elapsed_ms: f32,
}

/// 任务栏内容变化的监听器（结构变化时把 dirty 置位，下次进入任务栏重新枚举）
pub struct StructureWatcher {
    pub dirty: Rc<Cell<bool>>,
    handler: IUIAutomationStructureChangedEventHandler,
    uia: IUIAutomation,
    root: IUIAutomationElement,
}

#[implement(IUIAutomationStructureChangedEventHandler)]
struct StructureHandler {
    dirty: Rc<Cell<bool>>,
}

impl IUIAutomationStructureChangedEventHandler_Impl for StructureHandler_Impl {
    fn HandleStructureChangedEvent(
        &self,
        _sender: Ref<'_, IUIAutomationElement>,
        changetype: StructureChangeType,
        _runtimeid: *const SAFEARRAY,
    ) -> Result<()> {
        if std::env::var_os("BT_DEBUG_UIA").is_some() {
            crate::logi!("UIA structure changed: {:?}", changetype);
        }
        self.dirty.set(true);
        Ok(())
    }
}

fn create_uia() -> Result<IUIAutomation> {
    unsafe { CoCreateInstance(&CUIAutomation, None, CLSCTX_INPROC_SERVER) }
}

/// 订阅任务栏结构变化；失败时返回 None（退化为"每次进入任务栏都重新枚举"）
pub fn watch_structure(taskbar: HWND) -> Option<StructureWatcher> {
    let uia = create_uia().ok()?;
    let dirty = Rc::new(Cell::new(true));
    let handler: IUIAutomationStructureChangedEventHandler = StructureHandler {
        dirty: dirty.clone(),
    }
    .into();
    let root = unsafe { uia.ElementFromHandle(taskbar) }.ok()?;
    unsafe {
        uia.AddStructureChangedEventHandler(&root, TreeScope_Subtree, None, &handler)
    }
    .ok()?;
    Some(StructureWatcher {
        dirty,
        handler,
        uia,
        root,
    })
}

impl Drop for StructureWatcher {
    fn drop(&mut self) {
        unsafe {
            let _ = self
                .uia
                .RemoveStructureChangedEventHandler(&self.root, &self.handler);
        }
    }
}

/// 枚举任务栏上的应用按钮（AutomationId 以 `Appid:` 开头），按 x 排序。
pub fn enumerate(taskbar: HWND) -> Result<Snapshot> {
    let started = std::time::Instant::now();
    let uia = create_uia()?;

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

    let root = unsafe { uia.ElementFromHandle(taskbar)? };
    let array = unsafe { root.FindAllBuildCache(TreeScope_Descendants, &cond, &cache)? };
    let count = unsafe { array.Length()? };

    let mut buttons = Vec::with_capacity(count.max(0) as usize);
    for i in 0..count {
        let Ok(el) = (unsafe { array.GetElement(i) }) else {
            continue;
        };
        let id = unsafe { el.CurrentAutomationId() }
            .map(|b| b.to_string())
            .unwrap_or_default();
        // 只保留应用按钮：StartButton / SystemTrayIcon / NotifyItemIcon 等都排除
        if !id.starts_with("Appid:") {
            continue;
        }
        let Ok(rect) = (unsafe { el.CurrentBoundingRectangle() }) else {
            continue;
        };
        if rect.right <= rect.left || rect.bottom <= rect.top {
            continue;
        }
        let name = unsafe { el.CurrentName() }
            .map(|b| b.to_string())
            .unwrap_or_default();
        buttons.push(TaskbarButton {
            rect,
            automation_id: id,
            name,
        });
    }

    buttons.sort_by_key(|b| b.rect.left);

    Ok(Snapshot {
        buttons,
        elapsed_ms: started.elapsed().as_secs_f32() * 1000.0,
    })
}
