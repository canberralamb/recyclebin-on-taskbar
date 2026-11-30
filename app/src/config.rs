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
    /// 触发警告后静默期（秒），避免反复弹气泡
    pub align_prompt_cooldown_secs: u32,
    /// Dock 式放大动画
    pub magnify_enabled: bool,
    /// 放大倍数（百分比，140–200）
    pub magnify_scale_percent: u32,
    /// 完整 Dock 模式：抹平图标带后重绘全部图标，从而允许 macOS 式大幅位移
    pub dock_full: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            show_recycle_bin: true,
            align_guard: AlignGuard::Prompt,
            icon_scale: 1.0,
            align_prompt_cooldown_secs: 600,
            magnify_enabled: true,
            magnify_scale_percent: 160,
            dock_full: true,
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
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "AlignPromptCooldownSecs") {
            c.align_prompt_cooldown_secs = v.clamp(30, 86_400);
        }
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "MagnifyEnabled") {
            c.magnify_enabled = v != 0;
        }
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "MagnifyScalePercent") {
            c.magnify_scale_percent = v.clamp(120, 200);
        }
        if let Some(v) = reg_u32(HKEY_CURRENT_USER, CFG_KEY, "DockFull") {
            c.dock_full = v != 0;
        }
        c
    }

    /// 最大放大倍数（1.2 – 2.0）
    pub fn magnify_max_scale(&self) -> f32 {
        self.magnify_scale_percent as f32 / 100.0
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
            "AlignPromptCooldownSecs",
            self.align_prompt_cooldown_secs,
        );
        let _ = reg_set_u32(
            HKEY_CURRENT_USER,
            CFG_KEY,
            "MagnifyEnabled",
            self.magnify_enabled as u32,
        );
        let _ = reg_set_u32(
            HKEY_CURRENT_USER,
            CFG_KEY,
            "MagnifyScalePercent",
            self.magnify_scale_percent,
        );
        let _ = reg_set_u32(HKEY_CURRENT_USER, CFG_KEY, "DockFull", self.dock_full as u32);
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
