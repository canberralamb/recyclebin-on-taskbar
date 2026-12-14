//! 全屏窗口检测：无边框全屏程序（游戏、全屏视频等）会盖住任务栏，
//! 此时必须隐藏叠加层，否则回收站图标会悬浮在全屏窗口左下角。
//!
//! 判定思路（按每个任务栏所在的显示器分别判断）：
//! 1. 独占全屏（D3D）：`SHQueryUserNotificationState` 直接报告，且前台窗口占满该显示器；
//! 2. 无边框全屏：任务栏窗口通常仍在原位，只是被前台窗口盖住。对任务栏中心点做
//!    `WindowFromPoint` 命中测试，若命中的顶层窗口不是任务栏 / 桌面 / 本进程，
//!    且该窗口占满整个显示器，即视为任务栏被全屏窗口遮挡。
//!
//! 任务栏本身是 topmost：正常使用时命中测试一定返回任务栏，因此不会误隐藏。

use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, HMONITOR, MONITORINFO, MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::Shell::{SHQueryUserNotificationState, QUNS_RUNNING_D3D_FULL_SCREEN};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::platform::taskbar::TaskbarInfo;
use crate::util::from_wide;

/// 一次采样得到的前台窗口信息，供同一轮巡检里所有任务栏复用。
pub struct FullscreenGuard {
    fg: HWND,
    d3d_fullscreen: bool,
}

impl FullscreenGuard {
    pub fn detect() -> Self {
        let fg = unsafe { GetForegroundWindow() };
        let d3d_fullscreen = unsafe { SHQueryUserNotificationState() }
            .map(|s| s == QUNS_RUNNING_D3D_FULL_SCREEN)
            .unwrap_or(false);
        Self {
            fg,
            d3d_fullscreen,
        }
    }

    /// 该任务栏是否应因全屏窗口而隐藏叠加层。
    pub fn hides(&self, info: &TaskbarInfo) -> bool {
        if info.hwnd.is_invalid() {
            return false;
        }
        let monitor = unsafe { MonitorFromWindow(info.hwnd, MONITOR_DEFAULTTONEAREST) };
        if monitor.is_invalid() {
            return false;
        }

        // 1. 独占全屏：系统已报告，且前台窗口确实占满该显示器
        if self.d3d_fullscreen && !self.fg.is_invalid() && covers_monitor(self.fg, monitor) {
            return true;
        }

        // 2. 无边框全屏：任务栏中心点被一个占满显示器的窗口盖住
        match occluder_at_taskbar(info) {
            Some(occluder) => covers_monitor(occluder, monitor),
            None => false,
        }
    }
}

fn class_of(hwnd: HWND) -> String {
    let mut buf = [0u16; 256];
    let n = unsafe { GetClassNameW(hwnd, &mut buf) };
    if n <= 0 {
        String::new()
    } else {
        from_wide(&buf[..n as usize])
    }
}

/// 桌面 / 任务栏等 shell 窗口：它们盖住任务栏属于正常情况，不能据此隐藏图标。
fn is_shell_class(cls: &str) -> bool {
    matches!(
        cls,
        "Progman" | "WorkerW" | "Shell_TrayWnd" | "Shell_SecondaryTrayWnd"
    )
}

fn pid_of(hwnd: HWND) -> u32 {
    let mut pid = 0u32;
    unsafe {
        GetWindowThreadProcessId(hwnd, Some(&mut pid));
    }
    pid
}

/// 窗口矩形是否覆盖整个显示器（允许 2px 误差）。
fn covers_monitor(hwnd: HWND, monitor: HMONITOR) -> bool {
    if hwnd.is_invalid() || monitor.is_invalid() {
        return false;
    }
    if unsafe { IsIconic(hwnd) }.as_bool() || !unsafe { IsWindowVisible(hwnd) }.as_bool() {
        return false;
    }

    let mut wr = RECT::default();
    if unsafe { GetWindowRect(hwnd, &mut wr) }.is_err() {
        return false;
    }

    let mut mi = MONITORINFO {
        cbSize: std::mem::size_of::<MONITORINFO>() as u32,
        ..Default::default()
    };
    if !unsafe { GetMonitorInfoW(monitor, &mut mi) }.as_bool() {
        return false;
    }
    let m = mi.rcMonitor;

    const TOL: i32 = 2;
    wr.left <= m.left + TOL
        && wr.top <= m.top + TOL
        && wr.right >= m.right - TOL
        && wr.bottom >= m.bottom - TOL
}

/// 取任务栏中心点处真正会收到鼠标消息的顶层窗口。
/// 返回 `None` 表示任务栏可见（命中任务栏本身 / 桌面 / 本进程窗口）。
fn occluder_at_taskbar(info: &TaskbarInfo) -> Option<HWND> {
    let rc = info.appbar;
    let pt = POINT {
        x: (rc.left + rc.right) / 2,
        y: (rc.top + rc.bottom) / 2,
    };

    let at = unsafe { WindowFromPoint(pt) };
    if at.is_invalid() {
        return None;
    }

    // 子窗口统一折算到顶层窗口再判断
    let root = unsafe { GetAncestor(at, GA_ROOT) };
    let root = if root.is_invalid() { at } else { root };

    if root == info.hwnd || is_shell_class(&class_of(root)) {
        return None;
    }
    let own_pid = unsafe { GetCurrentProcessId() };
    let root_pid = pid_of(root);
    if root_pid == own_pid || (root_pid != 0 && root_pid == pid_of(info.hwnd)) {
        return None;
    }

    Some(root)
}
