# Phase 3b — 任务栏连续尺寸：可行性勘察

目标：让任务栏高度与图标尺寸可连续调节（0.8×–1.6×），而不是 `TaskbarSi` 三档
（后者在 Windows 11 已失效，见 [PLAN.md](./PLAN.md) R2）。

---

## 1. 结论先行

| 项 | 状态 |
|---|---|
| 社区 mod 到底怎么做 | ✅ 已查明（见 §2） |
| 注入 explorer | ✅ 早前已验证：无需管理员，可注入、可卸载、无残留 |
| 拿到 XAML 接口的 IID 与 vtable 槽位 | ✅ **本轮解决**（见 §3），不需要 Windows SDK |
| 在本机验证 mod 形态 | ❌ **阻塞**：本机无管理员权限，Windhawk 装不了（它要装服务） |
| 只用公开 WinRT API 走 XAML 树 | ❌ **已排除**（见 §7）：任务栏是 XAML 岛，没有 `Window`，公开 API 拿不到根元素 |
| 符号级 hook（自研，不依赖 Windhawk） | ✅ **可行性已验证**（见 §8）：能从公开符号服务器解析到目标函数 RVA |

所以现在的选择不是"能不能做"，而是"用哪种载体 + 谁来提供提权环境"。

---

## 2. 社区 mod 的做法（事实，非引用代码）

参考实现：*Taskbar height and icon size*（`ramensoftware/windhawk-mods`，
`mods/taskbar-icon-size.wh.cpp`，作者 m417z，GPL-3.0）。读它得到的**技术事实**：

1. 目标进程只有 `explorer.exe`。
2. 通过 **C++/WinRT 投影**（`winrt::Microsoft::UI::Xaml::FrameworkElement`）直接操作
   XAML 对象：任务栏帧元素、它的内容网格，都是普通 `FrameworkElement` 的 `Height`。
3. Hook 的具体函数（都是**字节特征扫描**定位，不依赖 PDB）：
   - `TaskbarFrame::put_Height(void* this, double)` / `get_MaxHeight`
   - `TaskbarFrame::MeasureOverride`
   - `IconUtils::GetIconSize(bool isSmall, int type, SIZE*)`
4. 还有一处 `GetTaskbarFrameOffset()`：扫描 `Taskbar.View.dll` 里的
   `mov rax, [rax+0x90]`、`UCOMISD [RBX+0xb0]`、`ldr d16,[x19,#0x368]` 这类指令，
   取出"任务栏帧对象在宿主对象里的**成员偏移**"——**每构建版本都不同**。
5. 因此它天然依赖"每版重新对特征码"，失效即 no-op。

**对我们最重要的两点**：
- 任务栏的 XAML 运行时是 **`Microsoft.UI.Xaml`（WinUI3）**，不是 System XAML
  （ExplorerPatcher 那类才是 `Windows.UI.Xaml`）。这修正了 PHASE2B 时期的一个猜测。
- Hook 本身会**把 `this` 送上门**——这是拿到 `FrameworkElement` 指针的主流做法，
  不必去"找根元素"。

---

## 3. 本轮突破：不用 SDK 也能拿到 XAML 的 IID 与槽位

之前卡在"`windows` crate 不投影 `Windows.UI.Xaml`，IID 也无法可靠推导"。
本轮打通的路径（全部不需要管理员、不需要 Windows SDK）：

```powershell
# 1) 取 cppwinrt 工具（NuGet 包，就是一堆文件）
Invoke-WebRequest 'https://www.nuget.org/api/v2/package/Microsoft.Windows.CppWinRT' -OutFile cppwinrt.nupkg
# 2) 解压后得到 bin/cppwinrt.exe
# 3) 喂 winmd 生成投影头（必须同时喂系统 WinMetadata，否则缺 Windows.Foundation.*）
cppwinrt.exe -input 'C:\Windows\SystemApps\Microsoft.WindowsAppRuntime.CBS_8wekyb3d8bbwe' `
             -input 'C:\Windows\System32\WinMetadata' `
             -output C:\bt-target\cppwinrt\gen2
```

产出 `C:\bt-target\cppwinrt\gen2\winrt\Microsoft.UI.Xaml.h`，其中就是**权威的
IID 与 ABI 方法顺序**（cppwinrt 在生成时算好并写进头文件）。

拿到的具体数值：

| 项 | 值 |
|---|---|
| `Microsoft.UI.Xaml.IFrameworkElement` IID | `FE08F13D-DC6A-5495-AD44-C2D8D21863B0` |
| `get_Height` | 接口内方法序号 11 → **vtable 槽位 17** |
| `put_Height` | 接口内方法序号 12 → **vtable 槽位 18** |
| `get_MaxHeight` / `put_MaxHeight` | 序号 19 / 20 → 槽位 25 / 26 |

（`IFrameworkElement` 共 74 个方法；槽位 = 方法序号 + 6，前 6 个是 `IInspectable`。）

也就是说：只要拿到任意一个 XAML 元素的指针，就能这样改高度，**不需要 C++/WinRT**：

```rust
// 伪代码：rust 里按 ABI 直接调
let fe = qi(element, IFrameworkElement_IID)?;      // QueryInterface
let put_height: extern "system" fn(*mut c_void, f64) -> HRESULT =
    transmute(vtable[fe][18]);
put_height(fe, 62.0);
```

同一份 winmd 也生成了 System XAML（`Windows.UI.Xaml`）的 IID，
所以两条运行时都可用。

---

## 4. 本机阻塞点：Windhawk 装不了

- 本机账户 `CANLAMB-ROG-STR\ASUS` **不是管理员**（`IsInRole(Administrator) = false`）。
- Windhawk 需要安装系统服务，必须提权；它没有免安装/便携模式。
- 因此 **mod 形态在本机无法加载、无法验证**。写出来的 `.wh.cpp` 只能靠盲写，
  对"必须能跑通"的交付没有意义。

可行的替代（都能在本机验证）：

| 方案 | 载体 | 需要提权 | 本机可验证 | 说明 |
|---|---|---|---|---|
| A | Windhawk mod（`.wh.cpp`） | 是 | ❌ | 生态成熟、用户可直接装；我们只能提供源码 |
| B | 自研 DLL，由主程序注入 | **否** | ✅ | 复用已验证的注入链路；要为 26100 自己找特征码 |
| C | 引导用户装 Windhawk + 现成 mod | — | ✅（只需读配置做联动） | 工期最短；主程序只负责读 mod 配置并显示状态 |

方案 B 的额外成本：需要为 26100 逆向出 `TaskbarFrame::put_Height`、`MeasureOverride`、
`IconUtils::GetIconSize` 三处的特征码，以及那个成员偏移。属于"能验证但没有捷径"的活。

---

## 5. 与主程序的耦合（已在 PLAN §6.11 约定）

mod 与主程序**不做 IPC**：mod 写 `HKCU\Software\BetterTaskbar\Mod`（高度/图标倍数），
主程序只读它用于显示状态。主程序的任务栏监视每 250 ms 校正几何，
任务栏变高后叠加层会自动跟随——这条是**必须实测**的集成契约（R5）。

> 本轮尝试用 `SetWindowPos` 强改 `Shell_TrayWnd` 高度来模拟，被 explorer 的
> `WM_WINDOWPOSCHANGING` 强制还原（返回 TRUE 但尺寸不变），所以这条契约只能在
> 真正有 mod（或方案 B 的 hook）时验证。

---

## 6. 复现清单

```powershell
# 生成 XAML 投影头（拿 IID / 槽位）
$dir='C:\bt-target\cppwinrt'; New-Item -ItemType Directory -Force $dir | Out-Null
Invoke-WebRequest 'https://www.nuget.org/api/v2/package/Microsoft.Windows.CppWinRT' -OutFile "$dir\cppwinrt.nupkg"
Expand-Archive "$dir\cppwinrt.nupkg" "$dir\pkg" -Force
& "$dir\pkg\bin\cppwinrt.exe" -input 'C:\Windows\SystemApps\Microsoft.WindowsAppRuntime.CBS_8wekyb3d8bbwe' `
    -input 'C:\Windows\System32\WinMetadata' -output "$dir\gen2"
Select-String "$dir\gen2\winrt\impl\Microsoft.UI.Xaml.0.h" 'guid_v<winrt::Microsoft::UI::Xaml::IFrameworkElement>'
```

---

## 7. 实测：公开 WinRT API 走不到任务栏的 XAML 树（结论：此路不通）

`tbhook`（本轮新增的 cdylib，见 §9）注入 explorer 后，在任务栏窗口线程上做了这些实测：

| 尝试 | 结果 |
|---|---|
| `GetModuleHandleW("Microsoft.UI.Xaml.dll")` + `DllGetActivationFactory` | ❌ 全部 `CLASS_E_CLASSNOTAVAILABLE`。explorer 里**同时加载着两份**同名 DLL，`GetModuleHandleW` 拿到的是 `Microsoft.UI.Xaml.CBS_*` 那一份 |
| 按**完整路径**匹配到 `Microsoft.WindowsAppRuntime.CBS_*\Microsoft.UI.Xaml.dll` | ✅ 这份才是真身：`Window` / `Application` / `VisualTreeHelper` / `DesktopWindowXamlSource` / `FocusManager` / `Frame` 全部可激活 |
| WinUI3 `Window.Current` | ⚠️ `S_OK` 但**返回 null**——任务栏是 XAML **岛**（`WinUICohabitation` 宿主），没有 `Window` 对象 |
| SystemXaml `Window.Current` → `Content` | ⚠️ `Current` 非 null，`Content` 为 null |
| `FocusManager.GetFocusedElement()`（无参） | 在 `Shell_TrayWnd` 的线程：`0x8001010E RPC_E_WRONG_THREAD`；在注册过 WASDK 的线程（`Worker Window`）：`S_OK` 但**没有焦点元素** |
| `FocusManager.FindFirstFocusableElement(null)` | 💥 直接崩 explorer（已从代码中移除，勿再试） |
| `Application` / `XamlRoot` 侧 | `XamlRoot` 只能**从元素取**，没有反查 Static；`ContentIsland.FindAllForCurrentThread` 所在的 `Microsoft.UI.Content.dll` 根本没加载 |

结论：任务栏的 XAML 根元素**没有公开入口**（WinUI3 也没有 `XamlIsland`/`FromIsland` 这类 API），
社区 mod 之所以能改，是因为它 **hook 了函数、从 `this` 拿到了对象**——顺序是"先 hook，再拿对象"，
而不是"先拿对象，再改属性"。所以自研也必须走 hook。

---

## 8. 改用符号级 hook：可行性已在本机验证

关键顾虑是"要不要为 26100 做特征码逆向"。**不需要**——有更好的路：

1. Microsoft 的公开符号服务器对系统组件开放。实测 `Taskbar.View.dll` 的 PDB 可直接下载：
   `https://msdl.microsoft.com/download/symbols/Taskbar.View.pdb/<GUID+Age>/Taskbar.View.pdb` → HTTP 200，44 MB。
2. 本机**没有** `symsrv.dll`（dbghelp 自己下不了符号），所以不用 dbghelp，
   改用纯 Rust 的 [`pdb`](https://crates.io/crates/pdb) crate 解析 PDB 的 public symbol 表。
3. 实测可行：从本机 26100 的 `Taskbar.View.pdb` 里解析出 150 226 个符号，目标函数都在：

| 符号（mangled） | RVA（本机 build） | 意义 |
|---|---|---|
| `?GetFrameSize@TaskbarConfiguration@…@SANW4TaskbarSize@…` | `0x74b90` | 静态，`double GetFrameSize(TaskbarSize)`——任务栏帧高度 |
| `?GetIconHeightInViewPixels@TaskbarConfiguration@…@SANW4TaskbarSize@…` | `0x75a34` | 图标高度（按尺寸枚举） |
| `?GetIconHeightInViewPixels@TaskbarConfiguration@…@SANN@Z` | `0x294618` | 图标高度（按 double 缩放） |
| `?MeasureOverride@?$produce@UTaskbarFrame@…` | `0x48e80` | `TaskbarFrame` 的虚 `MeasureOverride`（vtable 入口） |
| `__real@4048000000000000` | 见 PDB | 常量 `48.0`（原生任务栏高度） |

> 符号名是 **mangled** 的（`?GetFrameSize@…`），所以早前对 PDB 做 ASCII 全文搜
> `TaskbarFrame::put_Height` 搜不到是正常的，别被误导。

由此确定的实施路线（下一步）：

1. **主程序（宿主进程）负责符号解析**：按 `Taskbar.View.dll` 的版本号（PE 版本资源 + PDB 签名）
   查缓存 → 缺则下载 PDB → `pdb` crate 解析出目标符号 RVA → 写进配置。这样注入的 DLL 里
   不需要 HTTP / PDB 代码，保持轻量。
2. **注入的 DLL 只做 hook**：拿到"模块基址 + RVA"后在 explorer 里安装 hook，
   改 `GetFrameSize` / `GetIconHeightInViewPixels` 的返回值即可实现连续尺寸。
   因为要**改返回值**，需要带 trampoline 的 inline hook（`iced-x86` 重定位或自写），
   不能用硬件断点（硬件断点只能改入参）。
3. 生效策略：改完立刻调一次 `TaskbarConfiguration::UpdateFrameSize`（同 PDB 里可取到地址）
   让 shell 重新布局，而不是等下一次设置变化。

---

## 9. `tbhook` / `tbinject`（本轮新增，研究用）

- `tbhook`：`cdylib`，注入后**只读**探测（打印 XAML 模块/可激活类/线程归属），不改 explorer 状态。
- `tbinject`：一次注入 + `--unload` 卸载（ToolHelp `modBaseAddr` 定位模块，已实测卸载成功）。
- 这两个产物**不随产品发布**，仅用于 Phase 3b 验证；文档化在 §7 的结论就来自它们。


---

## 10. 实施记录：符号级 hook 已跑通（本机实测）

### 10.1 现在的形态

| 组件 | 职责 |
|---|---|
| `app/src/hook_ctl.rs` | 解析 RVA（内置偏移表 → 注册表缓存 → 预留联网下载）、写配置、注入/卸载 `tbhook.dll` |
| `tbhook/src/hook.rs` | 目标函数前 12 字节改成 `mov rax,detour; jmp rax`，detour 直接返回 `48 × dpi/96 × 倍率` |
| 配置 | `HKCU\Software\BetterTaskbar\Hook`：`RvaFrameSize` / `RvaIconHeightTs` / `RvaIconHeightD` / `ScalePermille` / `Uninstall` / `ReadyToUnload` |
| 触发重排 | `SendMessage(Shell_TrayWnd, WM_SETTINGCHANGE, SPI_SETLOGICALDPIOVERRIDE=0x10047, 0)` |

### 10.2 实测数据（2560×1440 / 100% DPI / 26100.1301 / Taskbar.View 2124.16705.20.0）

| 操作 | 任务栏高度 |
|---|---|
| 基线（无 hook） | 48 px |
| `--taskbar-scale=125` | 60 px |
| `--taskbar-scale=150` | 72 px |
| `--taskbar-scale=80` | 38 px |
| 回到 `--taskbar-scale=100` | 48 px（自动卸载 + 自动恢复） |

全程 explorer pid 不变，无崩溃、无残留。

### 10.3 三条被实测逼出来的安全规则（别走回头路）

1. **不要用 trampoline**。早前 version 用「搬走若干条指令 + 跳回」的实现，
   实测会有线程跑到 trampoline 末尾（`0x80000003`，`unknown` 模块，偏移正好是
   trampoline+0x19）→ 崩 explorer。改成"整段替换 + 自己返回最终值"后消失。
2. **卸载必须先还原补丁**。直接 `FreeLibrary` 会留下 `mov rax,<已 unmap 地址>`，
   shell 下次调用即 `0xc0000005`（`tbhook.dll_unloaded`）。现在的协议是
   `Uninstall=1` → DLL 还原补丁 + 发一次重排 → 置 `ReadyToUnload=1` → 宿主才 `FreeLibrary`。
3. **打补丁期间挂起其它线程**（ToolHelp 枚举 + `SuspendThread`），
   避免有线程正停在被覆盖的 12 字节里。

### 10.4 还没做（下一步）

- **未知 Windows build 的 RVA**：现在只有 2124.16705.20.0 的内置表；
  设计上还差"宿主侧下载 `Taskbar.View.pdb` + `pdb` crate 解析 → 写缓存"，
  这条做完才能覆盖任意 build（用户已选 hybrid：内置表优先，未知 build 才提示联网）。
- **多显示器不同 DPI**：现在取 `Shell_TrayWnd` 所在显示器的 DPI，副屏任务栏未验证。
- **与 TranslucentTB 共存**：hook 只改布局计算、不碰绘制，预期兼容，但 R5 契约仍需实测。
- `--taskbar-size=`（`TaskbarSi` 三档）在 Win11 上依旧无效，保留只是给 Win10 用。
