# Phase 2b — 图标保真 + XAML 接管前置验证

Phase 2 交付后用户实测反馈三件事：放大的不是图标本身、邻近图标闪碎片、希望有横向位移。
其中前两件在 Phase 2 收尾时已修完，本阶段继续往前推两件更根本的事：

| 编号 | 目标 | 状态 |
|---|---|---|
| 2b-1 | 商店应用（MSIX）的图标与任务栏原生渲染一致 | ✅ 完成并验证 |
| 2b-2 | 摸清并打通"改任务栏 XAML"的链路 | 🟡 注入链路已打通，元素级改造待续 |

---

## 1. 2b-1 图标保真

### 1.1 根因：`IShellItemImageFactory` 给的是 plated 版本

对 MSIX 应用，`IShellItemImageFactory::GetImage` 返回的是 **plated** 图标——
把应用的 unplated logo 合成到应用底色方块上。而任务栏显示的是 **unplated** 变体。
于是放大后是"一块带底色的磁贴"，与原生观感完全不同（本机最典型的是 Codex：
原生是白色 swirl，我们拿到的是蓝底方块）。

### 1.2 修法：直接读包清单里的 unplated 资源

新增 `app/src/shell/icon_source.rs::from_package_assets`：

1. AUMID 形如 `<PackageFamilyName>!<AppId>` → 取包族名；
2. `GetPackagesByPackageFamily` → 完整包名，`GetPackagePathByFullName` → 安装目录
   （`C:\Program Files\WindowsApps` 目录本身禁止枚举，只能走 Appx API）；
3. 读 `AppxManifest.xml`，取 `Square44x44Logo="assets/Square44x44Logo.png"`；
4. 在同目录里挑 `Square44x44Logo.targetsize-N_altform-unplated.png`，
   优先 `altform-unplated` > `altform-lightunplated`，同档取尺寸最大的一张；
5. 用 WIC（`IWICImagingFactory` → `IWICFormatConverter` → `IWICBitmapScaler`）解码成
   32bppBGRA，等比缩进 `EXTRACT_PX` 方形画布。

只有在 Appx 资源这条路失败时才回退到 `IShellItemImageFactory`（拿到 plated 也好过没有）。

### 1.3 踩到的坑

**`GetPackagesByPackageFamily` 的 `packageFullNames` 不是指针数组。**
按 C 原型 `PWSTR**` 去 `*packageFullNames` 再解引用，读到的是缓冲区前 4 个字符
（`"Open"` 被当成地址 `0x6e00650070004f`），当场访问违例把进程打崩。
实测行为是：完整包名以 NUL 分隔**直接写进调用方提供的 `buffer`**，
而 `*packageFullNames` 回指 `buffer` 本身。改为顺序解析 `buffer` 后正常。
（也因此**不能**对返回值调 `LocalFree`——那块内存是调用方的 `Vec`。）

**图标本体只有 24 px，不是 32 px。**
`ICON_BODY_RATIO` 原来是 0.68（48×0.68 ≈ 33 px）。实测原生按钮 44×48，
图标亮像素框 24×24、左右各留 10 px、上留 12 px，正确比例是 0.50。
原来的值让所有放大图标比原生大 37 %，也是"线条变粗"观感的来源。

**不能裁掉图标的透明留白。**
早期用 `trim_alpha` 把图标裁到最小包围盒再缩放，对截图切片是对的，
但对**真实图标**会破坏原生留白比例（图标被撑大、线条变粗）。
真实图标（含 unplated PNG）自带正确的留白，直接等比缩放即可，`trim_alpha` 已删除。

### 1.4 顺带修正的两处

**绘制门槛改成相对值。**
原来的固定门槛 `1.10` 会让"只放大 10 %"的邻居也被重绘，表现为半透明重影/发虚。
现在门槛 = `1 + (max_scale - 1) × 0.5`：

- 光标正下方：`1 + (max-1) × 0.72` → 一定超过门槛；
- 相邻图标：`1 + (max-1) × 0.26` → 一定低于门槛。

所以永远只重绘光标附近的 1～2 个图标，既没有重影，开销也最小。

**横向位移有几何上限。**
只重绘放大的图标时，未放大的位置下面仍是原生像素，所以放大图标**必须盖住自己原来的位置**：
设原边长 `b`、放大后 `w`、增宽量 `g=(w-b)/2`，位移必须满足 `|shift| ≤ g`。
现在取 `shift = ±g`（朝远离光标的方向），恰好"外侧边缘不动、向内侧扩张"，
既覆盖原位又能看出被推开（140 % 放大下约 4.8 px）。
更大的位移必须同时重绘未放大的图标，而这要求图标与系统渲染像素级一致——
留给 2b-2 的 XAML 接管去做。

### 1.5 实测

| 项 | 值 |
|---|---|
| 真实图标 | 12/13（1 个无图标资源，回退截图切片） |
| 空闲 CPU | 0.39 % |
| 私有内存 / 工作集 | 11.0 MB / 38.3 MB |
| exe | 521 KB |
| 枚举耗时 | 25 ms（13 个按钮） |

![修复后的 Dock](./assets/phase2b-dock.png)

---

## 2. 2b-2 XAML 接管

### 2.1 勘察结论（本机 Windows 11 26100 / explorer 10.0.26100.1710）

`Shell_TrayWnd` 的子窗口里能看到 XAML 内容岛：

```
Windows.UI.Core.CoreWindow | Start | TrayDummySearchControl | TrayNotifyWnd
| ReBarWindow32 | MSTaskSwWClass | MSTaskListWClass
| Windows.UI.Composition.DesktopWindowContentBridge | Windows.UI.Input.InputSite.WindowClass
```

`Windows.UI.Composition.DesktopWindowContentBridge` 就是 XAML island 的宿主窗口。

explorer 里加载的 XAML 运行时：

| 模块 | 路径 |
|---|---|
| `Taskbar.View.dll` | `C:\Windows\SystemApps\MicrosoftWindows.Client.Core_cw5n1h2txyewy\` |
| `Microsoft.UI.Xaml.dll` | `C:\Windows\SystemApps\Microsoft.UI.Xaml.CBS_8wekyb3d8bbwe\`（WinUI 3） |
| `Windows.UI.Xaml.dll` / `Windows.UI.Xaml.Controls.dll` | `C:\Windows\System32\` |
| `CoreMessaging.dll` / `dcomp.dll` | `C:\Windows\System32\` |

`Taskbar.View.dll` 只导出 `DllCanUnloadNow` / `DllGetActivationFactory`，
是标准 WinRT 组件——**没有可以直接调用来拿任务栏元素的 C 导出**。
`Microsoft.UI.Xaml.dll` 里 `XamlCheckProcessRequirements` 未导出，
只有 `DllGetActivationFactory`。

### 2.2 已打通的链路：注入

新增两个东西（都留在仓库里，可复现）：

- `hook/` → `bt_hook.dll`：注入后把探测派到**线程池**（loader lock 之外），
  写日志，然后 `GetModuleHandleExW(FROM_ADDRESS)` + `FreeLibraryAndExitThread` 自我卸载，
  **不在 explorer 里留下模块**。
- `xamlprobe/` → 一次性注入器：`OpenProcess` → `VirtualAllocEx` + `WriteProcessMemory`
  写入 DLL 路径 → `CreateRemoteThread(LoadLibraryW)`。

用法：

```powershell
.\build.ps1 build -p bt-hook -p xamlprobe
C:\bt-target\debug\xamlprobe.exe C:\bt-target\debug\bt_hook.dll
# 结果写到 %LOCALAPPDATA%\BetterTaskbar\hook.log
```

本机实测结果（连续两次注入）：**注入成功、日志正常、DLL 自动卸载无残留、explorer PID 不变**。
也就是说"注入 explorer"这条前提在你机器上是成立的，不需要管理员权限、没被安全策略拦。

#### 自卸载的两个坑（都已修）

| 坑 | 现象 | 修法 |
|---|---|---|
| 在线程池回调里 `FreeLibraryAndExitThread` | 池线程被强杀，之后线程池清理时在 ntdll 里崩（本机出现过 explorer `0xc000071c`） | 改 `CreateThread` 自建线程，干完活让线程自己退出 |
| `GetModuleHandleExW` 没用 `UNCHANGED_REFCOUNT` | 加一次引用再 FreeLibrary 等于净零，DLL **常驻** explorer；第二次注入因为模块已在而不再跑 `DllMain` | 用 `FROM_ADDRESS \| UNCHANGED_REFCOUNT` 拿句柄，正好还掉 `LoadLibrary` 那一次引用 |

另外加了 `xamlprobe --unload`：按 ToolHelp 的 `modBaseAddr`（指针宽度，拿得到完整 64 位地址，
线程退出码只有 32 位做不到）远程 `FreeLibrary`，用于兜底清理。

### 2.3 版本无关的锚点（已定位）

进程内可以读到 XAML island 宿主窗口的窗口过程地址，这是**不需要扫特征码**就能
落进 XAML 代码段的锚点：

```
DesktopWindowContentBridge: WndProc=0x7ff977d59bb0
    → C:\Windows\System32\Windows.UI.dll  RVA=0x19bb0
Shell_TrayWnd:              WndProc 落在 comctl32（被子类化过，没用）
```

注意岛宿主是 `Windows.UI.Composition.DesktopWindowContentBridge`，
它的 WndProc 在 **`Windows.UI.dll`**（UI 合成层）而不是 `Microsoft.UI.Xaml.dll`。
这是下一步做 detour / 指针回溯的唯一起点。

### 2.4 公开 WinRT API 这条路已排除

| 检查 | 结果 |
|---|---|
| `Windows.UI.Xaml.Hosting.WindowsXamlManager` | 存在，但只投影出 `InitializeForCurrentThread`，**没有** `GetCurrentXamlRoots` |
| WinUI3 的 `Microsoft.UI.Xaml.winmd`（WindowsAppRuntime.CBS） | 有 `WindowsXamlManager` / `DesktopWindowXamlSource` / `XamlRoot` / `ContentIsland`，搜不到 `GetCurrentXamlRoots` |
| 跨进程取 XAML 对象 | 没有任何公开 API |

结论：WinUI3 **没有**"枚举本进程 XAML 根"的入口，必须靠 hook。

### 2.5 剩下要做的事

拿到 XAML 元素指针的候选路线：

| 路线 | 做法 | 代价 |
|---|---|---|
| A. 锚点 + 指针回溯（已选定） | 从已定位的 `Windows.UI.dll` RVA `0x19bb0` 反汇编，找到 bridge 对象指针的存放位置，再顺着走到 island / root `UIElement` | CBS 版 WinUI3 **没有公有 PDB**，只能靠反汇编与偏移，Windows 累积更新会失效 |
| B. 早期注入 + 全量 hook | 在 explorer 启动早期注入，hook `DllGetActivationFactory` / `RoGetActivationFactory`，把激活过的 XAML 对象都记下来 | 需要"监控 explorer 启动并抢先注入"，复杂度与崩溃面显著上升 |
| C. 只借 DWM 缩放 | `DwmRegisterThumbnail` 把真实按钮区域缩放贴到叠加层 | 缩略图只能按窗口注册，拿不到单按钮粒度，且仍受"必须盖住原位"约束 |

拿到 root 元素之后改 `Width/Height/Margin` 就是普通 XAML 操作，
位移与缩放全部由 XAML 布局引擎完成，覆盖方案的"必须盖住原位"约束随之消失。

**进度判断**：A 路线的前置条件（注入可行、锚点已定位、公开 API 已排除）都已验证完，
剩下的是 `Windows.UI.dll` / `Microsoft.UI.Xaml.dll` 的反汇编与偏移提取——
属于需要反复试错、且没有单次可验证终点的活儿，建议作为独立工作项单开，
不要和已稳定的叠加层方案混在一次改动里。

### 2.6 风险与回退

- 注入 explorer 一旦让 XAML 线程抛异常，任务栏会重启（explorer 自动重启，桌面短暂闪烁）。
  所有改动必须包在 `catch` 边界内，并且提供"一键卸载 + 重启 explorer"。
- 依赖 `Microsoft.UI.Xaml.dll` 的内部布局，Windows 累积更新可能失效 →
  hook 侧必须做版本检测，未知版本一律不启用，退回当前的叠加层方案。
- 与 TranslucentTB 共存需要重新验证：两者都会碰任务栏视觉树。

---

## 3. 复现 / 验证清单

```powershell
# 1. 正式工程
.\build.ps1 build --release -p better-taskbar
C:\bt-target\release\better-taskbar.exe --autostart

# 2. 图标是否取到 unplated（日志里应出现 targetsize-*_altform-unplated.png）
Get-Content "$env:LOCALAPPDATA\BetterTaskbar\better-taskbar.log" | Select-String unplated

# 3. 注入链路（会短暂往 explorer 里加载一次 DLL，随后自行卸载）
.\build.ps1 build -p bt-hook -p xamlprobe
C:\bt-target\debug\xamlprobe.exe C:\bt-target\debug\bt_hook.dll
Get-Content "$env:LOCALAPPDATA\BetterTaskbar\hook.log"
```
