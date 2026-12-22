//! Feature 3 spike helper: reserve a right-hand slot in the Windows 11 taskbar.
//!
//! Target only: Windows 11 build 26100 + Taskbar.View.dll 2124.16705.20.0.
//! The helper is opt-in, reads its state from
//! HKCU\Software\RecycleBinOnTaskbar\Feature3Spike, and restores the XAML margin
//! and the patched bytes when disabled or when its owner process exits.

#![allow(non_snake_case)]

use std::collections::HashMap;
use std::ffi::c_void;
use std::io::Write;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicUsize, Ordering};
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use windows::core::{GUID, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HMODULE, LPARAM, WPARAM};
use windows::Win32::System::Diagnostics::Debug::FlushInstructionCache;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    Thread32First, Thread32Next, MODULEENTRY32W, PROCESSENTRY32W, THREADENTRY32,
    TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS, TH32CS_SNAPTHREAD,
};
use windows::Win32::System::LibraryLoader::{FreeLibraryAndExitThread, GetModuleFileNameW};
use windows::Win32::System::Memory::{
    VirtualAlloc, VirtualProtect, MEM_COMMIT, MEM_RESERVE, PAGE_EXECUTE_READWRITE,
    PAGE_PROTECTION_FLAGS,
};
use windows::Win32::System::Registry::{
    RegGetValueW, RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD, RRF_RT_REG_DWORD,
};
use windows::Win32::System::Threading::{
    GetCurrentProcess, GetCurrentProcessId, GetCurrentThreadId,
    OpenThread, ResumeThread, SuspendThread, THREAD_SUSPEND_RESUME,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumWindows, GetClassNameW, SendMessageW, WM_SETTINGCHANGE,
};

const CFG_KEY: &str = r"Software\RecycleBinOnTaskbar\Feature3Spike";
const TASKBAR_VIEW_VERSION: &str = "2124.16705.20.0";
// SystemTrayFrame::MeasureOverride (the concrete implementation called by the
// IFrameworkElementOverrides vtable thunk at 0x73f60).
const RVA_MEASURE_IMPL: usize = 0x73fcc;
const PATCH_LEN: usize = 12;
const PROLOGUE_LEN: usize = 14;
const IID_IFRAMEWORK_ELEMENT: GUID = GUID::from_u128(0xFE08F13DDC6A5495AD44C2D8D21863B0);
const IID_IUNKNOWN: GUID = GUID::from_u128(0x0000000000000000C000000000000046);
// IFrameworkElement vtable: IInspectable (6 slots) + method index.
// get_Margin is method index 25, put_Margin is method index 26.
const SLOT_GET_MARGIN: usize = 31;
const SLOT_PUT_MARGIN: usize = 32;
// The diagnostic build that scanned every module-looking pointer in the
// object (0x000..0x1000) crashed explorer with 0xc0000409. Keep that path
// disabled by default; the committed default only probes the small set of
// interface subobject slots observed on this build and no-ops if none expose
// IFrameworkElement.
const ENABLE_WIDE_QI_SCAN: bool = false;

#[repr(C)]
#[derive(Clone, Copy, Default, Debug)]
struct Thickness {
    left: f64,
    top: f64,
    right: f64,
    bottom: f64,
}

static HINSTANCE: AtomicUsize = AtomicUsize::new(0);
static ENABLED: AtomicBool = AtomicBool::new(false);
static RESTORE: AtomicBool = AtomicBool::new(false);
static SLOT_WIDTH: AtomicU32 = AtomicU32::new(0);
static HITS: AtomicU32 = AtomicU32::new(0);
static HOOK_TARGET: AtomicUsize = AtomicUsize::new(0);
static MODULE_BASE: AtomicUsize = AtomicUsize::new(0);
static ORIGINAL_BYTES: Mutex<[u8; PROLOGUE_LEN]> = Mutex::new([0u8; PROLOGUE_LEN]);
static MARGINS: Mutex<Option<HashMap<usize, Thickness>>> = Mutex::new(None);

/// Read by the assembly stub. Must keep the exact symbol name.
#[no_mangle]
pub static mut f3_trampoline_ptr: usize = 0;

core::arch::global_asm!(
    r#"
    .text
    .globl f3_measure_detour
    .def f3_measure_detour; .scl 2; .type 32; .endef
f3_measure_detour:
    push rcx
    push rdx
    push r8
    push r9
    push r10
    push r11
    sub rsp, 0x28
    mov rcx, qword ptr [rsp + 0x50]
    call f3_measure_pre
    add rsp, 0x28
    pop r11
    pop r10
    pop r9
    pop r8
    pop rdx
    pop rcx
    jmp qword ptr [rip + f3_trampoline_ptr]
"#
);

unsafe extern "C" {
    fn f3_measure_detour();
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn log_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("RecycleBinOnTaskbar")
        .join("feature3-helper.log")
}

fn log(line: &str) {
    let path = log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    let ts = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(path)
    {
        let _ = writeln!(f, "[{ts}] {line}");
    }
}

fn reg_get(name: &str) -> Option<u32> {
    let sub = wide(CFG_KEY);
    let val = wide(name);
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut c_void),
            Some(&mut size),
        )
    };
    (rc.0 == 0).then_some(data)
}

fn reg_set(name: &str, value: u32) {
    let sub = wide(CFG_KEY);
    let val = wide(name);
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            REG_DWORD.0,
            Some(&value as *const u32 as *const c_void),
            std::mem::size_of::<u32>() as u32,
        );
    }
}

fn module_base_by_name(name: &str) -> Option<usize> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(
            TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32,
            GetCurrentProcessId(),
        )
        .ok()?;
        let mut e = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        if Module32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = e.szModule.iter().position(|&c| c == 0).unwrap_or(e.szModule.len());
                let m = String::from_utf16_lossy(&e.szModule[..n]);
                if m.eq_ignore_ascii_case(name) {
                    found = Some(e.modBaseAddr as usize);
                    break;
                }
                if Module32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
    }
}

fn module_ranges() -> Vec<(usize, usize)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(
            TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32,
            GetCurrentProcessId(),
        ) else {
            return out;
        };
        let mut e = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        if Module32FirstW(snap, &mut e).is_ok() {
            loop {
                let base = e.modBaseAddr as usize;
                out.push((base, base + e.modBaseSize as usize));
                if Module32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

fn module_path(base: usize) -> Option<String> {
    let mut buf = [0u16; 1024];
    let n = unsafe { GetModuleFileNameW(Some(HMODULE(base as *mut c_void)), &mut buf) };
    (n > 0).then(|| String::from_utf16_lossy(&buf[..n as usize]))
}

fn file_version(path: &str) -> Option<String> {
    use windows::Win32::Storage::FileSystem::{
        GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
    };
    let p = wide(path);
    unsafe {
        let size = GetFileVersionInfoSizeW(PCWSTR(p.as_ptr()), None);
        if size == 0 {
            return None;
        }
        let mut buf = vec![0u8; size as usize];
        GetFileVersionInfoW(PCWSTR(p.as_ptr()), None, size, buf.as_mut_ptr() as *mut _).ok()?;
        let mut info: *mut c_void = std::ptr::null_mut();
        let mut len = 0u32;
        if !VerQueryValueW(
            buf.as_ptr() as *const _,
            PCWSTR(wide("\\").as_ptr()),
            &mut info,
            &mut len,
        )
        .as_bool()
        {
            return None;
        }
        let ffi = info as *const u32;
        let ms = *ffi.add(2);
        let ls = *ffi.add(3);
        Some(format!(
            "{}.{}.{}.{}",
            ms >> 16,
            ms & 0xFFFF,
            ls >> 16,
            ls & 0xFFFF
        ))
    }
}

#[repr(C)]
struct OsVersionInfoW {
    size: u32,
    major: u32,
    minor: u32,
    build: u32,
    platform: u32,
    csd: [u16; 128],
}

#[link(name = "ntdll")]
unsafe extern "system" {
    fn RtlGetVersion(info: *mut OsVersionInfoW) -> i32;
}

fn windows_build() -> u32 {
    let mut info = OsVersionInfoW {
        size: std::mem::size_of::<OsVersionInfoW>() as u32,
        major: 0,
        minor: 0,
        build: 0,
        platform: 0,
        csd: [0; 128],
    };
    unsafe {
        let _ = RtlGetVersion(&mut info);
    }
    info.build
}

fn process_names() -> Vec<(u32, String)> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0) else {
            return out;
        };
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                out.push((e.th32ProcessID, String::from_utf16_lossy(&e.szExeFile[..n])));
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

fn process_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    process_names().iter().any(|(p, _)| *p == pid)
}

fn conflict_name() -> Option<String> {
    let needles = ["StartAllBack", "ExplorerPatcher", "StartIsBack"];
    for (_, name) in process_names() {
        if needles.iter().any(|n| name.to_ascii_lowercase().contains(&n.to_ascii_lowercase())) {
            return Some(name);
        }
    }
    unsafe {
        if let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, 0) {
            let mut e = MODULEENTRY32W {
                dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
                ..Default::default()
            };
            if Module32FirstW(snap, &mut e).is_ok() {
                loop {
                    let n = e.szModule.iter().position(|&c| c == 0).unwrap_or(e.szModule.len());
                    let m = String::from_utf16_lossy(&e.szModule[..n]);
                    if needles.iter().any(|x| m.to_ascii_lowercase().contains(&x.to_ascii_lowercase())) {
                        let _ = CloseHandle(snap);
                        return Some(m);
                    }
                    if Module32NextW(snap, &mut e).is_err() {
                        break;
                    }
                }
            }
            let _ = CloseHandle(snap);
        }
    }
    None
}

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
                            let _ = SuspendThread(h);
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

fn make_trampoline(target: usize) -> Option<usize> {
    unsafe {
        let mem = VirtualAlloc(
            None,
            4096,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_EXECUTE_READWRITE,
        );
        if mem.is_null() {
            return None;
        }
        let mut code: Vec<u8> = vec![
            0x48, 0x89, 0x5C, 0x24, 0x10, // mov [rsp+0x10], rbx
            0x48, 0x89, 0x74, 0x24, 0x18, // mov [rsp+0x18], rsi
            0x55, // push rbp
            0x57, // push rdi
            0x41, 0x56, // push r14
        ];
        code.extend_from_slice(&[0x48, 0xB8]);
        code.extend_from_slice(&((target + PROLOGUE_LEN) as u64).to_le_bytes());
        code.extend_from_slice(&[0xFF, 0xE0]);
        std::ptr::copy_nonoverlapping(code.as_ptr(), mem as *mut u8, code.len());
        let _ = FlushInstructionCache(GetCurrentProcess(), Some(mem), code.len());
        Some(mem as usize)
    }
}

fn install_hook(target: usize) -> bool {
    unsafe {
        let saved = std::slice::from_raw_parts(target as *const u8, PROLOGUE_LEN);
        let mut orig = [0u8; PROLOGUE_LEN];
        orig.copy_from_slice(saved);
        if orig[0] != 0x48 || orig[1] != 0x89 || orig[2] != 0x5C || orig[3] != 0x24 {
            log(&format!("unexpected prologue: {orig:02x?}"));
            return false;
        }
        let Some(tramp) = make_trampoline(target) else {
            log("VirtualAlloc trampoline failed");
            return false;
        };
        f3_trampoline_ptr = tramp;
        let detour = f3_measure_detour as *const () as usize;
        let mut patch = Vec::with_capacity(PATCH_LEN);
        patch.extend_from_slice(&[0x48, 0xB8]);
        patch.extend_from_slice(&(detour as u64).to_le_bytes());
        patch.extend_from_slice(&[0xFF, 0xE0]);
        let mut ok = false;
        with_threads_suspended(|| {
            let mut old = PAGE_PROTECTION_FLAGS(0);
            if VirtualProtect(
                target as *const c_void,
                PROLOGUE_LEN,
                PAGE_EXECUTE_READWRITE,
                &mut old,
            )
            .is_err()
            {
                log("VirtualProtect(RWX) failed");
                return;
            }
            std::ptr::copy_nonoverlapping(patch.as_ptr(), target as *mut u8, PATCH_LEN);
            let mut tmp = PAGE_PROTECTION_FLAGS(0);
            let _ = VirtualProtect(target as *const c_void, PROLOGUE_LEN, old, &mut tmp);
            let _ = FlushInstructionCache(GetCurrentProcess(), Some(target as *const c_void), PROLOGUE_LEN);
            ok = true;
        });
        if ok {
            *ORIGINAL_BYTES.lock().unwrap() = orig;
            HOOK_TARGET.store(target, Ordering::Release);
            log(&format!(
                "hook installed at {target:#x} detour={detour:#x} trampoline={tramp:#x} orig={orig:02x?}"
            ));
        }
        ok
    }
}

fn uninstall_hook() -> bool {
    let target = HOOK_TARGET.swap(0, Ordering::AcqRel);
    if target == 0 {
        return true;
    }
    let orig = *ORIGINAL_BYTES.lock().unwrap();
    let mut ok = false;
    unsafe {
        with_threads_suspended(|| {
            let mut old = PAGE_PROTECTION_FLAGS(0);
            if VirtualProtect(
                target as *const c_void,
                PROLOGUE_LEN,
                PAGE_EXECUTE_READWRITE,
                &mut old,
            )
            .is_err()
            {
                log("VirtualProtect(RWX) restore failed");
                return;
            }
            std::ptr::copy_nonoverlapping(orig.as_ptr(), target as *mut u8, PROLOGUE_LEN);
            let mut tmp = PAGE_PROTECTION_FLAGS(0);
            let _ = VirtualProtect(target as *const c_void, PROLOGUE_LEN, old, &mut tmp);
            let _ = FlushInstructionCache(GetCurrentProcess(), Some(target as *const c_void), PROLOGUE_LEN);
            ok = true;
        });
    }
    if ok {
        log(&format!("hook restored at {target:#x}"));
    }
    ok
}

fn margins_map() -> std::sync::MutexGuard<'static, Option<HashMap<usize, Thickness>>> {
    MARGINS.lock().unwrap()
}

fn margins_empty() -> bool {
    margins_map().as_ref().map(|m| m.is_empty()).unwrap_or(true)
}

fn qiff(this: *mut c_void) -> Option<*mut c_void> {
    // SystemTrayFrame is a C++/WinRT object with several interface subobjects.
    // The implementation pointer is not itself a COM interface pointer. Try
    // the interface subobject slots observed on this build and use the one
    // whose QueryInterface accepts IFrameworkElement.
    let ranges = if ENABLE_WIDE_QI_SCAN { module_ranges() } else { Vec::new() };
    let narrow = [0x18usize, 0x20, 0x28, 0x30, 0x38, 0x40, 0x48, 0x00];
    let wide: Vec<usize> = if ENABLE_WIDE_QI_SCAN {
        (0usize..0x1000).step_by(8).collect()
    } else {
        Vec::new()
    };
    let offsets: &[usize] = if ENABLE_WIDE_QI_SCAN { &wide } else { &narrow };
    for &off in offsets {
        unsafe {
            let iface = (this as usize + off) as *mut c_void;
            let vt = *(iface as *const usize) as *const usize;
            let vt_addr = vt as usize;
            if vt.is_null()
                || (ENABLE_WIDE_QI_SCAN
                    && !ranges.iter().any(|(lo, hi)| vt_addr >= *lo && vt_addr < *hi))
            {
                continue;
            }
            let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
                std::mem::transmute(*vt);
            let mut out: *mut c_void = std::ptr::null_mut();
            let hr = qi(iface, &IID_IFRAMEWORK_ELEMENT, &mut out);
            if hr >= 0 && !out.is_null() {
                log(&format!("QI IFrameworkElement ok at off={off:#x} iface={iface:p} out={out:p}"));
                return Some(out);
            }
        }
    }
    None
}

fn debug_qi_unknown(this: *mut c_void) {
    unsafe {
        let iface = (this as usize + 0x38) as *mut c_void;
        let vt = *(iface as *const usize) as *const usize;
        let qi: unsafe extern "system" fn(*mut c_void, *const GUID, *mut *mut c_void) -> i32 =
            std::mem::transmute(*vt);
        let mut out: *mut c_void = std::ptr::null_mut();
        let hr = qi(iface, &IID_IUNKNOWN, &mut out);
        log(&format!("debug QI IUnknown at +0x38: hr={hr:#x} out={out:p}"));
        if hr >= 0 && !out.is_null() {
            release(out);
        }
    }
}

fn get_margin(fe: *mut c_void) -> Option<Thickness> {
    unsafe {
        let vt = *(fe as *const usize) as *const usize;
        let get: unsafe extern "system" fn(*mut c_void, *mut Thickness) -> i32 =
            std::mem::transmute(*vt.add(SLOT_GET_MARGIN));
        let mut t = Thickness::default();
        (get(fe, &mut t) >= 0).then_some(t)
    }
}

fn put_margin(fe: *mut c_void, t: Thickness) -> bool {
    unsafe {
        let vt = *(fe as *const usize) as *const usize;
        let put: unsafe extern "system" fn(*mut c_void, Thickness) -> i32 =
            std::mem::transmute(*vt.add(SLOT_PUT_MARGIN));
        put(fe, t) >= 0
    }
}

fn release(fe: *mut c_void) {
    unsafe {
        let vt = *(fe as *const usize) as *const usize;
        let rel: unsafe extern "system" fn(*mut c_void) -> u32 = std::mem::transmute(*vt.add(2));
        rel(fe);
    }
}

fn restore_one(this: *mut c_void) {
    let orig = {
        let mut guard = margins_map();
        if let Some(map) = guard.as_mut() {
            map.remove(&(this as usize))
        } else {
            None
        }
    };
    if let Some(orig) = orig {
        if let Some(fe) = qiff(this) {
            let ok = put_margin(fe, orig);
            release(fe);
            log(&format!(
                "restored margin for {this:p}: {orig:?} ok={ok}"
            ));
        }
    }
}

fn apply_one(this: *mut c_void, width: f64) {
    let Some(fe) = qiff(this) else {
        log(&format!("apply_one: no IFrameworkElement for {this:p}"));
        return;
    };
    let Some(cur) = get_margin(fe) else {
        log(&format!("apply_one: get_Margin failed for {this:p} fe={fe:p}"));
        release(fe);
        return;
    };
    let orig = {
        let mut guard = margins_map();
        let map = guard.get_or_insert_with(HashMap::new);
        *map.entry(this as usize).or_insert(cur)
    };
    let mut desired = orig;
    desired.right = orig.right + width;
    if (cur.right - desired.right).abs() > 0.01
        || (cur.left - desired.left).abs() > 0.01
        || (cur.top - desired.top).abs() > 0.01
        || (cur.bottom - desired.bottom).abs() > 0.01
    {
        let ok = put_margin(fe, desired);
        log(&format!(
            "apply_one: {this:p} cur={cur:?} orig={orig:?} desired={desired:?} put_ok={ok}"
        ));
        if !ok {
            log(&format!("put_Margin failed for {this:p}"));
        }
    }
    release(fe);
}

#[no_mangle]
pub unsafe extern "system" fn f3_measure_pre(this: *mut c_void) {
    let h = HITS.fetch_add(1, Ordering::Relaxed) + 1;
    if h == 1 || h % 1000 == 0 {
        log(&format!("measure hit #{h} this={this:p}"));
        if h == 1 {
            debug_qi_unknown(this);
        }
    }
    if this.is_null() {
        return;
    }
    if RESTORE.load(Ordering::Acquire) || !ENABLED.load(Ordering::Acquire) {
        restore_one(this);
        return;
    }
    let width = SLOT_WIDTH.load(Ordering::Relaxed) as f64;
    if width <= 0.0 {
        restore_one(this);
        return;
    }
    apply_one(this, width);
}

fn trigger_relayout_all() {
    unsafe {
        unsafe extern "system" fn cb(hwnd: windows::Win32::Foundation::HWND, lp: LPARAM) -> windows::core::BOOL {
            let mut buf = [0u16; 128];
            let n = GetClassNameW(hwnd, &mut buf);
            let cls = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
            if cls == "Shell_TrayWnd" || cls == "Shell_SecondaryTrayWnd" {
                let _ = SendMessageW(
                    hwnd,
                    WM_SETTINGCHANGE,
                    Some(WPARAM(0x10047)),
                    Some(LPARAM(0)),
                );
            }
            let _ = lp;
            windows::core::BOOL(1)
        }
        let _ = EnumWindows(Some(cb), LPARAM(0));
    }
}

fn fail_and_unload(msg: &str) -> ! {
    log(msg);
    reg_set("Status", 2);
    reg_set("HookInstalled", 0);
    reg_set("ReadyToUnload", 1);
    let h = HINSTANCE.load(Ordering::Acquire);
    if h != 0 {
        unsafe {
            FreeLibraryAndExitThread(HMODULE(h as *mut c_void), 0);
        }
    }
    loop {
        std::thread::sleep(Duration::from_secs(60));
    }
}

fn worker() {
    let pid = unsafe { GetCurrentProcessId() };
    log(&format!("helper attached pid={pid}"));
    let build = windows_build();
    if build != 26100 {
        fail_and_unload(&format!("build gate failed: {build} != 26100"));
    }
    if let Some(c) = conflict_name() {
        fail_and_unload(&format!("conflict gate failed: {c}"));
    }
    let mut base = 0usize;
    for _ in 0..300 {
        if let Some(b) = module_base_by_name("Taskbar.View.dll") {
            base = b;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if base == 0 {
        fail_and_unload("Taskbar.View.dll not loaded after 30s");
    }
    let path = module_path(base).unwrap_or_default();
    let ver = file_version(&path).unwrap_or_default();
    if ver != TASKBAR_VIEW_VERSION {
        fail_and_unload(&format!(
            "Taskbar.View version gate failed: {ver} != {TASKBAR_VIEW_VERSION}"
        ));
    }
    let target = base + RVA_MEASURE_IMPL;
    MODULE_BASE.store(base, Ordering::Release);
    if !install_hook(target) {
        fail_and_unload("install_hook failed");
    }
    reg_set("HookInstalled", 1);
    reg_set("Status", 1);
    let mut last_width = u32::MAX;
    let mut last_enabled = false;
    loop {
        let enabled = reg_get("Enabled").unwrap_or(0) != 0;
        let width = reg_get("SlotWidth").unwrap_or(0);
        let uninstall = reg_get("Uninstall").unwrap_or(0) != 0;
        let owner = reg_get("OwnerPid").unwrap_or(0);
        let owner_alive = process_alive(owner);
        let want_restore = uninstall || !enabled || !owner_alive;
        if want_restore {
            log(&format!(
                "restore requested: uninstall={uninstall} enabled={enabled} owner={owner} alive={owner_alive}"
            ));
            ENABLED.store(false, Ordering::Release);
            SLOT_WIDTH.store(0, Ordering::Release);
            RESTORE.store(true, Ordering::Release);
            for _ in 0..40 {
                trigger_relayout_all();
                if margins_empty() {
                    break;
                }
                std::thread::sleep(Duration::from_millis(100));
            }
            if !margins_empty() {
                log("restore timeout: margins still tracked, keeping hook for retry");
                reg_set("Status", 3);
                std::thread::sleep(Duration::from_millis(500));
                continue;
            }
            if !uninstall_hook() {
                log("uninstall_hook failed");
                reg_set("Status", 3);
                return;
            }
            reg_set("HookInstalled", 0);
            reg_set("Status", 0);
            reg_set("ReadyToUnload", 1);
            log("restored and unhooked; unloading helper");
            let h = HINSTANCE.load(Ordering::Acquire);
            if h != 0 {
                unsafe {
                    FreeLibraryAndExitThread(HMODULE(h as *mut c_void), 0);
                }
            }
            return;
        }
        ENABLED.store(true, Ordering::Release);
        SLOT_WIDTH.store(width, Ordering::Release);
        if width != last_width || enabled != last_enabled {
            log(&format!("active: width={width} owner={owner}"));
            trigger_relayout_all();
            last_width = width;
            last_enabled = enabled;
        }
        let count = margins_map().as_ref().map(|m| m.len()).unwrap_or(0) as u32;
        reg_set("ActiveElements", count);
        reg_set("Hits", HITS.load(Ordering::Relaxed));
        std::thread::sleep(Duration::from_millis(150));
    }
}

unsafe extern "system" fn worker_start(_p: *mut c_void) -> u32 {
    std::thread::sleep(Duration::from_millis(30));
    worker();
    0
}

#[no_mangle]
pub extern "system" fn DllMain(
    hinst: *mut c_void,
    reason: u32,
    _reserved: *mut c_void,
) -> windows::core::BOOL {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        HINSTANCE.store(hinst as usize, Ordering::Release);
        unsafe {
            let _ = windows::Win32::System::Threading::CreateThread(
                None,
                0,
                Some(worker_start),
                None,
                windows::Win32::System::Threading::THREAD_CREATION_FLAGS(0),
                None,
            );
        }
    }
    windows::core::BOOL(1)
}
