//! 悬停高亮的几何与动画参数（对齐 Windows 11 24H2 任务栏按钮）。
//!
//! 数值来源见 `docs/ARCHITECTURE.md`（从本机 `Taskbar.View.dll` 的
//! `Taskbar.TaskListButton` 模板反编译得到）：
//! - `BackgroundElement` 的 `BackgroundTransition` 是 83 ms 的 `BrushTransition`（线性）；
//! - 任务栏按钮 44×48，悬停底板 44×40，圆角 4（逻辑像素）；
//! - 深色主题悬停色 `#0FFFFFFF`（白 5.9%），浅色主题 `#80FFFFFF`（白 50%）。

use std::time::{Duration, Instant};

/// WinUI `BrushTransition` 的时长（原版 XAML：`0:0:0.083`）。
pub const FADE_MS: u64 = 83;
/// 悬停底板高度（逻辑像素）。原版按钮 44×48，底板上下各留 4 px；
/// 宽度由图标与占用空间标签动态计算（仅图标时 9+26+9=44）。
pub const PLATE_H_LOGICAL: f32 = 40.0;
/// 原版任务栏按钮的默认圆角。
pub const PLATE_RADIUS_LOGICAL: f32 = 4.0;
/// 图标本体固定尺寸（逻辑像素）：比旧的 24 px 略大，悬停时不再放大。
pub const ICON_LOGICAL: f32 = 26.0;
/// 叠加层距任务栏左边缘的间距（逻辑像素）。
pub const MARGIN_LOGICAL: f32 = 6.0;
/// 占用空间标签的字号（逻辑像素），与 Win11 任务栏时钟的 12 px 对齐。
pub const LABEL_FONT_LOGICAL: f32 = 12.0;
/// 图标与标签之间的间距（逻辑像素）。
pub const LABEL_GAP_LOGICAL: f32 = 6.0;
/// 胶囊左右内边距（逻辑像素）。图标单独显示时 9+26+9=44，与原版按钮同宽。
pub const LABEL_PAD_LOGICAL: f32 = 9.0;

/// 预乘 BGRA 浮点颜色（0..=255），用于线性插值。
pub type Color = [f32; 4];

/// 圆角矩形的抗锯齿覆盖率（0..=255）。
///
/// 用像素中心到圆角矩形边界的符号距离计算覆盖率：内部 255、外部 0、
/// 边界附近按 1 px 宽度线性过渡。只在尺寸/DPI 变化时计算一次。
pub fn rounded_rect_mask(w: i32, h: i32, radius: f32) -> Vec<u8> {
    let w = w.max(1);
    let h = h.max(1);
    let r = radius.clamp(0.0, w.min(h) as f32 / 2.0);
    let half_w = w as f32 / 2.0;
    let half_h = h as f32 / 2.0;
    let mut out = Vec::with_capacity((w * h) as usize);
    for y in 0..h {
        let py = y as f32 + 0.5 - half_h;
        for x in 0..w {
            let px = x as f32 + 0.5 - half_w;
            let qx = px.abs() - (half_w - r);
            let qy = py.abs() - (half_h - r);
            let outside = (qx.max(0.0).powi(2) + qy.max(0.0).powi(2)).sqrt();
            let dist = outside + qx.max(qy).min(0.0) - r;
            let coverage = (0.5 - dist).clamp(0.0, 1.0);
            out.push((coverage * 255.0).round() as u8);
        }
    }
    out
}

/// 颜色线性过渡，对应 WinUI `BrushTransition`（线性、83 ms）。
///
/// 目标变化时从**当前采样值**出发重新计时，因此快速移入/移出不会跳变。
#[derive(Clone, Debug)]
pub struct Fade {
    from: Color,
    to: Color,
    start: Instant,
    duration: Duration,
    animating: bool,
}

impl Fade {
    pub fn new() -> Self {
        Self {
            from: [0.0; 4],
            to: [0.0; 4],
            start: Instant::now(),
            duration: Duration::from_millis(FADE_MS),
            animating: false,
        }
    }

    /// 当前目标颜色（预乘 BGRA，四舍五入到 u8）。
    pub fn target(&self) -> [u8; 4] {
        [
            self.to[0].round().clamp(0.0, 255.0) as u8,
            self.to[1].round().clamp(0.0, 255.0) as u8,
            self.to[2].round().clamp(0.0, 255.0) as u8,
            self.to[3].round().clamp(0.0, 255.0) as u8,
        ]
    }

    /// 设置目标颜色；目标未变时保持当前动画继续。
    pub fn set_target(&mut self, target: [u8; 4], now: Instant) {
        if self.target() == target {
            return;
        }
        let (current, _) = self.sample(now);
        let to = [
            target[0] as f32,
            target[1] as f32,
            target[2] as f32,
            target[3] as f32,
        ];
        self.from = current;
        self.to = to;
        self.start = now;
        self.animating = current != to;
    }

    /// 立即跳到目标颜色（隐藏/初始化时使用，不播放动画）。
    pub fn snap(&mut self, target: [u8; 4]) {
        let c = [
            target[0] as f32,
            target[1] as f32,
            target[2] as f32,
            target[3] as f32,
        ];
        self.from = c;
        self.to = c;
        self.animating = false;
    }

    /// 采样当前颜色；返回（预乘 BGRA 浮点颜色，是否仍在动画）。
    pub fn sample(&mut self, now: Instant) -> (Color, bool) {
        if !self.animating {
            return (self.to, false);
        }
        let elapsed = now.saturating_duration_since(self.start);
        let k = (elapsed.as_secs_f32() / self.duration.as_secs_f32()).clamp(0.0, 1.0);
        let mut c = [0.0; 4];
        for i in 0..4 {
            c[i] = self.from[i] + (self.to[i] - self.from[i]) * k;
        }
        if k >= 1.0 {
            self.from = self.to;
            self.animating = false;
            return (self.to, false);
        }
        (c, true)
    }

    pub fn is_animating(&self) -> bool {
        self.animating
    }
}

impl Default for Fade {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_is_transparent_outside_and_opaque_inside() {
        let m = rounded_rect_mask(44, 40, 4.0);
        assert_eq!(m.len(), 44 * 40);
        // 四个角完全透明
        assert_eq!(m[0], 0);
        assert_eq!(m[43], 0);
        assert_eq!(m[39 * 44], 0);
        assert_eq!(m[39 * 44 + 43], 0);
        // 中心与直边内部完全不透明
        assert_eq!(m[20 * 44 + 22], 255);
        assert_eq!(m[20 * 44 + 1], 255);
        assert_eq!(m[1 * 44 + 22], 255);
        // 圆角处有抗锯齿过渡
        assert!(m.iter().any(|&v| v > 0 && v < 255));
    }

    #[test]
    fn fade_is_linear_and_finishes_at_83ms() {
        let mut f = Fade::new();
        let t0 = Instant::now();
        f.set_target([15, 15, 15, 15], t0);
        assert!(f.is_animating());
        let (half, anim) = f.sample(t0 + Duration::from_millis(41));
        assert!(anim);
        let expected = 15.0 * 41.0 / 83.0;
        assert!((half[0] - expected).abs() < 0.01, "half={half:?}");
        let (done, anim) = f.sample(t0 + Duration::from_millis(83));
        assert!(!anim);
        assert_eq!(done, [15.0; 4]);
        assert!(!f.is_animating());
    }

    #[test]
    fn retarget_starts_from_current_value() {
        let mut f = Fade::new();
        let t0 = Instant::now();
        f.set_target([100, 100, 100, 100], t0);
        let t1 = t0 + Duration::from_millis(41);
        f.set_target([0, 0, 0, 0], t1);
        // 从约 49.4 开始淡出，而不是从 100 跳变
        let (c, anim) = f.sample(t1);
        assert!(anim);
        assert!((c[0] - 100.0 * 41.0 / 83.0).abs() < 0.05, "c={c:?}");
        let (c, anim) = f.sample(t1 + Duration::from_millis(83));
        assert!(!anim);
        assert_eq!(c, [0.0; 4]);
    }

    #[test]
    fn same_target_does_not_restart_animation() {
        let mut f = Fade::new();
        let t0 = Instant::now();
        f.set_target([15, 15, 15, 15], t0);
        let t1 = t0 + Duration::from_millis(41);
        f.set_target([15, 15, 15, 15], t1);
        let (_, anim) = f.sample(t0 + Duration::from_millis(83));
        assert!(!anim);
    }
}
