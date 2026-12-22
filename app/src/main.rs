//! recyclebin-on-taskbar 入口：单实例、DPI、崩溃兜底

#![windows_subsystem = "windows"]

mod app;
mod config;
mod diagnostics;
mod platform;
mod selftest;
mod shell;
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

const MUTEX_NAME: &str = "RecycleBinOnTaskbar.SingleInstance";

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
            "recyclebin-on-taskbar 发生异常并退出。\n\n详情见日志：\n{}\n\n{}",
            dir.join("recyclebin-on-taskbar.log").display(),
            info
        ));
        let title = w("recyclebin-on-taskbar");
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
    if args.iter().any(|a| a == "--selftest-cleanup") {
        selftest::run_cleanup_selftest();
        unsafe {
            windows::Win32::System::Ole::OleUninitialize();
        }
        return;
    }
    if args.iter().any(|a| a == "--purge-test-items") {
        let n = selftest::purge_test_items();
        crate::logi!("已清理测试条目: {n}");
        return;
    }

    // 让运行中的实例导出诊断（也方便脚本与自测）
    for (flag, cmd_id) in [("--export-diagnostics", app::ID_EXPORT_DIAG)] {
        if args.iter().any(|a| a == flag) {
            let cls = w("RecycleBinOnTaskbarMsg");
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
        let cls = w("RecycleBinOnTaskbarMsg");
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
        "=== recyclebin-on-taskbar {} 启动 (autostart={autostart}) exe={} ===",
        env!("CARGO_PKG_VERSION"),
        current_exe_string()
    );

    platform::startup::migrate_legacy();
    let cfg = config::Config::load();
    crate::logi!(
        "config: show_bin={} show_bin_size={} align_guard={:?} cleanup_days={}",
        cfg.show_recycle_bin,
        cfg.show_bin_size,
        cfg.align_guard,
        cfg.cleanup_days
    );

    if let Err(e) = app::run(cfg, autostart) {
        crate::loge!("主循环异常退出: {e:?}");
    }

    unsafe {
        windows::Win32::System::Ole::OleUninitialize();
    }
    drop(mutex);
}
