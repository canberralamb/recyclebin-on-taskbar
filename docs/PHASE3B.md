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
| 自研 hook（不依赖 Windhawk） | 🟡 技术上可行且可在本机验证，但要为 26100 重新做特征码逆向 |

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
