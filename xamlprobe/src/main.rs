//! 一次性注入器，用来验证 Phase 2b 的 explorer 注入路径是否可行。
//!
//! 只做 `CreateRemoteThread(LoadLibraryW)` 这一件事，剩下的判断交给注入进去的
//! `bt_hook.dll` 自己写日志，这样即使注入失败也不会影响 explorer。

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::time::{Duration, Instant};

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateRemoteThread, GetCurrentProcessId, OpenProcess, WaitForSingleObject,
    PROCESS_CREATE_THREAD, PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_WRITE,
};

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn find_pid(name: &str) -> Option<u32> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut pid = None;
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let exe = String::from_utf16_lossy(
                    &e.szExeFile[..e.szExeFile.iter().position(|&c| c == 0).unwrap_or(0)],
                );
                if exe.eq_ignore_ascii_case(name) {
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

fn log_tail() -> String {
    let p = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("BetterTaskbar")
        .join("hook.log");
    std::fs::read_to_string(p).unwrap_or_default()
}

fn main() {
    if std::env::args().any(|a| a == "--unload") {
        unload();
        return;
    }
    let dll = std::env::args()
        .nth(1)
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|p| p.parent().map(|d| d.join("bt_hook.dll")))
                .unwrap_or_else(|| PathBuf::from("bt_hook.dll"))
        });
    if !dll.is_file() {
        eprintln!("找不到 DLL: {}", dll.display());
        std::process::exit(2);
    }
    let dll = dll.canonicalize().unwrap_or(dll);
    println!("DLL = {}", dll.display());

    let pid = match find_pid("explorer.exe") {
        Some(p) => p,
        None => {
            eprintln!("没找到 explorer.exe");
            std::process::exit(1);
        }
    };
    println!("explorer.exe pid = {pid}");
    if pid == unsafe { GetCurrentProcessId() } {
        eprintln!("拒绝注入自己");
        std::process::exit(1);
    }

    let before = log_tail().len();

    unsafe {
        let process = match OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_QUERY_INFORMATION
                | PROCESS_VM_OPERATION
                | PROCESS_VM_WRITE,
            false,
            pid,
        ) {
            Ok(h) => h,
            Err(e) => {
                eprintln!("OpenProcess 失败: {e:?}（可能是权限/受保护进程）");
                std::process::exit(1);
            }
        };

        let path_w = wide(&dll.to_string_lossy());
        let bytes = path_w.len() * 2;
        let remote_path = VirtualAllocEx(
            process,
            None,
            bytes,
            MEM_COMMIT | MEM_RESERVE,
            PAGE_READWRITE,
        );
        if remote_path.is_null() {
            eprintln!("VirtualAllocEx 失败: {:?}", windows::core::Error::from_thread());
            std::process::exit(1);
        }
        let mut written = 0usize;
        if windows::Win32::System::Diagnostics::Debug::WriteProcessMemory(
            process,
            remote_path,
            path_w.as_ptr() as *const _,
            bytes,
            Some(&mut written),
        )
        .is_err()
        {
            eprintln!("WriteProcessMemory 失败");
            std::process::exit(1);
        }
        println!("已写入 {written} 字节路径");

        // kernel32!LoadLibraryW 在双方进程中的映射地址一致，可以直接用本地地址
        let k32 = GetModuleHandleW(PCWSTR(wide("kernel32.dll").as_ptr())).unwrap();
        let load_library = GetProcAddress(k32, PCSTR(b"LoadLibraryW\0".as_ptr())).unwrap();

        let thread = match CreateRemoteThread(
            process,
            None,
            0,
            Some(std::mem::transmute(load_library)),
            Some(remote_path),
            0,
            None,
        ) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("CreateRemoteThread 失败: {e:?}");
                std::process::exit(1);
            }
        };

        let wait = WaitForSingleObject(thread, 8000);
        println!(
            "远程 LoadLibraryW 等待结果: {:?}",
            if wait == WAIT_OBJECT_0 { "已完成" } else { "超时" }
        );

        let _ = VirtualFreeEx(process, remote_path, 0, MEM_RELEASE);
        let _ = CloseHandle(thread);

        // 等 DLL 自己把日志写完（它在另一个进程里跑）
        let deadline = Instant::now() + Duration::from_secs(6);
        let mut done = false;
        while Instant::now() < deadline {
            let tail = log_tail();
            if tail.len() > before && tail.contains("探测结束") {
                done = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(150));
        }

        let tail = log_tail();
        println!("-------- hook.log 新增部分 --------");
        println!("{}", &tail[before.min(tail.len())..]);
        println!("----------------------------------");
        if done {
            println!("结果: 注入并执行成功");
        } else {
            println!("结果: 未见 DLL 回执（可能被安全策略拦截）");
        }

        let _: HANDLE = process;
        let _ = CloseHandle(process);
    }
}

/// 找出目标进程里某个模块的基址。
/// ToolHelp 的 `modBaseAddr` 是指针宽度，能拿到完整 64 位地址——
/// 线程退出码只有 32 位，拿不到高地址，所以卸载必须走这条路。
fn remote_module(pid: u32, name: &str) -> Option<usize> {
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE,
    };
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE, pid).ok()?;
        let mut e = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        if Module32FirstW(snap, &mut e).is_ok() {
            loop {
                let m = String::from_utf16_lossy(
                    &e.szModule[..e.szModule.iter().position(|&c| c == 0).unwrap_or(0)],
                );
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

/// 把已经加载进 explorer 的 bt_hook.dll 卸载掉（远程 `FreeLibrary`）
fn unload() {
    let Some(pid) = find_pid("explorer.exe") else {
        eprintln!("没找到 explorer.exe");
        return;
    };
    let Some(base) = remote_module(pid, "bt_hook.dll") else {
        println!("explorer 里没有 bt_hook.dll");
        return;
    };
    unsafe {
        let k32 = GetModuleHandleW(PCWSTR(wide("kernel32.dll").as_ptr())).unwrap();
        let free = GetProcAddress(k32, PCSTR(b"FreeLibrary\0".as_ptr())).unwrap();
        let Ok(process) =
            OpenProcess(PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION, false, pid)
        else {
            eprintln!("OpenProcess 失败");
            return;
        };
        let th = CreateRemoteThread(
            process,
            None,
            0,
            Some(std::mem::transmute(free)),
            Some(base as *const core::ffi::c_void),
            0,
            None,
        );
        match th {
            Ok(t) => {
                let _ = WaitForSingleObject(t, 5000);
                let _ = CloseHandle(t);
                println!("已请求卸载 bt_hook.dll（base={base:#x}）");
            }
            Err(e) => eprintln!("CreateRemoteThread 失败: {e:?}"),
        }
        let _ = CloseHandle(process);
    }
    std::thread::sleep(Duration::from_millis(600));
    match remote_module(pid, "bt_hook.dll") {
        None => println!("卸载完成，explorer 里已无 bt_hook.dll"),
        Some(b) => println!("仍然存在: {b:#x}（可能还有其他引用）"),
    }
}

