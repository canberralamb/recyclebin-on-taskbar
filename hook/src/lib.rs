//! 注入 explorer.exe 的探测 DLL（Phase 2b 第 1 步）。
//!
//! 只回答三个问题：
//! 1. 能不能把代码送进 explorer；
//! 2. 任务栏的 XAML 运行时是不是如预期地加载着；
//! 3. 能不能拿到一个**版本无关**的锚点，落进 XAML 的代码段。
//!
//! 为什么用 `DllMain` + 自建线程：远程注入最省事的路径是
//! `CreateRemoteThread(LoadLibraryW)`，但线程退出码只有 32 位，拿不到 64 位模块基址，
//! 所以"加载后再远程调用导出函数"没法定位入口。让 DLL 在加载时自己起线程绕开这个问题。
//!
//! 线程**必须自己创建**（不能用 `TrySubmitThreadpoolCallback`）：线程池拥有池线程，
//! 在池线程里 `FreeLibraryAndExitThread` 会把池线程杀掉，之后线程池清理时会在 ntdll 里
//! 挂掉（本机曾出现 0xc000071c）。自建线程干完活自己退出，才是安全的自卸载写法。

use std::ffi::OsStr;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};

use windows::core::{BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::{HMODULE, HWND, LPARAM};
use windows::Win32::System::LibraryLoader::{
    FreeLibraryAndExitThread, GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
    GetProcAddress, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Threading::{CreateThread, GetCurrentProcessId, THREAD_CREATION_FLAGS};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, FindWindowW, GetClassNameW, GetWindowLongPtrW, GWLP_WNDPROC,
};

/// DllMain 建好线程后置位，线程看到它才开始干活（不在 loader lock 里解析导入）
static GATE: AtomicBool = AtomicBool::new(false);

const BRIDGE_CLASS: &str = "Windows.UI.Composition.DesktopWindowContentBridge";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn log_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("BetterTaskbar").join("hook.log")
}

fn emit(line: &str) {
    let path = log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{line}");
    }
}

fn module_base(name: &str) -> Option<HMODULE> {
    let w = wide(name);
    unsafe { GetModuleHandleW(PCWSTR(w.as_ptr())).ok() }
}

fn module_path(h: HMODULE) -> String {
    let mut buf = [0u16; 512];
    unsafe {
        let n = GetModuleFileNameW(Some(h), &mut buf);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    unsafe {
        let n = GetClassNameW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

unsafe extern "system" fn collect_child(hwnd: HWND, l: LPARAM) -> BOOL {
    let out = unsafe { &mut *(l.0 as *mut Vec<HWND>) };
    out.push(hwnd);
    BOOL(1)
}

fn find_tray_and_bridge() -> (Option<HWND>, Option<HWND>, Vec<String>) {
    unsafe {
        let cls = wide("Shell_TrayWnd");
        let Ok(tray) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
            return (None, None, Vec::new());
        };
        let mut kids: Vec<HWND> = Vec::new();
        let _ = EnumChildWindows(Some(tray), Some(collect_child), LPARAM(&mut kids as *mut _ as isize));
        let mut names = Vec::new();
        let mut bridge = None;
        for h in &kids {
            let n = class_name(*h);
            if n.eq_ignore_ascii_case(BRIDGE_CLASS) {
                bridge = Some(*h);
            }
            names.push(n);
        }
        (Some(tray), bridge, names)
    }
}

/// 报出某个窗口过程的归属模块 + RVA。这是**不扫特征码**就能落进外壳代码段的锚点。
fn report_proc(hwnd: HWND, label: &str) {
    unsafe {
        let proc = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        if proc == 0 {
            emit(&format!("{label}: 取 WndProc 失败"));
            return;
        }
        let mut owner = HMODULE::default();
        match GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(proc as usize as *const u16),
            &mut owner,
        ) {
            Ok(()) => {
                let base = owner.0 as usize;
                emit(&format!(
                    "{label}: WndProc={proc:#x} 属于 {} RVA={:#x}",
                    module_path(owner),
                    (proc as usize).wrapping_sub(base)
                ));
            }
            Err(e) => emit(&format!("{label}: WndProc={proc:#x} 归属模块未知 ({e:?})")),
        }
    }
}

fn probe() {
    unsafe {
        let pid = GetCurrentProcessId();
        emit(&format!("=== bt_hook 已注入 explorer, pid={pid} ==="));

        for name in [
            "Taskbar.View.dll",
            "Taskbar.dll",
            "Microsoft.UI.Xaml.dll",
            "Windows.UI.Xaml.dll",
            "Windows.UI.dll",
            "CoreMessaging.dll",
            "dcomp.dll",
        ] {
            match module_base(name) {
                Some(h) => emit(&format!("{name}: base={:p} path={}", h.0, module_path(h))),
                None => emit(&format!("{name}: 未加载")),
            }
        }

        let (tray, bridge, kids) = find_tray_and_bridge();
        emit(&format!("Shell_TrayWnd = {:p}", tray.map(|h| h.0).unwrap_or_default()));
        emit(&format!("子窗口类名: {}", kids.join(" | ")));
        if let Some(b) = bridge {
            report_proc(b, "DesktopWindowContentBridge");
        } else {
            emit("未找到 DesktopWindowContentBridge");
        }
        if let Some(t) = tray {
            report_proc(t, "Shell_TrayWnd");
        }

        if let Some(xaml) = module_base("Microsoft.UI.Xaml.dll") {
            let mut s: Vec<u8> = b"XamlCheckProcessRequirements".to_vec();
            s.push(0);
            match GetProcAddress(xaml, PCSTR(s.as_ptr())) {
                Some(p) => emit(&format!("Microsoft.UI.Xaml!XamlCheckProcessRequirements = {:p}", p as usize as *const u8)),
                None => emit("Microsoft.UI.Xaml!XamlCheckProcessRequirements 未导出"),
            }
        }

        emit("=== bt_hook 探测结束 ===");
    }
}

unsafe extern "system" fn probe_thread(_param: *mut core::ffi::c_void) -> u32 {
    let mut spins = 0u32;
    while !GATE.load(Ordering::Acquire) {
        std::thread::sleep(std::time::Duration::from_millis(1));
        spins += 1;
        if spins > 5000 {
            return 1;
        }
    }
    probe();
    unsafe {
        let f: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 = probe_thread;
        let mut h = HMODULE::default();
        // 必须用 UNCHANGED_REFCOUNT 拿句柄。用会加引用的版本等于"加一次再减一次"，
        // 净零，DLL 会一直留在 explorer 里（之前就是这么踩的）。
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(f as usize as *const u16),
            &mut h,
        )
        .is_ok()
        {
            FreeLibraryAndExitThread(h, 0);
        }
    }
    0
}

#[no_mangle]
pub extern "system" fn DllMain(
    _hinst: *mut core::ffi::c_void,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> BOOL {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        unsafe {
            let _ = CreateThread(None, 0, Some(probe_thread), None, THREAD_CREATION_FLAGS(0), None);
            GATE.store(true, Ordering::Release);
        }
    }
    BOOL(1)
}
