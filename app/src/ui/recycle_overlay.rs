//! 回收站叠加窗口：渲染、悬停态、点击、右键菜单、拖放

use std::cell::RefCell;
use std::rc::Rc;

use windows::core::{PCWSTR, Result};
use windows::Win32::Foundation::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Ole::{RegisterDragDrop, RevokeDragDrop, IDropTarget};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetAsyncKeyState, VK_LBUTTON, VK_RBUTTON};
use windows::Win32::UI::WindowsAndMessaging::*;
use crate::config::Config;
use crate::platform::taskbar::{self, TaskbarInfo};
use crate::shell::context_menu;
use crate::shell::drop_target::{BinDropTarget, DropEvent};
use crate::shell::ops;
use crate::shell::recycle_state;
use crate::ui::surface::{IconImage, Surface};
use crate::ui::theme::Theme;
use crate::util::{pcw, w};

pub const WM_BIN_CHANGED: u32 = WM_APP + 20;
pub const WM_RELAYOUT: u32 = WM_APP + 21;
const WM_DROP_ENTER: u32 = WM_APP + 30;
const WM_DROP_LEAVE: u32 = WM_APP + 31;
const WM_DROP_DONE: u32 = WM_APP + 32;

const WINDOW_LOGICAL: f32 = 32.0;
const MARGIN_LOGICAL: f32 = 6.0;
const HOVER_SCALE: f32 = 1.14;

pub struct Overlay {
    pub hwnd: HWND,
    pub taskbar: TaskbarInfo,
    cfg: Rc<RefCell<Config>>,
    theme: Theme,
    surface: Option<Surface>,
    icons: Option<(IconImage, IconImage)>,
    pub bin_empty: bool,
    hover: bool,
    drop_hover: bool,
    pressed: bool,
    icon_px: i32,
    win_px: i32,
    drop_target: Option<IDropTarget>,
    shown: bool,
    suppressed: bool,
    fullscreen_hidden: bool,
    key_left: bool,
    key_right: bool,
    menu_open: bool,
    last_drop: Option<std::time::Instant>,
    last_topmost_fix: Option<std::time::Instant>,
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
            DefWindowProcW(hwnd, msg, wp, lp)
        }
        WM_LBUTTONDOWN | WM_LBUTTONUP | WM_RBUTTONDOWN | WM_RBUTTONUP => {
            // 点击统一由 poll_input 处理（本机实测按钮消息不投递到叠加层），
            // 这里只吞掉消息，避免 DefWindowProc 产生默认行为。
            LRESULT(0)
        }
        WM_DROP_ENTER => {
            ov.drop_hover = wp.0 != 0;
            ov.render();
            LRESULT(0)
        }
        WM_DROP_LEAVE => {
            ov.drop_hover = false;
            ov.render();
            LRESULT(0)
        }
        WM_DROP_DONE => {
            ov.drop_hover = false;
            ov.last_drop = Some(std::time::Instant::now());
            ov.render();
            LRESULT(0)
        }
        WM_BIN_CHANGED => {
            let empty = wp.0 != 0;
            if empty != ov.bin_empty {
                ov.bin_empty = empty;
                ov.render();
            }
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
            ov.render();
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
            ..Default::default()
        };
        RegisterClassW(&wc);
    }
    CLASS_READY.with(|c| *c.borrow_mut() = true);
    Ok(())
}

impl Overlay {
    pub fn create(
        taskbar: TaskbarInfo,
        cfg: Rc<RefCell<Config>>,
        bin_empty: bool,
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
                bin_empty,
                hover: false,
                drop_hover: false,
                pressed: false,
                icon_px: 16,
                win_px: 16,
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
            let rc = ov.anchor_rect(ov.win_px);
            crate::logi!(
                "叠加层 hwnd={:?} rect=({},{}) {}x{} dpi={}",
                hwnd.0,
                rc.left,
                rc.top,
                ov.win_px,
                ov.win_px,
                ov.taskbar.dpi
            );
            Ok(ov)
        }
    }

    pub fn reload_theme(&mut self) {
        self.theme = Theme::load();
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
    pub fn refresh_geometry(&mut self) {        let mut rect = RECT::default();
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

    /// 外部（异步查询结果）更新空/满状态
    pub fn set_bin_empty(&mut self, empty: bool) {
        if empty != self.bin_empty {
            self.bin_empty = empty;
            self.render();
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
                self.render();
            }
            return;
        }

        // 光标就在图标上时高频检查一次 z 序，尽量减少"被遮住"的可感知时长
        self.ensure_on_top();

        let mut pt = POINT::default();
        if unsafe { GetCursorPos(&mut pt) }.is_err() {
            return;
        }
        let mut rc = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_err() {
            return;
        }
        let inside = pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom;

        if inside != self.hover {
            self.hover = inside;
            if !inside {
                self.pressed = false;
            }
            self.render();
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
                self.render();
            }
        } else if !left && self.key_left {
            let opened = self.pressed && inside && !self.drop_hover;
            self.pressed = false;
            self.render();
            let recent_drop = self
                .last_drop
                .map(|t| t.elapsed() < std::time::Duration::from_millis(600))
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
            self.render();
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
        let now = std::time::Instant::now();
        let quiet = self
            .last_topmost_fix
            .map(|t| t.elapsed() > std::time::Duration::from_secs(3))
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
        let mut rc = RECT::default();
        if unsafe { GetWindowRect(self.hwnd, &mut rc) }.is_err() {
            return;
        }
        let inside = pt.x >= rc.left && pt.x < rc.right && pt.y >= rc.top && pt.y < rc.bottom;
        if inside != self.hover {
            self.hover = inside;
            if !inside {
                self.pressed = false;
            }
            crate::logi!("hover {}", if inside { "enter" } else { "leave" });
            self.render();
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

    pub fn layout(&mut self) {
        let dpi = self.taskbar.dpi;
        let icon_px = (24.0 * dpi as f32 / 96.0).round() as i32;
        let win_px = (WINDOW_LOGICAL * dpi as f32 / 96.0).round() as i32;
        let rc = self.anchor_rect(win_px);

        let size_changed = icon_px != self.icon_px || win_px != self.win_px;
        self.icon_px = icon_px.max(8);
        self.win_px = win_px.max(8);

        if size_changed || self.surface.is_none() {
            match Surface::new(self.win_px, self.win_px) {
                Ok(s) => self.surface = Some(s),
                Err(e) => {
                    crate::logw!("Surface 创建失败: {e:?}");
                    return;
                }
            }
            let icon_target = (self.win_px as f32 * 0.82).round() as i32;
            self.icons = recycle_state::load_icons(icon_target.max(8));
            if self.icons.is_none() {
                crate::logw!("回收站图标加载失败（使用纯色块兜底）");
            }
        }

        unsafe {
            let _ = SetWindowPos(
                self.hwnd,
                Some(HWND_TOPMOST),
                rc.left,
                rc.top,
                self.win_px,
                self.win_px,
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

    fn anchor_rect(&self, win_px: i32) -> RECT {
        let info = &self.taskbar;
        let margin = (MARGIN_LOGICAL * info.dpi as f32 / 96.0).round() as i32;
        let height = taskbar::taskbar_height(info);
        let top = info.appbar.top + (height - win_px) / 2;
        RECT {
            left: info.appbar.left + margin,
            top,
            right: info.appbar.left + margin + win_px,
            bottom: top + win_px,
        }
    }

    pub fn render(&mut self) {
        let rc = self.anchor_rect(self.win_px);
        let win_px = self.win_px;
        let hover = self.hover;
        let drop_hover = self.drop_hover;
        let pressed = self.pressed;
        let bin_empty = self.bin_empty;

        let Some(surface) = self.surface.as_mut() else {
            return;
        };
        surface.clear();

        if hover || drop_hover || pressed {
            let color = if drop_hover {
                self.theme.drop_bg
            } else if pressed {
                self.theme.press_bg
            } else {
                self.theme.hover_bg
            };
            let radius = (win_px as f32 * 0.28).max(2.0);
            surface.fill_round_rect(0, 0, win_px, win_px, radius, color);
        }

        let icon_scale = if hover && !drop_hover { HOVER_SCALE } else { 1.0 };
        let base = (win_px as f32 * 0.75) as i32;
        let draw_px = ((base as f32) * icon_scale).round() as i32;

        if let Some((empty, full)) = &self.icons {
            let icon = if bin_empty { empty } else { full };
            let (dw, dh) = if drop_hover {
                (draw_px * 9 / 10, draw_px * 9 / 10)
            } else {
                (draw_px, draw_px)
            };
            let ox = (win_px - dw) / 2;
            let oy = (win_px - dh) / 2;
            surface.blend_icon(icon, ox, oy, dw, dh, 1.0);
        } else {
            surface.fill_round_rect(
                (win_px - draw_px) / 2,
                (win_px - draw_px) / 2,
                draw_px,
                draw_px,
                draw_px as f32 / 2.0,
                [40, 90, 160, 255],
            );
        }

        // 透明区域给 1/255 alpha，让整块区域都能收到鼠标消息
        for px in surface.pixels.chunks_exact_mut(4) {
            if px[3] == 0 {
                px[3] = 1;
            }
        }

        if let Err(e) = surface.upload(self.hwnd, rc.left, rc.top) {
            crate::logw!("UpdateLayeredWindow 失败: {e:?}");
        }
    }
}

impl Drop for Overlay {
    fn drop(&mut self) {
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
