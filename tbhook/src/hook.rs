//! Phase 3b 核心：对 `Taskbar.View.dll` 里的布局计算函数做 inline hook，按倍率改返回值。
//!
//! 设计要点（都是被实测踩出来的）：
//!
//! 1. **不用 trampoline**。目标函数返回 `double` 且只做纯计算，我们直接整段替换
//!    （`mov rax,detour; jmp rax`），自己的返回值就是最终值。这样不涉及指令搬迁，
//!    也就没有"搬走的字节算错 → 跑到 trampoline 后面"这类崩溃。
//! 2. **必须可卸载**。卸载时先把目标的前 12 字节还原，再让 explorer 释放 DLL；
//!    否则 shell 会跳到已被 unmap 的 detour 地址上（实测会崩 explorer）。
//! 3. 原生像素值按 DPI 换算后再乘倍率：`48 × dpi/96 × scale`（图标 `24 ×` 同理）。

use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};

use windows::core::PCWSTR;
use windows::Win32::Foundation::{CloseHandle, HANDLE};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Thread32First, Thread32Next, THREADENTRY32, TH32CS_SNAPTHREAD,
};
use windows::Win32::System::Memory::{VirtualProtect, PAGE_EXECUTE_READWRITE};
use windows::Win32::System::Threading::{
    GetCurrentProcessId, GetCurrentThreadId, OpenThread, ResumeThread, SuspendThread,
    THREAD_SUSPEND_RESUME,
};
use windows::Win32::UI::WindowsAndMessaging::FindWindowW;

use crate::{emit, reg_dword};

pub(crate) const REG_SUBKEY: &str = "Software\\BetterTaskbar\\Hook";

/// 原生（100% DPI）任务栏高与图标边长
const NATIVE_FRAME: f64 = 48.0;
const NATIVE_ICON: f64 = 24.0;

const PATCH_LEN: usize = 12;

static SCALE_PERMILLE: AtomicU32 = AtomicU32::new(1000);
static DPI: AtomicU32 = AtomicU32::new(96);
static RUNNING: AtomicBool = AtomicBool::new(true);
static HOOK_COUNT: AtomicUsize = AtomicUsize::new(0);

/// 已安装的 hook：目标地址 + 原始 12 字节（卸载时要还原）
struct Installed {
    target: usize,
    orig: [u8; PATCH_LEN],
}

static mut HOOKS: [Installed; 3] = [
    Installed { target: 0, orig: [0; PATCH_LEN] },
    Installed { target: 0, orig: [0; PATCH_LEN] },
    Installed { target: 0, orig: [0; PATCH_LEN] },
];

fn dpi_scale() -> f64 {
    DPI.load(Ordering::Relaxed) as f64 / 96.0
}

fn scale() -> f64 {
    SCALE_PERMILLE.load(Ordering::Relaxed) as f64 / 1000.0
}

fn frame_px() -> f64 {
    (NATIVE_FRAME * dpi_scale() * scale()).round()
}

fn icon_px() -> f64 {
    (NATIVE_ICON * dpi_scale() * scale()).round()
}

unsafe extern "system" fn detour_frame_size(_size: i32) -> f64 {
    frame_px()
}

unsafe extern "system" fn detour_icon_ts(_size: i32) -> f64 {
    icon_px()
}

unsafe extern "system" fn detour_icon_d(v: f64) -> f64 {
    // 入参是 shell 自己算好的尺寸，按倍率缩放即可（DPI 已在入参里）
    (v * scale()).round()
}

/// 把前 12 字节改成 `mov rax, detour; jmp rax`，并记住原字节以便还原
unsafe fn install_one(slot: usize, target: usize, detour: usize) -> bool {
    unsafe {
        let orig = std::slice::from_raw_parts(target as *const u8, PATCH_LEN);
        let mut saved = [0u8; PATCH_LEN];
        saved.copy_from_slice(orig);

        let mut old = windows::Win32::System::Memory::PAGE_PROTECTION_FLAGS(0);
        if VirtualProtect(
            target as *const core::ffi::c_void,
            PATCH_LEN,
            PAGE_EXECUTE_READWRITE,
            &mut old,
        )
        .is_err()
        {
            emit(&format!("  VirtualProtect(RWX) 失败 @{target:#x}"));
            return false;
        }
        let mut patch = Vec::with_capacity(PATCH_LEN);
        patch.extend_from_slice(&[0x48, 0xB8]); // mov rax, imm64
        patch.extend_from_slice(&(detour as u64).to_le_bytes());
        patch.extend_from_slice(&[0xFF, 0xE0]); // jmp rax
        std::ptr::copy_nonoverlapping(patch.as_ptr(), target as *mut u8, PATCH_LEN);
        let mut tmp = windows::Win32::System::Memory::PAGE_PROTECTION_FLAGS(0);
        let _ = VirtualProtect(target as *const core::ffi::c_void, PATCH_LEN, old, &mut tmp);

        HOOKS[slot] = Installed { target, orig: saved };
        emit(&format!("  hook #{slot} @{target:#x} 原字节 {saved:02x?}"));
        true
    }
}

/// 还原所有已安装的 hook。必须在 FreeLibrary 之前调用。
fn uninstall() {
    let n = HOOK_COUNT.swap(0, Ordering::SeqCst);
    if n == 0 {
        return;
    }
    with_threads_suspended(|| unsafe {
        for i in 0..n {
            let h = &HOOKS[i];
            if h.target == 0 {
                continue;
            }
            let mut old = windows::Win32::System::Memory::PAGE_PROTECTION_FLAGS(0);
            let _ = VirtualProtect(
                h.target as *const core::ffi::c_void,
                PATCH_LEN,
                PAGE_EXECUTE_READWRITE,
                &mut old,
            );
            std::ptr::copy_nonoverlapping(h.orig.as_ptr(), h.target as *mut u8, PATCH_LEN);
            let mut tmp = windows::Win32::System::Memory::PAGE_PROTECTION_FLAGS(0);
            let _ = VirtualProtect(h.target as *const core::ffi::c_void, PATCH_LEN, old, &mut tmp);
            emit(&format!("  已还原 {:#x}", h.target));
        }
    });
}

/// 打补丁期间把 explorer 其它线程都挂起，避免有线程正停在被覆盖的字节上
fn with_threads_suspended<F: FnOnce()>(f: F) {
    unsafe {
        let mut handles: Vec<HANDLE> = Vec::new();
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPTHREAD, 0) {
            let mut e = THREADENTRY32 {
                dwSize: std::mem::size_of::<THREADENTRY32>() as u32,
                ..Default::default()
            };
            let pid = GetCurrentProcessId();
            let tid = GetCurrentThreadId();
            if Thread32First(snap, &mut e).is_ok() {
                loop {
                    if e.th32OwnerProcessID == pid && e.th32ThreadID != tid {
                        if let Ok(h) = OpenThread(THREAD_SUSPEND_RESUME, false, e.th32ThreadID) {
                            SuspendThread(h);
                            handles.push(h);
                        }
                    }
                    if Thread32Next(snap, &mut e).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
        f();
        for h in handles {
            let _ = ResumeThread(h);
            let _ = CloseHandle(h);
        }
    }
}

/// 取任务栏所在显示器的 DPI。
///
/// 混合 DPI 的多显示器下，XAML 布局调用不提供"是哪块任务栏"的信息，
/// 所以统一用主任务栏的 DPI；副屏 DPI 不同时如实记日志，便于用户反馈。
fn taskbar_dpi() -> u32 {
    unsafe {
        let probe = |class: &str| -> Option<u32> {
            let cls = crate::wide(class);
            let h = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()).ok()?;
            let d = windows::Win32::UI::HiDpi::GetDpiForWindow(h);
            (d != 0).then_some(d)
        };
        let primary = probe("Shell_TrayWnd").unwrap_or(96);
        if let Some(secondary) = probe("Shell_SecondaryTrayWnd") {
            if secondary != primary {
                emit(&format!(
                    "注意：副屏任务栏 DPI={secondary} 与主任务栏 {primary} 不同，尺寸按主任务栏换算"
                ));
            }
        }
        primary
    }
}

/// 从注册表读配置并安装 hook。返回是否装上了。
pub(crate) fn install_from_config() -> bool {
    let Some(module) = crate::module_base_by_name("Taskbar.View.dll") else {
        emit("没找到 Taskbar.View.dll（任务栏还没加载？）");
        return false;
    };
    let module = module as usize;
    let Some(rva_frame) = reg_dword(REG_SUBKEY, "RvaFrameSize") else {
        emit("注册表里没有 RvaFrameSize，跳过 hook");
        return false;
    };
    let rva_icon_ts = reg_dword(REG_SUBKEY, "RvaIconHeightTs").unwrap_or(0);
    let rva_icon_d = reg_dword(REG_SUBKEY, "RvaIconHeightD").unwrap_or(0);
    let permille = reg_dword(REG_SUBKEY, "ScalePermille").unwrap_or(1000);
    if permille == 1000 {
        emit("倍率是 1.0×，不需要 hook");
        return false;
    }
    SCALE_PERMILLE.store(permille, Ordering::Relaxed);
    DPI.store(taskbar_dpi(), Ordering::Relaxed);
    emit(&format!(
        "安装 hook：base={module:#x} 帧={rva_frame:#x} 图标={rva_icon_ts:#x}/{rva_icon_d:#x} 倍率={:.3} dpi={}",
        scale(),
        DPI.load(Ordering::Relaxed)
    ));

    let mut n = 0usize;
    with_threads_suspended(|| unsafe {
        if install_one(n, module + rva_frame as usize, detour_frame_size as *const () as usize) {
            n += 1;
        }
        if rva_icon_ts != 0
            && install_one(n, module + rva_icon_ts as usize, detour_icon_ts as *const () as usize)
        {
            n += 1;
        }
        if rva_icon_d != 0
            && install_one(n, module + rva_icon_d as usize, detour_icon_d as *const () as usize)
        {
            n += 1;
        }
    });
    HOOK_COUNT.store(n, Ordering::SeqCst);
    emit(&format!("共装上 {n} 个 hook"));
    n > 0
}

/// 让 shell 重新算一次布局（`TrayUI::_HandleSettingChange`）。
/// `SPI_SETLOGICALDPIOVERRIDE` 是未公开的 SPI 码，社区 mod 用的就是这个办法。
pub(crate) fn trigger_relayout() {
    unsafe {
        let cls = crate::wide("Shell_TrayWnd");
        if let Ok(h) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
            use windows::Win32::Foundation::{LPARAM, WPARAM};
            const WM_SETTINGCHANGE: u32 = 0x001A;
            const SPI_SETLOGICALDPIOVERRIDE: usize = 0x10047;
            windows::Win32::UI::WindowsAndMessaging::SendMessageW(
                h,
                WM_SETTINGCHANGE,
                Some(WPARAM(SPI_SETLOGICALDPIOVERRIDE)),
                Some(LPARAM(0)),
            );
        }
    }
}

/// 工作线程主循环：跟随注册表变化；收到 Uninstall 就还原补丁后退出。
/// 返回时说明可以安全 FreeLibrary 了。
pub(crate) fn run_worker() {
    loop {
        if !RUNNING.load(Ordering::SeqCst) || reg_dword(REG_SUBKEY, "Uninstall").unwrap_or(0) == 1 {
            uninstall();
            trigger_relayout();
            crate::set_reg_dword(REG_SUBKEY, "ReadyToUnload", 1);
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(200));
        let permille = reg_dword(REG_SUBKEY, "ScalePermille").unwrap_or(1000);
        let dpi = taskbar_dpi();
        let changed = SCALE_PERMILLE.swap(permille, Ordering::Relaxed) != permille
            || DPI.swap(dpi, Ordering::Relaxed) != dpi;
        if changed {
            emit(&format!(
                "参数更新：倍率={:.3} dpi={dpi} → 高 {:.0} 图标 {:.0}",
                scale(),
                frame_px(),
                icon_px()
            ));
            trigger_relayout();
        }
    }
}

