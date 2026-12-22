//! 按“删除时间”清理回收站项目。
//!
//! 只处理回收站命名空间里的 `IShellItem`：删除时间来自
//! `System.Recycle.DateDeleted`（`PKEY_Recycle_DateDeleted`），读不到就跳过，
//! 绝不用文件修改时间代替。删除走 `IFileOperation`，不设置 `FOF_ALLOWUNDO`，
//! 因此是永久删除；`FOF_NO_UI` 保证自动清理不弹确认框/进度框。

use std::cell::RefCell;
use std::rc::Rc;

use windows::core::{implement, Interface, Ref, Result as WinResult, HRESULT};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::SystemInformation::GetSystemTimeAsFileTime;
use windows::Win32::UI::Shell::*;

use crate::shell::recycle_state;

/// `System.Recycle.DateDeleted`：{9B174B33-40FF-11D2-A27E-00C04FC30871}, 3
const PKEY_RECYCLE_DELETED: PROPERTYKEY = PROPERTYKEY {
    fmtid: windows::core::GUID::from_u128(0x9B174B33_40FF_11D2_A27E_00C04FC30871),
    pid: 3,
};

/// 每天本地时间 03:00 检查一次。
pub const CLEANUP_HOUR: u16 = 3;
const FILETIME_PER_DAY: u64 = 24 * 60 * 60 * 10_000_000;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct CleanupReport {
    pub candidates: usize,
    pub deleted: usize,
    pub skipped_unknown: usize,
    pub failed: usize,
    pub freed_bytes: i64,
    pub aborted: bool,
}

#[derive(Default)]
struct Counters {
    deleted: usize,
    failed: usize,
}

#[implement(IFileOperationProgressSink)]
struct CleanupSink {
    counters: Rc<RefCell<Counters>>,
}

impl IFileOperationProgressSink_Impl for CleanupSink_Impl {
    fn StartOperations(&self) -> WinResult<()> {
        Ok(())
    }

    fn FinishOperations(&self, _hrresult: HRESULT) -> WinResult<()> {
        Ok(())
    }

    fn PreRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<IShellItem>,
        _psznewname: &windows::core::PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PostRenameItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<IShellItem>,
        _psznewname: &windows::core::PCWSTR,
        _hrrename: HRESULT,
        _psinewlycreated: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PreMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<IShellItem>,
        _psidestinationfolder: Ref<IShellItem>,
        _psznewname: &windows::core::PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PostMoveItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<IShellItem>,
        _psidestinationfolder: Ref<IShellItem>,
        _psznewname: &windows::core::PCWSTR,
        _hrmove: HRESULT,
        _psinewlycreated: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PreCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<IShellItem>,
        _psidestinationfolder: Ref<IShellItem>,
        _psznewname: &windows::core::PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PostCopyItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<IShellItem>,
        _psidestinationfolder: Ref<IShellItem>,
        _psznewname: &windows::core::PCWSTR,
        _hrcopy: HRESULT,
        _psinewlycreated: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PreDeleteItem(&self, _dwflags: u32, _psiitem: Ref<IShellItem>) -> WinResult<()> {
        Ok(())
    }

    fn PostDeleteItem(
        &self,
        _dwflags: u32,
        _psiitem: Ref<IShellItem>,
        hrdelete: HRESULT,
        _psinewlycreated: Ref<IShellItem>,
    ) -> WinResult<()> {
        let mut c = self.counters.borrow_mut();
        if hrdelete.is_ok() {
            c.deleted += 1;
        } else {
            c.failed += 1;
        }
        Ok(())
    }

    fn PreNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<IShellItem>,
        _psznewname: &windows::core::PCWSTR,
    ) -> WinResult<()> {
        Ok(())
    }

    fn PostNewItem(
        &self,
        _dwflags: u32,
        _psidestinationfolder: Ref<IShellItem>,
        _psznewname: &windows::core::PCWSTR,
        _psztemplatename: &windows::core::PCWSTR,
        _dwfileattributes: u32,
        _hrnew: HRESULT,
        _psinewitem: Ref<IShellItem>,
    ) -> WinResult<()> {
        Ok(())
    }

    fn UpdateProgress(&self, _iworktotal: u32, _iworksofar: u32) -> WinResult<()> {
        Ok(())
    }

    fn ResetTimer(&self) -> WinResult<()> {
        Ok(())
    }

    fn PauseTimer(&self) -> WinResult<()> {
        Ok(())
    }

    fn ResumeTimer(&self) -> WinResult<()> {
        Ok(())
    }
}

fn filetime_u64(ft: FILETIME) -> u64 {
    ((ft.dwHighDateTime as u64) << 32) | ft.dwLowDateTime as u64
}

/// 判断一个删除时间是否已经超过保留期。
///
/// 使用 UTC FILETIME 的 100ns 单位；删除时间在未来、或不足 N×24h 时返回 false。
pub fn is_older_than(deleted_ft: u64, now_ft: u64, days: u32) -> bool {
    if days == 0 || deleted_ft >= now_ft {
        return false;
    }
    now_ft - deleted_ft >= (days as u64).saturating_mul(FILETIME_PER_DAY)
}

fn enumerate_items() -> WinResult<Vec<IShellItem>> {
    unsafe {
        let root: IShellItem =
            SHGetKnownFolderItem(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?;
        let enumerator: IEnumShellItems = root.BindToHandler(None, &BHID_EnumItems)?;
        let mut out = Vec::new();
        loop {
            let mut fetched = 0u32;
            let mut items = [None];
            let hr = enumerator.Next(&mut items, Some(&mut fetched));
            if fetched == 0 {
                break;
            }
            if let Some(item) = items[0].take() {
                out.push(item);
            }
            if hr.is_err() {
                break;
            }
        }
        Ok(out)
    }
}

fn display_name(item: &IShellItem) -> String {
    unsafe {
        item.GetDisplayName(SIGDN_NORMALDISPLAY)
            .ok()
            .and_then(|s| s.to_string().ok())
            .unwrap_or_default()
    }
}

fn delete_items(items: &[IShellItem]) -> (usize, usize, bool) {
    if items.is_empty() {
        return (0, 0, false);
    }
    let counters = Rc::new(RefCell::new(Counters::default()));
    let sink: IFileOperationProgressSink = CleanupSink {
        counters: counters.clone(),
    }
    .into();

    let op: IFileOperation = match unsafe { CoCreateInstance(&FileOperation, None, CLSCTX_ALL) } {
        Ok(op) => op,
        Err(e) => {
            crate::logw!("自动清理：创建 IFileOperation 失败: {e:?}");
            return (0, items.len(), false);
        }
    };
    if let Err(e) = unsafe { op.SetOperationFlags(FOF_NO_UI) } {
        crate::logw!("自动清理：SetOperationFlags 失败: {e:?}");
        return (0, items.len(), false);
    }

    let mut queue_failed = 0usize;
    let mut queued = 0usize;
    for item in items {
        match unsafe { op.DeleteItem(item, &sink) } {
            Ok(()) => queued += 1,
            Err(e) => {
                queue_failed += 1;
                crate::logw!("自动清理：排队删除失败（{}）: {e:?}", display_name(item));
            }
        }
    }

    let mut aborted = false;
    let mut perform_failed = 0usize;
    if queued > 0 {
        match unsafe { op.PerformOperations() } {
            Ok(()) => {
                aborted = unsafe { op.GetAnyOperationsAborted() }
                    .map(|b| b.as_bool())
                    .unwrap_or(false);
            }
            Err(e) => {
                crate::logw!("自动清理：PerformOperations 失败: {e:?}");
                perform_failed = queued;
            }
        }
    }

    let c = counters.borrow();
    let accounted = c.deleted + c.failed;
    let failed = c.failed
        + queue_failed
        + perform_failed
        + queued.saturating_sub(accounted);
    (c.deleted, failed, aborted)
}

/// 清理回收站中删除时间超过 `days` 天的项目。
///
/// 调用线程必须已经初始化 COM（STA）。函数本身不弹 UI，适合在工作线程运行。
pub fn cleanup_older_than(days: u32) -> Result<CleanupReport, String> {
    if days == 0 {
        return Err("保留天数不能为 0".to_string());
    }
    let before_size = recycle_state::query().map(|s| s.size).unwrap_or(0);
    let items = enumerate_items().map_err(|e| format!("枚举回收站失败: {e:?}"))?;
    let now_ft = filetime_u64(unsafe { GetSystemTimeAsFileTime() });

    let mut eligible = Vec::new();
    let mut skipped_unknown = 0usize;
    for item in &items {
        let item2: IShellItem2 = match item.cast() {
            Ok(i) => i,
            Err(_) => {
                skipped_unknown += 1;
                continue;
            }
        };
        let deleted_ft = match unsafe { item2.GetFileTime(&PKEY_RECYCLE_DELETED) } {
            Ok(ft) => filetime_u64(ft),
            Err(_) => {
                skipped_unknown += 1;
                continue;
            }
        };
        if is_older_than(deleted_ft, now_ft, days) {
            eligible.push(item.clone());
        }
    }

    let candidates = eligible.len();
    let (deleted, failed, aborted) = delete_items(&eligible);
    let after_size = recycle_state::query().map(|s| s.size).unwrap_or(before_size);
    let freed_bytes = (before_size - after_size).max(0);

    Ok(CleanupReport {
        candidates,
        deleted,
        skipped_unknown,
        failed,
        freed_bytes,
        aborted,
    })
}

/// 自检专用：用与自动清理相同的删除链路删掉指定项目。
pub fn delete_items_for_test(items: &[IShellItem]) -> (usize, usize, bool) {
    delete_items(items)
}

/// 自检专用：枚举回收站并返回（显示名，shell item）。
pub fn items_for_test() -> Result<Vec<(String, IShellItem)>, String> {
    let items = enumerate_items().map_err(|e| format!("枚举回收站失败: {e:?}"))?;
    Ok(items
        .into_iter()
        .map(|item| (display_name(&item), item))
        .collect())
}

// ---------- 调度时间（纯函数，便于单测） ----------

pub fn date_key(st: SYSTEMTIME) -> u32 {
    st.wYear as u32 * 10_000 + st.wMonth as u32 * 100 + st.wDay as u32
}

fn previous_date_key(key: u32) -> u32 {
    let y = key / 10_000;
    let m = (key / 100) % 100;
    let d = key % 100;
    if d > 1 {
        return y * 10_000 + m * 100 + (d - 1);
    }
    if m > 1 {
        let pm = m - 1;
        let pd = days_in_month(y, pm);
        return y * 10_000 + pm * 100 + pd;
    }
    (y - 1) * 10_000 + 12 * 100 + 31
}

fn days_in_month(y: u32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

/// 最近一个已经到点的清理日期（YYYYMMDD）。
pub fn latest_due_date(now: SYSTEMTIME) -> u32 {
    let today = date_key(now);
    if now.wHour >= CLEANUP_HOUR {
        today
    } else {
        previous_date_key(today)
    }
}

/// 上次清理日期早于最近一个应执行日期时，需要补跑/执行。
pub fn is_due(last_cleanup_date: u32, now: SYSTEMTIME) -> bool {
    last_cleanup_date < latest_due_date(now)
}

pub fn format_date_key(key: u32) -> String {
    if key == 0 {
        return "从未".to_string();
    }
    format!("{:04}-{:02}-{:02}", key / 10_000, (key / 100) % 100, key % 100)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn st(y: u16, m: u16, d: u16, h: u16) -> SYSTEMTIME {
        SYSTEMTIME {
            wYear: y,
            wMonth: m,
            wDay: d,
            wHour: h,
            ..Default::default()
        }
    }

    #[test]
    fn age_filter_uses_deletion_time_not_file_time() {
        let now = 100 * FILETIME_PER_DAY;
        assert!(!is_older_than(now - 7 * FILETIME_PER_DAY + 1, now, 7));
        assert!(is_older_than(now - 7 * FILETIME_PER_DAY, now, 7));
        assert!(is_older_than(now - 8 * FILETIME_PER_DAY, now, 7));
        assert!(!is_older_than(now + FILETIME_PER_DAY, now, 7));
        assert!(!is_older_than(0, now, 0));
    }

    #[test]
    fn due_date_is_0300_local_and_catches_up() {
        let yesterday = 20261221;
        let today = 20261222;
        assert_eq!(latest_due_date(st(2026, 12, 22, 2)), yesterday);
        assert_eq!(latest_due_date(st(2026, 12, 22, 3)), today);
        assert!(is_due(0, st(2026, 12, 22, 2)));
        assert!(is_due(20261220, st(2026, 12, 22, 2)));
        assert!(!is_due(20261221, st(2026, 12, 22, 2)));
        assert!(is_due(20261221, st(2026, 12, 22, 3)));
        assert!(!is_due(20261222, st(2026, 12, 22, 3)));
    }

    #[test]
    fn previous_date_handles_month_year_and_leap_day() {
        assert_eq!(previous_date_key(20261201), 20261130);
        assert_eq!(previous_date_key(20260101), 20251231);
        assert_eq!(previous_date_key(20240301), 20240229);
        assert_eq!(previous_date_key(20250301), 20250228);
    }
}
