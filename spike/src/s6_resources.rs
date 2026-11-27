use windows::core::Result;
use windows::Win32::Foundation::*;
use windows::Win32::System::ProcessStatus::*;
use windows::Win32::System::Threading::{GetCurrentProcess, GetGuiResources, GR_GDIOBJECTS, GR_USEROBJECTS};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::common::*;

fn rss_kb() -> u64 {
    unsafe {
        let mut pmc = PROCESS_MEMORY_COUNTERS::default();
        let sz = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        if K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, sz).as_bool() {
            (pmc.WorkingSetSize / 1024) as u64
        } else {
            0
        }
    }
}

pub fn run() -> Result<()> {
    let mut log = Log::new("s6_resources");

    std::thread::sleep(std::time::Duration::from_millis(300));

    let gdi = unsafe { GetGuiResources(GetCurrentProcess(), GR_GDIOBJECTS) };
    let user = unsafe { GetGuiResources(GetCurrentProcess(), GR_USEROBJECTS) };
    log.kv("GDI objects", gdi);
    log.kv("USER objects", user);
    log.kv("working set (KB)", rss_kb());

    let mut pmc = PROCESS_MEMORY_COUNTERS::default();
    unsafe {
        let sz = std::mem::size_of::<PROCESS_MEMORY_COUNTERS>() as u32;
        K32GetProcessMemoryInfo(GetCurrentProcess(), &mut pmc, sz);
    }
    log.kv("private usage (KB)", pmc.PagefileUsage / 1024);
    log.kv("peak working set (KB)", pmc.PeakWorkingSetSize / 1024);

    if let Ok(exe) = std::env::current_exe() {
        if let Ok(md) = std::fs::metadata(&exe) {
            log.kv("spike exe path", exe.display());
            log.kv("spike exe size (bytes)", md.len());
        }
    }

    log.finish();
    Ok(())
}
