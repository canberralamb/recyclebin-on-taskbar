//! Phase 3b（方案 B）：注入 explorer，用**公开 WinRT API + 已知 IID** 走到任务栏的 XAML 树。
//!
//! 为什么这条路可行：XAML 对象是标准 WinRT 对象，`Microsoft.UI.Xaml.Window.Current`
//! 在 XAML 线程上能拿到窗口，`Window.Content` 就是根元素；之后用
//! `VisualTreeHelper` 遍历、用 `FrameworkElement.put_Height` 改高度。
//! 需要的只是各接口的 IID 与 ABI 槽位——这些已经从 winmd 生成的投影头里取到了
//! （见 docs/PHASE3B.md §3），所以**不需要 C++/WinRT，也不需要特征码逆向**。
//!
//! 本步只做只读探测：把树上元素的类型名 / 名称 / 高度打出来，
//! 用来确认 TaskbarFrame 在哪一层，之后再接改高度的逻辑。

mod hook;

use std::ffi::OsStr;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicIsize, Ordering};

use windows::core::{BOOL, GUID, PCWSTR};
use windows::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::System::LibraryLoader::{GetModuleHandleW, GetProcAddress};
use windows::Win32::System::Threading::{CreateThread, GetCurrentThreadId, THREAD_CREATION_FLAGS};
use windows::Win32::System::WinRT::{WindowsDeleteString, WindowsGetStringRawBuffer};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, FindWindowW, GetClassNameW, GetWindowThreadProcessId, SendMessageW,
    SetWindowLongPtrW, GWLP_WNDPROC,
};

// ---- 从 winmd 生成的投影头里取出的常量（见 docs/PHASE3B.md §3）----
const IID_IWINDOW_STATICS: GUID = GUID::from_u128(0x8CC985E3A41A5DF4B531D3A1788D86C5);
const IID_IWINDOW: GUID = GUID::from_u128(0x61F0EC795D5256B586FB40FA4AF288B0);
const IID_IVISUALTREE_STATICS: GUID = GUID::from_u128(0x5AECE43C76515BB5855C2198496E455E);
const IID_IFRAMEWORKELEMENT: GUID = GUID::from_u128(0xFE08F13DDC6A5495AD44C2D8D21863B0);
const IID_IFOCUSMANAGER_STATICS: GUID = GUID::from_u128(0xE73DCE04E23A5FB396AB7DF04C51DFF2);
const IID_IUIELEMENT: GUID = GUID::from_u128(0xC3C01020320C5CF69D24D396BBFA4D8B);
const IID_IXAMLROOT: GUID = GUID::from_u128(0x60CB215AAD15520A8B014416824F0441);

// 槽位 = 接口内方法序号 + 6（前 6 个是 IInspectable）
const SLOT_GET_CURRENT: usize = 6; // IWindowStatics
const SLOT_GET_CONTENT: usize = 8; // IWindow
const SLOT_GET_CHILD: usize = 10; // IVisualTreeHelperStatics
const SLOT_GET_CHILDREN_COUNT: usize = 11; // IVisualTreeHelperStatics
const SLOT_GET_HEIGHT: usize = 17; // IFrameworkElement
const SLOT_GET_FOCUSED_ELEMENT: usize = 25; // IFocusManagerStatics::GetFocusedElement
const SLOT_TRY_MOVE_FOCUS: usize = 24; // IFocusManagerStatics::TryMoveFocus(direction, *bool)
const SLOT_GET_XAMLROOT: usize = 109; // IUIElement::get_XamlRoot
const SLOT_XAMLROOT_CONTENT: usize = 6; // IXamlRoot::get_Content

const WM_BT_WALK: u32 = 0x8000 + 0x43;static ORIG_PROC: AtomicIsize = AtomicIsize::new(0);
static DID_WALK: AtomicBool = AtomicBool::new(false);

pub(crate) fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn log_path() -> PathBuf {
    std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir)
        .join("BetterTaskbar")
        .join("hook.log")
}

pub(crate) fn emit(line: &str) {
    let path = log_path();
    if let Some(dir) = path.parent() {
        let _ = std::fs::create_dir_all(dir);
    }
    if let Ok(mut f) = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&path)
    {
        let _ = writeln!(f, "{line}");
    }
}

// ---------- 极简 WinRT/COM 手写互操作 ----------

#[derive(Clone, Copy)]
struct Obj(*mut core::ffi::c_void);

impl Obj {
    unsafe fn slot(&self, index: usize) -> usize {
        let vt = unsafe { *(self.0 as *const usize) };
        unsafe { *(vt as *const usize).add(index) }
    }

    unsafe fn release(&self) {
        if self.0.is_null() {
            return;
        }
        type Release = unsafe extern "system" fn(*mut core::ffi::c_void) -> u32;
        let f: Release = unsafe { std::mem::transmute(self.slot(2)) };
        unsafe { f(self.0) };
    }

    unsafe fn qi(&self, iid: &GUID) -> Option<Obj> {
        type Qi = unsafe extern "system" fn(
            *mut core::ffi::c_void,
            *const GUID,
            *mut *mut core::ffi::c_void,
        ) -> i32;
        let f: Qi = unsafe { std::mem::transmute(self.slot(0)) };
        let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe { f(self.0, iid, &mut out) };
        (hr >= 0 && !out.is_null()).then_some(Obj(out))
    }

    /// IInspectable::GetRuntimeClassName（槽 4）——XAML 元素是真正的 WinRT 对象，这是安全的
    unsafe fn class_name(&self) -> Option<String> {
        type GetName =
            unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> i32;
        let f: GetName = unsafe { std::mem::transmute(self.slot(4)) };
        let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe { f(self.0, &mut raw) };
        if hr < 0 || raw.is_null() {
            return None;
        }
        let hs: windows::core::HSTRING =
            unsafe { std::mem::transmute::<*mut core::ffi::c_void, windows::core::HSTRING>(raw) };
        let mut len = 0u32;
        let buf = unsafe { WindowsGetStringRawBuffer(&hs, Some(&mut len)) };
        let s = String::from_utf16_lossy(unsafe {
            std::slice::from_raw_parts(buf.0, len as usize)
        });
        let _ = unsafe { WindowsDeleteString(&hs) };
        std::mem::forget(hs);
        Some(s)
    }
}

/// Activator：从 combase.dll 动态取 Ro* 函数，避免链接期依赖
struct Ro {
    get_factory: unsafe extern "system" fn(
        *mut core::ffi::c_void,
        *const GUID,
        *mut *mut core::ffi::c_void,
    ) -> i32,
}

impl Ro {
    fn load() -> Option<Ro> {
        unsafe {
            let name = wide("combase.dll");
            let m = GetModuleHandleW(PCWSTR(name.as_ptr())).ok()?;
            // GetProcAddress 要的是窄字符串
            let sym = b"RoGetActivationFactory\0";
            let p = GetProcAddress(m, windows::core::PCSTR(sym.as_ptr()))?;
            Some(Ro {
                get_factory: std::mem::transmute(p),
            })
        }
    }

    fn factory(&self, class: &str, iid: &GUID) -> Option<Obj> {
        let hs = windows::core::HSTRING::from(class);
        let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = unsafe { (self.get_factory)(std::mem::transmute_copy(&hs), iid, &mut out) };
        std::mem::forget(hs);
        (hr >= 0 && !out.is_null()).then_some(Obj(out))
    }
}

// ---------- 探测 ----------

// ---- System XAML（Windows.UI.Xaml）的 IID；槽位与 WinUI3 完全一致 ----
const SY_IID_IWINDOW_STATICS: GUID = GUID::from_u128(0x933284094EA14AFA83DC0C4E73E88BB1);
const SY_IID_IWINDOW: GUID = GUID::from_u128(0x3276167DC9F6462D9DE2AE4C1FD8C2E5);
const SY_IID_IVISUALTREE_STATICS: GUID = GUID::from_u128(0xE75758C4D25D4B1D971F596F17F12BAA);
const SY_IID_IFRAMEWORKELEMENT: GUID = GUID::from_u128(0xA391D09B4A994B7C9D8D6FA5D01F6FBF);

/// 两套 XAML 运行时的差异只有模块名、类名和 IID；槽位编号相同，所以一套代码通吃
struct Flavor {
    tag: &'static str,
    /// 模块**完整路径**的子串：同名 DLL 在 explorer 里有多份，必须按路径区分
    path_hint: &'static str,
    window_class: &'static str,
    vth_class: &'static str,
    iid_ws: GUID,
    iid_win: GUID,
    iid_vth: GUID,
    iid_fe: GUID,
}

const WINUI3: Flavor = Flavor {
    tag: "WinUI3",
    path_hint: "WindowsAppRuntime.CBS",
    window_class: "Microsoft.UI.Xaml.Window",
    vth_class: "Microsoft.UI.Xaml.Media.VisualTreeHelper",
    iid_ws: IID_IWINDOW_STATICS,
    iid_win: IID_IWINDOW,
    iid_vth: IID_IVISUALTREE_STATICS,
    iid_fe: IID_IFRAMEWORKELEMENT,
};

const SYXAML: Flavor = Flavor {
    tag: "SystemXaml",
    path_hint: "System32\\Windows.UI.Xaml.dll",
    window_class: "Windows.UI.Xaml.Window",
    vth_class: "Windows.UI.Xaml.Media.VisualTreeHelper",
    iid_ws: SY_IID_IWINDOW_STATICS,
    iid_win: SY_IID_IWINDOW,
    iid_vth: SY_IID_IVISUALTREE_STATICS,
    iid_fe: SY_IID_IFRAMEWORKELEMENT,
};

/// 按模块名（如 `Taskbar.View.dll`）找基址
pub(crate) fn module_base_by_name(name: &str) -> Option<isize> {
    unsafe { all_modules() }
        .into_iter()
        .find(|(p, _)| {
            p.rsplit('\\')
                .next()
                .map(|f| f.eq_ignore_ascii_case(name))
                .unwrap_or(false)
        })
        .map(|(_, b)| b)
}

/// 写 `HKCU\<subkey>` 下的 REG_DWORD
pub(crate) fn set_reg_dword(subkey: &str, name: &str, value: u32) {
    use windows::Win32::System::Registry::{
        RegSetKeyValueW, HKEY_CURRENT_USER, REG_DWORD,
    };
    let sub = wide(subkey);
    let val = wide(name);
    unsafe {
        let _ = RegSetKeyValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            REG_DWORD.0,
            Some(&value as *const u32 as *const core::ffi::c_void),
            std::mem::size_of::<u32>() as u32,
        );
    }
}
/// 读 `HKCU\<subkey>` 下的 REG_DWORD
pub(crate) fn reg_dword(subkey: &str, name: &str) -> Option<u32> {
    use windows::Win32::System::Registry::{RegGetValueW, HKEY_CURRENT_USER, RRF_RT_REG_DWORD};
    let sub = wide(subkey);
    let val = wide(name);
    let mut data = 0u32;
    let mut size = std::mem::size_of::<u32>() as u32;
    let rc = unsafe {
        RegGetValueW(
            HKEY_CURRENT_USER,
            PCWSTR(sub.as_ptr()),
            PCWSTR(val.as_ptr()),
            RRF_RT_REG_DWORD,
            None,
            Some(&mut data as *mut u32 as *mut core::ffi::c_void),
            Some(&mut size),
        )
    };
    (rc.0 == 0).then_some(data)
}
/// 名字含 "xaml" 的模块（探测用）
unsafe fn xaml_modules() -> Vec<(String, isize)> {
    unsafe { all_modules() }
        .into_iter()
        .filter(|(p, _)| {
            p.rsplit('\\')
                .next()
                .map(|f| f.to_ascii_lowercase().contains("xaml"))
                .unwrap_or(false)
        })
        .collect()
}

/// 按完整路径子串找已加载的模块基址（同名 DLL 有多份，不能用 GetModuleHandleW）
fn module_base(hint: &str) -> Option<isize> {
    let want = hint.to_ascii_lowercase();
    unsafe { xaml_modules() }
        .into_iter()
        .find(|(p, _)| p.to_ascii_lowercase().contains(&want))
        .map(|(_, b)| b)
}

/// 走模块自己的 `DllGetActivationFactory`。
/// explorer 里的 WinAppRuntime XAML **不走普通 Ro 激活**（实测 RoGetActivationFactory 失败），
/// 但模块已经加载着，走它自己的工厂即可。
unsafe fn module_factory(base: isize, class: &str, iid: &GUID) -> Option<Obj> {
    unsafe {
        let p = GetProcAddress(
            windows::Win32::Foundation::HMODULE(base as *mut core::ffi::c_void),
            windows::core::PCSTR(b"DllGetActivationFactory\0".as_ptr()),
        )?;
        type Dgaf = unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> i32;
        let f: Dgaf = std::mem::transmute(p);
        let hs = windows::core::HSTRING::from(class);
        let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = f(std::mem::transmute_copy(&hs), &mut out);
        std::mem::forget(hs);
        if hr < 0 || out.is_null() {
            emit(&format!("    DllGetActivationFactory({class}) hr={hr:#x}"));
            return None;
        }
        let raw = Obj(out);
        let r = raw.qi(iid);
        raw.release();
        r
    }
}

fn walk_flavor(fl: &Flavor) -> bool {
    emit(&format!("  --- 尝试 {} ---", fl.tag));
    let Some(base) = module_base(fl.path_hint) else {
        emit(&format!("    没找到模块 {}", fl.path_hint));
        return false;
    };
    emit(&format!("    模块 base={base:#x}"));
    let statics = match unsafe { module_factory(base, fl.window_class, &fl.iid_ws) } {
        Some(s) => s,
        None => return false,
    };
    unsafe {
        let get_current: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            *mut *mut core::ffi::c_void,
        ) -> i32 = std::mem::transmute(statics.slot(SLOT_GET_CURRENT));
        let mut w: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = get_current(statics.0, &mut w);
        statics.release();
        if hr < 0 || w.is_null() {
            emit(&format!("    Window.Current = null (hr={hr:#x})"));
            return false;
        }
        let win = Obj(w);
        let Some(iwin) = win.qi(&fl.iid_win) else {
            emit("    Window 不支持 IWindow");
            win.release();
            return false;
        };
        let get_content: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            *mut *mut core::ffi::c_void,
        ) -> i32 = std::mem::transmute(iwin.slot(SLOT_GET_CONTENT));
        let mut c: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = get_content(iwin.0, &mut c);
        iwin.release();
        win.release();
        if hr < 0 || c.is_null() {
            emit(&format!("    Window.Content = null (hr={hr:#x})"));
            return false;
        }
        emit(&format!(
            "    拿到 Content：{}",
            Obj(c).class_name().unwrap_or_else(|| "?".into())
        ));
        let Some(vth) = module_factory(base, fl.vth_class, &fl.iid_vth) else {
            emit("    激活 VisualTreeHelper 失败");
            Obj(c).release();
            return false;
        };
        walk_with(Obj(c), vth, fl.iid_fe, 300);
        vth.release();
        Obj(c).release();
        true
    }
}

/// WinUI3 的 XAML 岛没有 `Window`，`Window.Current` 会拿不到。
/// 备用入口：`FocusManager.GetFocusedElement()` 不需要 XamlRoot 就能拿到焦点元素，
/// 再从它 `XamlRoot.Content` 上到根元素。
fn walk_from_focus() -> bool {
    emit("  --- 尝试 WinUI3 FocusManager ---");
    let Some(base) = module_base("WindowsAppRuntime.CBS") else {
        emit("    没找到 WinAppRuntime 的 Microsoft.UI.Xaml.dll");
        return false;
    };
    let Some(fm) = (unsafe {
        module_factory(
            base,
            "Microsoft.UI.Xaml.Input.FocusManager",
            &IID_IFOCUSMANAGER_STATICS,
        )
    }) else {
        return false;
    };
    unsafe {
        let two_out = |o: Obj, slot: usize| -> (i32, *mut core::ffi::c_void) {
            let f: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> i32 =
                std::mem::transmute(o.slot(slot));
            let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = f(o.0, &mut p);
            (hr, p)
        };

        let (hr, focused) = two_out(fm, SLOT_GET_FOCUSED_ELEMENT);
        if hr < 0 || focused.is_null() {
            emit(&format!("    GetFocusedElement 无元素 (hr={hr:#x})"));
            // 没有焦点元素时，先 TryMoveFocus 把焦点推进这棵 XAML 树，再取一次
            let try_move: unsafe extern "system" fn(
                *mut core::ffi::c_void,
                i32,
                *mut bool,
            ) -> i32 = std::mem::transmute(fm.slot(SLOT_TRY_MOVE_FOCUS));
            for dir in [2i32, 4, 0, 3] {
                let mut ok = false;
                let hr = try_move(fm.0, dir, &mut ok);
                emit(&format!("    TryMoveFocus({dir}) → hr={hr:#x} ok={ok}"));
                if !ok {
                    continue;
                }
                let (hr, p) = two_out(fm, SLOT_GET_FOCUSED_ELEMENT);
                emit(&format!("    重取 GetFocusedElement → hr={hr:#x} ptr={p:p}"));
                if hr >= 0 && !p.is_null() {
                    fm.release();
                    return walk_from_element(Obj(p), base);
                }
            }
            fm.release();
            return false;
        }
        fm.release();
        walk_from_element(Obj(focused), base)
    }
}

fn walk_from_element(focused: Obj, base: isize) -> bool {
    unsafe {
        let two_out = |o: Obj, slot: usize| -> (i32, *mut core::ffi::c_void) {
            let f: unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> i32 =
                std::mem::transmute(o.slot(slot));
            let mut p: *mut core::ffi::c_void = std::ptr::null_mut();
            let hr = f(o.0, &mut p);
            (hr, p)
        };
        emit(&format!(
            "    焦点元素：{}",
            focused.class_name().unwrap_or_else(|| "?".into())
        ));

        let Some(ui) = focused.qi(&IID_IUIELEMENT) else {
            emit("    焦点元素不支持 IUIElement");
            focused.release();
            return false;
        };
        let (hr, xr) = two_out(ui, SLOT_GET_XAMLROOT);
        ui.release();
        focused.release();
        if hr < 0 || xr.is_null() {
            emit(&format!("    XamlRoot = null (hr={hr:#x})"));
            return false;
        }
        let xr = Obj(xr);
        let Some(ixr) = xr.qi(&IID_IXAMLROOT) else {
            emit("    XamlRoot 不支持 IXamlRoot");
            xr.release();
            return false;
        };
        xr.release();
        let (hr, content) = two_out(ixr, SLOT_XAMLROOT_CONTENT);
        ixr.release();
        if hr < 0 || content.is_null() {
            emit(&format!("    XamlRoot.Content = null (hr={hr:#x})"));
            return false;
        }
        let content = Obj(content);
        emit(&format!(
            "    拿到 XamlRoot.Content：{}",
            content.class_name().unwrap_or_else(|| "?".into())
        ));
        let Some(vth) = module_factory(
            base,
            "Microsoft.UI.Xaml.Media.VisualTreeHelper",
            &IID_IVISUALTREE_STATICS,
        ) else {
            content.release();
            return false;
        };
        walk_with(content, vth, IID_IFRAMEWORKELEMENT, 400);
        vth.release();
        content.release();
        true
    }
}

fn walk_with(root: Obj, vth: Obj, iid_fe: GUID, max_nodes: usize) {
    unsafe {
        let count_fn: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            *mut core::ffi::c_void,
            *mut i32,
        ) -> i32 = std::mem::transmute(vth.slot(SLOT_GET_CHILDREN_COUNT));
        let child_fn: unsafe extern "system" fn(
            *mut core::ffi::c_void,
            *mut core::ffi::c_void,
            i32,
            *mut *mut core::ffi::c_void,
        ) -> i32 = std::mem::transmute(vth.slot(SLOT_GET_CHILD));

        // 广搜，深度有限，node 数上限避免刷屏/超时
        let mut queue: Vec<(Obj, usize)> = vec![(root, 0)];
        let mut visited = 0usize;
        while let Some((node, depth)) = queue.pop() {
            if visited >= max_nodes {
                emit(&format!("… 达到节点上限 {max_nodes}，停止"));
                break;
            }
            visited += 1;
            let ty = node.class_name().unwrap_or_else(|| "?".into());
            let h = node.qi(&iid_fe).and_then(|fe| {
                let get: unsafe extern "system" fn(*mut core::ffi::c_void, *mut f64) -> i32 =
                    std::mem::transmute(fe.slot(SLOT_GET_HEIGHT));
                let mut v = 0f64;
                let hr = get(fe.0, &mut v);
                fe.release();
                (hr >= 0).then_some(v)
            });
            let mut n_child = 0i32;
            let hr = count_fn(vth.0, node.0, &mut n_child);
            let mut line = format!("{}{ty}", "  ".repeat(depth));
            if let Some(h) = h {
                line.push_str(&format!("  h={h}"));
            }
            if hr >= 0 {
                line.push_str(&format!("  children={n_child}"));
            }
            emit(&line);
            if hr >= 0 && depth < 8 {
                for i in 0..n_child {
                    let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
                    let r = child_fn(vth.0, node.0, i, &mut out);
                    if r >= 0 && !out.is_null() {
                        queue.push((Obj(out), depth + 1));
                    }
                }
            }
        }
        emit(&format!("遍历结束，节点 {visited}"));
    }
}

/// 候选可激活类名：用来确认哪个 XAML 运行时、哪些类真的能激活。
const PROBE_CLASSES: &[&str] = &[
    "Microsoft.UI.Xaml.Window",
    "Microsoft.UI.Xaml.Application",
    "Microsoft.UI.Xaml.Media.VisualTreeHelper",
    "Microsoft.UI.Xaml.Hosting.DesktopWindowXamlSource",
    "Microsoft.UI.Xaml.Input.FocusManager",
    "Microsoft.UI.Xaml.Controls.Frame",
    "Microsoft.UI.Xaml.Diagnostics.VisualTreeDumper",
    "Windows.UI.Xaml.Window",
    "Windows.UI.Xaml.Media.VisualTreeHelper",
    "Windows.UI.Xaml.Hosting.DesktopWindowXamlSource",
    "Windows.UI.Xaml.Input.FocusManager",
];

/// 列出本进程（explorer）里所有名字含 "xaml" 的模块及其基址。
/// 同名模块可能有多份（CBS 包与 WindowsAppRuntime 各一份），必须按路径区分。
unsafe fn all_modules() -> Vec<(String, isize)> {
    use windows::Win32::Foundation::CloseHandle;
    use windows::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W,
        TH32CS_SNAPMODULE, TH32CS_SNAPMODULE32,
    };
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, std::process::id())
        else {
            return out;
        };
        let mut e = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        let nul = |v: &[u16]| v.iter().position(|&c| c == 0).unwrap_or(v.len());
        if Module32FirstW(snap, &mut e).is_ok() {
            loop {
                let path = String::from_utf16_lossy(&e.szExePath[..nul(&e.szExePath)]);
                    out.push((path, e.modBaseAddr as isize));
                if Module32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = CloseHandle(snap);
    }
    out
}

unsafe fn dgaf(base: isize, class: &str) -> i32 {
    unsafe {
        let p = GetProcAddress(
            windows::Win32::Foundation::HMODULE(base as *mut core::ffi::c_void),
            windows::core::PCSTR(b"DllGetActivationFactory\0".as_ptr()),
        );
        let Some(p) = p else { return -1000 };
        type Dgaf =
            unsafe extern "system" fn(*mut core::ffi::c_void, *mut *mut core::ffi::c_void) -> i32;
        let f: Dgaf = std::mem::transmute(p);
        let hs = windows::core::HSTRING::from(class);
        let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = f(std::mem::transmute_copy(&hs), &mut out);
        std::mem::forget(hs);
        if hr >= 0 && !out.is_null() {
            Obj(out).release();
        }
        hr
    }
}

/// 工厂能力探测：哪份 Microsoft.UI.Xaml.dll 能激活哪些类。
fn probe_factories() {
    static ONCE: AtomicBool = AtomicBool::new(false);
    if ONCE.swap(true, Ordering::SeqCst) {
        return;
    }
    let mods = unsafe { xaml_modules() };
    for (path, base) in &mods {
        emit(&format!("模块 {path} base={base:#x}"));
        for class in PROBE_CLASSES {
            let hr = unsafe { dgaf(*base, class) };
            if hr != -1000 {
                emit(&format!("    {class} → {hr:#x}"));
            }
        }
    }
}

fn try_walk(tag: &str) {
    probe_factories();
    // Ro 激活在 explorer 里对 WinAppRuntime XAML 不生效，先记下失败原因便于排查
    if let Some(ro) = Ro::load() {
        match ro.factory("Microsoft.UI.Xaml.Window", &IID_IWINDOW_STATICS) {
            Some(f) => {
                emit(&format!("[{tag}] Ro 激活 WinUI3 成功"));
                unsafe { f.release() };
            }
            None => emit(&format!("[{tag}] Ro 激活 WinUI3 失败（预期：走模块工厂）")),
        }
    }
    if walk_flavor(&WINUI3) {
        emit(&format!("[{tag}] WinUI3 路径成功"));
        return;
    }
    if walk_flavor(&SYXAML) {
        emit(&format!("[{tag}] SystemXaml 路径成功"));
        return;
    }
    if walk_from_focus() {
        emit(&format!("[{tag}] FocusManager 路径成功"));
        return;
    }
    emit(&format!("[{tag}] 三条路都没拿到 XAML 树"));
}

unsafe extern "system" fn probe_proc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    if msg == WM_BT_WALK {
        if !DID_WALK.swap(true, Ordering::SeqCst) {
            let mut buf = [0u16; 128];
            let n = unsafe { GetClassNameW(hwnd, &mut buf) };
            let cls = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
            emit(&format!(
                "=== 在窗口 {cls} 的线程 {} 上探测 ===",
                unsafe { GetCurrentThreadId() }
            ));
            probe_factories();
            try_walk(&cls);
        }
        return LRESULT(0);
    }
    let orig = ORIG_PROC.load(Ordering::Acquire);
    if orig == 0 {
        return LRESULT(0);
    }
    let f: unsafe extern "system" fn(HWND, u32, WPARAM, LPARAM) -> LRESULT =
        unsafe { std::mem::transmute(orig) };
    unsafe { f(hwnd, msg, wp, lp) }
}

fn probe() {
    unsafe {
        emit(&format!(
            "=== tbhook 已注入 explorer, pid={} ===",
            windows::Win32::System::Threading::GetCurrentProcessId()
        ));
        let cls = wide("Shell_TrayWnd");
        let Ok(tray) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
            emit("找不到 Shell_TrayWnd");
            return;
        };
        let mut kids: Vec<HWND> = Vec::new();
        unsafe extern "system" fn collect(h: HWND, l: LPARAM) -> BOOL {
            let v = unsafe { &mut *(l.0 as *mut Vec<HWND>) };
            v.push(h);
            BOOL(1)
        }
        let _ = EnumChildWindows(Some(tray), Some(collect), LPARAM(&mut kids as *mut _ as isize));

        // 依次在若干候选窗口的线程上试，找出真正能拿到 Window.Current 的那条线程
        let mut targets = vec![tray];
        targets.extend(kids);
        // 任务栏的 XAML 未必跑在这些窗口的线程上（FocusManager 返回 RPC_E_WRONG_THREAD），
        // 再把本进程所有顶层窗口所在的线程也补上，按线程去重
        let mut tops: Vec<HWND> = Vec::new();
        unsafe extern "system" fn enum_tops(h: HWND, l: LPARAM) -> BOOL {
            let v = unsafe { &mut *(l.0 as *mut Vec<HWND>) };
            let mut pid = 0u32;
            unsafe { GetWindowThreadProcessId(h, Some(&mut pid)) };
            if pid == unsafe { windows::Win32::System::Threading::GetCurrentProcessId() } {
                v.push(h);
            }
            BOOL(1)
        }
        let _ = windows::Win32::UI::WindowsAndMessaging::EnumWindows(
            Some(enum_tops),
            LPARAM(&mut tops as *mut _ as isize),
        );
        let mut seen_tids: Vec<u32> = Vec::new();
        for h in tops {
            let tid = GetWindowThreadProcessId(h, None);
            if seen_tids.contains(&tid) {
                continue;
            }
            seen_tids.push(tid);
            targets.push(h);
        }
        emit(&format!(
            "候选窗口 {} 个，涉及线程 {:?}",
            targets.len(),
            seen_tids
        ));
        let mut probed_tids: Vec<u32> = Vec::new();
        for h in targets {
            let mut buf = [0u16; 128];
            let n = GetClassNameW(h, &mut buf);
            let cls = String::from_utf16_lossy(&buf[..n.max(0) as usize]);
            let priority = cls == "Shell_TrayWnd"
                || cls.contains("InputSite")
                || cls.contains("CoreWindow")
                || cls.contains("DesktopWindowContentBridge");
            let tid = GetWindowThreadProcessId(h, None);
            if !priority && probed_tids.contains(&tid) {
                continue;
            }
            probed_tids.push(tid);
            DID_WALK.store(false, Ordering::SeqCst);
            let orig = SetWindowLongPtrW(h, GWLP_WNDPROC, probe_proc as *const () as usize as isize);
            if orig == 0 {
                continue;
            }
            ORIG_PROC.store(orig, Ordering::Release);
            let _ = SendMessageW(h, WM_BT_WALK, None, None);
            SetWindowLongPtrW(h, GWLP_WNDPROC, orig as isize);
        }
        emit("=== tbhook 探测结束 ===");
    }
}

unsafe extern "system" fn probe_thread(_p: *mut core::ffi::c_void) -> u32 {
    // 等 DllMain 返回后再干活
    std::thread::sleep(std::time::Duration::from_millis(30));
    if reg_dword(hook::REG_SUBKEY, "Probe").unwrap_or(0) == 1 {
        probe();
        return 0;
    }
    if hook::install_from_config() {
        hook::trigger_relayout();
        hook::run_worker();
    }
    0
}

static GATE: AtomicBool = AtomicBool::new(false);

#[no_mangle]
pub extern "system" fn DllMain(
    _hinst: *mut core::ffi::c_void,
    reason: u32,
    _reserved: *mut core::ffi::c_void,
) -> BOOL {
    const DLL_PROCESS_ATTACH: u32 = 1;
    if reason == DLL_PROCESS_ATTACH {
        unsafe {
            let _ = CreateThread(None, 0, Some(probe_thread), None, THREAD_CREATION_FLAGS(0), None);
            GATE.store(true, Ordering::Release);
        }
    }
    BOOL(1)
}
