//! 配置（HKCU\Software\RecycleBinOnTaskbar）

use windows::Win32::System::Registry::HKEY_CURRENT_USER;

use crate::util::{reg_set_u32, reg_u32};

pub const CFG_KEY: &str = r"Software\RecycleBinOnTaskbar";

/// 改名前的键；`load()` 里做一次性迁移
const LEGACY_CFG_KEY: &str = r"Software\BetterTaskbar";

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AlignGuard {
    Off,
    Prompt,
    AutoFix,
}

impl AlignGuard {
    pub fn from_u32(v: u32) -> Self {
        match v {
            0 => AlignGuard::Off,
            2 => AlignGuard::AutoFix,
            _ => AlignGuard::Prompt,
        }
    }

    pub fn as_u32(self) -> u32 {
        match self {
            AlignGuard::Off => 0,
            AlignGuard::Prompt => 1,
            AlignGuard::AutoFix => 2,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            AlignGuard::Off => "关闭",
            AlignGuard::Prompt => "提示",
            AlignGuard::AutoFix => "自动修复",
        }
    }
}

#[derive(Clone, Debug)]
pub struct Config {
    pub show_recycle_bin: bool,
    pub align_guard: AlignGuard,
    /// 触发警告后静默期（秒），避免反复弹气泡
    pub align_prompt_cooldown_secs: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            show_recycle_bin: true,
            align_guard: AlignGuard::Prompt,
            align_prompt_cooldown_secs: 600,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut c = Self::default();
        // 改名迁移：新键里没有值时，把旧键（Software\BetterTaskbar）的值读过来并写回新键
        if reg_u32(HKEY_CURRENT_USER, CFG_KEY, "ShowRecycleBin").is_none() {
            if let Some(v) = reg_u32(HKEY_CURRENT_USER, LEGACY_CFG_KEY, "ShowRecycleBin") {
                c.show_recycle_bin = v != 0;
                if let Some(v) = reg_u32(HKEY_CURRENT_USER, LEGACY_CFG_KEY, "AlignGuard") {
                    c.align_guard = AlignGuard::from_u32(v);
                }
                if let Some(v) =
                    reg_u32(HKEY_CURRENT_USER, LEGACY_CFG_KEY, "AlignPromptCooldownSecs")
                {
                    c.align_prompt_cooldown_secs = v.clamp(30, 86_400);
                }
                c.save();
                crate::logi!("配置已从 Software\\BetterTaskbar 迁移到 Software\\RecycleBinOnTaskbar");
                return c;
            }
        }
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "ShowRecycleBin") {
            c.show_recycle_bin = v != 0;
        }
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "AlignGuard") {
            c.align_guard = AlignGuard::from_u32(v);
        }
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "AlignPromptCooldownSecs") {
            c.align_prompt_cooldown_secs = v.clamp(30, 86_400);
        }
        c
    }

    pub fn save(&self) {
        let _ = reg_set_u32(
            HKEY_CURRENT_USER,
            CFG_KEY,
            "ShowRecycleBin",
            self.show_recycle_bin as u32,
        );
        let _ = reg_set_u32(
            HKEY_CURRENT_USER,
            CFG_KEY,
            "AlignGuard",
            self.align_guard.as_u32(),
        );
        let _ = reg_set_u32(
            HKEY_CURRENT_USER,
            CFG_KEY,
            "AlignPromptCooldownSecs",
            self.align_prompt_cooldown_secs,
        );
    }
}

/// TaskbarAl：1 = 居中，0 = 靠左；**缺失表示居中**（实测 24H2 默认无此值）
pub fn taskbar_alignment() -> Option<u32> {
    crate::util::reg_u32(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
        "TaskbarAl",
    )
}

pub fn is_taskbar_left_aligned() -> bool {
    taskbar_alignment() == Some(0)
}

/// 写回居中；返回是否需要重启 explorer 才生效
pub fn set_taskbar_center() -> bool {
    let _ = reg_set_u32(
        HKEY_CURRENT_USER,
        r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced",
        "TaskbarAl",
        1,
    );
    true
}
