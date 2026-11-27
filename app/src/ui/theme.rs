//! 颜色主题（跟随系统深浅色 + 强调色）

use windows::Win32::System::Registry::HKEY_CURRENT_USER;

use crate::util::reg_u32;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    /// 悬停高亮（预乘 BGRA）
    pub hover_bg: [u8; 4],
    /// 拖放悬停高亮（预乘 BGRA）
    pub drop_bg: [u8; 4],
    /// 按下高亮（预乘 BGRA）
    pub press_bg: [u8; 4],
    pub accent: [u8; 3],
}

fn premul(rgb: [u8; 3], alpha: u8) -> [u8; 4] {
    let a = alpha as u32;
    [
        (rgb[2] as u32 * a / 255) as u8,
        (rgb[1] as u32 * a / 255) as u8,
        (rgb[0] as u32 * a / 255) as u8,
        alpha,
    ]
}

impl Theme {
    pub fn load() -> Self {
        let dark = reg_u32(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize",
            "SystemUsesLightTheme",
        )
        .map(|v| v == 0)
        .unwrap_or(true);

        let accent_abgr = reg_u32(
            HKEY_CURRENT_USER,
            r"Software\Microsoft\Windows\DWM",
            "AccentColor",
        )
        .unwrap_or(0xFFD4_7800);
        // DWM 的 AccentColor 是 ABGR
        let accent = [
            (accent_abgr & 0xFF) as u8,
            ((accent_abgr >> 8) & 0xFF) as u8,
            ((accent_abgr >> 16) & 0xFF) as u8,
        ];

        let (hover, press, drop_alpha) = if dark {
            ([255, 255, 255], [255, 255, 255], 70)
        } else {
            ([0, 0, 0], [0, 0, 0], 60)
        };

        Self {
            dark,
            hover_bg: premul(hover, 26),
            drop_bg: premul(accent, drop_alpha),
            press_bg: premul(press, 48),
            accent,
        }
    }
}
