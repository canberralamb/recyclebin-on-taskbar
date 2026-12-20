//! Per-Monitor V2 DPI 换算

pub fn scale(dpi: u32) -> f32 {
    dpi as f32 / 96.0
}

/// 逻辑像素 → 物理像素
pub fn px(logical: f32, dpi: u32) -> i32 {
    (logical * scale(dpi)).round() as i32
}
