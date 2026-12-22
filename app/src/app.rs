//! 应用主控：消息窗口、托盘、任务栏同步、对齐守护

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, Result, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_APARTMENTTHREADED};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::SystemInformation::GetLocalTime;
use windows::Win32::System::Threading::GetCurrentThreadId;
use windows::Win32::UI::Shell::{
    SHChangeNotifyDeregister, SHChangeNotifyEntry, SHChangeNotifyRegister, SHCNE_UPDATEDIR,
    SHCNE_UPDATEITEM, SHCNRF_ShellLevel,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{self, AlignGuard, Config};
use crate::platform::{fullscreen, startup, taskbar};
use crate::shell::cleanup::{self, CleanupReport};
use crate::shell::ops;
use crate::shell::recycle_state::{self, BinStatus};
use crate::tray::Tray;
use crate::ui::recycle_overlay::{Overlay, WM_RELAYOUT};
use crate::ui::size_label;
use crate::util::{data_dir, pcw, w};

pub const TRAY_MSG: u32 = WM_APP + 1;
pub const SHOW_MENU_MSG: u32 = WM_APP + 2;
/// 命令行参数等把命令转发给主窗口（如 `--export-diagnostics`）
pub const RUN_COMMAND_MSG: u32 = WM_APP + 6;
pub const BIN_RESULT_MSG: u32 = WM_APP + 3;
/// z 序发生变化的通知（来自 SetWinEventHook 回调，跨线程投递）
pub const ZORDER_MSG: u32 = WM_APP + 4;
/// 外部改写了注册表配置，让运行中的实例重新加载并重排
pub const RELOAD_CONFIG_MSG: u32 = WM_APP + 5;
pub const CLEANUP_RESULT_MSG: u32 = WM_APP + 7;
const SHCN_MSG: u32 = WM_APP + 10;
const TIMER_ID: usize = 1;
const TIMER_MS: u32 = 250;
const INPUT_TIMER_ID: usize = 2;
const INPUT_TIMER_MS: u32 = 30;
const FULL_SCAN_EVERY: u32 = 40; // 40 × 250ms = 10s（explorer 重启由 TaskbarCreated 兜底）

pub(crate) const ID_SHOW_BIN: usize = 100;
pub(crate) const ID_AUTOSTART: usize = 101;
pub(crate) const ID_SHOW_BIN_SIZE: usize = 102;
pub(crate) const ID_ALIGN_OFF: usize = 110;
pub(crate) const ID_ALIGN_PROMPT: usize = 111;
pub(crate) const ID_ALIGN_AUTO: usize = 112;
pub(crate) const ID_APPLY_CENTER: usize = 113;
pub(crate) const ID_OPEN_BIN: usize = 120;
pub(crate) const ID_RESTART_EXPLORER: usize = 121;
pub(crate) const ID_OPEN_LOG: usize = 122;
pub(crate) const ID_ABOUT: usize = 130;
pub(crate) const ID_EXIT: usize = 199;
pub(crate) const ID_EXPORT_DIAG: usize = 181;
pub(crate) const ID_CLEANUP_OFF: usize = 140;
pub(crate) const ID_CLEANUP_7: usize = 141;
pub(crate) const ID_CLEANUP_30: usize = 142;
pub(crate) const ID_CLEANUP_90: usize = 143;
pub(crate) const ID_CLEANUP_NOW: usize = 144;

pub struct App {
    cfg: Rc<RefCell<Config>>,
    overlays: HashMap<isize, Box<Overlay>>,
    tray: Option<Tray>,
    bin: BinStatus,
    last_align_warn: Option<Instant>,
    taskbar_msg: u32,
    notify_reg: u32,
    tick: u32,
    left_aligned: bool,
    input_timer_on: bool,
    bin_query_in_flight: bool,
    cleanup_in_flight: bool,
    zorder_hook: HWINEVENTHOOK,
    last_fg: HWND,
    last_fs_check: Instant,
    /// 启动后还需要再执行几次"结束启动反馈光标"（见 `dismiss_startup_feedback`）
    startup_dismiss_left: u32,
}

fn menu_add(hmenu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str) {
    let tw = w(text);
    unsafe {
        let _ = AppendMenuW(hmenu, flags, id, pcw(&tw));
    }
}

/// 构建托盘菜单（独立成函数，便于自检枚举菜单项）。
///
/// 所有设置项与常用动作都集中在这一个右键菜单里，不再保留单独的设置窗口。
pub(crate) fn build_tray_menu(cfg: &Config, autostart: bool) -> Option<HMENU> {
    let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
        return None;
    };

    menu_add(
        hmenu,
        if cfg.show_recycle_bin {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        },
        ID_SHOW_BIN,
        "显示回收站图标",
    );
    menu_add(
        hmenu,
        if cfg.show_bin_size {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        },
        ID_SHOW_BIN_SIZE,
        "显示回收站占用空间",
    );
    menu_add(hmenu, MF_SEPARATOR, 0, "");
    menu_add(
        hmenu,
        if autostart {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING | MF_UNCHECKED
        },
        ID_AUTOSTART,
        "开机自启",
    );

    let cleanup_sub = unsafe { CreatePopupMenu() }.unwrap_or_default();
    for (id, days, label) in [
        (ID_CLEANUP_OFF, 0u32, "关闭"),
        (ID_CLEANUP_7, 7, "保留 7 天"),
        (ID_CLEANUP_30, 30, "保留 30 天"),
        (ID_CLEANUP_90, 90, "保留 90 天"),
    ] {
        menu_add(
            cleanup_sub,
            if cfg.cleanup_days == days {
                MF_STRING | MF_CHECKED
            } else {
                MF_STRING
            },
            id,
            label,
        );
    }
    if cfg.cleanup_days > 0 {
        menu_add(cleanup_sub, MF_SEPARATOR, 0, "");
        menu_add(cleanup_sub, MF_STRING, ID_CLEANUP_NOW, "立即清理一次…");
        if cfg.last_cleanup_date != 0 {
            let status = format!(
                "上次清理：{}（删除 {}，失败 {}）",
                cleanup::format_date_key(cfg.last_cleanup_date),
                cfg.last_cleanup_deleted,
                cfg.last_cleanup_failed
            );
            menu_add(cleanup_sub, MF_STRING | MF_GRAYED, 0, &status);
        }
    }
    menu_add(hmenu, MF_POPUP, cleanup_sub.0 as usize, "自动清理");

    let sub = unsafe { CreatePopupMenu() }.unwrap_or_default();
    menu_add(
        sub,
        if cfg.align_guard == AlignGuard::Off {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        },
        ID_ALIGN_OFF,
        "关闭",
    );
    menu_add(
        sub,
        if cfg.align_guard == AlignGuard::Prompt {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        },
        ID_ALIGN_PROMPT,
        "提示",
    );
    menu_add(
        sub,
        if cfg.align_guard == AlignGuard::AutoFix {
            MF_STRING | MF_CHECKED
        } else {
            MF_STRING
        },
        ID_ALIGN_AUTO,
        "自动修复",
    );
    menu_add(hmenu, MF_POPUP, sub.0 as usize, "任务栏对齐守护");
    menu_add(hmenu, MF_STRING, ID_APPLY_CENTER, "立即设置任务栏居中…");
    menu_add(hmenu, MF_SEPARATOR, 0, "");
    menu_add(hmenu, MF_STRING, ID_OPEN_BIN, "打开回收站");
    menu_add(hmenu, MF_STRING, ID_RESTART_EXPLORER, "重启资源管理器…");
    menu_add(hmenu, MF_STRING, ID_OPEN_LOG, "打开日志文件夹");
    menu_add(hmenu, MF_SEPARATOR, 0, "");
    menu_add(hmenu, MF_STRING, ID_EXPORT_DIAG, "导出诊断…");
    menu_add(hmenu, MF_STRING, ID_ABOUT, "关于 recyclebin-on-taskbar");
    menu_add(hmenu, MF_STRING, ID_EXIT, "退出");

    Some(hmenu)
}
impl App {
    fn new(cfg: Rc<RefCell<Config>>) -> Self {
        Self {
            cfg,
            overlays: HashMap::new(),
            tray: None,
            bin: BinStatus::default(),
            last_align_warn: None,
            taskbar_msg: 0,
            notify_reg: 0,
            tick: 0,
            left_aligned: config::is_taskbar_left_aligned(),
            input_timer_on: false,
            bin_query_in_flight: false,
            cleanup_in_flight: false,
            zorder_hook: HWINEVENTHOOK(std::ptr::null_mut()),
            last_fg: HWND::default(),
            last_fs_check: Instant::now(),
            startup_dismiss_left: 24,
        }
    }

    /// 光标是否接近任一任务栏（决定是否启用 30 ms 快速轮询）
    fn cursor_near_taskbar(&self) -> bool {
        if self.overlays.is_empty() {
            return false;
        }
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return false;
        }
        self.overlays.values().any(|ov| {
            let rc = ov.taskbar.appbar;
            pt.x >= rc.left - 8
                && pt.x <= rc.right + 8
                && pt.y >= rc.top - 48
                && pt.y <= rc.bottom + 8
        })
    }

    fn update_input_timer(&mut self, hwnd: HWND) {
        let near = self.cursor_near_taskbar();
        if near && !self.input_timer_on {
            unsafe {
                SetTimer(Some(hwnd), INPUT_TIMER_ID, INPUT_TIMER_MS, None);
            }
            self.input_timer_on = true;
        } else if !near && self.input_timer_on {
            unsafe {
                let _ = KillTimer(Some(hwnd), INPUT_TIMER_ID);
            }
            self.input_timer_on = false;
            // 收尾一次，确保悬停态被清除
            for ov in self.overlays.values_mut() {
                ov.poll_input();
            }
        }
    }

    // ---------- 任务栏同步 ----------

    fn sync_taskbars(&mut self, full: bool) {
        if full {
            let infos = taskbar::enumerate();
            let live: Vec<isize> = infos.iter().map(|i| i.hwnd.0 as isize).collect();

            let stale: Vec<isize> = self
                .overlays
                .keys()
                .copied()
                .filter(|k| !live.contains(k))
                .collect();
            for k in stale {
                crate::logi!("任务栏 {:?} 消失，移除叠加层", k);
                self.overlays.remove(&k);
            }

            for info in infos {
                let key = info.hwnd.0 as isize;
                match self.overlays.get_mut(&key) {
                    Some(ov) => {
                        if ov.taskbar != info {
                            ov.taskbar = info;
                            ov.layout();
                        }
                    }
                    None => match Overlay::create(info, self.cfg.clone(), self.bin) {
                        Ok(mut ov) => {
                            ov.set_suppressed(self.left_aligned);
                            self.overlays.insert(key, ov);
                            crate::logi!("为任务栏 {:?} 创建叠加层", key);
                        }
                        Err(e) => crate::logw!("创建叠加层失败: {e:?}"),
                    },
                }
            }
        } else {
            for ov in self.overlays.values_mut() {
                ov.refresh_geometry();
            }
        }

        // 全屏窗口（无边框全屏游戏等）会盖住任务栏：按显示器隐藏叠加层，
        // 否则图标会悬浮在全屏窗口左下角。全屏结束后自动恢复。
        //
        // 性能：全屏检测包含 SHQueryUserNotificationState + WindowFromPoint 等调用，
        // 只在全量扫描、前台窗口变化或距上次检测超过 1 s 时执行（F11 切换全屏时
        // 前台 HWND 可能不变，所以保留 1 s 兜底）。
        let fg = unsafe { GetForegroundWindow() };
        let due = full
            || fg != self.last_fg
            || self.last_fs_check.elapsed() >= Duration::from_secs(1);
        if due {
            self.last_fg = fg;
            self.last_fs_check = Instant::now();
            let guard = fullscreen::FullscreenGuard::detect();
            for ov in self.overlays.values_mut() {
                let hide = guard.hides(&ov.taskbar);
                ov.set_fullscreen_hidden(hide);
            }
        }
        if !full {
            for ov in self.overlays.values_mut() {
                ov.update_hover_from_cursor();
                ov.ensure_on_top();
            }
        }
    }

    fn set_suppressed(&mut self, suppressed: bool) {
        if suppressed == self.left_aligned {
            return;
        }
        self.left_aligned = suppressed;
        for ov in self.overlays.values_mut() {
            ov.set_suppressed(suppressed);
        }
        crate::logi!("叠加层抑制: {suppressed}（任务栏靠左对齐）");
    }

    /// 后台查询回收站状态再回投结果。
    ///
    /// `SHQueryRecycleBinW(NULL)` 会遍历所有驱动器，机械盘休眠时可能阻塞数秒，
    /// 因此**不能**在消息循环里同步调用（否则 UI 卡死、图标迟迟不出现）。
    fn request_bin_refresh(&mut self, hwnd: HWND) {
        if self.bin_query_in_flight {
            return;
        }
        self.bin_query_in_flight = true;
        let target = hwnd.0 as isize;
        std::thread::spawn(move || {
            let state = recycle_state::query();
            // tag: 0 = 空, 1 = 非空, 2 = 查询失败（保持现状）
            let (tag, size) = match state {
                Some(s) if s.empty => (0usize, s.size),
                Some(s) => (1, s.size),
                None => (2, 0),
            };
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(target as *mut core::ffi::c_void)),
                    BIN_RESULT_MSG,
                    WPARAM(tag),
                    LPARAM(size as isize),
                );
            }
        });
    }

    fn apply_bin_result(&mut self, tag: usize, size: i64) {
        self.bin_query_in_flight = false;
        if tag == 2 {
            return;
        }
        let empty = tag == 0;
        let size = size.max(0);
        if empty == self.bin.empty && size == self.bin.size {
            return;
        }
        self.bin = BinStatus {
            empty,
            count: if empty { 0 } else { self.bin.count.max(1) },
            size,
        };
        for ov in self.overlays.values_mut() {
            ov.set_bin_state(empty, size);
        }
        crate::logi!("回收站状态变化: empty={empty} size={size}");
    }

    // ---------- 自动清理 ----------

    fn maybe_run_cleanup(&mut self, hwnd: HWND) {
        let (days, last_date) = {
            let cfg = self.cfg.borrow();
            (cfg.cleanup_days, cfg.last_cleanup_date)
        };
        if days == 0 || self.cleanup_in_flight {
            return;
        }
        let now = unsafe { GetLocalTime() };
        if cleanup::is_due(last_date, now) {
            self.start_cleanup(hwnd, days, false);
        }
    }

    fn start_cleanup(&mut self, hwnd: HWND, days: u32, manual: bool) {
        if self.cleanup_in_flight {
            if manual {
                ops::info(hwnd, "清理正在进行中，请稍候。", "recyclebin-on-taskbar");
            }
            return;
        }
        self.cleanup_in_flight = true;
        let target = hwnd.0 as isize;
        crate::logi!("开始清理回收站：保留 {days} 天（manual={manual}）");
        std::thread::spawn(move || {
            let com = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
            let result = cleanup::cleanup_older_than(days);
            if com.is_ok() {
                unsafe { CoUninitialize() };
            }
            let boxed: Box<std::result::Result<CleanupReport, String>> = Box::new(result);
            let ptr = Box::into_raw(boxed) as isize;
            let posted = unsafe {
                PostMessageW(
                    Some(HWND(target as *mut core::ffi::c_void)),
                    CLEANUP_RESULT_MSG,
                    WPARAM(manual as usize),
                    LPARAM(ptr),
                )
            }
            .is_ok();
            if !posted {
                unsafe {
                    drop(Box::from_raw(
                        ptr as *mut std::result::Result<CleanupReport, String>,
                    ));
                }
            }
        });
    }

    fn on_cleanup_result(
        &mut self,
        hwnd: HWND,
        manual: bool,
        result: std::result::Result<CleanupReport, String>,
    ) {
        self.cleanup_in_flight = false;
        let today = cleanup::date_key(unsafe { GetLocalTime() });
        match result {
            Ok(report) => {
                {
                    let mut cfg = self.cfg.borrow_mut();
                    cfg.last_cleanup_date = today;
                    cfg.last_cleanup_deleted = report.deleted.min(u32::MAX as usize) as u32;
                    cfg.last_cleanup_failed = report.failed.min(u32::MAX as usize) as u32;
                    cfg.save();
                }
                crate::logi!(
                    "清理完成：候选={} 删除={} 无日期跳过={} 失败={} 释放={} 中止={}",
                    report.candidates,
                    report.deleted,
                    report.skipped_unknown,
                    report.failed,
                    report.freed_bytes,
                    report.aborted
                );
                if report.deleted > 0 {
                    self.request_bin_refresh(hwnd);
                }
                if manual {
                    ops::info(
                        hwnd,
                        &format!(
                            "清理完成。\n\n符合条件：{} 项\n已永久删除：{} 项\n无删除时间而跳过：{} 项\n删除失败：{} 项\n释放空间：{}",
                            report.candidates,
                            report.deleted,
                            report.skipped_unknown,
                            report.failed,
                            size_label::format_size(report.freed_bytes)
                        ),
                        "recyclebin-on-taskbar",
                    );
                } else if report.deleted > 0 || report.failed > 0 {
                    if let Some(tray) = &self.tray {
                        tray.balloon(
                            "自动清理完成",
                            &format!(
                                "已永久删除 {} 项，释放 {}；失败 {} 项。",
                                report.deleted,
                                size_label::format_size(report.freed_bytes),
                                report.failed
                            ),
                            report.failed > 0,
                        );
                    }
                }
            }
            Err(e) => {
                {
                    let mut cfg = self.cfg.borrow_mut();
                    cfg.last_cleanup_date = today;
                    cfg.last_cleanup_deleted = 0;
                    cfg.last_cleanup_failed = 1;
                    cfg.save();
                }
                crate::logw!("清理失败: {e}");
                if manual {
                    ops::info(
                        hwnd,
                        &format!("清理失败：\n\n{e}"),
                        "recyclebin-on-taskbar",
                    );
                } else if let Some(tray) = &self.tray {
                    tray.balloon("自动清理失败", &e, true);
                }
            }
        }
    }

    fn relayout_all(&mut self) {
        for ov in self.overlays.values_mut() {
            unsafe {
                let _ = PostMessageW(Some(ov.hwnd), WM_RELAYOUT, WPARAM(0), LPARAM(0));
            }
        }
    }

    // ---------- 对齐守护 ----------

    fn check_alignment(&mut self, hwnd: HWND) {
        let left = config::is_taskbar_left_aligned();
        self.set_suppressed(left);
        if !left {
            return;
        }

        let mode = self.cfg.borrow().align_guard;
        if mode == AlignGuard::Off {
            return;
        }

        let cooldown = Duration::from_secs(self.cfg.borrow().align_prompt_cooldown_secs as u64);
        if let Some(t) = self.last_align_warn {
            if t.elapsed() < cooldown {
                return;
            }
        }
        self.last_align_warn = Some(Instant::now());

        if mode == AlignGuard::AutoFix {
            config::set_taskbar_center();
            crate::logi!("对齐守护：已写回 TaskbarAl=1，等待资源管理器重启生效");
            if let Some(tray) = &self.tray {
                tray.balloon(
                    "已恢复任务栏居中",
                    "回收站图标需要任务栏居中。重启资源管理器后生效（托盘菜单可一键重启）。",
                    false,
                );
            }
        } else if let Some(tray) = &self.tray {
            tray.balloon(
                "任务栏对齐方式已改为「靠左」",
                "recyclebin-on-taskbar 的回收站图标需要任务栏居中，已暂时隐藏图标。"
            , true);
        }

        let _ = hwnd;
    }

    // ---------- 托盘菜单 ----------

    fn show_menu(&mut self, hwnd: HWND) {
        let mut pt = POINT::default();
        unsafe {
            let _ = GetCursorPos(&mut pt);
        }

        let cfg = self.cfg.borrow().clone();
        let autostart = startup::is_enabled();
        let Some(hmenu) = build_tray_menu(&cfg, autostart) else {
            return;
        };
        unsafe {
            let _ = SetForegroundWindow(hwnd);
        }
        let cmd = unsafe {
            TrackPopupMenuEx(
                hmenu,
                (TPM_RETURNCMD | TPM_RIGHTBUTTON).0,
                pt.x,
                pt.y,
                hwnd,
                None,
            )
        };
        unsafe {
            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
            let _ = DestroyMenu(hmenu);
        }

        let id = cmd.0 as usize;
        if id != 0 {
            self.handle_menu(hwnd, id);
        }
    }

    fn handle_menu(&mut self, hwnd: HWND, id: usize) {
        crate::logi!("托盘菜单命令: {id}");
        match id {
            ID_SHOW_BIN => {
                let mut cfg = self.cfg.borrow_mut();
                cfg.show_recycle_bin = !cfg.show_recycle_bin;
                cfg.save();
                let show = cfg.show_recycle_bin;
                drop(cfg);
                for ov in self.overlays.values_mut() {
                    ov.reload_config_visibility();
                }
                crate::logi!("显示回收站图标: {show}");
            }
            ID_SHOW_BIN_SIZE => {
                let mut cfg = self.cfg.borrow_mut();
                cfg.show_bin_size = !cfg.show_bin_size;
                cfg.save();
                let show = cfg.show_bin_size;
                drop(cfg);
                for ov in self.overlays.values_mut() {
                    ov.reload_config();
                }
                crate::logi!("显示回收站占用空间: {show}");
            }
            ID_CLEANUP_OFF => {
                {
                    let mut cfg = self.cfg.borrow_mut();
                    cfg.cleanup_days = 0;
                    cfg.save();
                }
                crate::logi!("自动清理已关闭");
            }
            ID_CLEANUP_7 | ID_CLEANUP_30 | ID_CLEANUP_90 => {
                let days = match id {
                    ID_CLEANUP_7 => 7,
                    ID_CLEANUP_30 => 30,
                    _ => 90,
                };
                let was = self.cfg.borrow().cleanup_days;
                if was == days {
                    return;
                }
                let msg = format!(
                    "将自动清理回收站中删除时间超过 {days} 天的项目。\n\n这些项目会被永久删除，无法撤销。\n\n每天 03:00 检查一次；错过会在下次启动或唤醒后补跑。\n\n启用自动清理吗？"
                );
                if !ops::confirm(hwnd, &msg, "recyclebin-on-taskbar") {
                    return;
                }
                {
                    let mut cfg = self.cfg.borrow_mut();
                    cfg.cleanup_days = days;
                    if was == 0 {
                        // 首次启用从下一个计划时间开始，避免刚打开就立即删除。
                        cfg.last_cleanup_date = cleanup::date_key(unsafe { GetLocalTime() });
                    }
                    cfg.save();
                }
                crate::logi!("自动清理保留天数: {days}");
            }
            ID_CLEANUP_NOW => {
                let days = self.cfg.borrow().cleanup_days;
                if days == 0 {
                    ops::info(
                        hwnd,
                        "请先在「自动清理」中选择保留 7/30/90 天。",
                        "recyclebin-on-taskbar",
                    );
                    return;
                }
                let msg = format!(
                    "将永久删除回收站中删除时间超过 {days} 天的项目，无法撤销。\n\n现在开始清理吗？"
                );
                if ops::confirm(hwnd, &msg, "recyclebin-on-taskbar") {
                    self.start_cleanup(hwnd, days, true);
                }
            }
            ID_AUTOSTART => {
                let want = !startup::is_enabled();
                let ok = startup::set_enabled(want);
                crate::logi!("开机自启: {want} (ok={ok})");
            }
            ID_ALIGN_OFF | ID_ALIGN_PROMPT | ID_ALIGN_AUTO => {
                let mode = match id {
                    ID_ALIGN_OFF => AlignGuard::Off,
                    ID_ALIGN_AUTO => AlignGuard::AutoFix,
                    _ => AlignGuard::Prompt,
                };
                {
                    let mut cfg = self.cfg.borrow_mut();
                    cfg.align_guard = mode;
                    cfg.save();
                }
                crate::logi!("对齐守护模式: {mode:?}");
                self.last_align_warn = None;
                self.check_alignment(hwnd);
            }
            ID_APPLY_CENTER => {
                config::set_taskbar_center();
                if ops::confirm(
                    hwnd,
                    "已把任务栏对齐方式设为「居中」。\n\n需要重启资源管理器才能生效（屏幕会短暂闪烁）。现在重启吗？",
                    "recyclebin-on-taskbar",
                ) {
                    ops::restart_explorer();
                }
            }
            ID_EXPORT_DIAG => match crate::diagnostics::export() {
                Ok(p) => ops::info(
                    hwnd,
                    &format!("诊断报告已生成：\n\n{}", p.display()),
                    "recyclebin-on-taskbar",
                ),
                Err(e) => ops::info(hwnd, &format!("导出诊断失败：\n\n{e}"), "recyclebin-on-taskbar"),
            },
            ID_OPEN_BIN => ops::open_recycle_bin(),
            ID_RESTART_EXPLORER => {
                if ops::confirm(
                    hwnd,
                    "将强制结束并重启 explorer.exe，屏幕会短暂闪烁。继续吗？",
                    "recyclebin-on-taskbar",
                ) {
                    ops::restart_explorer();
                }
            }
            ID_OPEN_LOG => ops::open_folder(&data_dir()),
            ID_ABOUT => ops::info(
                hwnd,
                &format!(
                    "recyclebin-on-taskbar {}\n\n把回收站放到任务栏最左侧。\n\n日志：{}",
                    env!("CARGO_PKG_VERSION"),
                    data_dir().display()
                ),
                "关于 recyclebin-on-taskbar",
            ),
            ID_EXIT => unsafe {
                let _ = DestroyWindow(hwnd);
            },
            _ => {}
        }
    }

    // ---------- 事件 ----------

    fn on_tick(&mut self, hwnd: HWND) {
        // 启动反馈光标由 shell 在 CreateProcess 之后异步设置，进程内第一次调用
        // 可能早于它生效；因此启动后的前几秒（24 × 250 ms）每个 tick 都再结束一次。
        if self.startup_dismiss_left > 0 {
            self.startup_dismiss_left -= 1;
            dismiss_startup_feedback();
        }
        for ov in self.overlays.values_mut() {
            ov.fix_busy_cursor();
        }
        self.tick = self.tick.wrapping_add(1);
        let full = self.tick % FULL_SCAN_EVERY == 0;
        self.sync_taskbars(full);
        self.update_input_timer(hwnd);

        if full {
            // 回收站变化主要靠 SHChangeNotify 事件；这里只做兜底：
            // 注册失败时每 10 s 轮询，注册成功时每 60 s 校验一次。
            let fallback = self.notify_reg == 0;
            if fallback || self.tick % (FULL_SCAN_EVERY * 6) == 0 {
                self.request_bin_refresh(hwnd);
            }
            self.check_alignment(hwnd);
            self.maybe_run_cleanup(hwnd);
        }
    }

    fn on_taskbar_created(&mut self, hwnd: HWND) {
        crate::logi!("收到 TaskbarCreated（explorer 重启）");
        if let Some(tray) = &self.tray {
            tray.readd();
        }
        self.sync_taskbars(true);
        self.request_bin_refresh(hwnd);
    }

    fn cleanup(&mut self) {
        if self.zorder_hook.0 != std::ptr::null_mut() {
            unsafe {
                let _ = UnhookWinEvent(self.zorder_hook);
            }
            self.zorder_hook = HWINEVENTHOOK(std::ptr::null_mut());
        }
        if let Some(mut tray) = self.tray.take() {
            tray.remove();
        }
        self.overlays.clear();
        if self.notify_reg != 0 {
            unsafe {
                let _ = SHChangeNotifyDeregister(self.notify_reg);
            }
            self.notify_reg = 0;
        }
    }
}

/// 结束 Windows 的启动反馈光标（`IDC_APPSTARTING`，箭头 + 转圈）。
///
/// 由 shell 启动的 GUI 进程会带 `STARTF_FORCEONFEEDBACK`。微软文档说系统在进程
/// **第一次调用 `GetMessage`** 后关闭反馈光标；但反馈状态是 shell 在 `CreateProcess`
/// 之后异步设置的，第一次 `GetMessage` 可能早于它生效，之后系统不再理会后续调用，
/// 反馈光标只能等兜底超时（实测约 3–5 s）才消失，表现为首次悬停图标时一直转圈。
/// 向本线程投递一条 `WM_NULL` 并用 `GetMessage` 取出它，再次告知系统"启动完成"
/// （仅 `PeekMessage` 不够）；启动后的前几个 tick 会重复调用以覆盖这个竞态。
fn dismiss_startup_feedback() {
    unsafe {
        if PostThreadMessageW(GetCurrentThreadId(), WM_NULL, WPARAM(0), LPARAM(0)).is_ok() {
            let mut msg = MSG::default();
            // 只取 WM_NULL，避免误吞其它待处理消息；刚投递的消息已在队列里，不会阻塞
            let _ = GetMessageW(&mut msg, None, WM_NULL, WM_NULL);
        }
    }
}

/// z 序事件回调需要投递到的消息窗口（只在主线程读写）
static ZORDER_TARGET: std::sync::atomic::AtomicIsize = std::sync::atomic::AtomicIsize::new(0);

unsafe extern "system" fn zorder_proc(
    _hook: HWINEVENTHOOK,
    event: u32,
    _hwnd: HWND,
    _idobject: i32,
    _idchild: i32,
    _thread: u32,
    _time: u32,
) {
    if event != EVENT_OBJECT_REORDER {
        return;
    }
    let raw = ZORDER_TARGET.load(std::sync::atomic::Ordering::Relaxed);
    if raw == 0 {
        return;
    }
    // 回调在安装线程执行；改成投递消息，避免在回调里改窗口状态
    unsafe {
        let _ = PostMessageW(
            Some(HWND(raw as *mut core::ffi::c_void)),
            ZORDER_MSG,
            WPARAM(0),
            LPARAM(0),
        );
    }
}

unsafe extern "system" fn msg_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let app = &mut *ptr;

    if msg == app.taskbar_msg && msg != 0 {
        app.on_taskbar_created(hwnd);
        return LRESULT(0);
    }

    match msg {
        TRAY_MSG => {
            let ev = (lp.0 as u32) & 0xFFFF;
            match ev {
                WM_RBUTTONUP | WM_CONTEXTMENU => app.show_menu(hwnd),
                WM_LBUTTONUP => ops::open_recycle_bin(),
                WM_LBUTTONDBLCLK => ops::open_recycle_bin(),
                _ => {}
            }
            LRESULT(0)
        }
        SHCN_MSG => {
            app.request_bin_refresh(hwnd);
            LRESULT(0)
        }
        BIN_RESULT_MSG => {
            app.apply_bin_result(wp.0, lp.0 as i64);
            LRESULT(0)
        }
        CLEANUP_RESULT_MSG => {
            let manual = wp.0 != 0;
            let ptr = lp.0 as *mut std::result::Result<CleanupReport, String>;
            let result = if ptr.is_null() {
                Err("清理结果为空".to_string())
            } else {
                unsafe { *Box::from_raw(ptr) }
            };
            app.on_cleanup_result(hwnd, manual, result);
            LRESULT(0)
        }
        ZORDER_MSG => {
            for ov in app.overlays.values_mut() {
                ov.ensure_on_top();
            }
            LRESULT(0)
        }
        RELOAD_CONFIG_MSG => {
            let loaded = Config::load();
            crate::logi!("外部配置变更，重新加载");
            *app.cfg.borrow_mut() = loaded;
            app.relayout_all();
            app.maybe_run_cleanup(hwnd);
            LRESULT(0)
        }
        SHOW_MENU_MSG => {
            app.show_menu(hwnd);
            LRESULT(0)
        }
        RUN_COMMAND_MSG => {
            app.handle_menu(hwnd, wp.0 as usize);
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == TIMER_ID {
                app.on_tick(hwnd);
            } else if wp.0 == INPUT_TIMER_ID {
                for ov in app.overlays.values_mut() {
                    ov.poll_input();
                }
            }
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            app.relayout_all();
            LRESULT(0)
        }
        WM_CLOSE | WM_ENDSESSION => {
            let _ = DestroyWindow(hwnd);
            LRESULT(0)
        }
        WM_DESTROY => {
            app.cleanup();
            PostQuitMessage(0);
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

pub fn run(cfg: Config, silent: bool) -> Result<()> {
    let cfg = Rc::new(RefCell::new(cfg));

    unsafe {
        let hinst = GetModuleHandleW(PCWSTR::null())?;
        let cls = w("RecycleBinOnTaskbarMsg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(msg_proc),
            hInstance: HINSTANCE(hinst.0),
            lpszClassName: pcw(&cls),
            // 给窗口类一个标准箭头光标，避免客户区光标落回系统默认值。
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);

        let hwnd = CreateWindowExW(
            WS_EX_TOOLWINDOW,
            pcw(&cls),
            pcw(&cls),
            WS_POPUP,
            0,
            0,
            0,
            0,
            None,
            None,
            Some(HINSTANCE(hinst.0)),
            None,
        )?;

        let mut app = Box::new(App::new(cfg.clone()));
        app.taskbar_msg = RegisterWindowMessageW(pcw(&w("TaskbarCreated")));
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *app as *mut App as isize);

        // z 序变化即时通知：TranslucentTB / explorer 把任务栏提到上层时立刻修正
        ZORDER_TARGET.store(hwnd.0 as isize, std::sync::atomic::Ordering::Relaxed);
        let hook = SetWinEventHook(
            EVENT_OBJECT_REORDER,
            EVENT_OBJECT_REORDER,
            None,
            Some(zorder_proc),
            0,
            0,
            WINEVENT_OUTOFCONTEXT | WINEVENT_SKIPOWNPROCESS,
        );
        app.zorder_hook = hook;
        if hook.0.is_null() {
            crate::logw!("SetWinEventHook 安装失败，仅靠 250ms 轮询守护 z 序");
        }

        app.sync_taskbars(true);
        app.check_alignment(hwnd);
        // 首屏图标已渲染，回收站状态异步补上（避免机械盘唤醒时卡住启动）
        app.request_bin_refresh(hwnd);

        match Tray::create(hwnd, TRAY_MSG, "recyclebin-on-taskbar：回收站已放到任务栏最左侧") {
            Some(tray) => {
                app.tray = Some(tray);
                if !silent {
                    if let Some(t) = &app.tray {
                        t.balloon(
                            "recyclebin-on-taskbar 已启动",
                            "回收站图标已出现在任务栏最左侧。右键托盘图标可打开菜单。",
                            false,
                        );
                    }
                }
            }
            None => crate::logw!("托盘图标创建失败（功能仍可用）"),
        }
        app.maybe_run_cleanup(hwnd);

        // 回收站变化订阅
        let entry = SHChangeNotifyEntry {
            pidl: std::ptr::null_mut(),
            fRecursive: BOOL(1),
        };
        app.notify_reg = SHChangeNotifyRegister(
            hwnd,
            SHCNRF_ShellLevel,
            (SHCNE_UPDATEDIR.0 | SHCNE_UPDATEITEM.0) as i32,
            SHCN_MSG,
            1,
            &entry,
        ) as u32;
        if app.notify_reg == 0 {
            crate::logw!("SHChangeNotifyRegister 失败，回退为 2s 轮询");
        }

        SetTimer(Some(hwnd), TIMER_ID, TIMER_MS, None);
        crate::logi!("已启动：任务栏数量={}", app.overlays.len());

        // 告知系统"启动完成"，立刻结束启动反馈光标（之后的前几个 tick 还会重试）
        dismiss_startup_feedback();

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(Some(hwnd), TIMER_ID);
        let _ = KillTimer(Some(hwnd), INPUT_TIMER_ID);
        drop(app);
    }

    crate::logi!("=== recyclebin-on-taskbar 退出 ===");
    Ok(())
}
