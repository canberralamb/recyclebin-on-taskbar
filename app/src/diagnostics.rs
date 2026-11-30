//! Phase 4：诊断导出 —— 一个纯文本文件，用户可以直接发出来定位问题。

use std::fmt::Write as _;
use std::path::PathBuf;

use windows::Win32::Foundation::RECT;
use windows::Win32::UI::WindowsAndMessaging::{FindWindowW, GetWindowRect};

use crate::config::Config;
use crate::hook_ctl;
use crate::util::{data_dir, reg_string, reg_u32};

fn taskbar_rect(class: &str) -> Option<RECT> {
    unsafe {
        let cls = crate::util::w(class);
        let h = FindWindowW(windows::core::PCWSTR(cls.as_ptr()), windows::core::PCWSTR::null()).ok()?;
        let mut r = RECT::default();
        GetWindowRect(h, &mut r).ok()?;
        Some(r)
    }
}

fn os_version() -> String {
    use windows::Win32::System::Registry::HKEY_LOCAL_MACHINE;
    let key = r"SOFTWARE\Microsoft\Windows NT\CurrentVersion";
    let build = reg_u32(HKEY_LOCAL_MACHINE, key, "CurrentBuild").unwrap_or(0);
    let ubr = reg_u32(HKEY_LOCAL_MACHINE, key, "UBR").unwrap_or(0);
    let name = reg_string(HKEY_LOCAL_MACHINE, key, "ProductName").unwrap_or_default();
    let display = reg_string(HKEY_LOCAL_MACHINE, key, "DisplayVersion").unwrap_or_default();
    format!("{name} {display} (build {build}.{ubr})")
}

/// 生成诊断文件，返回路径
pub fn export() -> Result<PathBuf, String> {
    let cfg = Config::load();
    let mut s = String::new();
    let now = unsafe { windows::Win32::System::SystemInformation::GetLocalTime() };
    let _ = writeln!(
        s,
        "better-taskbar 诊断报告\n生成时间: {:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    );
    let _ = writeln!(s, "版本: {}", env!("CARGO_PKG_VERSION"));
    let _ = writeln!(s, "系统: {}", os_version());
    let _ = writeln!(
        s,
        "Taskbar.View 版本: {:?}",
        crate::symbols::taskbar_view_version()
    );
    let _ = writeln!(s, "\n[配置]");
    let _ = writeln!(s, "显示回收站图标: {}", cfg.show_recycle_bin);
    let _ = writeln!(s, "回收站图标缩放: {:.2}x", cfg.icon_scale);
    let _ = writeln!(s, "任务栏尺寸: {:.2}x", cfg.taskbar_scale);
    let _ = writeln!(s, "对齐守护: {:?}", cfg.align_guard);
    let _ = writeln!(s, "开机自启: {}", crate::platform::startup::is_enabled());

    let _ = writeln!(s, "\n[任务栏几何]");
    for class in ["Shell_TrayWnd", "Shell_SecondaryTrayWnd"] {
        match taskbar_rect(class) {
            Some(r) => {
                let _ = writeln!(
                    s,
                    "{class}: ({}, {}) {}x{}",
                    r.left,
                    r.top,
                    r.right - r.left,
                    r.bottom - r.top
                );
            }
            None => {
                let _ = writeln!(s, "{class}: 不存在");
            }
        }
    }

    let _ = writeln!(s, "\n[注入 hook]");
    let _ = writeln!(s, "当前生效: {}", hook_ctl::is_active());
    for (k, name) in [
        ("RvaFrameSize", "帧高度 RVA"),
        ("RvaIconHeightTs", "图标 RVA(枚举)"),
        ("RvaIconHeightD", "图标 RVA(double)"),
        ("ScalePermille", "倍率(千分比)"),
        ("CacheVersion", "符号缓存版本"),
    ] {
        let v = reg_u32(
            windows::Win32::System::Registry::HKEY_CURRENT_USER,
            hook_ctl::HOOK_KEY,
            k,
        );
        let vs = reg_string(
            windows::Win32::System::Registry::HKEY_CURRENT_USER,
            hook_ctl::HOOK_KEY,
            k,
        );
        match (v, vs) {
            (Some(n), _) => {
                let _ = writeln!(s, "{name} ({k}) = {n} (0x{n:x})");
            }
            (None, Some(t)) => {
                let _ = writeln!(s, "{name} ({k}) = {t}");
            }
            _ => {
                let _ = writeln!(s, "{name} ({k}) = <未设置>");
            }
        }
    }
    let cache = crate::symbols::symbol_cache_dir();
    let pdb: Vec<String> = std::fs::read_dir(&cache)
        .map(|it| {
            it.filter_map(|e| e.ok())
                .map(|e| format!("{} ({} MB)", e.file_name().to_string_lossy(), e.metadata().map(|m| m.len() / 1048576).unwrap_or(0)))
                .collect()
        })
        .unwrap_or_default();
    let _ = writeln!(s, "符号缓存目录: {}", cache.display());
    let _ = writeln!(s, "符号文件: {pdb:?}");

    let _ = writeln!(s, "\n[日志末尾 200 行]");
    let log = std::fs::read_to_string(data_dir().join("better-taskbar.log")).unwrap_or_default();
    let tail: Vec<&str> = log.lines().rev().take(200).collect();
    for line in tail.into_iter().rev() {
        let _ = writeln!(s, "{line}");
    }

    let path = data_dir().join(format!(
        "diagnostics-{:04}{:02}{:02}-{:02}{:02}{:02}.txt",
        now.wYear, now.wMonth, now.wDay, now.wHour, now.wMinute, now.wSecond
    ));
    std::fs::write(&path, s).map_err(|e| format!("写诊断文件失败: {e}"))?;
    crate::logi!("已导出诊断: {}", path.display());
    Ok(path)
}
