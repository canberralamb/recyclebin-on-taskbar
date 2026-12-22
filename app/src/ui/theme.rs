//! 颜色主题（跟随系统深浅色 + 强调色）
//!
//! 悬停/按下底板的颜色取自 Windows 11 24H2 `Taskbar.View.dll` 的
//! `ShellTaskbarItemFillColor*` 资源（见 `docs/ARCHITECTURE.md`）。

use windows::Win32::System::Registry::HKEY_CURRENT_USER;

use crate::util::reg_u32;

#[derive(Clone, Copy, Debug)]
pub struct Theme {
    pub dark: bool,
    pub accent: [u8; 3],
}

/// 直通 RGB + alpha → 预乘 BGRA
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

        Self { dark, accent }
    }

    /// 悬停底板：原版 `InactivePointerOver` → `ShellTaskbarItemFillColorAltSecondaryBrush`
    /// （深色 `#0FFFFFFF` = 白 15/255，浅色 `#80FFFFFF` = 白 128/255）。
    pub fn hover_plate(&self) -> [u8; 4] {
        premul([255, 255, 255], if self.dark { 15 } else { 128 })
    }

    /// 按下底板：原版 `InactivePressed` → `ShellTaskbarItemFillColorTertiaryBrush`
    /// （深色 `#0AFFFFFF`，浅色 `#4CFFFFFF`）。
    pub fn press_plate(&self) -> [u8; 4] {
        premul([255, 255, 255], if self.dark { 10 } else { 76 })
    }

    /// 拖放悬停：沿用强调色，作为"可放下"的额外提示。
    pub fn drop_plate(&self) -> [u8; 4] {
        premul(self.accent, if self.dark { 70 } else { 60 })
    }

    /// 任务栏文字颜色（直通 RGB + alpha）。
    ///
    /// 对齐 WinUI 的 `TextFillColorPrimaryBrush`：深色主题纯白，浅色主题
    /// 89% 黑（#E4000000）。实际渲染时再与文字灰度覆盖率相乘。
    pub fn text_primary(&self) -> ([u8; 3], u8) {
        if self.dark {
            ([255, 255, 255], 255)
        } else {
            ([0, 0, 0], 0xE4)
        }
    }
}
