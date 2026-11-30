//! 应用主控：消息窗口、托盘、任务栏同步、对齐守护

use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, Result, BOOL};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Shell::{
    SHChangeNotifyDeregister, SHChangeNotifyEntry, SHChangeNotifyRegister, SHCNE_UPDATEDIR,
    SHCNE_UPDATEITEM, SHCNRF_ShellLevel,
};
use windows::Win32::UI::Accessibility::{SetWinEventHook, UnhookWinEvent, HWINEVENTHOOK};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::{self, AlignGuard, Config};
use crate::hook_ctl;
use crate::platform::{startup, taskbar};
use crate::shell::{ops, recycle_state};
use crate::tray::Tray;
use crate::ui::recycle_overlay::{Overlay, WM_RELAYOUT};
use crate::util::{data_dir, pcw, w};

pub const TRAY_MSG: u32 = WM_APP + 1;
pub const SHOW_MENU_MSG: u32 = WM_APP + 2;
/// 设置窗口等 UI 把命令转发给主窗口
pub const RUN_COMMAND_MSG: u32 = WM_APP + 6;
pub const BIN_RESULT_MSG: u32 = WM_APP + 3;
/// z 序发生变化的通知（来自 SetWinEventHook 回调，跨线程投递）
pub const ZORDER_MSG: u32 = WM_APP + 4;
/// 外部改写了注册表配置，让运行中的实例重新加载并重排
pub const RELOAD_CONFIG_MSG: u32 = WM_APP + 5;
const SHCN_MSG: u32 = WM_APP + 10;
const TIMER_ID: usize = 1;
const TIMER_MS: u32 = 250;
const INPUT_TIMER_ID: usize = 2;
const INPUT_TIMER_MS: u32 = 30;
const FULL_SCAN_EVERY: u32 = 40; // 40 × 250ms = 10s（explorer 重启由 TaskbarCreated 兜底）

pub(crate) const ID_SHOW_BIN: usize = 100;
pub(crate) const ID_AUTOSTART: usize = 101;
pub(crate) const ID_ALIGN_OFF: usize = 110;
pub(crate) const ID_ALIGN_PROMPT: usize = 111;
pub(crate) const ID_ALIGN_AUTO: usize = 112;
pub(crate) const ID_APPLY_CENTER: usize = 113;
pub(crate) const ID_SIZE_SMALL: usize = 150;
pub(crate) const ID_SIZE_MEDIUM: usize = 151;
pub(crate) const ID_SIZE_LARGE: usize = 152;
pub(crate) const ID_SIZE_UNSUPPORTED: usize = 153;
pub(crate) const ID_ICONSCALE_80: usize = 160;
pub(crate) const ID_ICONSCALE_100: usize = 161;
pub(crate) const ID_ICONSCALE_120: usize = 162;
pub(crate) const ID_ICONSCALE_150: usize = 163;
pub(crate) const ID_TS_SCALE_80: usize = 170;
pub(crate) const ID_TS_SCALE_100: usize = 171;
pub(crate) const ID_TS_SCALE_125: usize = 172;
pub(crate) const ID_TS_SCALE_150: usize = 173;
pub(crate) const ID_OPEN_BIN: usize = 120;
pub(crate) const ID_RESTART_EXPLORER: usize = 121;
pub(crate) const ID_OPEN_LOG: usize = 122;
pub(crate) const ID_ABOUT: usize = 130;
pub(crate) const ID_EXIT: usize = 199;
pub(crate) const ID_OPEN_SETTINGS: usize = 180;
pub(crate) const ID_EXPORT_DIAG: usize = 181;

pub struct App {
    cfg: Rc<RefCell<Config>>,
    overlays: HashMap<isize, Box<Overlay>>,
    tray: Option<Tray>,
    bin_empty: bool,
    last_align_warn: Option<Instant>,
    taskbar_msg: u32,
    notify_reg: u32,
    tick: u32,
    left_aligned: bool,
    input_timer_on: bool,
    bin_query_in_flight: bool,
    zorder_hook: HWINEVENTHOOK,
}

fn menu_add(hmenu: HMENU, flags: MENU_ITEM_FLAGS, id: usize, text: &str) {
    let tw = w(text);
    unsafe {
        let _ = AppendMenuW(hmenu, flags, id, pcw(&tw));
    }
}

/// 应用任务栏倍率；遇到未知 Windows build 时先问用户是否联网取符号。
///
/// 这是 hybrid 策略的最后一环：内置偏移表 → 注册表缓存 → 联网下载 PDB。
pub(crate) fn apply_taskbar_scale(hwnd: HWND, scale: f32) -> std::result::Result<String, String> {
    match hook_ctl::set_scale(scale, false) {
        Ok(msg) => Ok(msg),
        Err(hook_ctl::ScaleError::NeedDownload(ver)) => {
            let yes = ops::confirm(
                hwnd,
                &format!(
                    "当前 Windows 的 Taskbar.View 版本是 {ver}，本程序还没有它的内置偏移表。\n\n\
                     可以从 Microsoft 公开符号服务器下载该版本的调试符号（约几十 MB，只需一次，\
                     缓存到 %LOCALAPPDATA%\\BetterTaskbar\\symbols），用来算出需要的函数地址。\n\n\
                     现在下载吗？"
                ),
                "better-taskbar",
            );
            if !yes {
                return Err("已取消（该 Windows build 需要联网获取符号后才能调尺寸）".into());
            }
            hook_ctl::set_scale(scale, true).map_err(|e| e.to_string())
        }
        Err(e) => Err(e.to_string()),
    }
}

/// 构建托盘菜单（独立成函数，便于自检枚举菜单项）
pub(crate) fn build_tray_menu(cfg: &Config, autostart: bool, hook_active: bool) -> Option<HMENU> {
    let Ok(hmenu) = (unsafe { CreatePopupMenu() }) else {
        return None;
    };

    unsafe {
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
        let sub = CreatePopupMenu().unwrap_or_default();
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
        // Phase 3：任务栏本体尺寸。Windows 11 已移除该设置，这里只如实说明状态。
        if config::taskbar_si_supported() {
            let size_sub = CreatePopupMenu().unwrap_or_default();
            let cur_si = config::current_taskbar_size();
            for (id, si, label) in [
                (ID_SIZE_SMALL, 0u32, "小"),
                (ID_SIZE_MEDIUM, 1u32, "中"),
                (ID_SIZE_LARGE, 2u32, "大"),
            ] {
                menu_add(
                    size_sub,
                    if cur_si == si {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    },
                    id,
                    label,
                );
            }
            menu_add(hmenu, MF_POPUP, size_sub.0 as usize, "任务栏尺寸（需重启 explorer）");
        } else {
            // Windows 11：走 Phase 3b 的注入 hook，倍率连续可调
            let ts_sub = CreatePopupMenu().unwrap_or_default();
            let cur_ts = (cfg.taskbar_scale * 100.0).round() as u32;
            for (id, pct) in [
                (ID_TS_SCALE_80, 80u32),
                (ID_TS_SCALE_100, 100),
                (ID_TS_SCALE_125, 125),
                (ID_TS_SCALE_150, 150),
            ] {
                let label = if pct == 100 {
                    "1.0x（系统默认，不注入）".to_string()
                } else {
                    format!("{:.2}x", pct as f32 / 100.0)
                };
                menu_add(
                    ts_sub,
                    if cur_ts == pct {
                        MF_STRING | MF_CHECKED
                    } else {
                        MF_STRING
                    },
                    id,
                    &label,
                );
            }
            let title = if hook_active {
                "任务栏尺寸（注入 hook 中）"
            } else {
                "任务栏尺寸（需注入 explorer）"
            };
            menu_add(hmenu, MF_POPUP, ts_sub.0 as usize, title);
        }
        // Phase 3：自绘元素（回收站图标）独立缩放，即时生效
        let scale_sub = CreatePopupMenu().unwrap_or_default();
        let cur_scale = (cfg.icon_scale * 100.0).round() as u32;
        for (id, pct) in [
            (ID_ICONSCALE_80, 80u32),
            (ID_ICONSCALE_100, 100),
            (ID_ICONSCALE_120, 120),
            (ID_ICONSCALE_150, 150),
        ] {
            menu_add(
                scale_sub,
                if cur_scale == pct {
                    MF_STRING | MF_CHECKED
                } else {
                    MF_STRING
                },
                id,
                &format!("{:.1}x", pct as f32 / 100.0),
            );
        }
        menu_add(hmenu, MF_POPUP, scale_sub.0 as usize, "回收站图标缩放");
        menu_add(hmenu, MF_SEPARATOR, 0, "");
        menu_add(hmenu, MF_STRING, ID_OPEN_BIN, "打开回收站");
        menu_add(hmenu, MF_STRING, ID_RESTART_EXPLORER, "重启资源管理器…");
        menu_add(hmenu, MF_STRING, ID_OPEN_LOG, "打开日志文件夹");
        menu_add(hmenu, MF_SEPARATOR, 0, "");
        menu_add(hmenu, MF_STRING, ID_OPEN_SETTINGS, "设置…");
        menu_add(hmenu, MF_STRING, ID_EXPORT_DIAG, "导出诊断…");
        menu_add(hmenu, MF_STRING, ID_ABOUT, "关于 better-taskbar");
        menu_add(hmenu, MF_STRING, ID_EXIT, "退出");
    }

    Some(hmenu)
}
impl App {
    fn new(cfg: Rc<RefCell<Config>>) -> Self {
        Self {
            cfg,
            overlays: HashMap::new(),
            tray: None,
            bin_empty: false,
            last_align_warn: None,
            taskbar_msg: 0,
            notify_reg: 0,
            tick: 0,
            left_aligned: config::is_taskbar_left_aligned(),
            input_timer_on: false,
            bin_query_in_flight: false,
            zorder_hook: HWINEVENTHOOK(std::ptr::null_mut()),
        }
    }

    /// 光标是否接近任一任务栏（决定是否启用 30ms 快速轮询）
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
                    None => match Overlay::create(info, self.cfg.clone(), self.bin_empty) {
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
            let state = recycle_state::is_empty_opt();
            // tag: 0 = 空, 1 = 非空, 2 = 查询失败（保持现状）
            let tag = match state {
                Some(true) => 0usize,
                Some(false) => 1,
                None => 2,
            };
            unsafe {
                let _ = PostMessageW(
                    Some(HWND(target as *mut core::ffi::c_void)),
                    BIN_RESULT_MSG,
                    WPARAM(tag),
                    LPARAM(0),
                );
            }
        });
    }

    fn apply_bin_result(&mut self, tag: usize) {
        self.bin_query_in_flight = false;
        if tag == 2 {
            return;
        }
        let empty = tag == 0;
        if empty == self.bin_empty {
            return;
        }
        self.bin_empty = empty;
        for ov in self.overlays.values_mut() {
            ov.set_bin_empty(empty);
        }
        crate::logi!("回收站状态变化: empty={empty}");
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
                "better-taskbar 的回收站图标需要任务栏居中，已暂时隐藏图标。"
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
        let Some(hmenu) = build_tray_menu(&cfg, autostart, hook_ctl::is_active()) else {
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
                    "better-taskbar",
                ) {
                    ops::restart_explorer();
                }
            }
            ID_SIZE_SMALL | ID_SIZE_MEDIUM | ID_SIZE_LARGE => {
                let si = match id {
                    ID_SIZE_SMALL => 0u32,
                    ID_SIZE_LARGE => 2,
                    _ => 1,
                };
                let label = match si {
                    0 => "小",
                    2 => "大",
                    _ => "中",
                };
                if !config::set_taskbar_size(si) {
                    crate::logi!("任务栏尺寸已是「{label}」，无需改动");
                    return;
                }
                crate::logi!("任务栏尺寸 -> {label}（TaskbarSi={si}），需重启 explorer 生效");
                if ops::confirm(
                    hwnd,
                    &format!(
                        "已把任务栏尺寸设为「{label}」。\n\n需要重启资源管理器才能生效（屏幕会短暂闪烁）。现在重启吗？"
                    ),
                    "better-taskbar",
                ) {
                    ops::restart_explorer();
                }
            }
            ID_TS_SCALE_80 | ID_TS_SCALE_100 | ID_TS_SCALE_125 | ID_TS_SCALE_150 => {
                let pct = match id {
                    ID_TS_SCALE_80 => 80u32,
                    ID_TS_SCALE_125 => 125,
                    ID_TS_SCALE_150 => 150,
                    _ => 100,
                };
                let scale = pct as f32 / 100.0;
                {
                    let mut cfg = self.cfg.borrow_mut();
                    cfg.taskbar_scale = scale;
                    cfg.save();
                }
                match apply_taskbar_scale(hwnd, scale) {
                    Ok(msg) => crate::logi!("任务栏尺寸 {pct}%: {msg}"),
                    Err(e) => {
                        crate::logi!("任务栏尺寸 {pct}% 失败: {e}");
                        ops::info(hwnd, &format!("调整任务栏尺寸失败：\n\n{e}"), "better-taskbar");
                    }
                }
            }
            ID_ICONSCALE_80 | ID_ICONSCALE_100 | ID_ICONSCALE_120 | ID_ICONSCALE_150 => {
                let pct = match id {
                    ID_ICONSCALE_80 => 80u32,
                    ID_ICONSCALE_120 => 120,
                    ID_ICONSCALE_150 => 150,
                    _ => 100,
                };
                {
                    let mut cfg = self.cfg.borrow_mut();
                    cfg.icon_scale = pct as f32 / 100.0;
                    cfg.save();
                }
                // 尺寸变了要立刻重排叠加层，而不是等下一次设置变更
                self.relayout_all();
                crate::logi!("回收站图标缩放: {pct}%");
            }
            ID_OPEN_SETTINGS => crate::ui::settings::open(hwnd),
            ID_EXPORT_DIAG => match crate::diagnostics::export() {
                Ok(p) => ops::info(
                    hwnd,
                    &format!("诊断报告已生成：\n\n{}", p.display()),
                    "better-taskbar",
                ),
                Err(e) => ops::info(hwnd, &format!("导出诊断失败：\n\n{e}"), "better-taskbar"),
            },
            ID_OPEN_BIN => ops::open_recycle_bin(),
            ID_RESTART_EXPLORER => {
                if ops::confirm(
                    hwnd,
                    "将强制结束并重启 explorer.exe，屏幕会短暂闪烁。继续吗？",
                    "better-taskbar",
                ) {
                    ops::restart_explorer();
                }
            }
            ID_OPEN_LOG => ops::open_folder(&data_dir()),
            ID_ABOUT => ops::info(
                hwnd,
                &format!(
                    "better-taskbar {}\n\n把回收站放到任务栏最左侧。\n\n日志：{}",
                    env!("CARGO_PKG_VERSION"),
                    data_dir().display()
                ),
                "关于 better-taskbar",
            ),
            ID_EXIT => unsafe {
                let _ = DestroyWindow(hwnd);
            },
            _ => {}
        }
    }

    // ---------- 事件 ----------

    fn on_tick(&mut self, hwnd: HWND) {
        self.tick = self.tick.wrapping_add(1);
        let full = self.tick % FULL_SCAN_EVERY == 0;
        self.sync_taskbars(full);
        self.update_input_timer(hwnd);

        if full {
            self.request_bin_refresh(hwnd);
            self.check_alignment(hwnd);
        }
    }

    fn on_taskbar_created(&mut self, hwnd: HWND) {
        crate::logi!("收到 TaskbarCreated（explorer 重启）");
        if let Some(tray) = &self.tray {
            tray.readd();
        }
        // explorer 重启会丢掉注入的 hook；配置里还开着倍率就补回来
        let scale = self.cfg.borrow().taskbar_scale;
        if (scale - 1.0).abs() > f32::EPSILON {
            match hook_ctl::set_scale(scale, false) {
                Ok(msg) => crate::logi!("explorer 重启后重装 hook: {msg}"),
                Err(e) => crate::loge!("explorer 重启后重装 hook 失败: {e}"),
            }
        }
        self.sync_taskbars(true);
        self.request_bin_refresh(hwnd);
    }

    fn cleanup(&mut self) {
        // 退出时还原任务栏：hook 注入在 explorer 里，留着会让用户"关不掉"
        if hook_ctl::is_active() {
            match hook_ctl::disable() {
                Ok(()) => crate::logi!("退出时已还原任务栏尺寸"),
                Err(e) => crate::logw!("退出时还原任务栏失败: {e}"),
            }
        }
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
            app.apply_bin_result(wp.0);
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
            crate::logi!("外部配置变更，重新加载：icon_scale={}", loaded.icon_scale);
            *app.cfg.borrow_mut() = loaded;
            app.relayout_all();
            LRESULT(0)
        }
        SHOW_MENU_MSG => {
            app.show_menu(hwnd);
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
        let cls = w("BetterTaskbarMsg");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(msg_proc),
            hInstance: HINSTANCE(hinst.0),
            lpszClassName: pcw(&cls),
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

        match Tray::create(hwnd, TRAY_MSG, "better-taskbar：回收站已放到任务栏最左侧") {
            Some(tray) => {
                app.tray = Some(tray);
                if !silent {
                    if let Some(t) = &app.tray {
                        t.balloon(
                            "better-taskbar 已启动",
                            "回收站图标已出现在任务栏最左侧。右键托盘图标可打开菜单。",
                            false,
                        );
                    }
                }
            }
            None => crate::logw!("托盘图标创建失败（功能仍可用）"),
        }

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
        // 上次退出前开着倍率的话恢复它（explorer 可能在此期间重启过）
        let scale = app.cfg.borrow().taskbar_scale;
        if (scale - 1.0).abs() > f32::EPSILON {
            match hook_ctl::set_scale(scale, false) {
                Ok(msg) => crate::logi!("启动时恢复任务栏尺寸: {msg}"),
                Err(e) => crate::logw!("启动时恢复任务栏尺寸失败: {e}（在设置里重选一次即可）"),
            }
        }

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).as_bool() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }

        let _ = KillTimer(Some(hwnd), TIMER_ID);
        let _ = KillTimer(Some(hwnd), INPUT_TIMER_ID);
        drop(app);
    }

    crate::logi!("=== better-taskbar 退出 ===");
    Ok(())
}
