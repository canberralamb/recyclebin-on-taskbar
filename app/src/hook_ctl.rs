//! Phase 3b 控制端：把"任务栏尺寸倍率"变成对 explorer 的一次安全注入。
//!
//! 分工（见 docs/PHASE3B.md §8）：
//! - 本模块负责**写配置、注入/卸载 `tbhook.dll`**；
//! - 目标函数的 RVA 由本模块解析（内置偏移表 → 缓存 → 预留的联网下载），
//!   注入的 DLL 只负责打补丁，里面没有 HTTP / PDB 代码。
//!
//! 安全约定：卸载必须先让 DLL 还原它打的补丁（`Uninstall` → `ReadyToUnload`），
//! 再 `FreeLibrary`；否则 shell 会跳进已 unmap 的代码（实测会崩 explorer）。

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W,
    TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows::Win32::System::Registry::HKEY_CURRENT_USER;
use windows::Win32::System::Threading::{
    CreateRemoteThread, OpenProcess, WaitForSingleObject, PROCESS_CREATE_THREAD,
    PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_WRITE,
};

use crate::util::{reg_set_u32, reg_u32};

pub const HOOK_KEY: &str = r"Software\BetterTaskbar\Hook";

/// 调尺寸时可能出现的两类失败：需要联网取符号 / 其它错误
#[derive(Debug)]
pub enum ScaleError {
    /// 当前 Windows build 没有内置偏移表，需要联网下载 PDB（值是版本号）
    NeedDownload(String),
    Failed(String),
}

impl std::fmt::Display for ScaleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            ScaleError::NeedDownload(v) => {
                write!(f, "当前 Windows build（Taskbar.View {v}）还没有内置偏移表")
            }
            ScaleError::Failed(e) => write!(f, "{e}"),
        }
    }
}

/// 内置偏移表（本机实测 build，见 docs/PHASE3B.md §8）
const BUILTIN: &[(&str, crate::symbols::TargetRvas)] = &[(
    "2124.16705.20.0",
    crate::symbols::TargetRvas {
        frame: 0x74b90,
        icon_ts: 0x75a34,
        icon_d: 0x294618,
    },
)];

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

/// 解析目标函数 RVA。顺序：内置表 → 注册表缓存 → 联网下载 PDB（需允许）。
fn resolve_rvas(
    allow_download: bool,
    progress: &dyn Fn(&str),
) -> Result<(String, crate::symbols::TargetRvas), ScaleError> {
    let ver = crate::symbols::taskbar_view_version()
        .ok_or_else(|| ScaleError::Failed("读不到 Taskbar.View.dll 版本号".into()))?;
    if let Some((_, r)) = BUILTIN.iter().find(|(v, _)| *v == ver) {
        return Ok((ver, *r));
    }
    let cached = (
        crate::util::reg_string(HKEY_CURRENT_USER, HOOK_KEY, "CacheVersion"),
        reg_u32(HKEY_CURRENT_USER, HOOK_KEY, "CacheFrame"),
        reg_u32(HKEY_CURRENT_USER, HOOK_KEY, "CacheIconTs"),
        reg_u32(HKEY_CURRENT_USER, HOOK_KEY, "CacheIconD"),
    );
    if let (Some(v), Some(frame), Some(icon_ts), Some(icon_d)) = cached {
        if v == ver && frame != 0 {
            return Ok((
                ver,
                crate::symbols::TargetRvas {
                    frame,
                    icon_ts,
                    icon_d,
                },
            ));
        }
    }
    if !allow_download {
        return Err(ScaleError::NeedDownload(ver));
    }
    match crate::symbols::fetch_from_symbol_server(progress) {
        Ok(rvas) => {
            let _ = crate::util::reg_set_string(HKEY_CURRENT_USER, HOOK_KEY, "CacheVersion", &ver);
            let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "CacheFrame", rvas.frame);
            let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "CacheIconTs", rvas.icon_ts);
            let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "CacheIconD", rvas.icon_d);
            Ok((ver, rvas))
        }
        Err(e) => Err(ScaleError::Failed(e)),
    }
}

fn find_explorer_pid() -> Option<u32> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut pid = None;
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let exe = crate::util::from_wide(&e.szExeFile);
                if exe.eq_ignore_ascii_case("explorer.exe") {
                    pid = Some(e.th32ProcessID);
                    break;
                }
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        pid
    }
}

fn remote_module(pid: u32, name: &str) -> Option<usize> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, pid).ok()?;
        let mut e = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        if Module32FirstW(snap, &mut e).is_ok() {
            loop {
                if crate::util::from_wide(&e.szModule).eq_ignore_ascii_case(name) {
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

fn hook_dll_path() -> Option<std::path::PathBuf> {
    let exe = std::env::current_exe().ok()?;
    let dir = exe.parent()?.to_path_buf();
    let p = dir.join("tbhook.dll");
    p.is_file().then_some(p)
}

fn inject_dll(pid: u32, dll: &std::path::Path) -> Result<(), String> {
    unsafe {
        let k32 = GetModuleHandleW(PCWSTR(wide("kernel32.dll").as_ptr()))
            .map_err(|e| format!("GetModuleHandleW(kernel32): {e}"))?;
        let p = OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_QUERY_INFORMATION
                | PROCESS_VM_OPERATION
                | PROCESS_VM_WRITE,
            false,
            pid,
        )
        .map_err(|e| format!("OpenProcess(explorer): {e}"))?;

        let path_w: Vec<u16> = dll.as_os_str().encode_wide().chain(Some(0)).collect();
        let bytes = path_w.len() * 2;
        let remote = VirtualAllocEx(p, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null() {
            let _ = CloseHandle(p);
            return Err("VirtualAllocEx 失败".into());
        }
        let mut written = 0usize;
        WriteProcessMemory(p, remote, path_w.as_ptr() as *const _, bytes, Some(&mut written))
            .map_err(|e| format!("WriteProcessMemory: {e}"))?;

        let load = GetProcAddress(k32, PCSTR(b"LoadLibraryW\0".as_ptr()))
            .ok_or("找不到 LoadLibraryW")?;
        let t = CreateRemoteThread(p, None, 0, Some(std::mem::transmute(load)), Some(remote), 0, None)
            .map_err(|e| format!("CreateRemoteThread: {e}"))?;
        let wait = WaitForSingleObject(t, 8000);
        let _ = VirtualFreeEx(p, remote, 0, MEM_RELEASE);
        let _ = CloseHandle(t);
        let _: HANDLE = p;
        let _ = CloseHandle(p);
        if wait != WAIT_OBJECT_0 {
            return Err("注入超时".into());
        }
        Ok(())
    }
}

fn unload_dll(pid: u32, base: usize) -> Result<(), String> {
    unsafe {
        let k32 = GetModuleHandleW(PCWSTR(wide("kernel32.dll").as_ptr()))
            .map_err(|e| format!("GetModuleHandleW(kernel32): {e}"))?;
        let free = GetProcAddress(k32, PCSTR(b"FreeLibrary\0".as_ptr()))
            .ok_or("找不到 FreeLibrary")?;
        let p = OpenProcess(PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION, false, pid)
            .map_err(|e| format!("OpenProcess: {e}"))?;
        let t = CreateRemoteThread(
            p,
            None,
            0,
            Some(std::mem::transmute(free)),
            Some(base as *const core::ffi::c_void),
            0,
            None,
        )
        .map_err(|e| format!("CreateRemoteThread(FreeLibrary): {e}"))?;
        let _ = WaitForSingleObject(t, 5000);
        let _ = CloseHandle(t);
        let _ = CloseHandle(p);
        Ok(())
    }
}

/// 应用倍率（1.0 = 关掉 hook）。返回给用户看的一句话。
///
/// 未知 Windows build 时会先返回 `ScaleError::NeedDownload`；
/// 调用方确认后带 `allow_download = true` 再来一次。
pub fn set_scale(scale: f32, allow_download: bool) -> Result<String, ScaleError> {
    let permille = (scale * 1000.0).round().clamp(500.0, 2000.0) as u32;
    if permille == 1000 {
        disable().map_err(ScaleError::Failed)?;
        return Ok("任务栏尺寸已恢复系统默认".into());
    }
    let pid = find_explorer_pid().ok_or_else(|| ScaleError::Failed("找不到 explorer.exe".into()))?;

    let (ver, rvas) = resolve_rvas(allow_download, &|msg| crate::logi!("{msg}"))?;
    let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "RvaFrameSize", rvas.frame);
    let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "RvaIconHeightTs", rvas.icon_ts);
    let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "RvaIconHeightD", rvas.icon_d);
    let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "ScalePermille", permille);
    let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "Uninstall", 0);
    let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "ReadyToUnload", 0);

    if remote_module(pid, "tbhook.dll").is_some() {
        // 已注入：DLL 的工作线程会自己读新倍率并重排
        crate::logi!("任务栏尺寸改为 {scale:.2}x（hook 已在运行，版本 {ver}）");
        return Ok(format!("任务栏尺寸 {scale:.2}x（已生效）"));
    }

    let dll = hook_dll_path()
        .ok_or_else(|| ScaleError::Failed("找不到 tbhook.dll（应与 better-taskbar.exe 同目录）".into()))?;
    inject_dll(pid, &dll).map_err(ScaleError::Failed)?;
    crate::logi!("已注入 tbhook.dll（版本 {ver}，倍率 {scale:.2}x）");
    Ok(format!("任务栏尺寸 {scale:.2}x（已注入 explorer）"))
}

/// 关掉 hook：还原补丁 → 卸载 DLL
pub fn disable() -> Result<(), String> {
    let Some(pid) = find_explorer_pid() else {
        return Ok(());
    };
    if remote_module(pid, "tbhook.dll").is_none() {
        return Ok(());
    }
    let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "ReadyToUnload", 0);
    let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "Uninstall", 1);

    // 等 DLL 自己还原补丁并退出工作线程
    let mut ready = false;
    for _ in 0..50 {
        std::thread::sleep(std::time::Duration::from_millis(100));
        if reg_u32(HKEY_CURRENT_USER, HOOK_KEY, "ReadyToUnload") == Some(1) {
            ready = true;
            break;
        }
    }
    if !ready {
        crate::logi!("警告：tbhook 未在 5 秒内确认可卸载，跳过 FreeLibrary");
        return Err("hook 没有正常退出，已放弃卸载（restart explorer 可恢复）".into());
    }
    if let Some(base) = remote_module(pid, "tbhook.dll") {
        unload_dll(pid, base)?;
    }
    let _ = reg_set_u32(HKEY_CURRENT_USER, HOOK_KEY, "Uninstall", 0);
    crate::logi!("已卸载 tbhook.dll 并还原任务栏");
    Ok(())
}

/// hook 当前是否在运行
pub fn is_active() -> bool {
    find_explorer_pid()
        .map(|pid| remote_module(pid, "tbhook.dll").is_some())
        .unwrap_or(false)
}
