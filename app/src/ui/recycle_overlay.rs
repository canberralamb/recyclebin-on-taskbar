//! 回收站叠加窗口：渲染、悬停态、点击、右键菜单、拖放
//!
//! 悬停交互对齐 Windows 11 任务栏按钮（参数见 `ui/hover.rs` 与 `docs/ARCHITECTURE.md`）：
//! 图标固定 26 px 不放大；44×40、4 px 圆角、低不透明度的底板在 83 ms 内线性渐显/渐隐。

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use windows::core::{PCWSTR, Result};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{RegisterDragDrop, RevokeDragDrop, IDropTarget};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::config::Config;
use crate::platform::dpi;
use crate::platform::taskbar::{self, TaskbarInfo};
use crate::shell::context_menu;
use crate::shell::drop_target::{BinDropTarget, DropEvent};
use crate::shell::ops;
use crate::shell::recycle_state::{self, BinStatus};
use crate::ui::hover::{self, Fade};
use crate::ui::size_label;
use crate::ui::surface::{IconImage, Surface};
use crate::ui::text;
use crate::ui::theme::Theme;
use crate::util::{pcw, w};

pub const WM_BIN_CHANGED: u32 = WM_APP + 20;
pub const WM_RELAYOUT: u32 = WM_APP + 21;
const WM_DROP_ENTER: u32 = WM_APP + 30;
const WM_DROP_LEAVE: u32 = WM_APP + 31;
const WM_DROP_DONE: u32 = WM_APP + 32;

/// 悬停过渡期间才存在的帧计时器（约 60 fps）；动画结束立即销毁。
const ANIM_TIMER_ID: usize = 1;
const ANIM_TIMER_MS: u32 = 15;

pub struct Overlay {
    pub hwnd: HWND,
    pub taskbar: TaskbarInfo,
    cfg: Rc<RefCell<Config>>,
    theme: Theme,
    surface: Option<Surface>,
    icons: Option<(IconImage, IconImage)>,
    /// 圆角底板覆盖率（尺寸/DPI 变化时重建）
    mask: Vec<u8>,
    fade: Fade,
    anim_timer_on: bool,
    pub bin_empty: bool,
    bin_size: i64,
    label_img: Option<IconImage>,
    label_text: String,
    label_font_px: i32,
    label_dark: bool,
    label_show: bool,
    hover: bool,
    drop_hover: bool,
    pressed: bool,
    win_w: i32,
    win_h: i32,
    icon_px: i32,
    radius: f32,
    drop_target: Option<IDropTarget>,
    shown: bool,
    suppressed: bool,
    fullscreen_hidden: bool,
    key_left: bool,
    key_right: bool,
    menu_open: bool,
    last_drop: Option<Instant>,
    last_topmost_fix: Option<Instant>,
}

thread_local! {
    static CLASS_READY: RefCell<bool> = const { RefCell::new(false) };
}

unsafe extern "system" fn overlay_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut Overlay;
    if ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wp, lp);
    }
    let ov = &mut *ptr;

    match msg {
        WM_MOUSEMOVE => {
            ov.update_hover_from_cursor();
            LRESULT(0)
        }
        WM_SETCURSOR => {
            // 光标进入时 Windows 必发 WM_SETCURSOR，用它即时点亮悬停态
            ov.update_hover_from_cursor();
            // 显式设回标准箭头，不把光标交给 DefWindowProc 的默认处理。
            set_arrow_cursor();
            LRESULT(1)
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
            // 点击统一由 poll_input 处理（本机实测按钮消息不投递到叠加层），
            // 这里只吞掉消息，避免 DefWindowProc 产生默认行为。
            LRESULT(0)
        }
        WM_TIMER => {
            if wp.0 == ANIM_TIMER_ID {
                ov.render();
            }
            LRESULT(0)
        }
        WM_DROP_ENTER => {
            ov.drop_hover = wp.0 != 0;
            ov.sync_plate();
            LRESULT(0)
        }
        WM_DROP_LEAVE => {
            ov.drop_hover = false;
            ov.sync_plate();
            LRESULT(0)
        }
        WM_DROP_DONE => {
            ov.drop_hover = false;
            ov.last_drop = Some(Instant::now());
            ov.sync_plate();
            LRESULT(0)
        }
        WM_BIN_CHANGED => {
            let empty = wp.0 != 0;
            let size = lp.0 as i64;
            ov.set_bin_state(empty, size);
            LRESULT(0)
        }
        WM_RELAYOUT => {
            ov.layout();
            LRESULT(0)
        }
        WM_DPICHANGED => {
            ov.reload_theme();
            ov.layout();
            LRESULT(0)
        }
        WM_SETTINGCHANGE => {
            ov.reload_theme();
            LRESULT(0)
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_MEASUREITEM | WM_DRAWITEM | WM_INITMENUPOPUP | WM_MENUCHAR => {
            if context_menu::handle_menu_msg(msg, wp, lp) {
                LRESULT(0)
            } else {
                DefWindowProcW(hwnd, msg, wp, lp)
            }
        }
        WM_NCHITTEST => LRESULT(HTCLIENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => DefWindowProcW(hwnd, msg, wp, lp),
    }
}

fn ensure_class() -> Result<()> {
    let ready = CLASS_READY.with(|c| *c.borrow());
    if ready {
        return Ok(());
    }
    unsafe {
        let hinst = GetModuleHandleW(PCWSTR::null())?;
        let cls = w("RecycleBinOnTaskbarOverlay");
        let wc = WNDCLASSW {
            lpfnWndProc: Some(overlay_proc),
            hInstance: HINSTANCE(hinst.0),
            lpszClassName: pcw(&cls),
            // 给窗口类一个标准箭头光标，避免 hCursor 为 NULL 时客户区光标
            // 落回系统默认值（可能残留忙碌/启动反馈光标）。
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
    CLASS_READY.with(|c| *c.borrow_mut() = true);
    Ok(())
}

/// 把光标设为标准箭头（叠加层客户区唯一应有的光标）。
fn set_arrow_cursor() {
    unsafe {
        if let Ok(arrow) = LoadCursorW(None, IDC_ARROW) {
            SetCursor(Some(arrow));
        }
    }
}

impl Overlay {
    pub fn create(
        taskbar: TaskbarInfo,
        cfg: Rc<RefCell<Config>>,
        bin: BinStatus,
    ) -> Result<Box<Overlay>> {
        ensure_class()?;
        unsafe {
            let hinst = GetModuleHandleW(PCWSTR::null())?;
            let cls = w("RecycleBinOnTaskbarOverlay");
            let hwnd = CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST,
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

            let mut ov = Box::new(Overlay {
                hwnd,
                taskbar,
                cfg,
                theme: Theme::load(),
                surface: None,
                icons: None,
                mask: Vec::new(),
                fade: Fade::new(),
                anim_timer_on: false,
                bin_empty: bin.empty,
                bin_size: bin.size,
                label_img: None,
                label_text: String::new(),
                label_font_px: 0,
                label_dark: false,
                label_show: false,
                hover: false,
                drop_hover: false,
                pressed: false,
                win_w: 16,
                win_h: 16,
                icon_px: 16,
                radius: 0.0,
                drop_target: None,
                shown: false,
                suppressed: false,
                fullscreen_hidden: false,
                key_left: false,
                key_right: false,
                menu_open: false,
                last_drop: None,
                last_topmost_fix: None,
            });

            SetWindowLongPtrW(hwnd, GWLP_USERDATA, &mut *ov as *mut Overlay as isize);

            // 拖放目标
            let sink_hwnd = hwnd;
            let sink: crate::shell::drop_target::DropSink = Rc::new(move |ev: DropEvent| {
                match ev {
                    DropEvent::Enter { ok } => {
                        let _ = PostMessageW(
                            Some(sink_hwnd),
                            WM_DROP_ENTER,
                            WPARAM(ok as usize),
                            LPARAM(0),
                        );
                    }
                    DropEvent::Leave => {
                        let _ =
                            PostMessageW(Some(sink_hwnd), WM_DROP_LEAVE, WPARAM(0), LPARAM(0));
                    }
                    DropEvent::Drop { ok, .. } => {
                        let _ = PostMessageW(
                            Some(sink_hwnd),
                            WM_DROP_DONE,
                            WPARAM(ok as usize),
                            LPARAM(0),
                        );
                    }
                }
            });
            let dt = BinDropTarget::create(sink);
            if RegisterDragDrop(hwnd, &dt).is_ok() {
                ov.drop_target = Some(dt);
            } else {
                crate::logw!("RegisterDragDrop 失败（拖放不可用）");
            }

            ov.layout();
            let rc = ov.anchor_rect(ov.win_w, ov.win_h);
            crate::logi!(
                "叠加层 hwnd={:?} rect=({},{}) {}x{} dpi={}",
                hwnd.0,
                rc.left,
                rc.top,
                ov.win_w,
                ov.win_h,
                ov.taskbar.dpi
            );
            Ok(ov)
        }
    }

    pub fn reload_theme(&mut self) {
        self.theme = Theme::load();
        self.ensure_label();
        self.sync_plate();
        if self.shown {
            self.render();
        }
    }

    /// 配置变化（例如切换“显示占用空间”）后重建标签并重排。
    pub fn reload_config(&mut self) {
        self.layout();
    }

    pub fn reload_config_visibility(&mut self) {
        let show = self.cfg.borrow().show_recycle_bin;
        self.set_shown(
            show && !self.taskbar.hidden && !self.suppressed && !self.fullscreen_hidden,
        );
    }

    /// 任务栏靠左对齐时抑制显示（避免盖住开始按钮）
    pub fn set_suppressed(&mut self, suppressed: bool) {
        self.suppressed = suppressed;
        self.reload_config_visibility();
    }

    /// 前台全屏窗口盖住任务栏时隐藏叠加层（否则图标会悬浮在全屏窗口左下角）
    pub fn set_fullscreen_hidden(&mut self, hidden: bool) {
        if hidden == self.fullscreen_hidden {
            return;
        }
        self.fullscreen_hidden = hidden;
        if hidden {
            crate::logi!("检测到全屏窗口，隐藏任务栏叠加层");
        } else {
            crate::logi!("全屏窗口结束，恢复任务栏叠加层");
        }
        self.reload_config_visibility();
    }

    /// 轻量几何刷新（自动隐藏 / 位置变化）
    pub fn refresh_geometry(&mut self) {
        let mut rect = RECT::default();
        if unsafe { GetWindowRect(self.taskbar.hwnd, &mut rect) }.is_err() {
            return;
        }
        let hidden = taskbar::rect_is_hidden(&self.taskbar.appbar, &rect);
        let moved = rect.left != self.taskbar.rect.left
            || rect.top != self.taskbar.rect.top
            || rect.right != self.taskbar.rect.right
            || rect.bottom != self.taskbar.rect.bottom;
        if moved || hidden != self.taskbar.hidden {
            self.taskbar.rect = rect;
            self.taskbar.hidden = hidden;
            self.layout();
        }
    }

    /// 外部（异步查询结果）更新空/满状态与占用大小。
    pub fn set_bin_state(&mut self, empty: bool, size: i64) {
        let size = size.max(0);
        if empty == self.bin_empty && size == self.bin_size {
            return;
        }
        self.bin_empty = empty;
        self.bin_size = size;
        self.layout();
    }

    /// 光标是否落在叠加层（即任务栏按钮格）内
    pub fn hit_test(&self, pt: POINT) -> bool {
        let rc = self.anchor_rect(self.win_w, self.win_h);
        pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom
    }

    /// 当前状态对应的底板目标颜色（预乘 BGRA）
    fn plate_target(&self) -> [u8; 4] {
        if self.drop_hover {
            self.theme.drop_plate()
        } else if self.pressed {
            self.theme.press_plate()
        } else if self.hover {
            self.theme.hover_plate()
        } else {
            [0, 0, 0, 0]
        }
    }

    /// 状态变化后更新底板目标：颜色不同则从当前值开始 83 ms 过渡。
    fn sync_plate(&mut self) {
        let target = self.plate_target();
        if !self.shown {
            self.fade.snap(target);
            self.stop_anim_timer();
            return;
        }
        if self.fade.target() != target {
            self.fade.set_target(target, Instant::now());
            if self.fade.is_animating() {
                self.start_anim_timer();
            }
            self.render();
        }
    }

    fn start_anim_timer(&mut self) {
        if !self.anim_timer_on {
            unsafe {
                SetTimer(Some(self.hwnd), ANIM_TIMER_ID, ANIM_TIMER_MS, None);
            }
            self.anim_timer_on = true;
        }
    }

    fn stop_anim_timer(&mut self) {
        if self.anim_timer_on {
            unsafe {
                let _ = KillTimer(Some(self.hwnd), ANIM_TIMER_ID);
            }
            self.anim_timer_on = false;
        }
    }

    /// 轮询输入：悬停、左键点击、右键菜单（窗口按钮消息在本机不投递，故统一走这里）
    pub fn poll_input(&mut self) {
        if !self.shown {
            self.key_left = false;
            self.key_right = false;
            self.pressed = false;
            if self.hover {
                self.hover = false;
                self.sync_plate();
            }
            return;
        }

        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return;
        }
        let inside = self.hit_test(pt);

        if inside != self.hover {
            self.hover = inside;
            if !inside {
                self.pressed = false;
            }
            self.sync_plate();
        }

        if self.menu_open {
            self.key_left = false;
            self.key_right = false;
            return;
        }

        let left = unsafe { GetAsyncKeyState(VK_LBUTTON.0 as i32) } as u16 & 0x8000 != 0;
        let right = unsafe { GetAsyncKeyState(VK_RBUTTON.0 as i32) } as u16 & 0x8000 != 0;

        // 左键：按下在图标内 → 按下态；抬起仍在图标内 → 打开
        if left && !self.key_left {
            if inside && !self.drop_hover {
                self.pressed = true;
                self.sync_plate();
            }
        } else if !left && self.key_left {
            let opened = self.pressed && inside && !self.drop_hover;
            self.pressed = false;
            self.sync_plate();
            let recent_drop = self
                .last_drop
                .map(|t| t.elapsed() < Duration::from_millis(600))
                .unwrap_or(false);
            if opened && !recent_drop {
                crate::logi!("点击回收站图标 -> 打开");
                ops::open_recycle_bin();
            }
        }

        // 右键：抬起在图标内 → 原生菜单
        if !right && self.key_right && inside {
            self.menu_open = true;
            context_menu::show(self.hwnd, pt);
            self.menu_open = false;
            self.key_left = false;
            self.key_right = false;
            self.hover = false;
            self.sync_plate();
            return;
        }

        self.key_left = left;
        self.key_right = right;
    }

    /// 任务栏是否位于本叠加层之上（此时它的 blur/亚克力会把图标盖成"模糊的一团"）
    fn taskbar_is_above(&self) -> bool {
        if self.taskbar.hwnd.is_invalid() {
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
                return true;
            }
            cur = prev;
        }
        false
    }

    /// 若任务栏跑到我们上面（TranslucentTB / explorer 会把它重新提到 topmost 顶端），
    /// 重新置顶并重绘。返回是否做了修复。
    ///
    /// 注意：实测 `SetWindowPos(hwnd, hWndInsertAfter=任务栏)` 无效（返回成功但不移动），
    /// 只有 `HWND_TOPMOST` 生效。
    pub fn ensure_on_top(&mut self) -> bool {
        if !self.shown || !self.taskbar_is_above() {
            return false;
        }
        unsafe {
            if let Err(e) = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                0,
                0,
                0,
                0,
                SWP_NOMOVE | SWP_NOSIZE | SWP_NOACTIVATE | SWP_NOOWNERZORDER,
            ) {
                crate::logw!("叠加层重新置顶失败: {e:?}");
                return false;
            }
        }
        // 限制日志频率，避免与外部程序反复抢 z 序时刷屏
        let now = Instant::now();
        let quiet = self
            .last_topmost_fix
            .map(|t| t.elapsed() > Duration::from_secs(3))
            .unwrap_or(true);
        if quiet {
            crate::logi!("任务栏曾被提到上层，已重新置顶叠加层");
        }
        self.last_topmost_fix = Some(now);
        self.render();
        true
    }

    /// 按当前光标位置更新悬停态（WM_SETCURSOR 与主循环轮询共用）
    pub fn update_hover_from_cursor(&mut self) {
        if !self.shown {
            return;
        }
        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return;
        }
        let inside = self.hit_test(pt);
        if inside != self.hover {
            self.hover = inside;
            if !inside {
                self.pressed = false;
            }
            self.sync_plate();
        }
    }

    /// 光标停在叠加层上时，若系统仍显示启动反馈光标（箭头 + 转圈），
    /// 主动把它改回标准箭头。用于覆盖"叠加层在静止的光标下方出现"这种
    /// 不会触发新的 `WM_SETCURSOR` 的情况。
    pub fn fix_busy_cursor(&mut self) {
        if !self.shown || !self.hover {
            return;
        }
        unsafe {
            let mut ci = CURSORINFO {
                cbSize: std::mem::size_of::<CURSORINFO>() as u32,
                ..Default::default()
            };
            if GetCursorInfo(&mut ci).is_ok() {
                let busy = LoadCursorW(None, IDC_APPSTARTING).unwrap_or_default();
                if ci.hCursor == busy {
                    set_arrow_cursor();
                }
            }
        }
    }

    fn set_shown(&mut self, show: bool) {
        if show == self.shown {
            return;
        }
        self.shown = show;
        if !show {
            // 隐藏期间不保留任何交互态，避免恢复时残留悬停/按下高亮
            self.hover = false;
            self.pressed = false;
            self.drop_hover = false;
            self.fade.snap([0, 0, 0, 0]);
            self.stop_anim_timer();
        }
        unsafe {
            if show {
                let _ = ShowWindow(self.hwnd, SW_SHOWNOACTIVATE);
                self.render();
            } else {
                let _ = ShowWindow(self.hwnd, SW_HIDE);
            }
        }
    }

    /// 按当前大小/DPI/主题/配置重建文字位图（缓存命中时不重新光栅化）。
    fn ensure_label(&mut self) {
        let show = self.cfg.borrow().show_bin_size;
        let font_px = dpi::px(hover::LABEL_FONT_LOGICAL, self.taskbar.dpi).max(8);
        let text = size_label::format_size(self.bin_size);
        let dark = self.theme.dark;
        if self.label_text == text
            && self.label_font_px == font_px
            && self.label_dark == dark
            && self.label_show == show
        {
            return;
        }
        self.label_text = text.clone();
        self.label_font_px = font_px;
        self.label_dark = dark;
        self.label_show = show;
        self.label_img = if show {
            let (rgb, alpha) = self.theme.text_primary();
            text::render_label(&text, font_px, rgb, alpha)
        } else {
            None
        };
        if show && self.label_img.is_none() {
            crate::logw!("占用空间标签渲染失败（仅显示图标）");
        }
    }

    pub fn layout(&mut self) {
        self.ensure_label();
        let dpi = self.taskbar.dpi;
        let win_h = dpi::px(hover::PLATE_H_LOGICAL, dpi).max(8);
        let icon_px = dpi::px(hover::ICON_LOGICAL, dpi).max(8);
        let pad = dpi::px(hover::LABEL_PAD_LOGICAL, dpi).max(4);
        let gap = if self.label_img.is_some() {
            dpi::px(hover::LABEL_GAP_LOGICAL, dpi).max(0)
        } else {
            0
        };
        let label_w = self.label_img.as_ref().map(|l| l.w).unwrap_or(0);
        let win_w = (pad * 2 + icon_px + gap + label_w).max(8);
        let radius = hover::PLATE_RADIUS_LOGICAL * dpi::scale(dpi);
        let rc = self.anchor_rect(win_w, win_h);

        let icon_changed = icon_px != self.icon_px || self.icons.is_none();
        let size_changed = win_w != self.win_w
            || win_h != self.win_h
            || icon_px != self.icon_px
            || (radius - self.radius).abs() > 0.01;
        self.win_w = win_w;
        self.win_h = win_h;
        self.icon_px = icon_px;
        self.radius = radius;

        if size_changed || self.surface.is_none() {
            match Surface::new(win_w, win_h) {
                Ok(s) => self.surface = Some(s),
                Err(e) => {
                    crate::logw!("Surface 创建失败: {e:?}");
                    return;
                }
            }
            self.mask = hover::rounded_rect_mask(win_w, win_h, radius);
            if icon_changed {
                let loaded = recycle_state::load_icons(icon_px);
                if loaded.is_none() {
                    crate::logw!("回收站图标加载失败（使用纯色圆兜底）");
                }
                self.icons = Some(loaded.unwrap_or_else(|| {
                    let f = recycle_state::fallback_icon(icon_px);
                    (f.clone(), f)
                }));
            }
        }

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                rc.left,
                rc.top,
                win_w,
                win_h,
                SWP_NOACTIVATE,
            );
        }

        let visible = self.cfg.borrow().show_recycle_bin
            && !self.taskbar.hidden
            && !self.suppressed
            && !self.fullscreen_hidden;
        self.set_shown(visible);
        if visible {
            self.render();
        }
    }

    fn anchor_rect(&self, win_w: i32, win_h: i32) -> RECT {
        let info = &self.taskbar;
        let margin = dpi::px(hover::MARGIN_LOGICAL, info.dpi);
        let height = taskbar::taskbar_height(info);
        let top = info.appbar.top + (height - win_h) / 2;
        RECT {
            left: info.appbar.left + margin,
            top,
            right: info.appbar.left + margin + win_w,
            bottom: top + win_h,
        }
    }

    pub fn render(&mut self) {
        if !self.shown {
            return;
        }
        let rc = self.anchor_rect(self.win_w, self.win_h);
        let win_h = self.win_h;
        let icon_px = self.icon_px;

        let (color, animating) = self.fade.sample(Instant::now());
        if !animating {
            self.stop_anim_timer();
        }
        let plate = [
            color[0].round().clamp(0.0, 255.0) as u8,
            color[1].round().clamp(0.0, 255.0) as u8,
            color[2].round().clamp(0.0, 255.0) as u8,
            color[3].round().clamp(0.0, 255.0) as u8,
        ];
        let bin_empty = self.bin_empty;

        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        let icon = self
            .icons
            .as_ref()
            .map(|(empty, full)| if bin_empty { empty } else { full });
        let dpi = self.taskbar.dpi;
        let pad = dpi::px(hover::LABEL_PAD_LOGICAL, dpi).max(4);
        let gap = if self.label_img.is_some() {
            dpi::px(hover::LABEL_GAP_LOGICAL, dpi).max(0)
        } else {
            0
        };
        let icon_x = pad;
        let icon_y = (win_h - icon_px) / 2;
        let label_x = pad + icon_px + gap;
        let label_y = self
            .label_img
            .as_ref()
            .map(|l| (win_h - l.h) / 2)
            .unwrap_or(0);
        surface.compose(
            &self.mask,
            plate,
            icon,
            icon_x,
            icon_y,
            self.label_img.as_ref().map(|l| (l, label_x, label_y)),
        );

        if let Err(e) = surface.upload(self.hwnd, rc.left, rc.top) {
            crate::logw!("UpdateLayeredWindow 失败: {e:?}");
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
        self.stop_anim_timer();
        unsafe {
            // 先断开 user data，避免 DestroyWindow 期间回调到正在析构的对象
            SetWindowLongPtrW(self.hwnd, GWLP_USERDATA, 0);
            if let Some(dt) = self.drop_target.take() {
                let _ = RevokeDragDrop(self.hwnd);
                drop(dt);
            }
            let _ = DestroyWindow(self.hwnd);
        }
    }
}
