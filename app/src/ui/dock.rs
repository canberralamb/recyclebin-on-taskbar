//! Dock 式放大动画的叠加层（v1：在图标原位放大）。
//!
//! 关键点：
//! - 窗口带 `WS_EX_TRANSPARENT`：**完全不参与命中测试**，鼠标事件全部穿透到真实任务栏，
//!   所以即使放大的图标盖住原图标，点击 / 悬停缩略图 / 右键跳转列表都不受影响。
//! - 只画"需要放大"的那几个图标，窗口尺寸限定在凸起附近，避免每帧上传整条任务栏。
//! - 动画静止后立刻停帧（`step` 返回 false），空闲零开销。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

use windows::core::{PCWSTR, Result};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::anim::spring::{gaussian_scale, Spring};
use crate::config::Config;
use crate::platform::taskbar::TaskbarInfo;
use crate::uia::taskbar_buttons::{self, Snapshot, StructureWatcher, TaskbarButton};
use crate::ui::surface::{IconImage, Surface};
use crate::util::{pcw, w};

/// 图标本体相对任务栏高度的比例。实测原生按钮 44×48、图标亮像素框 24×24，
/// 且左右各留 10px、上留 12px，所以取 24/48 = 0.5（早期误按 0.68 算，放大后比原生大 37 %）。
const ICON_BODY_RATIO: f32 = 0.50;
/// 弹簧角频率：越大越快（默认约 110 ms 收敛到大半）
const SPRING_OMEGA: f32 = 26.0;
/// 只在"明显放大"时才重绘：门槛取最大放大倍数的中点，
/// 这样永远只重绘光标下（或光标跨在中间时的那两个）图标，
/// 既不会把微弱放大的邻居画成半透明重影，也保住了 60 帧下的开销。
fn draw_threshold(max_scale: f32) -> f32 {
    // sigmoid 上邻居的距离会让 scale 落在 1+(max-1)*0.26 附近，
    // 而光标正下方能到 1+(max-1)*0.72，取 0.5 正好把两者分开
    1.0 + (max_scale - 1.0) * 0.5
}
/// 阈值之上的淡入宽度（按放大总幅度缩放，避免小倍数时跳变）
fn fade_range(max_scale: f32) -> f32 {
    ((max_scale - 1.0) * 0.2).max(0.02)
}
/// 数据过期后重新枚举（任务栏内容可能已变）
const DATA_TTL_SECS: u64 = 20;

struct Strip {
    bgra: Vec<u8>,
    w: i32,
    h: i32,
    left: i32,
    top: i32,
}

pub struct Dock {
    pub hwnd: HWND,
    pub taskbar: TaskbarInfo,
    cfg: Rc<RefCell<Config>>,
    surface: Option<Surface>,
    buttons: Vec<TaskbarButton>,
    icons: Vec<Option<IconImage>>,
    springs: Vec<Spring>,
    strip: Option<Strip>,
    last_snapshot: Option<Instant>,
    watcher: Option<StructureWatcher>,
    last_frame: Option<Instant>,
    hovered: Option<usize>,
    win: RECT,
    shown: bool,
    suppressed: bool,
    pub last_enum_ms: f32,
    /// 窗口锚点（量化到按钮间距），避免光标微动时窗口反复重定位导致闪烁
    anchor_x: i32,
    /// 已提取的图标缓存（automation_id → 图标），换按钮组合时不必重复提取
    icon_cache: std::collections::HashMap<String, Option<IconImage>>,
    /// 绘制用图标缓存尺寸（base_icon * 2）
    cache_px: i32,
}

fn capture(rect: &RECT) -> Option<(Vec<u8>, i32, i32)> {
    let w = rect.right - rect.left;
    let h = rect.bottom - rect.top;
    if w <= 0 || h <= 0 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h,
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let dib = CreateDIBSection(Some(mem), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).ok()?;
        let old = SelectObject(mem, HGDIOBJ(dib.0));
        let ok = BitBlt(mem, 0, 0, w, h, Some(screen), rect.left, rect.top, SRCCOPY).is_ok();
        let out = if ok {
            Some(std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec())
        } else {
            None
        };
        SelectObject(mem, old);
        let _ = DeleteObject(HGDIOBJ(dib.0));
        let _ = DeleteDC(mem);
        let _ = ReleaseDC(None, screen);
        out.map(|px| (px, w, h))
    }
}

/// 从截图切片作为**兜底**（真实图标提取失败时用）。
///
/// 会先用"图标上方那行像素"估计背景色，把与背景接近的像素抠成透明，
/// 避免把任务栏背景和运行指示条一起放大。
fn build_icon_fallback(strip: &Strip, btn: &TaskbarButton) -> Option<IconImage> {
    let bw = btn.rect.right - btn.rect.left;
    let bh = btn.rect.bottom - btn.rect.top;
    let size = ((bh as f32 * ICON_BODY_RATIO).round() as i32).min(bw).max(8);
    let cx = btn.rect.left + bw / 2;
    let cy = btn.rect.top + bh / 2;
    let sx = cx - size / 2 - strip.left;
    let sy = cy - size / 2 - strip.top;
    if sx < 0 || sy < 0 || sx + size > strip.w || sy + size > strip.h {
        return None;
    }

    // 背景估计：按钮内、图标上方的那一行（纯任务栏背景）
    let sample_y = (btn.rect.top + 3 - strip.top).clamp(0, strip.h - 1);
    let (mut br, mut bg, mut bb) = (0u32, 0u32, 0u32);
    let mut n = 0u32;
    for col in 0..bw.max(1) {
        let x = (btn.rect.left - strip.left + col).clamp(0, strip.w - 1);
        let i = ((sample_y * strip.w + x) * 4) as usize;
        br += strip.bgra[i] as u32;
        bg += strip.bgra[i + 1] as u32;
        bb += strip.bgra[i + 2] as u32;
        n += 1;
    }
    let (br, bg, bb) = ((br / n.max(1)) as i32, (bg / n.max(1)) as i32, (bb / n.max(1)) as i32);

    let radius = size as f32 * 0.22;
    let mut bgra = vec![0u8; (size * size * 4) as usize];
    for row in 0..size {
        for col in 0..size {
            let si = ((sy + row) * strip.w + (sx + col)) * 4;
            let di = ((row * size + col) * 4) as usize;

            let b = strip.bgra[si as usize] as i32;
            let g = strip.bgra[si as usize + 1] as i32;
            let r = strip.bgra[si as usize + 2] as i32;
            // 与背景的色差 → alpha
            let diff = (r - br).abs() + (g - bg).abs() + (b - bb).abs();
            let a_diff = ((diff as f32 - 18.0) / 42.0 * 255.0).clamp(0.0, 255.0);

            let px = col as f32 + 0.5;
            let py = row as f32 + 0.5;
            let kx = px.clamp(radius, size as f32 - radius);
            let ky = py.clamp(radius, size as f32 - radius);
            let d = ((px - kx).powi(2) + (py - ky).powi(2)).sqrt();
            let a_mask = ((radius + 0.5 - d) * 255.0).clamp(0.0, 255.0);

            let a = (a_diff.min(a_mask)) as u8;
            bgra[di] = strip.bgra[si as usize];
            bgra[di + 1] = strip.bgra[si as usize + 1];
            bgra[di + 2] = strip.bgra[si as usize + 2];
            bgra[di + 3] = a;
        }
    }
    Some(IconImage {
        w: size,
        h: size,
        bgra,
    })
}

/// 面积平均下采样（把 128px 的提取图标缩到绘制用的缓存尺寸，避免逐帧从大图采样出现锯齿）
fn downscale(src: &IconImage, dst_px: i32) -> IconImage {
    if src.w == dst_px && src.h == dst_px {
        return IconImage {
            w: src.w,
            h: src.h,
            bgra: src.bgra.clone(),
        };
    }
    let mut out = vec![0u8; (dst_px * dst_px * 4) as usize];
    let fx = src.w as f32 / dst_px as f32;
    let fy = src.h as f32 / dst_px as f32;
    for dy in 0..dst_px {
        for dx in 0..dst_px {
            let x0 = (dx as f32 * fx) as i32;
            let x1 = (((dx + 1) as f32 * fx) as i32).min(src.w);
            let y0 = (dy as f32 * fy) as i32;
            let y1 = (((dy + 1) as f32 * fy) as i32).min(src.h);
            let (mut sr, mut sg, mut sb, mut sa, mut cnt) = (0u32, 0u32, 0u32, 0u32, 0u32);
            for y in y0..y1.max(y0 + 1) {
                for x in x0..x1.max(x0 + 1) {
                    let i = ((y.min(src.h - 1) * src.w + x.min(src.w - 1)) * 4) as usize;
                    let a = src.bgra[i + 3] as u32;
                    // 预乘后求平均，避免透明像素把颜色拉黑
                    sb += src.bgra[i] as u32;
                    sg += src.bgra[i + 1] as u32;
                    sr += src.bgra[i + 2] as u32;
                    sa += a;
                    cnt += 1;
                }
            }
            let cnt = cnt.max(1);
            let di = ((dy * dst_px + dx) * 4) as usize;
            out[di] = (sb / cnt) as u8;
            out[di + 1] = (sg / cnt) as u8;
            out[di + 2] = (sr / cnt) as u8;
            out[di + 3] = (sa / cnt) as u8;
        }
    }
    IconImage {
        w: dst_px,
        h: dst_px,
        bgra: out,
    }
}

unsafe extern "system" fn dock_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    DefWindowProcW(hwnd, msg, wp, lp)
}

impl Dock {
    pub fn create(taskbar: TaskbarInfo, cfg: Rc<RefCell<Config>>) -> Result<Box<Dock>> {
        unsafe {
            let hinst = GetModuleHandleW(PCWSTR::null())?;
            let cls = w("BetterTaskbarDock");
            let wc = WNDCLASSW {
                lpfnWndProc: Some(dock_proc),
                hInstance: HINSTANCE(hinst.0),
                lpszClassName: pcw(&cls),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                // TRANSPARENT：鼠标完全穿透，绝不抢任务栏的交互
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE
                    | WS_EX_TOPMOST,
                pcw(&cls),
                pcw(&cls),
                WS_POPUP,
                0,
                0,
                10,
                10,
                None,
                None,
                Some(HINSTANCE(hinst.0)),
                None,
            )?;

            let watcher = taskbar_buttons::watch_structure(taskbar.hwnd);
            if watcher.is_none() {
                crate::logw!("UIA 结构事件订阅失败，改为每次进入任务栏重新枚举");
            }

            Ok(Box::new(Dock {
                hwnd,
                taskbar,
                cfg,
                surface: None,
                buttons: Vec::new(),
                icons: Vec::new(),
                springs: Vec::new(),
                strip: None,
                last_snapshot: None,
                watcher,
                last_frame: None,
                hovered: None,
                win: RECT::default(),
                shown: false,
                suppressed: false,
                last_enum_ms: 0.0,
                anchor_x: taskbar.appbar.left + (taskbar.appbar.right - taskbar.appbar.left) / 2,
                icon_cache: std::collections::HashMap::new(),
                cache_px: 64,
            }))
        }
    }

    pub fn set_suppressed(&mut self, suppressed: bool) {
        self.suppressed = suppressed;
        if suppressed {
            self.hide();
        }
    }

    /// 立刻回到未放大状态（关闭开关时用）
    pub fn reset(&mut self) {
        for s in &mut self.springs {
            *s = Spring::new(1.0);
        }
        self.hovered = None;
        self.hide();
        self.last_frame = None;
    }

    fn hide(&mut self) {
        if self.shown {
            self.shown = false;
            unsafe {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    fn invalidate(&mut self) {
        self.strip = None;
        self.buttons.clear();
        self.icons.clear();
        self.springs.clear();
        self.last_snapshot = None;
    }

    /// 采集截图 + 枚举按钮。
    ///
    /// 只在"还没有数据"或"光标不在任务栏上且数据已过期/脏"时执行，避免把任务栏的悬停高亮
    /// 烘进切片，也避免把自身的放大图层拍进去（自反馈）。
    fn ensure_data(&mut self, force: bool) {
        if !force && !self.buttons.is_empty() {
            return;
        }

        // 抓图前先隐藏自己，否则会把自己上一帧的放大结果拍进新的切片
        self.hide();
        self.invalidate();

        let bar = self.taskbar.rect;
        if bar.right <= bar.left || bar.bottom <= bar.top {
            return;
        }
        let Some((bgra, w, h)) = capture(&bar) else {
            crate::logw!("任务栏截图失败");
            return;
        };
        self.strip = Some(Strip {
            bgra,
            w,
            h,
            left: bar.left,
            top: bar.top,
        });

        match taskbar_buttons::enumerate(self.taskbar.hwnd) {
            Ok(Snapshot {
                buttons,
                elapsed_ms,
            }) => {
                self.last_enum_ms = elapsed_ms;
                let strip = self.strip.as_ref().unwrap();

                // 绘制缓存尺寸：base_icon 的 2 倍，兼顾放大清晰度与逐帧采样成本
                let target_px = (self.base_icon_px() * 2).max(24);
                if target_px != self.cache_px {
                    self.cache_px = target_px;
                    self.icon_cache.clear();
                }

                let mut loaded = 0;
                let mut fallback = 0;
                let cache_px = self.cache_px;
                let mut cache = std::mem::take(&mut self.icon_cache);
                let icons: Vec<Option<IconImage>> = buttons
                    .iter()
                    .map(|b| {
                        if let Some(hit) = cache.get(&b.automation_id) {
                            return hit.clone();
                        }
                        let icon = match crate::shell::icon_source::load(&b.automation_id) {
                            Some(raw) => {
                                loaded += 1;
                                // 真实图标自带 alpha 与留白，保持原样缩放才能和原生比例一致；
                                // 裁掉留白会让图标在按钮里显得偏大（线条变粗）
                                Some(downscale(&raw, cache_px))
                            }
                            None => {
                                fallback += 1;
                                build_icon_fallback(strip, b)
                            }
                        };
                        cache.insert(b.automation_id.clone(), icon.clone());
                        icon
                    })
                    .collect();
                self.icon_cache = cache;
                self.icons = icons;
                // 图标已缓存在本地，AppsFolder 的 IShellItem 映射不再需要，
                // 及早释放能显著降低常驻内存（每个 IShellItem 都会拖住一批 shell 对象）
                crate::shell::icon_source::release_appsfolder_cache();

                self.springs = buttons.iter().map(|_| Spring::new(1.0)).collect();
                self.buttons = buttons;
                self.last_snapshot = Some(Instant::now());
                if let Some(w) = &self.watcher {
                    w.dirty.set(false);
                }
                crate::logi!(
                    "任务栏按钮枚举完成: {} 个，耗时 {:.1} ms（真实图标 {loaded}，回退切片 {fallback}）",
                    self.buttons.len(),
                    elapsed_ms
                );
            }
            Err(e) => {
                crate::logw!("UIA 枚举失败: {e:?}");
            }
        }
    }

    /// 启动时预热：在"没有悬停高亮"的干净状态下抓一次图，首次悬停即可立即放大
    pub fn prime(&mut self) {
        if !self.suppressed && self.buttons.is_empty() {
            self.ensure_data(false);
        }
    }

    /// 数据脏或过期且当前没在悬停 → 在"干净状态"下重拍（不含悬停高亮）
    fn refresh_if_clean(&mut self) {
        let dirty = self.watcher.as_ref().map(|w| w.dirty.get()).unwrap_or(true);
        let stale = self
            .last_snapshot
            .map(|t| t.elapsed().as_secs() >= DATA_TTL_SECS)
            .unwrap_or(true);
        if dirty || stale {
            self.ensure_data(true);
        }
    }

    /// 任务栏几何/可见性变化（自动隐藏、移动）时轻量刷新
    pub fn refresh_live(&mut self) {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(self.taskbar.hwnd, &mut rect) }.is_err() {
            return;
        }
        let hidden = crate::platform::taskbar::rect_is_hidden(&self.taskbar.appbar, &rect);
        let moved = rect.left != self.taskbar.rect.left
            || rect.top != self.taskbar.rect.top
            || rect.right != self.taskbar.rect.right
            || rect.bottom != self.taskbar.rect.bottom;
        if moved || hidden != self.taskbar.hidden {
            self.taskbar.rect = rect;
            self.taskbar.hidden = hidden;
            if hidden {
                self.reset();
                self.invalidate();
            }
        }
    }

    /// 窗口矩形。`anchor_x` 只在光标逼近窗口边缘时才重新锚定，
    /// 避免光标在按钮间微动导致窗口反复重定位（那就是"闪动"的来源之一）。
    fn geometry(&mut self, cursor_x: i32) -> (i32, i32, i32, i32) {
        let bar = self.taskbar.rect;
        let dpi_scale = self.taskbar.dpi as f32 / 96.0;
        let icon_px = self.base_icon_px();
        let max_scale = self.cfg.borrow().magnify_max_scale();
        // 上方留出图标长高的空间 + 阴影余量
        let above = (icon_px as f32 * (max_scale - 1.0)).ceil() as i32 + 8;
        let h = (bar.bottom - bar.top) + above;
        let top = bar.top - above;

        let spacing = self.spacing();
        // 宽度要能容纳：±4 个按钮的放大 + 累积位移 + 图标外扩
        let width = (spacing * 11).max((380.0 * dpi_scale) as i32);
        let half = width / 2;

        // 稳定性：光标离开锚点中心 ±width/4 才重新锚定，且量化到 spacing
        if (cursor_x - self.anchor_x).abs() > width / 4 {
            self.anchor_x = (cursor_x / spacing) * spacing;
        }
        if self.anchor_x < bar.left + half || self.anchor_x > bar.right - half {
            // 靠近任务栏两端时把锚点拉回可用范围
            self.anchor_x = self.anchor_x.clamp(bar.left + half, bar.right - half);
        }

        let mut left = self.anchor_x - half;
        left = left.clamp(bar.left, (bar.right - width).max(bar.left));
        (left, top, width.min(bar.right - bar.left), h)
    }

    fn spacing(&self) -> i32 {
        self.buttons
            .first()
            .map(|b| b.rect.right - b.rect.left)
            .unwrap_or((44.0 * self.taskbar.dpi as f32 / 96.0) as i32)
            .max(16)
    }

    /// 每个**需要绘制**的图标的（中心 x, 边长）。其余返回 None（保持原生）。
    ///
    /// 坐标是硬约束推出来的：只重绘放大的图标，其余图标下面仍是原生像素，
    /// 所以放大图标**必须盖住自己原来的位置**，否则原位会露出残影（早期"邻近图标
    /// 闪碎片"就是这个原因）。设原边长 `b`、放大后 `w`，增宽量 `g=(w-b)/2`，
    /// 则位移量必须满足 `|shift| <= g`。取 `shift = ±g`（朝远离光标的方向），
    /// 恰好让外侧边缘不动、向内侧扩张，既覆盖原位又能看出"被推开"。
    ///
    /// 更大的位移（macOS 那种整条 Dock 推开）要求同时重绘未放大的图标，
    /// 而提取到的商店应用图标与系统渲染并不一致，所以留给 XAML 接管去做。
    fn compute_layout(
        &self,
        base_icon: i32,
        cursor_x: i32,
        threshold: f32,
    ) -> Vec<Option<(f32, i32)>> {
        let base = base_icon as f32;
        let cursor = cursor_x as f32;
        self.buttons
            .iter()
            .enumerate()
            .map(|(i, b)| {
                let scale = self.springs.get(i).map(|s| s.value).unwrap_or(1.0);
                if scale <= threshold {
                    return None;
                }
                let w = base * scale;
                let grow = (w - base) / 2.0;
                let cx = (b.rect.left + b.rect.right) as f32 / 2.0;
                let dir = if cx < cursor - 1.0 {
                    -1.0
                } else if cx > cursor + 1.0 {
                    1.0
                } else {
                    0.0
                };
                Some((cx + dir * grow, w.round() as i32))
            })
            .collect()
    }

    fn base_icon_px(&self) -> i32 {
        let bar = self.taskbar.rect;
        let bh = bar.bottom - bar.top;
        ((bh as f32 * ICON_BODY_RATIO).round() as i32).max(8)
    }

    /// 推进一帧；返回是否还需要下一帧
    pub fn step(&mut self) -> bool {
        let mut cursor_x = self.anchor_x;
        if self.suppressed || !self.cfg.borrow().magnify_enabled || self.taskbar.hidden {
            self.hovered = None;
            for s in &mut self.springs {
                s.set_target(1.0);
            }
            let moving = self.springs.iter().any(|s| !s.is_settled());
            if !moving {
                self.hide();
                return false;
            }
        } else {
            let mut pt = POINT::default();
            if unsafe { GetCursorPos(&mut pt) }.is_err() {
                self.hide();
                return false;
            }
            cursor_x = pt.x;
            let bar = self.taskbar.rect;
            let inside = pt.x >= bar.left
                && pt.x < bar.right
                && pt.y >= bar.top - 4
                && pt.y < bar.bottom + 4;

            if inside {
                if self.buttons.is_empty() {
                    self.ensure_data(false);
                }
            } else {
                self.refresh_if_clean();
            }

            let hovered = if inside {
                self.buttons
                    .iter()
                    .position(|b| pt.x >= b.rect.left && pt.x < b.rect.right)
            } else {
                None
            };
            self.hovered = hovered;

            let max_scale = self.cfg.borrow().magnify_max_scale();
            let extra = (max_scale - 1.0).max(0.0);
            let sigma = self
                .buttons
                .first()
                .map(|b| ((b.rect.right - b.rect.left) as f32) * 0.62)
                .unwrap_or(26.0)
                .max(10.0);

            for (i, s) in self.springs.iter_mut().enumerate() {
                let target = match (hovered, self.buttons.get(i)) {
                    (Some(_), Some(b)) => {
                        let cx = (b.rect.left + b.rect.right) as f32 / 2.0;
                        gaussian_scale(pt.x as f32 - cx, sigma, extra)
                    }
                    _ => 1.0,
                };
                s.set_target(target);
            }
        }

        let now = Instant::now();
        let dt = self
            .last_frame
            .map(|t| now.duration_since(t).as_secs_f32())
            .unwrap_or(1.0 / 60.0)
            .clamp(0.001, 0.05);
        self.last_frame = Some(now);

        let mut moving = false;
        for s in &mut self.springs {
            if s.step(dt, SPRING_OMEGA) {
                moving = true;
            }
        }

        let any_visible = self.springs.iter().any(|s| s.value > 1.001) || {
            // 位移还在恢复中也要继续渲染
            self.buttons.len() > 1 && self.springs.iter().any(|s| !s.is_settled())
        };
        if !any_visible && !moving {
            self.hovered = None;
            self.hide();
            self.last_frame = None;
            return false;
        }

        // 只有真的变化了才重绘（静止悬停时零上传）
        if moving || !self.shown {
            self.render(cursor_x);
        }
        true
    }

    fn render(&mut self, cursor_x: i32) {
        let (left, top, width, height) = self.geometry(cursor_x);
        if width <= 0 || height <= 0 {
            return;
        }
        if self.surface.as_ref().map(|s| (s.w, s.h)) != Some((width, height)) {
            match Surface::new(width, height) {
                Ok(s) => self.surface = Some(s),
                Err(e) => {
                    crate::logw!("Dock 画布创建失败: {e:?}");
                    return;
                }
            }
        }

        let base_icon = self.base_icon_px();
        let bar = self.taskbar.rect;
        let base_center_y = (bar.top + bar.bottom) / 2;
        let base_bottom = base_center_y + base_icon / 2;

        let max_scale = self.cfg.borrow().magnify_max_scale();
        let threshold = draw_threshold(max_scale);
        let fade = fade_range(max_scale);
        let layout = self.compute_layout(base_icon, cursor_x, threshold);

        let surface = self.surface.as_mut().unwrap();
        surface.clear();

        // 只重绘光标附近放大的那一两个图标。整条 Dock 全量重绘虽然位移更自由，
        // 但提取到的图标与系统渲染并不一致，整体替换会明显改变观感；
        // 真正的横向推开留给 XAML 接管（见 docs/PHASE2B.md）。
        for (i, slot) in self.icons.iter().enumerate() {
            let Some(icon) = slot else { continue };
            let Some((cx, draw)) = layout[i] else { continue };
            let vis = ((self.springs[i].value - threshold) / fade).clamp(0.0, 1.0);
            if vis <= 0.003 || draw <= 0 {
                continue;
            }
            let dx = (cx - draw as f32 / 2.0).round() as i32 - left;
            let dy = base_bottom - draw - top;
            surface.blend_icon(icon, dx, dy, draw, draw, vis);
        }

        if !self.shown {
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    left,
                    top,
                    width,
                    height,
                    SWP_NOACTIVATE,
                );
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
            }
            self.shown = true;
            self.win = RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            };
        } else if self.win.left != left
            || self.win.top != top
            || self.win.right != left + width
            || self.win.bottom != top + height
        {
            self.win = RECT {
                left,
                top,
                right: left + width,
                bottom: top + height,
            };
            unsafe {
                let _ = SetWindowPos(
                    self.hwnd,
                    Some(HWND_TOPMOST),
                    left,
                    top,
                    width,
                    height,
                    SWP_NOACTIVATE,
                );
            }
        }

        if let Err(e) = surface.upload(self.hwnd, left, top) {
            crate::logw!("Dock UpdateLayeredWindow 失败: {e:?}");
        }
    }

    /// 任务栏被 TTB 等提到上层时保持可见
    pub fn ensure_on_top(&mut self) -> bool {
        if !self.shown || self.taskbar.hwnd.is_invalid() {
            return false;
        }
        let mut cur = self.hwnd;
        for _ in 0..64 {
            let Ok(prev) = (unsafe { GetWindow(cur, GW_HWNDPREV) }) else {
                return false;
            };
            if prev.is_invalid() {
                return false;
            }
            if prev == self.taskbar.hwnd {
                unsafe {
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOPMOST),
                        0,
                        0,
                        0,
                        0,
                        SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
                    );
                }
                let anchor = self.anchor_x;
                self.render(anchor);
                return true;
            }
            cur = prev;
        }
        false
    }

    pub fn refresh_geometry(&mut self, taskbar: TaskbarInfo) {
        if self.taskbar != taskbar {
            self.taskbar = taskbar;
            self.invalidate();
            if self.shown {
                let anchor = self.anchor_x;
                self.render(anchor);
            }
        }
    }
}

impl Drop for Dock {
    fn drop(&mut self) {
        unsafe {
            let _ = DestroyWindow(self.hwnd);
        }
    }
}

