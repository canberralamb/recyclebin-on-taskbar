//! 配置（HKCU\Software\BetterTaskbar）

use windows::Win32::System::Registry::HKEY_CURRENT_USER;

use crate::util::{reg_set_u32, reg_u32};

pub const CFG_KEY: &str = r"Software\BetterTaskbar";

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
    /// 图标相对任务栏高度的缩放（Phase 3 的 UI 会暴露出来）
    pub icon_scale: f32,
    /// 任务栏本体倍率（Phase 3b：通过注入 hook 实现，1.0 = 不注入）
    pub taskbar_scale: f32,
    /// 触发警告后静默期（秒），避免反复弹气泡
    pub align_prompt_cooldown_secs: u32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            show_recycle_bin: true,
            align_guard: AlignGuard::Prompt,
            icon_scale: 1.0,
            taskbar_scale: 1.0,
            align_prompt_cooldown_secs: 600,
        }
    }
}

impl Config {
    pub fn load() -> Self {
        let mut c = Self::default();
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "ShowRecycleBin") {
            c.show_recycle_bin = v != 0;
        }
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "AlignGuard") {
            c.align_guard = AlignGuard::from_u32(v);
        }
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "IconScalePercent") {
            c.icon_scale = (v as f32 / 100.0).clamp(0.8, 1.5);
        }
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "TaskbarScalePercent") {
            c.taskbar_scale = (v as f32 / 100.0).clamp(0.8, 1.5);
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
            "IconScalePercent",
            (self.icon_scale * 100.0).round() as u32,
        );
        let _ = reg_set_u32(
            HKEY_CURRENT_USER,
            CFG_KEY,
            "TaskbarScalePercent",
            (self.taskbar_scale * 100.0).round() as u32,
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

// ---------- Phase 3：任务栏尺寸 ----------

const ADVANCED_KEY: &str = r"Software\Microsoft\Windows\CurrentVersion\Explorer\Advanced";

/// Windows 11 起系统**移除了**"小/大任务栏"，`TaskbarSi` 变成无效值。
/// 实测 26100：设 0 / 1 / 2 后重启 explorer，任务栏高度恒为 48 px。
/// 因此主程序只能提供"自绘元素缩放"，真实任务栏高度要等 Phase 3b 的 mod。
pub fn taskbar_si_supported() -> bool {
    let build = crate::util::reg_u32(
        windows::Win32::System::Registry::HKEY_LOCAL_MACHINE,
        r"SOFTWARE\Microsoft\Windows NT\CurrentVersion",
        "CurrentBuild",
    )
    .unwrap_or(0);
    build > 0 && build < 22000
}

/// `TaskbarSi`：0 = 小、1 = 中、2 = 大；**缺失表示中**（与 TaskbarAl 一样）
pub fn taskbar_si() -> Option<u32> {
    crate::util::reg_u32(HKEY_CURRENT_USER, ADVANCED_KEY, "TaskbarSi").map(|v| v.min(2))
}

pub fn current_taskbar_size() -> u32 {
    taskbar_si().unwrap_or(1)
}

/// 写入任务栏尺寸档位。必须重启 explorer 才会生效，返回是否真的发生了改动。
/// 注意：Windows 11 上即使写入也不会生效，调用前应先用 `taskbar_si_supported()` 判断。
pub fn set_taskbar_size(si: u32) -> bool {
    let si = si.min(2);
    if current_taskbar_size() == si {
        return false;
    }
    let _ = reg_set_u32(HKEY_CURRENT_USER, ADVANCED_KEY, "TaskbarSi", si);
    true
}
