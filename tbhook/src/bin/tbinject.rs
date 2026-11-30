//! tbhook 的一次性注入器（Phase 3b 方案 B）。
//!
//! 只做 `CreateRemoteThread(LoadLibraryW)`；卸载走远程 `FreeLibrary`，
//! 用 ToolHelp 的 `modBaseAddr` 定位模块（线程退出码只有 32 位，带不动 64 位基址）。

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, HANDLE, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows::Win32::System::Threading::{
    CreateRemoteThread, OpenProcess, WaitForSingleObject, PROCESS_CREATE_THREAD,
    PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_WRITE,
};

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn get_dword(subkey: &str, name: &str) -> Option<u32> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let sub = wide(subkey);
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
            Some(&mut data as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    (rc.0 == 0).then_some(data)
}

fn set_dword(subkey: &str, name: &str, value: u32) {
    use windows::Win32::System::Registry::{RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD};
    let sub = wide(subkey);
    let val = wide(name);
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            REG_DWORD.0,
            Some(&value as *const u32 as *const core::ffi::c_void),
            std::mem::size_of::<u32>() as u32,
        );
    }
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

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let unload = args.iter().any(|a| a == "--unload");
    let Some(pid) = find_pid("explorer.exe") else {
        eprintln!("没找到 explorer.exe");
        return;
    };

    unsafe {
        let k32 = GetModuleHandleW(PCWSTR(wide("kernel32.dll").as_ptr())).unwrap();
        if unload {
            let Some(base) = remote_module(pid, "tbhook.dll") else {
                println!("explorer 里没有 tbhook.dll");
                return;
            };
            // 先让 DLL 自己还原它打的补丁并退出工作线程，再 FreeLibrary——
            // 直接 FreeLibrary 会让 shell 跳进已 unmap 的 detour，实测会崩 explorer。
            set_dword("Software\\BetterTaskbar\\Hook", "ReadyToUnload", 0);
            set_dword("Software\\BetterTaskbar\\Hook", "Uninstall", 1);
            let mut ready = false;
            for _ in 0..50 {
                std::thread::sleep(std::time::Duration::from_millis(100));
                if get_dword("Software\\BetterTaskbar\\Hook", "ReadyToUnload").unwrap_or(0) == 1 {
                    ready = true;
                    break;
                }
            }
            if !ready {
                println!("警告：DLL 没有在 5 秒内确认可卸载（可能没装 hook）");
            } else {
                println!("DLL 已还原补丁并退出工作线程");
            }
            let free = GetProcAddress(k32, PCSTR(b"FreeLibrary\0".as_ptr())).unwrap();
            let p = OpenProcess(PROCESS_CREATE_THREAD | PROCESS_QUERY_INFORMATION, false, pid)
                .expect("OpenProcess 失败");
            let t = CreateRemoteThread(
                p,
                None,
                0,
                Some(std::mem::transmute(free)),
                Some(base as *const core::ffi::c_void),
                0,
                None,
            )
            .expect("CreateRemoteThread 失败");
            let _ = WaitForSingleObject(t, 5000);
            let _ = CloseHandle(t);
            let _ = CloseHandle(p);
            println!("已请求卸载 tbhook.dll");
            std::thread::sleep(std::time::Duration::from_millis(600));
            println!(
                "卸载后仍在: {:?}",
                remote_module(pid, "tbhook.dll")
            );
            return;
        }

        let dll = args
            .first()
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("tbhook.dll"));
        let dll = dll.canonicalize().unwrap_or(dll);
        if !dll.is_file() {
            eprintln!("找不到 DLL: {}", dll.display());
            return;
        }
        println!("注入 {} → explorer.exe (pid={pid})", dll.display());

        let p = OpenProcess(
            PROCESS_CREATE_THREAD
                | PROCESS_QUERY_INFORMATION
                | PROCESS_VM_OPERATION
                | PROCESS_VM_WRITE,
            false,
            pid,
        )
        .expect("OpenProcess 失败（权限？）");

        let path_w = wide(&dll.to_string_lossy());
        let bytes = path_w.len() * 2;
        let remote = VirtualAllocEx(p, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null() {
            eprintln!("VirtualAllocEx 失败");
            return;
        }
        let mut written = 0usize;
        WriteProcessMemory(
            p,
            remote,
            path_w.as_ptr() as *const _,
            bytes,
            Some(&mut written),
        )
        .expect("WriteProcessMemory 失败");

        let load = GetProcAddress(k32, PCSTR(b"LoadLibraryW\0".as_ptr())).unwrap();
        let t = CreateRemoteThread(
            p,
            None,
            0,
            Some(std::mem::transmute(load)),
            Some(remote),
            0,
            None,
        )
        .expect("CreateRemoteThread 失败");
        let w = WaitForSingleObject(t, 8000);
        println!("远程加载{}", if w == WAIT_OBJECT_0 { "完成" } else { "超时" });
        let _ = VirtualFreeEx(p, remote, 0, MEM_RELEASE);
        let _ = CloseHandle(t);
        let _: HANDLE = p;
        let _ = CloseHandle(p);
    }
}
