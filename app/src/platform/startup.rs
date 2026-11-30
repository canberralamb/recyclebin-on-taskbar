//! 开机自启（HKCU Run 键）

use windows::Win32::System::Registry::HKEY_CURRENT_USER;

use crate::util::{current_exe_string, reg_delete_value, reg_set_string, reg_string};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "RecycleBinOnTaskbar";

/// 改名前的自启值，启动时迁移一次（顺便清掉指向旧 exe 的残留）
const LEGACY_RUN_VALUE: &str = "BetterTaskbar";

pub fn is_enabled() -> bool {
    reg_string(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE).is_some()
}

/// 把旧名字（BetterTaskbar）的自启项迁到新名字并指向当前 exe
pub fn migrate_legacy() {
    if reg_string(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE).is_some() {
        return;
    }
    if reg_string(HKEY_CURRENT_USER, RUN_KEY, LEGACY_RUN_VALUE).is_none() {
        return;
    }
    let exe = current_exe_string();
    if exe.is_empty() {
        return;
    }
    if reg_set_string(
        HKEY_CURRENT_USER,
        RUN_KEY,
        RUN_VALUE,
        &format!("\"{exe}\" --autostart"),
    )
    .is_ok()
    {
        reg_delete_value(HKEY_CURRENT_USER, RUN_KEY, LEGACY_RUN_VALUE);
        crate::logi!("已把开机自启项从 BetterTaskbar 迁移到 RecycleBinOnTaskbar");
    }
}

pub fn set_enabled(enabled: bool) -> bool {
    if enabled {
        let exe = current_exe_string();
        if exe.is_empty() {
            return false;
        }
        reg_set_string(
            HKEY_CURRENT_USER,
            RUN_KEY,
            RUN_VALUE,
            &format!("\"{exe}\" --autostart"),
        )
        .is_ok()
    } else {
        reg_delete_value(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE);
        true
    }
}
