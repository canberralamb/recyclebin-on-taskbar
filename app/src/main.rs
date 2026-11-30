//! better-taskbar 入口：单实例、DPI、崩溃兜底

#![windows_subsystem = "windows"]
#![allow(dead_code)]

mod app;
mod config;
mod diagnostics;
mod hook_ctl;
mod platform;
mod selftest;
mod shell;
mod symbols;
mod tray;
mod ui;
mod util;

use windows::Win32::Foundation::*;
use windows::Win32::System::Diagnostics::Debug::{
    SetUnhandledExceptionFilter, EXCEPTION_CONTINUE_SEARCH, EXCEPTION_POINTERS,
};
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::HiDpi::{
    SetProcessDpiAwarenessContext, DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2,
};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::util::{current_exe_string, data_dir, pcw, w};
use windows::core::PCWSTR;

const MUTEX_NAME: &str = "BetterTaskbar.SingleInstance";

unsafe extern "system" fn crash_filter(info: *const EXCEPTION_POINTERS) -> i32 {
    let code = if info.is_null() {
        0
    } else {
        (*(*info).ExceptionRecord).ExceptionCode.0
    };
    crate::loge!("未处理异常: 0x{code:08x}");
    EXCEPTION_CONTINUE_SEARCH
}

fn main() {
    std::panic::set_hook(Box::new(|info| {
        crate::loge!("panic: {info}");
        let dir = data_dir();
        let text = w(&format!(
            "better-taskbar 发生异常并退出。\n\n详情见日志：\n{}\n\n{}",
            dir.join("better-taskbar.log").display(),
            info
        ));
        let title = w("better-taskbar");
        unsafe {
            MessageBoxW(
                None,
                pcw(&text),
                pcw(&title),
                MB_OK | MB_ICONERROR | MB_TOPMOST,
            );
        }
    }));

    unsafe {
        SetUnhandledExceptionFilter(Some(crash_filter));
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        // OLE：拖放（RegisterDragDrop）与剪贴板交互必需
        let hr = windows::Win32::System::Ole::OleInitialize(None);
        if hr.is_err() {
            crate::logw!("OleInitialize 失败: {hr:?}（拖放不可用）");
        }
    }

    let args: Vec<String> = std::env::args().skip(1).collect();
    let autostart = args.iter().any(|a| a == "--autostart");

    // 无界面自检（可在主程序运行时执行）
    if args.iter().any(|a| a == "--selftest-drop") {
        selftest::run_drop_selftest();
        unsafe {
            windows::Win32::System::Ole::OleUninitialize();
        }
        return;
    }
    if args.iter().any(|a| a == "--selftest-menu") {
        selftest::run_menu_selftest();
        return;
    }
    if args.iter().any(|a| a == "--selftest-tray-menu") {
        let ok = selftest::run_tray_menu_selftest();
        std::process::exit(if ok { 0 } else { 2 });
    }
    if args.iter().any(|a| a == "--purge-test-items") {
        let n = selftest::purge_test_items();
        crate::logi!("已清理测试条目: {n}");
        return;
    }

    // Phase 3：任务栏尺寸三档（TaskbarSi）。需重启 explorer 生效。
    if let Some(cmd) = args.iter().find(|a| a.starts_with("--taskbar-size=")) {
        let si: u32 = cmd
            .rsplit('=')
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(1);
        if !config::taskbar_si_supported() {
            crate::logw!(
                "本机 Windows 11 已移除 TaskbarSi（build >= 22000），写入 si={si} 不会生效；真实任务栏高度需 Phase 3b 的 mod"
            );
            return;
        }
        let changed = config::set_taskbar_size(si);
        crate::logi!(
            "taskbar-size si={} changed={} (当前读取值={:?})",
            si,
            changed,
            config::taskbar_si()
        );
        return;
    }

    // Phase 3：自绘元素缩放（只影响我们自己画的图标；运行中的实例会即时重排）
    if let Some(cmd) = args.iter().find(|a| a.starts_with("--icon-scale=")) {
        let pct: u32 = cmd
            .rsplit('=')
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(100);
        let mut cfg = config::Config::load();
        cfg.icon_scale = (pct as f32 / 100.0).clamp(0.8, 1.5);
        cfg.save();
        crate::logi!("icon-scale {}% -> {}", pct, cfg.icon_scale);
        let cls = w("BetterTaskbarMsg");
        if let Ok(hwnd) = unsafe { FindWindowW(pcw(&cls), PCWSTR::null()) } {
            if !hwnd.is_invalid() {
                let _ = unsafe {
                    PostMessageW(Some(hwnd), crate::app::RELOAD_CONFIG_MSG, WPARAM(0), LPARAM(0))
                };
            }
        }
        return;
    }

    // Phase 3b：任务栏本体倍率（注入 hook 改 Taskbar.View.dll 的布局计算）
    if let Some(cmd) = args.iter().find(|a| a.starts_with("--taskbar-scale=")) {
        let pct: u32 = cmd
            .rsplit('=')
            .next()
            .and_then(|v| v.parse().ok())
            .unwrap_or(100);
        let scale = (pct as f32 / 100.0).clamp(0.8, 1.5);
        let mut cfg = config::Config::load();
        cfg.taskbar_scale = scale;
        cfg.save();
        match hook_ctl::set_scale(scale, true) {
            Ok(msg) => crate::logi!("taskbar-scale {pct}%: {msg}"),
            Err(e) => crate::loge!("taskbar-scale {pct}% 失败: {e}"),
        }
        return;
    }

    // Phase 4：让运行中的实例打开设置窗口 / 导出诊断（也方便脚本与自测）
    for (flag, cmd_id) in [
        ("--open-settings", app::ID_OPEN_SETTINGS),
        ("--export-diagnostics", app::ID_EXPORT_DIAG),
    ] {
        if args.iter().any(|a| a == flag) {
            let cls = w("BetterTaskbarMsg");
            if let Ok(hwnd) = unsafe { FindWindowW(pcw(&cls), PCWSTR::null()) } {
                if !hwnd.is_invalid() {
                    let _ = unsafe {
                        PostMessageW(
                            Some(hwnd),
                            app::RUN_COMMAND_MSG,
                            WPARAM(cmd_id),
                            LPARAM(0),
                        )
                    };
                    crate::logi!("{flag}: 已转发给运行中的实例");
                }
            } else {
                crate::logw!("{flag}: 没有运行中的实例");
            }
            return;
        }
    }

    // 单实例：已有实例时，把命令转发给它
    let name = w(MUTEX_NAME);
    let mutex = unsafe { CreateMutexW(None, true, pcw(&name)) };
    let already = match &mutex {
        Ok(_) => {
            let code = unsafe { GetLastError() };
            code == ERROR_ALREADY_EXISTS
        }
        Err(_) => false,
    };
    if already {
        let cls = w("BetterTaskbarMsg");
        let target = unsafe { FindWindowW(pcw(&cls), PCWSTR::null()) };
        match target {
            Ok(hwnd) if !hwnd.is_invalid() => unsafe {
                if args.iter().any(|a| a == "--quit") {
                    crate::logi!("请求已有实例退出");
                    let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
                } else {
                    crate::logi!("已有实例在运行，打开其托盘菜单");
                    let _ = PostMessageW(Some(hwnd), crate::app::SHOW_MENU_MSG, WPARAM(0), LPARAM(0));
                }
            },
            _ => crate::logi!("已有实例在运行，退出"),
        }
        return;
    }

    // 无界面维护命令（便携版常用）
    if let Some(cmd) = args.iter().find(|a| a.starts_with("--set-autostart=")) {
        let on = cmd.ends_with("=on") || cmd.ends_with("=1");
        let ok = platform::startup::set_enabled(on);
        crate::logi!("set-autostart on={on} ok={ok}");
        return;
    }

    crate::logi!(
        "=== better-taskbar {} 启动 (autostart={autostart}) exe={} ===",
        env!("CARGO_PKG_VERSION"),
        current_exe_string()
    );

    let cfg = config::Config::load();
    crate::logi!(
        "config: show_bin={} align_guard={:?} icon_scale={}",
        cfg.show_recycle_bin,
        cfg.align_guard,
        cfg.icon_scale
    );

    if let Err(e) = app::run(cfg, autostart) {
        crate::loge!("主循环异常退出: {e:?}");
    }

    unsafe {
        windows::Win32::System::Ole::OleUninitialize();
    }
    drop(mutex);
}
