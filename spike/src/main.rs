// Spike 工程：保留若干"尝试过的路径"（未走到最后一步）作为记录，故允许未使用项。
#![allow(dead_code, unused_imports, unused_must_use, unused_mut)]

mod common;
mod s1_overlay;
mod s2_recycle;
mod s3_drop;
mod s4_menu;
mod s5_uia;
mod s6_resources;

fn main() {
    let which = std::env::args().nth(1).unwrap_or_else(|| "help".into());

    // OLE 初始化（STA）。s3 需要 OleInitialize 才能用 OleGetClipboard / RegisterDragDrop。
    unsafe {
        let hr = windows::Win32::System::Ole::OleInitialize(None);
        if hr.is_err() {
            eprintln!("OleInitialize: {hr:?}");
        }
    }

    let r: windows::core::Result<()> = match which.as_str() {
        "s1" => s1_overlay::run(),
        "s2" => s2_recycle::run(),
        "s3" => s3_drop::run(),
        "s4" => s4_menu::run(),
        "s5" => s5_uia::run(),
        "s6" => s6_resources::run(),
        _ => {
            println!("usage: bt-spike <s1|s2|s3|s4|s5|s6>");
            Ok(())
        }
    };

    if let Err(e) = r {
        eprintln!("FATAL: {e:?}");
        std::process::exit(2);
    }
}
