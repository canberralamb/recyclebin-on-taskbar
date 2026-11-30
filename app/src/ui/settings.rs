//! Phase 4：设置窗口（原生 Win32，无第三方 UI 框架）。
//!
//! 它只是"看得见的托盘菜单"：所有控件点击都转发成主窗口的命令 ID，
//! 由 `app::handle_menu` 统一处理，避免同一套逻辑写两遍。

use windows::core::PCWSTR;
use windows::Win32::Foundation::{GetLastError, HINSTANCE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

use crate::app::{
    ID_ALIGN_AUTO, ID_ALIGN_OFF, ID_ALIGN_PROMPT, ID_AUTOSTART, ID_EXPORT_DIAG, ID_ICONSCALE_100,
    ID_ICONSCALE_120, ID_ICONSCALE_150, ID_ICONSCALE_80, ID_OPEN_BIN, ID_OPEN_LOG,
    ID_RESTART_EXPLORER, ID_SHOW_BIN, ID_TS_SCALE_100, ID_TS_SCALE_125, ID_TS_SCALE_150,
    ID_TS_SCALE_80, RUN_COMMAND_MSG,
};
use crate::config::{AlignGuard, Config};
use crate::util::w;

const CLASS: &str = "BetterTaskbarSettings";
const ID_CLOSE: usize = 900;

static mut OWNER: HWND = HWND(std::ptr::null_mut());
static mut WINDOW: HWND = HWND(std::ptr::null_mut());

/// 打开（或前置）设置窗口
pub fn open(owner: HWND) {
    unsafe {
        if !WINDOW.0.is_null() && IsWindow(Some(WINDOW)).as_bool() {
            let _ = SetForegroundWindow(WINDOW);
            return;
        }
        OWNER = owner;
        crate::logi!("打开设置窗口");
        let hinst: HINSTANCE = GetModuleHandleW(PCWSTR::null()).unwrap_or_default().into();
        let cls = w(CLASS);
        let wc = WNDCLASSW {
            lpfnWndProc: Some(wndproc),
            hInstance: hinst,
            lpszClassName: PCWSTR(cls.as_ptr()),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: windows::Win32::Graphics::Gdi::HBRUSH(
                (windows::Win32::Graphics::Gdi::COLOR_BTNFACE.0 + 1) as *mut core::ffi::c_void,
            ),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            crate::logw!("RegisterClassW 返回 0（多半是已注册）: {}", GetLastError().0);
        }

        let title = w("better-taskbar 设置");
        let hwnd = CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(cls.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPED | WS_CAPTION | WS_SYSMENU | WS_VISIBLE,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            430,
            470,
            Some(owner),
            None,
            Some(hinst),
            None,
        )
        .unwrap_or_default();
        if hwnd.0.is_null() {
            crate::loge!("创建设置窗口失败: {}", GetLastError().0);
            return;
        }
        WINDOW = hwnd;
        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = SetForegroundWindow(hwnd);
    }
}

#[allow(clippy::too_many_arguments)]
unsafe fn add(
    parent: HWND,
    class: &str,
    text: &str,
    style: i32,
    x: i32,
    y: i32,
    cx: i32,
    cy: i32,
    id: usize,
) -> HWND {
    let cls = w(class);
    let txt = w(text);
    unsafe {
        CreateWindowExW(
            WINDOW_EX_STYLE(0),
            PCWSTR(cls.as_ptr()),
            PCWSTR(txt.as_ptr()),
            WINDOW_STYLE(WS_CHILD.0 | WS_VISIBLE.0 | style as u32),
            x,
            y,
            cx,
            cy,
            Some(parent),
            Some(HMENU(id as *mut core::ffi::c_void)),
            None,
            None,
        )
        .unwrap_or_default()
    }
}

fn check(h: HWND, on: bool) {
    unsafe {
        let _ = SendMessageW(
            h,
            BM_SETCHECK,
            Some(WPARAM(if on { 1usize } else { 0 })),
            Some(LPARAM(0)),
        );
    }
}

unsafe fn build_controls(hwnd: HWND) {
    let cfg = Config::load();
    unsafe {
        add(hwnd, "BUTTON", "显示回收站图标", BS_AUTOCHECKBOX, 20, 16, 240, 24, ID_SHOW_BIN);
        add(hwnd, "BUTTON", "开机自启", BS_AUTOCHECKBOX, 20, 44, 240, 24, ID_AUTOSTART);

        add(hwnd, "BUTTON", "任务栏尺寸（注入 hook）", BS_GROUPBOX, 16, 78, 386, 92, 0);
        add(hwnd, "BUTTON", "0.80x", BS_AUTORADIOBUTTON | WS_GROUP.0 as i32, 34, 100, 90, 22, ID_TS_SCALE_80);
        add(hwnd, "BUTTON", "1.00x（默认）", BS_AUTORADIOBUTTON, 130, 100, 130, 22, ID_TS_SCALE_100);
        add(hwnd, "BUTTON", "1.25x", BS_AUTORADIOBUTTON, 34, 126, 90, 22, ID_TS_SCALE_125);
        add(hwnd, "BUTTON", "1.50x", BS_AUTORADIOBUTTON, 130, 126, 90, 22, ID_TS_SCALE_150);

        add(hwnd, "BUTTON", "回收站图标缩放", BS_GROUPBOX, 16, 180, 386, 92, 0);
        add(hwnd, "BUTTON", "0.8x", BS_AUTORADIOBUTTON | WS_GROUP.0 as i32, 34, 202, 80, 22, ID_ICONSCALE_80);
        add(hwnd, "BUTTON", "1.0x", BS_AUTORADIOBUTTON, 124, 202, 80, 22, ID_ICONSCALE_100);
        add(hwnd, "BUTTON", "1.2x", BS_AUTORADIOBUTTON, 214, 202, 80, 22, ID_ICONSCALE_120);
        add(hwnd, "BUTTON", "1.5x", BS_AUTORADIOBUTTON, 304, 202, 80, 22, ID_ICONSCALE_150);

        add(hwnd, "BUTTON", "任务栏对齐守护", BS_GROUPBOX, 16, 282, 386, 66, 0);
        add(hwnd, "BUTTON", "关闭", BS_AUTORADIOBUTTON | WS_GROUP.0 as i32, 34, 304, 80, 22, ID_ALIGN_OFF);
        add(hwnd, "BUTTON", "提示", BS_AUTORADIOBUTTON, 124, 304, 80, 22, ID_ALIGN_PROMPT);
        add(hwnd, "BUTTON", "自动修复", BS_AUTORADIOBUTTON, 214, 304, 110, 22, ID_ALIGN_AUTO);

        add(hwnd, "BUTTON", "导出诊断…", BS_PUSHBUTTON, 16, 360, 96, 28, ID_EXPORT_DIAG);
        add(hwnd, "BUTTON", "打开回收站", BS_PUSHBUTTON, 118, 360, 96, 28, ID_OPEN_BIN);
        add(hwnd, "BUTTON", "打开日志", BS_PUSHBUTTON, 220, 360, 84, 28, ID_OPEN_LOG);
        add(hwnd, "BUTTON", "重启资源管理器", BS_PUSHBUTTON, 16, 394, 120, 28, ID_RESTART_EXPLORER);
        add(hwnd, "BUTTON", "关闭", BS_PUSHBUTTON, 312, 394, 90, 28, ID_CLOSE);
    }
    refresh(hwnd, &cfg);
}

/// 根据当前配置刷新控件勾选状态
fn refresh(hwnd: HWND, cfg: &Config) {
    let get = |id: usize| unsafe { GetDlgItem(Some(hwnd), id as i32).unwrap_or_default() };
    check(get(ID_SHOW_BIN), cfg.show_recycle_bin);
    check(get(ID_AUTOSTART), crate::platform::startup::is_enabled());
    let ts = (cfg.taskbar_scale * 100.0).round() as u32;
    check(get(ID_TS_SCALE_80), ts == 80);
    check(get(ID_TS_SCALE_100), ts == 100);
    check(get(ID_TS_SCALE_125), ts == 125);
    check(get(ID_TS_SCALE_150), ts == 150);
    let ic = (cfg.icon_scale * 100.0).round() as u32;
    check(get(ID_ICONSCALE_80), ic == 80);
    check(get(ID_ICONSCALE_100), ic == 100);
    check(get(ID_ICONSCALE_120), ic == 120);
    check(get(ID_ICONSCALE_150), ic == 150);
    check(get(ID_ALIGN_OFF), cfg.align_guard == AlignGuard::Off);
    check(get(ID_ALIGN_PROMPT), cfg.align_guard == AlignGuard::Prompt);
    check(get(ID_ALIGN_AUTO), cfg.align_guard == AlignGuard::AutoFix);
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_CREATE => {
            unsafe { build_controls(hwnd) };
            LRESULT(0)
        }
        WM_COMMAND => {
            let id = (wp.0 & 0xFFFF) as usize;
            if id == ID_CLOSE {
                unsafe {
                    let _ = DestroyWindow(hwnd);
                }
                return LRESULT(0);
            }
            // 配置类与动作类都交给主窗口处理，这里只负责随后把 UI 状态对齐
            unsafe {
                let _ = PostMessageW(Some(OWNER), RUN_COMMAND_MSG, WPARAM(id), LPARAM(0));
                let _ = PostMessageW(Some(hwnd), WM_APP + 1, WPARAM(0), LPARAM(0));
            }
            LRESULT(0)
        }
        m if m == WM_APP + 1 => {
            let cfg = Config::load();
            refresh(hwnd, &cfg);
            LRESULT(0)
        }
        WM_CLOSE => {
            unsafe {
                let _ = DestroyWindow(hwnd);
            }
            LRESULT(0)
        }
        WM_DESTROY => {
            unsafe { WINDOW = HWND(std::ptr::null_mut()) };
            LRESULT(0)
        }
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// 供托盘菜单判断设置窗口是否已开
pub fn is_open() -> bool {
    unsafe { !WINDOW.0.is_null() && IsWindow(Some(WINDOW)).as_bool() }
}
