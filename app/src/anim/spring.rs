//! Dock 放大的数学部分：高斯凸起 + 临界阻尼弹簧。
//!
//! 纯函数 / 纯状态，便于单测（`cargo test`）。

/// 高斯凸起：光标在某图标中心时的相对放大增量。
///
/// `dx_px` = 图标中心到光标的水平距离；`sigma_px` 控制影响范围；`extra` = 最大增量（如 0.6 表示 1.6×）。
pub fn gaussian_scale(dx_px: f32, sigma_px: f32, extra: f32) -> f32 {
    if sigma_px <= 0.0 || extra <= 0.0 {
        return 1.0;
    }
    1.0 + extra * (-(dx_px * dx_px) / (2.0 * sigma_px * sigma_px)).exp()
}

/// 临界阻尼弹簧（不会过冲），半隐式欧拉 + 子步长积分保证稳定。
pub struct Spring {
    pub value: f32,
    pub target: f32,
    velocity: f32,
}

impl Spring {
    pub fn new(v: f32) -> Self {
        Self {
            value: v,
            target: v,
            velocity: 0.0,
        }
    }

    pub fn set_target(&mut self, t: f32) {
        self.target = t;
    }

    /// 推进一帧；返回是否仍在运动
    pub fn step(&mut self, dt_secs: f32, omega: f32) -> bool {
        const EPS_V: f32 = 0.002;
        const EPS_X: f32 = 0.0008;

        if (self.value - self.target).abs() < EPS_X && self.velocity.abs() < EPS_V {
            self.value = self.target;
            self.velocity = 0.0;
            return false;
        }

        let mut remaining = dt_secs.clamp(0.0, 0.05);
        while remaining > 0.0 {
            let h = remaining.min(0.004);
            let accel = omega * omega * (self.target - self.value) - 2.0 * omega * self.velocity;
            self.velocity += accel * h;
            self.value += self.velocity * h;
            remaining -= h;
        }

        // 防止数值噪声把比例推成负数
        if self.value < 0.5 {
            self.value = 0.5;
            self.velocity = 0.0;
        }
        true
    }

    pub fn is_settled(&self) -> bool {
        (self.value - self.target).abs() < 0.0008 && self.velocity.abs() < 0.002
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gaussian_peaks_at_zero() {
        let peak = gaussian_scale(0.0, 26.0, 0.6);
        assert!((peak - 1.6).abs() < 1e-5);
    }

    #[test]
    fn gaussian_decays_with_distance() {
        let near = gaussian_scale(10.0, 26.0, 0.6);
        let mid = gaussian_scale(26.0, 26.0, 0.6);
        let far = gaussian_scale(80.0, 26.0, 0.6);
        assert!(near > mid && mid > far);
        assert!(far < 1.006, "远处应几乎不放大，实际 {far}");
        assert!((mid - (1.0 + 0.6 * (-0.5f32).exp())).abs() < 1e-5);
    }

    #[test]
    fn gaussian_handles_degenerate_params() {
        assert_eq!(gaussian_scale(5.0, 0.0, 0.6), 1.0);
        assert_eq!(gaussian_scale(5.0, 20.0, 0.0), 1.0);
    }

    #[test]
    fn spring_converges_without_overshoot() {
        let mut s = Spring::new(1.0);
        s.set_target(1.6);
        let mut max_value = 1.0f32;
        let mut frames = 0;
        while s.step(1.0 / 60.0, 28.0) {
            max_value = max_value.max(s.value);
            frames += 1;
            assert!(frames < 600, "弹簧未收敛");
        }
        assert!((s.value - 1.6).abs() < 1e-3, "终值 {}", s.value);
        assert!(max_value <= 1.6 + 1e-3, "临界阻尼不应过冲，峰值 {max_value}");
        assert!(frames < 120, "应在 ~2s 内收敛，实际 {frames} 帧");
    }

    #[test]
    fn spring_returns_to_one() {
        let mut s = Spring::new(1.6);
        s.set_target(1.0);
        for _ in 0..300 {
            if !s.step(1.0 / 60.0, 28.0) {
                break;
            }
        }
        assert!((s.value - 1.0).abs() < 1e-3);
        assert!(s.is_settled());
    }
}
