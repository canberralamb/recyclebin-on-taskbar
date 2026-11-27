use windows::core::Result;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::common::*;

pub fn run() -> Result<()> {
    let mut log = Log::new("s4_menu");

    let item: IShellItem = unsafe {
        SHGetKnownFolderItem::<IShellItem>(&FOLDERID_RecycleBinFolder, KF_FLAG_DEFAULT, None)?
    };
    log.kv("SHGetKnownFolderItem(RecycleBinFolder)", "ok");

    let cm: IContextMenu = unsafe { item.BindToHandler(None, &BHID_SFUIObject)? };
    log.kv("BindToHandler(BHID_SFUIObject -> IContextMenu)", "ok");

    let hmenu = unsafe { CreatePopupMenu()? };
    let hr = unsafe { cm.QueryContextMenu(hmenu, 0, 1, 0x7FFF, CMF_NORMAL) };
    log.kv("QueryContextMenu HRESULT", format!("{:#x}", hr.0));
    log.kv("QueryContextMenu succeeds", hr.is_ok());

    let count = unsafe { GetMenuItemCount(Some(hmenu)) };
    log.kv("menu item count", count);

    for i in 0..count {
        let id = unsafe { GetMenuItemID(hmenu, i) };
        let mut buf = [0u16; 512];
        let n = unsafe { GetMenuStringW(hmenu, id, Some(&mut buf[..]), MF_BYCOMMAND) };
        let text = if n > 0 {
            String::from_utf16_lossy(&buf[..n as usize])
        } else {
            String::new()
        };
        if id == u32::MAX {
            log.kv(&format!("menu[{i}]"), "--- separator ---");
        } else {
            log.kv(&format!("menu[{i}] id={id}"), text);
        }
    }

    unsafe {
        let _ = DestroyMenu(hmenu);
    }

    log.kv("VERDICT: native context menu usable", hr.is_ok() && count > 0);
    log.finish();
    Ok(())
}
