//! Controller for the Feature 3 spike helper.
//! Usage:
//!   f3ctl enable <helper.dll> <owner_pid> <slot_width_px>
//!   f3ctl disable
//!   f3ctl status
//!   f3ctl setwidth <px>
//!   f3ctl setowner <pid>

use std::ffi::c_void;
use std::path::PathBuf;
use std::time::Duration;

use windows::core::{PCSTR, PCWSTR};
use windows::Win32::Foundation::{CloseHandle, WAIT_OBJECT_0};
use windows::Win32::System::Diagnostics::Debug::WriteProcessMemory;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, Process32FirstW, Process32NextW,
    MODULEENTRY32W, PROCESSENTRY32W, TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Memory::{
    VirtualAllocEx, VirtualFreeEx, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READWRITE,
};
use windows::Win32::System::Registry::{
    RegCreateKeyW, RegGetValueW, RegSetKeyValueW, HKEY, HKEY_CURRENT_USER, REG_DWORD,
    RRF_RT_REG_DWORD,
};
use windows::Win32::System::Threading::{
    CreateRemoteThread, OpenProcess, WaitForSingleObject, PROCESS_CREATE_THREAD,
    PROCESS_QUERY_INFORMATION, PROCESS_VM_OPERATION, PROCESS_VM_WRITE,
};

const CFG_KEY: &str = r"Software\RecycleBinOnTaskbar\Feature3Spike";
const HELPER_NAME: &str = "f3helper.dll";

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn ensure_key() {
    let sub = wide(CFG_KEY);
    let mut h = HKEY::default();
    unsafe {
        let _ = RegCreateKeyW(HKEY_CURRENT_USER, PCWSTR(sub.as_ptr()), &mut h);
        if !h.0.is_null() {
            let _ = windows::Win32::System::Registry::RegCloseKey(h);
        }
    }
}

fn get(name: &str) -> Option<u32> {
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

fn set(name: &str, value: u32) {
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

fn find_explorer_pid() -> Option<u32> {
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0).ok()?;
        let mut e = PROCESSENTRY32W {
            dwSize: std::mem::size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut found = None;
        if Process32FirstW(snap, &mut e).is_ok() {
            loop {
                let n = e.szExeFile.iter().position(|&c| c == 0).unwrap_or(e.szExeFile.len());
                let name = String::from_utf16_lossy(&e.szExeFile[..n]);
                if name.eq_ignore_ascii_case("explorer.exe") {
                    found = Some(e.th32ProcessID);
                    break;
                }
                if Process32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
        found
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

fn inject(pid: u32, dll: &PathBuf) -> Result<(), String> {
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
        let path_w = wide(&dll.to_string_lossy());
        let bytes = path_w.len() * 2;
        let remote = VirtualAllocEx(p, None, bytes, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        if remote.is_null() {
            let _ = CloseHandle(p);
            return Err("VirtualAllocEx failed".into());
        }
        let mut written = 0usize;
        WriteProcessMemory(p, remote, path_w.as_ptr() as *const _, bytes, Some(&mut written))
            .map_err(|e| format!("WriteProcessMemory: {e}"))?;
        let load = GetProcAddress(k32, PCSTR(b"LoadLibraryW\0".as_ptr())).ok_or("LoadLibraryW missing")?;
        let t = CreateRemoteThread(
            p,
            None,
            0,
            Some(std::mem::transmute(load)),
            Some(remote),
            0,
            None,
        )
        .map_err(|e| format!("CreateRemoteThread: {e}"))?;
        let wait = WaitForSingleObject(t, 8000);
        let _ = VirtualFreeEx(p, remote, 0, MEM_RELEASE);
        let _ = CloseHandle(t);
        let _ = CloseHandle(p);
        if wait != WAIT_OBJECT_0 {
            return Err("injection timed out".into());
        }
        Ok(())
    }
}

fn print_status() {
    let pid = find_explorer_pid();
    let loaded = pid.and_then(|p| remote_module(p, HELPER_NAME)).is_some();
    println!("explorer_pid={pid:?} helper_loaded={loaded}");
    for k in [
        "Enabled",
        "SlotWidth",
        "OwnerPid",
        "Uninstall",
        "ReadyToUnload",
        "HookInstalled",
        "Status",
        "ActiveElements",
    ] {
        println!("{k}={:?}", get(k));
    }
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.is_empty() {
        eprintln!("usage: f3ctl enable <helper.dll> <owner_pid> <slot_width_px> | disable | status | setwidth <px> | setowner <pid>");
        std::process::exit(2);
    }
    ensure_key();
    match args[0].as_str() {
        "enable" => {
            if args.len() != 4 {
                eprintln!("usage: f3ctl enable <helper.dll> <owner_pid> <slot_width_px>");
                std::process::exit(2);
            }
            let dll = PathBuf::from(&args[1]);
            if !dll.is_file() {
                eprintln!("helper not found: {}", dll.display());
                std::process::exit(1);
            }
            let owner: u32 = args[2].parse().expect("owner pid");
            let width: u32 = args[3].parse().expect("slot width");
            let pid = find_explorer_pid().expect("explorer.exe not found");
            set("Enabled", 1);
            set("SlotWidth", width);
            set("OwnerPid", owner);
            set("Uninstall", 0);
            set("ReadyToUnload", 0);
            set("Status", 0);
            set("HookInstalled", 0);
            if remote_module(pid, HELPER_NAME).is_none() {
                if let Err(e) = inject(pid, &dll) {
                    eprintln!("inject failed: {e}");
                    std::process::exit(1);
                }
            }
            let mut ok = false;
            for _ in 0..400 {
                std::thread::sleep(Duration::from_millis(100));
                if get("Status") == Some(1) && get("HookInstalled") == Some(1) {
                    ok = true;
                    break;
                }
                if get("Status") == Some(2) {
                    break;
                }
            }
            print_status();
            if !ok {
                eprintln!("helper did not become active");
                std::process::exit(1);
            }
        }
        "disable" => {
            set("Enabled", 0);
            set("Uninstall", 1);
            let mut gone = false;
            for _ in 0..100 {
                std::thread::sleep(Duration::from_millis(100));
                let loaded = find_explorer_pid()
                    .and_then(|p| remote_module(p, HELPER_NAME))
                    .is_some();
                if !loaded {
                    gone = true;
                    break;
                }
            }
            print_status();
            if !gone {
                eprintln!("helper still loaded");
                std::process::exit(1);
            }
        }
        "status" => print_status(),
        "setwidth" => {
            let w: u32 = args.get(1).and_then(|s| s.parse().ok()).expect("width");
            set("SlotWidth", w);
            println!("SlotWidth={w}");
        }
        "setowner" => {
            let p: u32 = args.get(1).and_then(|s| s.parse().ok()).expect("pid");
            set("OwnerPid", p);
            println!("OwnerPid={p}");
        }
        _ => {
            eprintln!("unknown command");
            std::process::exit(2);
        }
    }
}
