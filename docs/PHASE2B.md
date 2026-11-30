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
但任务栏实际用的是 System XAML，而 System XAML 的 `CoreWindow` 有公开入口——
见 §2.5。

### 2.5 关键突破：能在任务栏的 XAML 线程上取到 CoreWindow

用"子类化 CoreWindow + SendMessage"把代码送到它自己的线程（`GetForCurrentThread`
只在该线程有效），探测后**恢复原窗口过程**，实测得到：

```
[UI线程] 线程 id=17252 窗口=0x3059e
[UI线程] CoreWindow::GetForCurrentThread 成功
[UI线程] CoreWindow.Bounds = (0, 1392) 1x1
[UI线程] CoreWindow 真实类型: Some("Windows.UI.Core.CoreWindow")
[UI线程] CoreWindow vtable=0x7ffcee6be928  Windows.UI.dll+0xce928
[UI线程] vtable[8] 返回对象 -> Windows.Foundation.Collections.IPropertySet   ← 即 CustomProperties
已恢复 CoreWindow 原窗口过程
```

`Bounds.y = 1392` 正是任务栏顶边，确认这条线程就是任务栏 UI 线程。

**两个结论**：

1. 任务栏的 XAML 是 **System XAML（`Windows.UI.Xaml.dll`）**，不是 WinUI3。
   证据：`Taskbar.View.dll` 的导入表里**没有任何 XAML 运行时**
   （只有 `DllGetActivationFactory` + CRT + d2d1），它只是给 explorer 提供类型；
   `Windows.UI.Core.CoreWindow` 的 `GWLP_USERDATA` 指向 `Windows.UI.Xaml.dll+0xc89050` 的对象，
   且该对象 +0x20…+0xf8 一排字段全是 `Windows.UI.Xaml.dll` 里的对象。
2. **`CoreWindow.Content` 这条路走不通**：按字母序推测槽 8 应是 `Content`，
   但实测槽 8 返回 `IPropertySet`（即 `CustomProperties`），说明 `ICoreWindow`
   的原生 vtable 里**没有** `Content` 槽位，windows-rs 的投影与原生是对齐的。
   `Content` 不在能按槽位猜的位置上。

### 2.6 两个把 explorer 打崩过的坑（已修）

| 坑 | 后果 | 修法 |
|---|---|---|
| `EnumPropsExW` 对**原子名**属性把 ATOM 当 `PCWSTR` 传回，直接 `to_string()` 解引用 | explorer 崩在 `ucrtbase.dll`（`0xc0000005`），两次 | 用 `HIWORD(name)==0` 判原子，走 `GlobalGetAtomNameW` 解析 |
| 对**非 WinRT 的裸 C++ 对象**调 `IInspectable::GetRuntimeClassName`（vtable 槽 4） | 槽 4 在那些对象上是别的内部函数，乱调 → explorer 崩 | 只在确认为 WinRT 对象（如 `CoreWindow`）时读类型名；深度扫描里一律不调 |

修完后连续 3 次注入验证：explorer PID 不变、无残留模块、探测都跑完。

### 2.7 剩下要做的事

拿到 XAML 元素指针的候选路线：

| 路线 | 做法 | 代价 |
|---|---|---|
| A. 锚点 + 指针回溯（已选定） | 从已定位的 `Windows.UI.dll` RVA `0x19bb0` 反汇编，找到 bridge 对象指针的存放位置，再顺着走到 island / root `UIElement` | System XAML **没有公有 PDB**，只能靠反汇编与偏移，Windows 累积更新会失效 |
| B. 早期注入 + 全量 hook | 在 explorer 启动早期注入，hook `Windows.UI.Xaml.dll` 里 island 的创建入口，把激活过的对象记下来 | 需要"监控 explorer 启动并抢先注入"，复杂度与崩溃面显著上升 |
| C. 手写 System XAML 绑定 | 从 `C:\Windows\System32\WinMetadata\Windows.UI.Xaml.winmd` 提取接口成员顺序 + 用 WinRT IID 算法算出 IID，自己实现 `UIElement`/`FrameworkElement` 的最小绑定 | 一次性工作量较大，但之后调 `Width/Height/Margin`、走 `VisualTreeHelper` 都是稳定调用，不依赖版本偏移——**最抗 Windows 更新** |

**推荐改为 C 优先**：既然已经能拿到 `CoreWindow`（真实 WinRT 对象）在正确线程上，
缺的只是 `Windows.UI.Xaml` 这一层的绑定。而 C 是纯 API 层级的工作，不需要猜偏移，
也不会因为 Windows 累积更新而失效——比 A 的"每版重新逆向"划算得多。
A 可以作为 C 走不通时的兜底。

拿到 root 元素之后改 `Width/Height/Margin` 就是普通 XAML 操作，
位移与缩放全部由 XAML 布局引擎完成，覆盖方案的"必须盖住原位"约束随之消失。

**进度判断**：前置条件（注入可行、可安全卸载、锚点已定位、公开 API 已排除、
能在任务栏 XAML 线程上拿到 CoreWindow、确认为 System XAML）全部验证完，
可以开始 C 路线了。

### 2.9 替代路线：完整 Dock（背景补丁 + 全量重绘），已实装

鉴于 IID 暂时堵住（见 §2.10），改做了一条**不需要注入**的完整 Dock，
并已设为默认（托盘菜单「完整 Dock（图标推开）」可随时关掉，
环境变量 `BT_DOCK_FULL=0` 可强制退回旧行为）。

核心思路变了：不再要求"放大图标必须盖住自己原位"，而是**先抹平图标与原生悬停高亮**，
再按新布局重绘。几何全部实测（26100，按钮 44×48 at y=1392..1440）：

| 元素 | 位置 | 处理 |
|---|---|---|
| 图标本体 | 24×24，居中（左右各留 10、上下各留 12） | 抹平 + 重绘 |
| 顶边框 | 行 0（更亮） | **保持原生**，涂成背景色会留暗缺口 |
| 内描边 | 行 4（偏亮） | 不能当背景参考 |
| 图标下方背景 | 行 36..39 | 作为插值的下参考 |
| 运行指示条 | 行 40..42 | **保持原生**，不能被覆盖 |
| 悬停高亮 | 相对按钮 x 4..39、y −1..33 | 抹平 |

按列取上/下两条参考带的均值再垂直线性插值，横向渐变（TTB 模糊）与纵向渐变（亚克力）都能跟上。

三个踩到的坑：

1. **补丁画到任务栏上边框之外** → 顶边出现一排暗缺口。改为从 `bar.top + 1` 开始。
2. **任务栏两端是圆角**，直角补丁会把圆角外的透明区涂成背景色 → 端部按钮直接跳过。
3. **逐像素 `fill_rect` 太慢**，动画开销从 3 % 涨到 16.6 %。改为快照时**预计算一次**
   "抹平后的切片"（与光标无关），每帧只做整行拷贝；再加上"没位移也没放大的按钮
   保持原生、不抹平不重绘"这一条，开销回落。

实测（13 个按钮）：

| 场景 | 旧（覆盖式） | 新（完整 Dock） |
|---|---|---|
| 空闲 CPU | 0.39 % | **0.00 %** |
| 静止悬停 CPU | 0.31 % | 1.95 % |
| 持续扫动动画 CPU | 3.13 % | 8.44 % |
| 私有内存 | 10.9 MB | 11.6 MB |
| 空闲与原生像素差异 | — | **平均 0.00、最大 1、超阈值像素 0 个** |

新增开销只发生在"真的在动"的时候；静止与空闲不重绘。

![完整 Dock 悬停](./assets/phase2b-full-dock-v2.png)

### 2.10 WinRT IID 这条路暂时堵住

想让 `Windows.UI.Xaml` 可用，必须拿到接口 IID（`windows` crate 不投影这个命名空间）。
尝试与结论：

| 尝试 | 结果 |
|---|---|
| 按公开算法（`pinterface({name})` 等 + SHA-1）反推 | 用 `ICoreWindow` 的真实 IID `79b9d5f2-879e-4b89-b798-79e47598030c` 对照，穷举 3 种编码 × 5 种签名格式 × 5 种长度前缀 × 3 种字节序，**全部未命中，最多 1/16 字节相符** |
| 从 .NET 的 `System.Runtime.WindowsRuntime.UI.Xaml.dll` 读 IID | 23 个类型都带"GUID"，但都是程序集自动生成的标识，不是 WinRT IID |
| 从 Windows SDK 头文件读 `DECLSPEC_UUID` | 本机未安装 Windows SDK |
| `EnumPropsExW` / 指针回溯拿裸对象 | 能拿到，但它们不是 WinRT 对象，无法安全调用（试过，见 §2.6） |

所以要继续走 XAML，得先解决"权威 IID 来源"这个前置问题，
可行选项是装 Windows SDK 读头文件，或解析 `Windows.UI.Xaml.winmd` 的 CustomAttribute 表。

### 2.11 风险与回退

- 注入 explorer 一旦让 XAML 线程抛异常，任务栏会重启（explorer 自动重启，桌面短暂闪烁）。
  本轮就踩到两次，都是"把非 WinRT 对象当 WinRT 用"造成的 —— 见 §2.6。
  所有探测都必须守住"只读 + 守卫 + 可卸载"，并且提供 `--unload` 兜底。
- 依赖任务栏内部布局的改动，Windows 累积更新可能失效 →
  hook 侧必须做版本/形状检测，未知情况一律不启用，退回当前的叠加层方案。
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
