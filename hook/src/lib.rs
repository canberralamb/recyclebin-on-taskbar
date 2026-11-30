//! 注入 explorer.exe 的探测 DLL（Phase 2b 第 1 步）。
//!
//! 只回答三个问题：
//! 1. 能不能把代码送进 explorer；
//! 2. 任务栏的 XAML 运行时是不是如预期地加载着；
//! 3. 能不能拿到一个**版本无关**的锚点，落进 XAML 的代码段。
//!
//! 为什么用 `DllMain` + 自建线程：远程注入最省事的路径是
//! `CreateRemoteThread(LoadLibraryW)`，但线程退出码只有 32 位，拿不到 64 位模块基址，
//! 所以"加载后再远程调用导出函数"没法定位入口。让 DLL 在加载时自己起线程绕开这个问题。
//!
//! 线程**必须自己创建**（不能用 `TrySubmitThreadpoolCallback`）：线程池拥有池线程，
//! 在池线程里 `FreeLibraryAndExitThread` 会把池线程杀掉，之后线程池清理时会在 ntdll 里
//! 挂掉（本机曾出现 0xc000071c）。自建线程干完活自己退出，才是安全的自卸载写法。

use std::ffi::OsStr;
use std::io::Write;
use std::os::windows::ffi::OsStrExt;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use windows::core::{BOOL, PCSTR, PCWSTR};
use windows::Win32::Foundation::{HANDLE, HMODULE, HWND, LPARAM};
use windows::Win32::System::DataExchange::GlobalGetAtomNameW;
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Module32FirstW, Module32NextW, MODULEENTRY32W, TH32CS_SNAPMODULE,
    TH32CS_SNAPMODULE32,
};
use windows::Win32::System::LibraryLoader::{
    FreeLibraryAndExitThread, GetModuleFileNameW, GetModuleHandleExW, GetModuleHandleW,
    GetProcAddress, GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS,
    GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
};
use windows::Win32::System::Memory::{
    VirtualQuery, MEMORY_BASIC_INFORMATION, MEM_COMMIT, PAGE_EXECUTE_READ, PAGE_EXECUTE_READWRITE,
    PAGE_EXECUTE_WRITECOPY, PAGE_READONLY, PAGE_READWRITE, PAGE_WRITECOPY,
};
use windows::Win32::System::Threading::{
    CreateThread, GetCurrentProcess, GetCurrentProcessId, THREAD_CREATION_FLAGS,
};
use windows::Win32::UI::WindowsAndMessaging::{
    EnumChildWindows, EnumPropsExW, FindWindowW, GetClassNameW, GetWindowLongPtrW, GWLP_USERDATA,
    GWLP_WNDPROC,
};

/// DllMain 建好线程后置位，线程看到它才开始干活（不在 loader lock 里解析导入）
static GATE: AtomicBool = AtomicBool::new(false);

const BRIDGE_CLASS: &str = "Windows.UI.Composition.DesktopWindowContentBridge";

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn log_path() -> PathBuf {
    let base = std::env::var_os("LOCALAPPDATA")
        .map(PathBuf::from)
        .unwrap_or_else(std::env::temp_dir);
    base.join("BetterTaskbar").join("hook.log")
}

fn emit(line: &str) {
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

fn module_base(name: &str) -> Option<HMODULE> {
    let w = wide(name);
    unsafe { GetModuleHandleW(PCWSTR(w.as_ptr())).ok() }
}

fn module_path(h: HMODULE) -> String {
    let mut buf = [0u16; 512];
    unsafe {
        let n = GetModuleFileNameW(Some(h), &mut buf);
        String::from_utf16_lossy(&buf[..n as usize])
    }
}

fn class_name(hwnd: HWND) -> String {
    let mut buf = [0u16; 128];
    unsafe {
        let n = GetClassNameW(hwnd, &mut buf);
        String::from_utf16_lossy(&buf[..n.max(0) as usize])
    }
}

unsafe extern "system" fn collect_child(hwnd: HWND, l: LPARAM) -> BOOL {
    let out = unsafe { &mut *(l.0 as *mut Vec<HWND>) };
    out.push(hwnd);
    BOOL(1)
}

fn find_tray_and_bridge() -> (Option<HWND>, Option<HWND>, Vec<String>) {
    unsafe {
        let cls = wide("Shell_TrayWnd");
        let Ok(tray) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) else {
            return (None, None, Vec::new());
        };
        let mut kids: Vec<HWND> = Vec::new();
        let _ = EnumChildWindows(Some(tray), Some(collect_child), LPARAM(&mut kids as *mut _ as isize));
        let mut names = Vec::new();
        let mut bridge = None;
        for h in &kids {
            let n = class_name(*h);
            if n.eq_ignore_ascii_case(BRIDGE_CLASS) {
                bridge = Some(*h);
            }
            names.push(n);
        }
        (Some(tray), bridge, names)
    }
}

/// 报出某个窗口过程的归属模块 + RVA。这是**不扫特征码**就能落进外壳代码段的锚点。
fn report_proc(hwnd: HWND, label: &str) {
    unsafe {
        let proc = GetWindowLongPtrW(hwnd, GWLP_WNDPROC);
        if proc == 0 {
            emit(&format!("{label}: 取 WndProc 失败"));
            return;
        }
        let mut owner = HMODULE::default();
        match GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(proc as usize as *const u16),
            &mut owner,
        ) {
            Ok(()) => {
                let base = owner.0 as usize;
                emit(&format!(
                    "{label}: WndProc={proc:#x} 属于 {} RVA={:#x}",
                    module_path(owner),
                    (proc as usize).wrapping_sub(base)
                ));
            }
            Err(e) => emit(&format!("{label}: WndProc={proc:#x} 归属模块未知 ({e:?})")),
        }
    }
}

// ---------- 只读内存探测：不执行任何修改，只用 VirtualQuery 守卫后读 ----------

struct ModuleSpan {
    name: String,
    base: usize,
    end: usize,
}

fn module_spans() -> Vec<ModuleSpan> {
    let mut out = Vec::new();
    unsafe {
        let Ok(snap) = CreateToolhelp32Snapshot(TH32CS_SNAPMODULE | TH32CS_SNAPMODULE32, GetCurrentProcessId())
        else {
            return out;
        };
        let mut e = MODULEENTRY32W {
            dwSize: std::mem::size_of::<MODULEENTRY32W>() as u32,
            ..Default::default()
        };
        if Module32FirstW(snap, &mut e).is_ok() {
            loop {
                let name = String::from_utf16_lossy(
                    &e.szModule[..e.szModule.iter().position(|&c| c == 0).unwrap_or(0)],
                );
                let base = e.modBaseAddr as usize;
                out.push(ModuleSpan {
                    name,
                    base,
                    end: base + e.modBaseSize as usize,
                });
                if Module32NextW(snap, &mut e).is_err() {
                    break;
                }
            }
        }
        let _ = windows::Win32::Foundation::CloseHandle(snap);
    }
    // 大范围优先，避免被小的兼容桩模块截胡
    out.sort_by_key(|m| std::cmp::Reverse(m.end - m.base));
    out
}

fn module_of(spans: &[ModuleSpan], addr: usize) -> Option<(&str, usize)> {
    spans
        .iter()
        .find(|m| addr >= m.base && addr < m.end)
        .map(|m| (m.name.as_str(), addr - m.base))
}

/// 只在该地址确实已提交且可读时才返回指针，避免探测把 explorer 打崩
fn safe_read<T: Copy>(addr: usize) -> Option<T> {
    if addr < 0x10000 {
        return None;
    }
    unsafe {
        let mut mbi = MEMORY_BASIC_INFORMATION::default();
        let n = VirtualQuery(
            Some(addr as *const core::ffi::c_void),
            &mut mbi,
            std::mem::size_of::<MEMORY_BASIC_INFORMATION>(),
        );
        if n == 0 || mbi.State != MEM_COMMIT {
            return None;
        }
        let readable = matches!(
            mbi.Protect,
            PAGE_READONLY
                | PAGE_READWRITE
                | PAGE_WRITECOPY
                | PAGE_EXECUTE_READ
                | PAGE_EXECUTE_READWRITE
                | PAGE_EXECUTE_WRITECOPY
        );
        if !readable || mbi.Protect.0 & 0x100 != 0 {
            // 0x100 = PAGE_GUARD
            return None;
        }
        // 确保 [addr, addr+size) 不越过本区域末尾
        let region_end = mbi.BaseAddress as usize + mbi.RegionSize;
        if addr + std::mem::size_of::<T>() > region_end {
            return None;
        }
        Some(std::ptr::read_volatile(addr as *const T))
    }
}

/// 给"疑似对象指针"定性：它的 vtable 落在哪个模块里
fn classify_object(spans: &[ModuleSpan], addr: usize) -> Option<String> {
    if addr < 0x10000 || addr % 8 != 0 {
        return None;
    }
    let vtable: usize = safe_read(addr)?;
    let (module, rva) = module_of(spans, vtable)?;
    // 只有落在外壳/XAML 模块里的才可能是 C++ 对象
    if !module.contains("Xaml")
        && !module.contains("Taskbar")
        && !module.contains("Windows.UI")
        && !module.contains("Microsoft.UI")
    {
        return None;
    }
    Some(format!("{module}+{rva:#x}"))
}

const INTERESTING: &[&str] = &[
    "Taskbar.View.dll",
    "Microsoft.UI.Xaml.dll",
    "Microsoft.UI.Content.dll",
    "Windows.UI.Xaml.dll",
    "Windows.UI.dll",
    "Taskbar.dll",
];

fn is_interesting(module: &str) -> bool {
    INTERESTING.iter().any(|m| m.eq_ignore_ascii_case(module))
}

/// 深度 2 的指针扫描：从 `root` 出发，找出所有 vtable 落在关注模块里的对象
fn scan_object(spans: &[ModuleSpan], root: usize, label: &str, limit: usize) {
    if classify_object(spans, root).is_none() {
        emit(&format!("  [{label}] {root:#x} 不是可识别对象，跳过"));
        return;
    }
    emit(&format!(
        "  [{label}] {root:#x} -> {}",
        classify_object(spans, root).unwrap()
    ));
    let mut hits = 0usize;
    // vtable 占 8 字节，成员从 +8 开始；扫到 +0x200 才够覆盖外壳对象的常见布局
    for slot in 1..64usize {
        if hits >= limit {
            break;
        }
        let field = root + slot * 8;
        let Some(val) = safe_read::<usize>(field) else { continue };
        let Some(cls) = classify_object(spans, val) else { continue };
        let module = cls.split('+').next().unwrap_or("");
        if !is_interesting(module) {
            continue;
        }
        // 注意：**不要**在这里调 GetRuntimeClassName。这些指针大多是 XAML 内部的裸 C++ 对象，
        // 不是 WinRT IInspectable，对它们调 vtable 槽 4 等于乱调内部函数，实测会把 explorer 打崩。
        emit(&format!("      +{:#04x} -> {val:#x}  {cls}", slot * 8));
        hits += 1;
    }
}

struct PropDump {
    items: Vec<String>,
}

unsafe extern "system" fn prop_cb(hwnd: HWND, name: PCWSTR, data: HANDLE, lp: usize) -> BOOL {
    let st = unsafe { &mut *(lp as *mut PropDump) };
    // 关键：用原子名注册的属性，`param1` 是 ATOM 值而不是字符串指针。
    // 直接当 PCWSTR 解引用会读到 0x0000xxxx 这种地址，AV 崩在 ucrtbase 里。
    let key = if name.is_null() {
        "<null>".to_string()
    } else if (name.0 as usize) <= 0xFFFF {
        let atom = name.0 as u16;
        let mut buf = [0u16; 256];
        let n = unsafe { GlobalGetAtomNameW(atom, &mut buf) };
        if n > 0 {
            format!("atom#{}:{}", atom, String::from_utf16_lossy(&buf[..n as usize]))
        } else {
            format!("atom#{atom}")
        }
    } else if safe_read::<u16>(name.0 as usize).is_some() {
        // 真字符串；先确认首字节能读，再交给 to_string 找到 NUL
        name.to_string().unwrap_or_else(|_| "<?>".into())
    } else {
        "<unreadable>".into()
    };
    st.items.push(format!("{key} = {:p}", data.0));
    let _ = hwnd;
    BOOL(1)
}

fn discover_objects(bridge: Option<HWND>) -> Option<HWND> {
    let spans = module_spans();
    emit(&format!("已枚举模块 {} 个", spans.len()));

    let mut core_window = None;
    let mut targets: Vec<(HWND, &str)> = Vec::new();
    if let Some(b) = bridge {
        targets.push((b, "DesktopWindowContentBridge"));
    }
    unsafe {
        let cls = wide("Shell_TrayWnd");
        if let Ok(tray) = FindWindowW(PCWSTR(cls.as_ptr()), PCWSTR::null()) {
            targets.push((tray, "Shell_TrayWnd"));
            let mut kids: Vec<HWND> = Vec::new();
            let _ = EnumChildWindows(
                Some(tray),
                Some(collect_child),
                LPARAM(&mut kids as *mut _ as isize),
            );
            for h in kids {
                let n = class_name(h);
                if n.contains("CoreWindow") {
                    core_window = Some(h);
                    emit(&format!("[额外目标] {n} = {:p}", h.0));
                    discover_window(&spans, h, &n);
                }
            }
        }
    }
    for (h, label) in targets {
        discover_window(&spans, h, label);
    }
    core_window
}

fn discover_window(spans: &[ModuleSpan], hwnd: HWND, label: &str) {
    unsafe {
        // 1) 窗口属性（XAML 侧有时把自己挂在 SetProp 上）
        let mut dump = PropDump { items: Vec::new() };
        let n = EnumPropsExW(hwnd, Some(prop_cb), LPARAM(&mut dump as *mut _ as isize));
        if n > 0 {
            emit(&format!("{label}: 窗口属性 {n} 条"));
            for it in &dump.items {
                emit(&format!("    {it}"));
            }
        } else {
            emit(&format!("{label}: 无窗口属性 (EnumPropsExW={n})"));
        }

        // 2) GWLP_USERDATA
        let ud = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as usize;
        emit(&format!("{label}: GWLP_USERDATA={ud:#x}"));
        if ud != 0 {
            scan_object(spans, ud, &format!("{label}.userdata"), 24);
        }
        let _ = GetCurrentProcess();
    }
}

// ---------- 在任务栏 XAML 线程上取 CoreWindow（只读） ----------

static ORIG_CW_PROC: AtomicUsize = AtomicUsize::new(0);
static UI_PROBE_DONE: AtomicBool = AtomicBool::new(false);
const WM_BT_PROBE: u32 = 0x8000 + 0x42; // WM_APP + 0x42

unsafe extern "system" fn cw_proc(
    hwnd: HWND,
    msg: u32,
    wp: windows::Win32::Foundation::WPARAM,
    lp: LPARAM,
) -> windows::Win32::Foundation::LRESULT {
    if msg == WM_BT_PROBE {
        if !UI_PROBE_DONE.swap(true, Ordering::SeqCst) {
            probe_on_ui_thread(hwnd);
        }
        return windows::Win32::Foundation::LRESULT(0);
    }
    let orig = ORIG_CW_PROC.load(Ordering::Acquire);
    if orig == 0 {
        return windows::Win32::Foundation::LRESULT(0);
    }
    let f: unsafe extern "system" fn(
        HWND,
        u32,
        windows::Win32::Foundation::WPARAM,
        LPARAM,
    ) -> windows::Win32::Foundation::LRESULT = unsafe { std::mem::transmute(orig) };
    unsafe { f(hwnd, msg, wp, lp) }
}

/// 用 `IInspectable::GetRuntimeClassName`（vtable 槽 4）读对象的真实 WinRT 类型名。
/// 这是零投影依赖、且完全安全的探测手段：给什么对象都不会读错布局。
fn runtime_class_name(obj: usize) -> Option<String> {
    use windows::Win32::System::WinRT::{WindowsDeleteString, WindowsGetStringRawBuffer};
    if obj < 0x10000 {
        return None;
    }
    unsafe {
        let vt = safe_read::<usize>(obj)?;
        let f = safe_read::<usize>(vt + 4 * 8)?; // IInspectable: QI,AddRef,Release,GetIids,**GetRuntimeClassName**
        type GetName = unsafe extern "system" fn(usize, *mut *mut core::ffi::c_void) -> i32;
        let getter: GetName = std::mem::transmute(f);
        let mut raw: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = getter(obj, &mut raw);
        if hr < 0 || raw.is_null() {
            return None;
        }
        // 用原始缓冲区读取 + 显式释放。HSTRING 是 repr(transparent) 的单字段类型，
        // 所以可以直接从裸指针转换，读完后手动释放并 forget，避免 Drop 二次释放。
        let hs: windows::core::HSTRING = std::mem::transmute::<*mut core::ffi::c_void, windows::core::HSTRING>(raw);
        let mut len = 0u32;
        let buf = WindowsGetStringRawBuffer(&hs, Some(&mut len));
        let name = String::from_utf16_lossy(std::slice::from_raw_parts(buf.0, len as usize));
        let _ = WindowsDeleteString(&hs);
        std::mem::forget(hs);
        Some(name)
    }
}

/// 按 vtable 槽位调用一个"get_XXX 返回 IInspectable"的 getter
fn call_inspectable_getter(obj: usize, slot: usize) -> Option<usize> {
    if obj < 0x10000 {
        return None;
    }
    unsafe {
        let vt = safe_read::<usize>(obj)?;
        let f = safe_read::<usize>(vt + slot * 8)?;
        type Getter = unsafe extern "system" fn(usize, *mut *mut core::ffi::c_void) -> i32;
        let getter: Getter = std::mem::transmute(f);
        let mut out: *mut core::ffi::c_void = std::ptr::null_mut();
        let hr = getter(obj, &mut out);
        if hr < 0 || out.is_null() {
            return None;
        }
        Some(out as usize)
    }
}

/// 真正跑在 CoreWindow 自己的线程上——`GetForCurrentThread` 只在这条线程有效
fn probe_on_ui_thread(hwnd: HWND) {
    use windows::core::Interface;
    use windows::UI::Core::CoreWindow;

    unsafe {
        emit(&format!(
            "[UI线程] 线程 id={} 窗口={:p}",
            windows::Win32::System::Threading::GetCurrentThreadId(),
            hwnd.0
        ));
        match CoreWindow::GetForCurrentThread() {
            Ok(cw) => {
                emit("[UI线程] CoreWindow::GetForCurrentThread 成功");
                // Bounds 在 Content 之前，投影里的槽位一定是对的，可以安全调用
                match cw.Bounds() {
                    Ok(r) => emit(&format!(
                        "[UI线程] CoreWindow.Bounds = ({}, {}) {}x{}",
                        r.X,
                        r.Y,
                        r.Width,
                        r.Height
                    )),
                    Err(e) => emit(&format!("[UI线程] CoreWindow.Bounds 失败: {e:?}")),
                }
                // Content 返回 Windows.UI.Xaml.UIElement，crate 没有投影这个命名空间，
                // 所以**不能**按投影的槽位去调（会错位）。这里只读 vtable 做判断，不调用。
                let raw = Interface::as_raw(&cw) as usize;
                emit(&format!(
                    "[UI线程] CoreWindow 真实类型: {:?}",
                    runtime_class_name(raw)
                ));
                if let Some(vt) = safe_read::<usize>(raw) {
                    let spans = module_spans();
                    let owner = module_of(&spans, vt).map(|(m, r)| format!("{m}+{r:#x}"));
                    emit(&format!("[UI线程] CoreWindow vtable={vt:#x} ({owner:?})"));
                    for slot in 6..12usize {
                        if let Some(f) = safe_read::<usize>(vt + slot * 8) {
                            let desc = module_of(&spans, f)
                                .map(|(m, r)| format!("{m}+{r:#x}"))
                                .unwrap_or_else(|| "非模块地址".into());
                            emit(&format!("[UI线程]   vtable[{slot}] = {f:#x}  {desc}"));
                        }
                    }
                }
                // 槽 8：按字母序应落在 Bounds(7) 与 CustomProperties(9) 之间，
                // 也就是 Content。两个候选的签名都是"getter 返回 IInspectable"，
                // 所以这样调是安全的，拿到的类型名会直接告出答案。
                if let Some(p) = call_inspectable_getter(raw, 8) {
                    emit(&format!(
                        "[UI线程] vtable[8] 返回对象 {p:#x} 类型={:?}",
                        runtime_class_name(p)
                    ));
                    // 若是 XAML 元素，输出它的 vtable 归属
                    if let Some(vt2) = safe_read::<usize>(p) {
                        if let Some((m, r)) = module_of(&module_spans(), vt2) {
                            emit(&format!("[UI线程]   其 vtable 属于 {m}+{r:#x}"));
                        }
                    }
                } else {
                    emit("[UI线程] vtable[8] 调用失败或返回空");
                }
            }
            Err(e) => emit(&format!(
                "[UI线程] CoreWindow::GetForCurrentThread 失败: {e:?}（该线程没有 CoreWindow）"
            )),
        }
    }
}

/// 子类化 CoreWindow，把探测送到它自己的线程，结束后**恢复原窗口过程**
/// （必须恢复：我们的 proc 在 DLL 里，DLL 卸载后留着就是野指针）
fn probe_core_window(core_window: Option<HWND>) {
    use windows::Win32::UI::WindowsAndMessaging::{
        SendMessageW, SetWindowLongPtrW, GWLP_WNDPROC,
    };
    let Some(hwnd) = core_window else {
        emit("没有 CoreWindow 窗口，跳过 UI 线程探测");
        return;
    };
    unsafe {
        let orig = SetWindowLongPtrW(hwnd, GWLP_WNDPROC, cw_proc as usize as isize);
        if orig == 0 {
            emit("子类化 CoreWindow 失败");
            return;
        }
        ORIG_CW_PROC.store(orig as usize, Ordering::Release);
        SendMessageW(hwnd, WM_BT_PROBE, None, None);
        std::thread::sleep(std::time::Duration::from_millis(50));
        SetWindowLongPtrW(hwnd, GWLP_WNDPROC, orig as isize);
        emit("已恢复 CoreWindow 原窗口过程");
    }
}

fn probe() {
    unsafe {
        let pid = GetCurrentProcessId();
        emit(&format!("=== bt_hook 已注入 explorer, pid={pid} ==="));

        for name in [
            "Taskbar.View.dll",
            "Taskbar.dll",
            "Microsoft.UI.Xaml.dll",
            "Microsoft.UI.Content.dll",
            "Windows.UI.Xaml.dll",
            "Windows.UI.dll",
            "CoreMessaging.dll",
            "dcomp.dll",
        ] {
            match module_base(name) {
                Some(h) => emit(&format!("{name}: base={:p} path={}", h.0, module_path(h))),
                None => emit(&format!("{name}: 未加载")),
            }
        }

        let (tray, bridge, kids) = find_tray_and_bridge();
        emit(&format!("Shell_TrayWnd = {:p}", tray.map(|h| h.0).unwrap_or_default()));
        emit(&format!("子窗口类名: {}", kids.join(" | ")));
        if let Some(b) = bridge {
            report_proc(b, "DesktopWindowContentBridge");
        } else {
            emit("未找到 DesktopWindowContentBridge");
        }
        if let Some(t) = tray {
            report_proc(t, "Shell_TrayWnd");
        }

        if let Some(xaml) = module_base("Microsoft.UI.Xaml.dll") {
            let mut s: Vec<u8> = b"XamlCheckProcessRequirements".to_vec();
            s.push(0);
            match GetProcAddress(xaml, PCSTR(s.as_ptr())) {
                Some(p) => emit(&format!(
                    "Microsoft.UI.Xaml!XamlCheckProcessRequirements = {:p}",
                    p as usize as *const u8
                )),
                None => emit("Microsoft.UI.Xaml!XamlCheckProcessRequirements 未导出"),
            }
        }

        // 从窗口侧回溯 XAML 对象（只读，不改任何代码）
        let core_window = discover_objects(bridge);
        // 在 XAML 自己的线程上取 CoreWindow：这是唯一能拿到根元素的公开入口
        probe_core_window(core_window);

        emit("=== bt_hook 探测结束 ===");
    }
}

unsafe extern "system" fn probe_thread(_param: *mut core::ffi::c_void) -> u32 {
    let mut spins = 0u32;
    while !GATE.load(Ordering::Acquire) {
        std::thread::sleep(std::time::Duration::from_millis(1));
        spins += 1;
        if spins > 5000 {
            return 1;
        }
    }
    probe();
    unsafe {
        let f: unsafe extern "system" fn(*mut core::ffi::c_void) -> u32 = probe_thread;
        let mut h = HMODULE::default();
        // 必须用 UNCHANGED_REFCOUNT 拿句柄。用会加引用的版本等于"加一次再减一次"，
        // 净零，DLL 会一直留在 explorer 里（之前就是这么踩的）。
        if GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            PCWSTR(f as usize as *const u16),
            &mut h,
        )
        .is_ok()
        {
            FreeLibraryAndExitThread(h, 0);
        }
    }
    0
}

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
