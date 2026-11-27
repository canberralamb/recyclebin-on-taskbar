//! 开机自启（HKCU Run 键）

use windows::Win32::System::Registry::HKEY_CURRENT_USER;

use crate::util::{current_exe_string, reg_delete_value, reg_set_string, reg_string};

pub const RUN_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
pub const RUN_VALUE: &str = "BetterTaskbar";

pub fn is_enabled() -> bool {
    reg_string(HKEY_CURRENT_USER, RUN_KEY, RUN_VALUE).is_some()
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
