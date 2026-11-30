# better-taskbar 技术方案与实施路线

> 目标系统：Windows 11 24H2 (build 26100, 家庭中文版) · 目标定位：便携式托盘常驻小工具（非浏览器/编辑器插件）
>
> **Phase 0 已完成**：全部关键假设已在本机实测，结论与数据见 [SPIKE.md](./SPIKE.md)。本文档已按实测结果修订（见 SPIKE §8）。
> **Phase 1 已完成**：功能1 MVP 已实现并通过验收（含真实拖拽、explorer 重启恢复），见 [PHASE1.md](./PHASE1.md)。

---

## 1. 结论摘要

| 项 | 决策 |
|---|---|
| 形态 | 单进程、常驻托盘的 Win32 原生应用（`better-taskbar.exe`），无需管理员权限、无需安装 |
| 语言 / 构建 | **Rust + 微软官方 `windows` / `windows-sys` crate**，`cargo` 构建，`crt-static`，LTO + strip → 单个 ≈ 1–3 MB 的 exe |
| 第三方依赖 | 仅微软官方 binding crate（编译期生成，无运行时）；其余全部为系统 API（Win32 / Shell COM / WIC / UIAutomation） |
| 核心手法 | **进程外叠加层（overlay layered window）**，不注入 explorer.exe、不改任务栏代码 |
| 渲染 | CPU 渲染 32bpp DIB + `UpdateLayeredWindow`，**零显存占用**、仅动画期间有帧循环 |
| 功能1 | 通过"叠加层"实现回收站图标（点击 / 拖放删除 / 空满图标 / 原生右键菜单 / 悬停态） |
| 功能2 | 放大动画自绘实现；任务栏本体尺寸：v1 走 `TaskbarSi` 三档，**Phase 3b 由主程序自注入 DLL 做符号级 hook 实现连续任意尺寸（方案 B，已确认）** |
| 与 TranslucentTB | 天然兼容（TTB 只改任务栏自身 backdrop，我们只画自己的窗口，互不触碰） |

**一句话路线**：主程序用外挂窗口方案做出"零风险、零注入、Win 更新不易挂"的 v1；唯一做不到的需求（任务栏本体任意尺寸）在 Phase 3b 用**主程序自注入的 hook** 补齐，两半互不依赖、可各自单独使用。

---

## 2. 需求可行性判定（逐条对照）

### 2.1 功能1：回收站嵌入任务栏最左侧

| 交互 | 可行性 | 实现方式 |
|---|---|---|
| 显示在最左侧 | ✅ | 叠加窗口定位到 `Shell_TrayWnd` 左边缘空白区 |
| 点击打开 | ✅ | `ShellExecuteW(L"shell:RecycleBinFolder")` |
| 拖文件进去删除 | ✅ | `RegisterDragDrop` + `IDropTarget` → `IFileOperation::DeleteItems`（带 `FOF_ALLOWUNDO`，保留系统确认框与进度条） |
| 空 / 满图标区分 | ✅ | `SHQueryRecycleBin(nullptr, …)` 判断是否为空；图标从 CLSID `{645FF040-5081-101B-9F08-00AA002F954E}` 的 Shell 图标接口 / 注册表 `DefaultIcon` 取"空""满"两个图标（保留用户自定义图标） |
| 右键菜单 | ✅ | 取回收站的 `IContextMenu` 原生菜单（打开/清空/还原全部/属性），与原版一致 |
| 状态实时刷新 | ✅ | `SHChangeNotifyRegister` 监听回收站变化 |

> **重要说明**：Windows 11 已彻底移除 DeskBand/工具栏（band object）机制，任何"真正插进任务栏"的做法都必须改 explorer 的内存。本方案采用**像素级叠加**：图标物理上位于任务栏最左侧区域的顶层，视觉与交互等同于"嵌入"，但 explorer 完全不知情 → 更稳、更轻、与美化工具无冲突。

**居中约束**：读取 `HKCU\...\Explorer\Advanced\TaskbarAl`（1=居中，0=靠左）。
实测：24H2 **默认不存在该值**，缺失即视为"居中"——只有显式 `0` 才算靠左。为 0 时：
- 默认：托盘气泡提示 + 设置页一键修复（写回 1，并提示需重启 explorer 生效）；
- 可选：`RegNotifyChangeKeyValue` 常驻监听，检测到被改成靠左时自动纠正或仅提醒（配置 `AlignGuard = Prompt | AutoFix | Off`）；
- **不会**静默 kill explorer；重启 explorer 需用户确认后执行，并在文档明确告知会短暂闪屏。

### 2.2 功能2：独立于显示缩放调节任务栏 / 元素大小

| 子需求 | 纯外挂方案 | 注入方案（Phase 3b：自注入 hook） |
|---|---|---|
| 自绘元素（回收站图标、放大后的图标）大小可任意调 | ✅ 完全自由 | ✅ |
| 任务栏**本体高度**任意调 | ⚠️ 仅 `TaskbarSi` 三档（0 小/1 中/2 大），需重启 explorer | ✅ 连续值（0.8×–1.6×） |
| 任务栏**原生图标**大小任意调 | ⚠️ 同上，三档 | ✅ 连续值 |
| 与系统缩放解耦 | ⚠️ 仅三档内解耦 | ✅ |

> 这是唯一无法用"零注入"方式在主程序里满足的需求，已确定按下面两步走（D2 结论：零注入 + 可选的注入 hook）：
> - **Phase 3a（主程序内，必做）**：三档预设 + 自绘元素独立缩放。零风险、零维护成本。
> - **Phase 3b（自注入 hook，必做）**：注入 explorer 实现连续值缩放（0.8×–1.6×），详见 §6.11。TranslucentTB 不注入 explorer，二者仍可共存；hook 由主程序自带，用户无需另装 Windhawk。

### 2.3 放大动画（macOS Dock 风格）

采用"高斯凸起 + 向上生长"模型：

```
scale(i) = 1 + (maxScale - 1) * exp(-((x_i - cursorX)^2) / (2σ²))
```

- 图标以**底边为锚点向上放大**（生长部分全部落在任务栏上方空白区），不遮挡原图标 → **叠加层在原图标处 alpha=0，点击天然穿透到真实任务栏，无需点击转发**。
- 相邻图标按同一公式联动缩放/位移，形成 Dock 式"波浪"。
- 动画：临界阻尼弹簧，60 fps 积分，误差收敛即销毁计时器 → 静止时 CPU 回到 0。
- 图标素材：对任务栏图像区域做一次 `BitBlt`/`PrintWindow(PW_RENDERFULLCONTENT)`，按图标格切片 → WIC 高质量重采样放大（限制最大 1.6×，避免明显模糊）。
- 进阶（v1.5，可选）：从进程 exe 提取 256px 大图标做更清晰放大；或改为"完全覆盖式"放大（需把点击通过 UIA/`SendInput` 转发给原图标）。

### 2.4 其余需求

| 需求 | 方案 |
|---|---|
| 轻量（内存/显存） | 无 UI 框架、无 .NET、无 GDI+ 常驻位图；仅 2 个按需创建的小位图；零 GPU 资源（见 §5） |
| 开机自启 + 开关 | `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` 写 `--autostart`（静默启动）；托盘与设置页均有开关；可选延迟 N 秒启动 |
| 不与 TranslucentTB 冲突 | 见 §6.9 |
| 多显示器 / DPI | Per-Monitor V2 清单；同时支持 `Shell_TrayWnd` 与 `Shell_SecondaryTrayWnd`（v1 仅主任务栏，v1.5 全覆盖） |

---

## 3. 技术选型（已定：Rust）

### 3.1 候选对比

| 方案 | 空闲内存 | 显存 | 二进制体积 | Win32/COM 贴合度 | 结论 |
|---|---|---|---|---|---|
| **Rust + `windows` / `windows-sys`** | **6–12 MB** | **0** | 1–3 MB | 高（官方绑定，`#[implement]` 直接实现 COM 接口） | ✅ **选定** |
| C++20 + Win32 + WIL | 8–15 MB | 0 | < 1 MB | 最高 | 备选（体积更小，但内存安全全靠人工） |
| C# / .NET 8 NativeAOT | 25–45 MB | 0 | 8–20 MB | 高（P/Invoke 样板多） | 备选 |
| C# + WPF / WinUI3 | 60–120 MB | 50–150 MB | 10–30 MB | 中 | ❌ 违背"轻量" |
| Electron / Tauri | 40–150 MB | 高 | 大 | 低（拖放、UIA、分层窗口都要绕） | ❌ |
| 全量替换任务栏（StartAllBack 式） | 100 MB+ | 中 | — | 高 | ❌ 维护与冲突风险过高 |

**选 Rust 的理由：**
1. 占用与 C++ 同级（无运行时、无 GC 常驻堆），但把"分层窗口 + COM 引用计数 + 裸指针 DIB 操作"里最容易出事的部分（生命周期、释放顺序、线程安全）交给编译器。
2. `windows` crate 由微软维护，`#[implement(IDropTarget, IContextMenu)]` 可直接实现 COM 接口，不必手写 vtable；HRESULT 自动转 `Result`。
3. 单个 crate 产出单文件 exe，`cargo test` 可直接覆盖动画/布局数学（Dock 放大公式值得单测）。

**已知代价（列入 Phase 0 验证项）：**
- `windows` crate 首次编译较慢（1–3 分钟），必须用 feature 精确裁剪，只开需要的命名空间。
- COM 的 Windows 语义（STA、`CoInitializeEx`、`RegisterDragDrop` 的消息泵要求）仍需开发者掌握，Rust 只能保证内存正确，不保证逻辑正确。
- 二进制体积需要 `lto=fat` + `opt-level=z` + `strip` + `panic=abort` 才能压到 3 MB 内。

### 3.2 工程配置（既定）

```toml
[package]
name = "better-taskbar"
edition = "2021"
rust-version = "1.80"

[dependencies]
# 版本一律由 `cargo add windows windows-sys` 拉取最新稳定版，不手写版本号
windows = { version = "<cargo add 结果>", features = ["Win32_Foundation", "Win32_UI_WindowsAndMessaging", ...] }
windows-sys = { version = "<cargo add 结果>", features = ["Win32_Foundation", "Win32_System_Com", ...] }
bytemuck = "1"        # DIB 缓冲的零拷贝视图（可选，也可用 unsafe 切片）

[profile.release]
opt-level = "z"
lto = "fat"
codegen-units = 1
panic = "abort"
strip = true
```

- 工具链：`rustup` + **`x86_64-pc-windows-msvc`**（link.exe 与 Windows SDK 由 *VS Build Tools 2022* 提供）。
- 若不愿装 VS：可退 `x86_64-pc-windows-gnu`（自带链接器），但 MSVC 目标对 COM/ABI 更稳，推荐前者。
- 静态 CRT：`.cargo/config.toml` 加 `-C target-feature=+crt-static`，避免用户机器缺 VC++ 运行库。
- 资源嵌入：`embed-resource` 或 `winres` 在 `build.rs` 中嵌入 `.ico`、应用清单（Per-Monitor V2 DPI）、版本信息。

### 3.3 环境准备（已实测落地）

本机无管理员权限 → VS Build Tools 装不了 → 采用 **GNU 目标**：

| 项 | 值 |
|---|---|
| 工具链 | `stable-x86_64-pc-windows-gnu`（rustc 1.100.0） |
| mingw | WinLibs POSIX UCRT 16.2.0（`winget install BrechtSanders.WinLibs.POSIX.UCRT`，per-user） |
| 依赖 | `windows` 0.62.2 + `windows-core` 0.62.2（COM `#[implement]`、raw-dylib、UIA 全部正常） |

两个必须保留的工程处理（见 SPIKE §1）：
1. **PATH 必须含 mingw64\bin**：rustc 在 GNU 目标下调用 `dlltool` 生成导入库，而 `dlltool` 需要 `as`；rustup 自带目录只有前者。→ 由根目录 `build.ps1` 注入。
2. **target 目录必须是 ASCII 路径**：仓库路径含中文，mingw `ld` 无法处理 → `CARGO_TARGET_DIR=C:\bt-target`（写在 `.cargo/config.toml`）。

**不选其余方案的核心理由**：C# 全家（非 AOT）会给常驻进程带来几十到上百 MB 的运行时与 GC 常驻堆，直接突破 §5 的内存预算；Electron/Tauri/AutoHotkey 则无法以像素级控制分层窗口、OLE 拖放与 UIA 时序。动画本身需要每帧自己算、自己拼位图，任何"框架"在这一点上都是障碍而非助力。

---

## 4. 架构设计

### 4.1 进程与窗口模型

```
better-taskbar.exe
 └─ 主线程（STA，消息循环）
     ├─ 隐藏 message-only 窗口 MsgWnd  ← 托盘回调 / TaskbarCreated / WM_TIMER / 配置变更
     ├─ 分层窗口 OverlayBin   （回收站：尺寸 = 图标本体，如 40×40）
     ├─ 分层窗口 OverlayDock  （放大动画：横跨任务列表区域，除放大区外全透明）
     └─ 设置对话框（按需创建，关闭即销毁）
```

- 叠加窗口样式：`WS_POPUP | WS_EX_LAYERED | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE | WS_EX_TOPMOST`。
- `WS_EX_LAYERED` + `UpdateLayeredWindow` 时 **alpha=0 的像素不参与命中测试**，鼠标消息直接落到下层任务栏 → 这是"局部可交互 + 其余穿透"的关键机制。
- 永不 `SetForegroundWindow`（保持 NOACTIVATE），不抢焦点，不影响全屏游戏。

### 4.2 数据流

```
[TaskbarWatcher] --(rect/DPI/对齐/可见性)--> [LayoutEngine] --> [OverlayBin.setGeometry]
                                                           --> [OverlayDock.setGeometry]
[UIA TaskbarButtons] --(按钮矩形)--> [DockAnimator] --(scale/pos)--> [OverlayDock.render]
                                              ↑                                   ↑
[HoverTracker(光标)] --------------------------------------> [CapturePipeline(切片位图)]
[DropTarget] --(CF_HDROP)--> [ShellOps.DeleteToRecycleBin]
[SHChangeNotify] --> [RecycleBinState.reload] --> [OverlayBin.render]
[RegNotify(TaskbarAl)] --> [AlignGuard]
```

### 4.3 目录结构

```
better-taskbar/
├─ Cargo.toml / Cargo.lock
├─ build.rs                          嵌入 manifest、图标、版本信息（embed-resource）
├─ src/
│  ├─ main.rs                        入口、单实例互斥、COM 初始化、崩溃兜底
│  ├─ app.rs                         模块装配与消息循环
│  ├─ platform/
│  │   ├─ taskbar.rs                 Shell_TrayWnd/Secondary 发现、TaskbarCreated、几何、自动隐藏
│  │   ├─ dpi.rs                     Per-Monitor V2 换算
│  │   └─ startup.rs                 Run 键读写
│  ├─ ui/
│  │   ├─ layered.rs                 分层窗口基类（DIB 合成、脏矩形提交、命中测试）
│  │   ├─ recycle_bin.rs
│  │   └─ theme.rs                   亮/暗主题、强调色
│  ├─ shell/
│  │   ├─ recycle_state.rs           SHQueryRecycleBin、图标解析、SHChangeNotify
│  │   ├─ context_menu.rs            原生 IContextMenu
│  │   ├─ drop_target.rs             #[implement(IDropTarget)] → IFileOperation
│  │   └─ ops.rs                     打开 / 清空 / 还原
│  ├─ input/hover.rs                 分级采样的光标跟踪
│  ├─ config.rs                      HKCU 注册表 + 变更通知
│  └─ tray.rs                        托盘菜单
├─ res/                              .ico、app.manifest
├─ tests/                            布局 / DPR 换算等集成测试
└─ docs/
   ├─ PLAN.md
   └─ SPIKE.md                       Phase 0 实测结论
```

---

## 5. 性能预算（硬性验收指标）

| 指标 | v1 目标 | 测量方式 |
|---|---|---|
| 空闲工作集 | ≤ 20 MB（实测 15.9 MB，私有仅 2.3 MB） | 任务管理器 / Process Explorer |
| 空闲 CPU（10 分钟均值） | ≤ 0.3 % 单核（实测 ≈0 %；悬停静止 0.4 %） | 任务管理器 |
| 图标重绘期间 CPU | ≤ 3 % 单核 | 任务管理器 |
| GPU 专用内存 | 0 MB | 任务管理器"GPU 专用内存" |
| exe 体积 | ≤ 1 MB（实测 422 KB，`opt-level=2`+`lto=fat`+`strip`） | 文件属性 / `cargo bloat` |
| 冷启动 → 图标出现 | < 300 ms | 自计时日志 |
| 常驻 GDI / User 对象 | < 100 / < 50 | 任务管理器"详细信息"列 |

实现要点：一切事件驱动（`WM_TIMER` 只在动画/悬停时存在）；位图按需重建；不做轮询式全屏截图；UIA 结果加缓存，只在 `StructureChanged` 或悬停进入时刷新。Rust 侧额外注意：不用 `std::thread` 无节制派生线程（每线程默认 2 MB 栈保留）、避免常驻 `Vec` 大缓冲区，位图缓冲复用同一块 `Vec<u8>`。

---

## 6. 关键技术方案（含坑位）

### 6.1 任务栏定位
`FindWindowW(L"Shell_TrayWnd", nullptr)` 取主任务栏；副屏遍历 `Shell_SecondaryTrayWnd`。监听 `RegisterWindowMessageW(L"TaskbarCreated")`：explorer 重启后重新绑定。矩形优先用 `SHAppBarMessage(ABM_GETTASKBARPOS)`，避免 `GetWindowRect` 在自动隐藏动画中的抖动。

### 6.2 最左侧锚点
居中对齐时左侧为纯空白区。图标 x = `taskbar.left + margin`，垂直居中于任务栏可见高度（自动隐藏收起时贴 2 px "peek" 条上方）。

### 6.3 回收站状态与图标
1. `SHQueryRecycleBinW(nullptr, &info)` → `iNumItems`（含全部驱动器）。**实测可用**。
2. 图标：**直接读** `HKCU\Software\Microsoft\Windows\CurrentVersion\Explorer\CLSID\{645FF040-…}\DefaultIcon` 的 `Empty` / `Full` 值（缺失回退 `(Default)`），再用 `SHDefExtractIconW` 提取。
   > `IShellItemImageFactory::GetImage` 对回收站返回 `E_INVALIDARG`（实测），已废弃该路径。
   > 本机取值：`Empty = imageres.dll,-55`、`Full = -54`、`(Default) = -54`。
3. 变化订阅：`SHChangeNotifyRegister(MsgWnd, SHCNRF_ShellLevel, SHCNE_UPDATEDIR | SHCNE_UPDATEITEM, …)` + 300 ms 去抖。**实测返回注册 id = 1**。

### 6.4 拖放删除
`OleInitialize` + `RegisterDragDrop(OverlayBin.hwnd, dropTarget)`：
- `DragEnter`：若 `IDataObject` 可解析出文件项，返回 `DROPEFFECT_MOVE` 并置悬停高亮；
- `Drop` 主路径（实测可用）：`IDataObject::GetData(CF_HDROP)` → `DragQueryFileW` 取路径 → `SHCreateItemFromParsingName` → `IFileOperation::DeleteItem`；
- 可选前置：真实资源管理器拖拽会携带 `Shell IDList Array`，可先试 `SHCreateShellItemArrayFromDataObject`，失败自动回退到 CF_HDROP；
  > 注意：只有 CF_HDROP 的数据对象（如剪贴板来源）会让 `SHCreateShellItemArrayFromDataObject` 返回 `DV_E_FORMATETC`。
- 标志：`FOF_ALLOWUNDO | FOFX_RECYCLEONDELETE`，**不抑制**系统确认框与进度条；
- 完成后刷新图标状态，并 `OleSetClipboard(None)` 释放 OLE 剪贴板所有权（否则下次 `OpenClipboard` 失败）。
- 已知限制：从**提权进程**拖到本进程会被 UIPI 拦截（系统级限制，原版任务栏同样如此），文档注明。

### 6.5 原生右键菜单
`SHParseDisplayName(L"shell:RecycleBinFolder")` → `IShellFolder::GetUIObjectOf(IID_IContextMenu)` → `CreatePopupMenu` + `InsertMenu(…MF_INSERT)` → `TrackPopupMenuEx(TPM_RETURNCMD)` → `InvokeCommand`。菜单项、图标、语言全部跟随系统，"清空"确认逻辑由 shell 负责。

### 6.6 放大动画的图标坐标来源
Win11 任务栏是 XAML，`MSTaskListWClass` 已不存在 → 只能走 **UI Automation**：
`IUIAutomation::ElementFromHandle(Shell_TrayWnd)` → 对 `ControlType_Button` 做 `FindAllBuildCache(Descendants)`（配合 `UIAutomationCacheRequest` 预取 `BoundingRectangle`/`Name`/`AutomationId`）。

**实测成本（2560×1440，25–26 个按钮）**：`ElementFromHandle + FindAllBuildCache` = 冷启动 17.07 / 25.10 / 47.02 ms，预热后 15.27 / 17.59 / 19.38 ms（min/avg/max，n=10）；取全部元素属性约 5.2 ms。

因此**必须**：
- 仅在"光标进入任务栏矩形"时枚举一次，结果缓存 → 动画帧只用缓存，绝不逐帧枚举；
- 订阅 `IUIAutomationStructureChangedEventHandler`，任务栏内容变化时失效；
- 枚举耗时超过阈值（如 80 ms）则本次不放大，避免交互卡顿；
- 过滤系统按钮：`AutomationId` 为 `StartButton` / `SystemTrayIcon` / `NotifyItemIcon` 的一律排除（实测可达此区分）。
- **降级策略**：UIA 失败（未来结构变化）→ 该屏自动关闭放大动画并记日志，回收站功能不受影响。

### 6.7 图像捕获与放大
- 进入悬停时对任务列表区域做一次 `BitBlt`（屏幕 DC），按 UIA 矩形切片。
- **切片必须向内收缩约 6 px 取图标本体**（实测 44×48 的按钮矩形含任务栏背景，直接放大会带出"背景方块"）。
- 缩放：WIC `IWICBitmapScaler`（Fant）或手写 Catmull-Rom；最大 1.6×，配合 1px 亮边/柔和阴影减轻模糊感。
- 仅在悬停期间保留切片，离开即释放。

### 6.8 光标跟踪（低成本）

**实测结论：分层 + `WS_EX_NOACTIVATE` 的叠加窗口在本机收不到 `WM_MOUSEMOVE` 与按钮消息**（命中测试正常，`WM_NCHITTEST`/`WM_SETCURSOR` 会到达）。因此交互一律以轮询为底座：

- 250 ms 常规巡检：几何位置、自动隐藏、光标是否接近任务栏；
- 光标进入任务栏矩形附近（上方 48 px 内）时，临时启用 **30 ms 快速轮询**：悬停态、左键点击、右键菜单（`GetAsyncKeyState` 取按键边沿，`GetCursorPos` 判位置）；
- 光标离开即销毁快速定时器 → 空闲回到 2.5 Hz。
- `WM_SETCURSOR` 仍用于即时点亮悬停态（不等下一次轮询）。

实测开销：空闲 0.23 % 单核、悬停 0.63 % 单核。

### 6.9 与 TranslucentTB 共存

| 冲突面 | 分析 | 对策 |
|---|---|---|
| 视觉层 | TTB 通过 `SetWindowCompositionAttribute` / DWM 属性直接改任务栏窗口自身的 backdrop，**不注入进程**；我们只画独立顶层窗口 | 背景保持全透明（只画图标像素），不会出现"方形补丁" |
| **置顶次序（实测真实冲突）** | 任务栏和叠加层都是 topmost。一旦有人把**任务栏**重新提到 topmost 顶端（TTB 重新应用效果、explorer 重启竞态等），任务栏那层 blur/亚克力就会盖住图标 —— 表现为图标"变模糊、像在任务栏下面" | **z 序守护**：`SetWinEventHook(EVENT_OBJECT_REORDER)` 即时感知 z 序变化 + 250 ms 轮询兜底，检测到任务栏在自己之上就用 `HWND_TOPMOST` 重新置顶并重绘。详见 §6.9.1 |
| 输入 | TTB 不拦截鼠标 | 无冲突 |
| explorer 重启 | TTB 某些模式会重建任务栏 | 监听 `TaskbarCreated` 重绑（叠加层重建后自然在最上） |
| 生命周期 | 启动顺序任意 | 不依赖对方存在，互不感知 |

#### 6.9.1 z 序守护（Phase 1 修复）

复现方法：对 `Shell_TrayWnd` 执行 `SetWindowPos(tb, HWND_TOPMOST, …, SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE)`。
复现后的量化结果（2560×1440，TTB 2026.4.0 blur/acrylic）：

| 指标 | 正常 | 被任务栏盖住 |
|---|---|---|
| 图标区域最大亮度 | 250 | **83** |
| 图标区域锐度（相邻像素梯度均值） | 39.9 | **3.65** |
| `WindowFromPoint(图标中心)` | 我们的叠加层 | **`Shell_TrayWnd`** |

判定与修复要点：

1. 判定：从叠加层沿 `GW_HWNDPREV` 向上走（上限 64 步），若遇到 `taskbar.hwnd` 即视为被盖住。
2. 修复：`SetWindowPos(overlay, HWND_TOPMOST, 0,0,0,0, SWP_NOMOVE|SWP_NOSIZE|SWP_NOACTIVATE|SWP_NOOWNERZORDER)` 后 `render()`。
   > **实测坑**：`SetWindowPos(overlay, hWndInsertAfter = 任务栏, …)` 返回成功但**窗口并不移动**，只有 `HWND_TOPMOST` 生效。
3. 时机：`EVENT_OBJECT_REORDER` 钩子（`WINEVENT_OUTOFCONTEXT|WINEVENT_SKIPOWNPROCESS`，回调里只 `PostMessage`）→ 即时；加上 250 ms 巡检与"光标在图标上时 30 ms 轮询"两条兜底。
4. 开销：空闲 0%（15 s 采样 0 ms）；钩子安装后空闲仍 ≤ 0.16 %；只有在真的被抢时才重绘（日志 3 s 节流，避免刷屏）。
5. 极端情况（外部每 200 ms 抢一次 topmost 持续 10 s）实测可见率 100 %，期间 CPU 1.09 % 单核——属于人为构造的对抗场景，真实 TTB 不会这样。

### 6.10 健壮性
- 单实例：`CreateMutexW(L"Global\\BetterTaskbar.Single")`。
- 全屏 / 自动隐藏：`SHQueryUserNotificationState()` == `QUNS_RUNNING_D3D_FULL_SCREEN` 或前台窗口覆盖屏幕 → 隐藏叠加层；任务栏收起 → 隐藏或贴边。
- 崩溃兜底：`SetUnhandledExceptionFilter` 记 minidump 到 `%LOCALAPPDATA%\BetterTaskbar\`；退出前清理分层窗口与托盘图标（防"幽灵图标"）。
- 主题：`RegNotify` 监听 `SystemUsesLightTheme` / `AccentColor`（影响悬停高亮）。
- 安全：主程序不注入、不 hook、不需管理员 → 低 AV 误报；不联网（更新检查默认关闭）。注入只发生在 Phase 3b 的可选 hook 中，且由主程序自己注入、自己卸载（见 §6.11）。

### 6.11 任务栏本体尺寸：自研注入 hook（Phase 3b）

~~原计划做成独立分发的 Windhawk mod~~ → **已改为方案 B：主程序自注入 DLL**。
原因：本机（也代表"便携 exe + 无需管理员"的发布前提）装不了 Windhawk——它需要安装服务并提权。
注入能力本身已验证：非管理员可注入 explore、可卸载、无残留（见 [PHASE3B.md](./PHASE3B.md) §7）。

技术路线也已修正：**不试图用公开 WinRT API 接管 XAML 树**（任务栏是 XAML 岛，
没有 `Window`，`FocusManager` 也拿不到根元素，实测见 PHASE3B §7），
改为**符号级 hook**——从 Microsoft 公开符号服务器取 `Taskbar.View.pdb`，
用纯 Rust 的 `pdb` crate 解析出 `TaskbarConfiguration::GetFrameSize` /
`GetIconHeightInViewPixels` 的 RVA，再在 explorer 里改返回值（可行性已实测，见 PHASE3B §8）。

| 项 | 设计 |
|---|---|
| 形态 | 主程序内的 `tbhook`（cdylib）+ 注入器，目标进程 `explorer.exe`，产物随主程序一起发布 |
| 职责 | 改 `GetFrameSize` / `GetIconHeightInViewPixels` 的返回值，实现连续尺寸（0.8×–1.6×） |
| 参考实现 | 社区已有 *Taskbar height and icon size*（仅 Win11）作为**行为**基线；其代码 GPL-3.0，本项目**不复制其代码**，仅复用其公开的技术事实与符号名 |
| 符号解析 | 主程序负责（HTTP 下 PDB + `pdb` 解析 + 按版本缓存 RVA），注入的 DLL 里没有网络/PDB 代码 |
| 与主程序交互 | 不直接 IPC：配置写 `HKCU\Software\BetterTaskbar\Mod`（高度/图标倍数），DLL 读它；主程序的 `TaskbarWatcher` 通过几何校正自动跟随新高度 |
| 与 TranslucentTB | 二者层次不同（TTB 改 backdrop，hook 改布局计算），预期共存；Phase 3b 验收必须实测"TTB 动态模式切换时 hook 是否被绕开" |
| 失效策略 | 符号解析失败 / RVA 缓存与模块版本不符 → 直接 no-op，不 patch 内存，不影响任务栏正常显示 |
| 风险边界 | Win 累积更新改变目标函数 → hook 失效，但主程序的回收站与尺寸菜单完全不受影响 |

> **状态（2026-11-30）**：已在本机跑通——注入 `tbhook.dll` 后改 `Taskbar.View.dll` 的
> `GetFrameSize` / `GetIconHeightInViewPixels` 返回值，任务栏 48 → 60/72/38 px 实测生效，
> 卸载后自动恢复 48 px 且 explorer 不崩。剩余工作见 [PHASE3B.md](./PHASE3B.md) §10.4
> （最主要一条：未知 Windows build 的 RVA 需要联网解析 PDB）。

---

## 7. 风险登记

| # | 风险 | 影响 | 概率 | 缓解 |
|---|---|---|---|---|
| R1 | Win11 更新改变任务栏结构 / UIA 树 | 放大动画失效 | 中 | 主体功能不受影响；动画降级；提供"仅回收站模式" |
| R2 | `TaskbarSi` 在 24H2 语义变化或被移除 | 尺寸三档失效 | ~~低~~ **已发生** | **已兑现（2026-11-30）**：26100 上设 0/1/2 并重启 explorer，任务栏恒 48 px。已按预案退化为"仅自绘元素缩放"，真实高度转由 3b 的 mod 承担 |
| R3 | 空/满图标取不到 | 无法区分状态 | 低 | 注册表 `DefaultIcon` 兜底 + 双路径实测 |
| R4 | UIA 枚举耗时（XAML 任务栏，**实测 17–47 ms**） | 悬停卡顿 | 中 | 已改设计：进入任务栏时枚举一次并缓存，`StructureChanged` 失效；超阈值降级为不放大 |
| R5 | 叠加层与"任务栏置顶/自动隐藏"错位 | 视觉偏移 | 中 | appbar 矩形 + 200 ms 轻量校正，仅变化时重绘 |
| R6 | 与 StartAllBack / ExplorerPatcher 同用 | 任务栏几何异常 | 中 | 检测到即提示"不支持同时使用" |
| R7 | 提权窗口拖放被 UIPI 拦截 | 场景受限 | — | 系统限制，文档说明 |
| R8 | 用户切换到"靠左对齐" | 图标位置不再空白 | 高 | AlignGuard 拦截/提示 |
| R9 | 注入 hook 随 Win 更新失效 | 尺寸调节回退三档 | 中高 | 符号/RVA 解析失败即 no-op，不 patch 内存；主程序完全不受影响；退化路径已在 3a 实现 |
| R10 | 用户不愿开启注入 hook | 无连续尺寸功能 | 中 | hook 默认关闭、按需开启；3a 三档 + 自绘元素缩放独立可用 |
| R11 | mod 采用 GPL 参考实现带来的许可约束 | 工程合规 | 低 | mod 与主程序完全独立分发，各自保留原许可证 |

---

## 8. 实施路线

> 工时按单人、熟悉 Win32/COM 估算；若 Rust 与 COM 都是新手，Phase 0–1 各加 30–50%。每阶段结束都有可运行产物与验收。

### Phase 0 · 技术验证 Spike（✅ 已完成，见 [SPIKE.md](./SPIKE.md)）

实际耗时约 1 个工作日，产出 `spike/` 一次性验证工程 + `docs/SPIKE.md`。7 项验证全部有实测数据：

| 项 | 结论 |
|---|---|
| S1 叠加窗口 | 定位/渲染/不抢焦点 全部通过；发现 `TaskbarAl` 默认缺失 |
| S2 回收站 | 状态查询可用；`IShellItemImageFactory` 不可用 → 走注册表 `Empty`/`Full` |
| S3 拖放 | 必须走 CF_HDROP；`IFileOperation` 回收成功，回收站 +1 |
| S4 右键菜单 | 11 项原生菜单，可直接用 |
| S5 UIA | 26 个按钮；单次枚举 17–47 ms → **必须缓存** |
| S6 资源 | RSS 8.3 MB / GDI 0 / exe 0.35 MB |
| S7 体积 | release 358 KB |

### Phase 1 · 功能1 MVP（✅ 已完成，见 [PHASE1.md](./PHASE1.md)）

已交付：托盘骨架（单实例 / 菜单 / 配置 / 自启开关）、TaskbarWatcher（主+副屏、`TaskbarCreated` 重绑）、AlignGuard、RecycleBinOverlay（悬停、点击、原生右键菜单、拖放删除、状态刷新、主题适配）、崩溃兜底与日志。

实测验收：真实拖拽回收成功（`shell-item-array`）、点击打开、11 项原生菜单、explorer 重启自动恢复、自启开关生效；release 422 KB / 私有 2.2 MB / 空闲 ≈0 % CPU。
追加修复（2026-11-28）：TranslucentTB 亚克力盖住图标（z 序守护，§6.9.1）、启动 11 s 白屏（回收站查询改异步）。
遗留（需人工确认）：空满图标切换、桌面与第三方来源拖拽、多屏与混合 DPI、TranslucentTB 共存、左对齐抑制。

### Phase 2 · 功能2 放大动画（❌ 已取消）

2026-11-30 决定不再做 Dock 放大动画，相关代码、文档与验证工程已全部移除
（`ui/dock.rs`、`anim/`、`uia/`、`shell/icon_source.rs`、`hook/`、`xamlprobe/`）。

取消原因（两轮实现都验证过，记录在此避免重复踩坑）：

1. **覆盖式放大有几何上限**：只重绘放大的图标时，未放大的位置下面仍是原生像素，
   放大图标必须盖住自己原位 → 位移量被锁死在图标自身增宽量以内，做不出 macOS 式推开。
2. **绕过上限的做法代价不成比例**：改为"抹平图标带 + 全量重绘"后确实做到了像素级无缝
   （空闲与原生差异平均 0.00、最大 1），但需要接管运行指示条、处理任务栏圆角、
   并让动画开销从 3 % 涨到 8.4 %——与"足够轻量"的硬性要求冲突。
3. **真正原生的方案要注入 explorer**：任务栏是 System XAML，改布局必须拿到 `UIElement`，
   而 `windows` crate 不投影 `Windows.UI.Xaml`，IID 又无法可靠推导（用真值
   `ICoreWindow = 79b9d5f2-…` 穷举验证过），需要额外装 Windows SDK 才能继续，
   且每次 Windows 累积更新都可能失效。

### Phase 3 · 尺寸调节（✅ 已完成：3a + 3b）
- 3a（主程序内）：`TaskbarSi` 三档 + 自绘元素独立缩放。
  - ✅ **自绘元素缩放已完成**：托盘菜单「回收站图标缩放」0.8× / 1.0× / 1.2× / 1.5×，
    即时生效（改内存配置后 `relayout_all`，不需要重启）。实测 100 %→150 % 图标与叠加层同步放大。
  - ❌ **`TaskbarSi` 在 Windows 11 上无效**（R2 风险已兑现）。实测 build 26100：
    设 0 / 1 / 2 后分别重启 explorer，`Shell_TrayWnd` 恒为 `2560x48 @ (0,1392)`。
    Windows 11 移除了"小任务栏"选项，该注册表值不再被读取。
    处理：主程序仍保留该能力（Win10 上可用，用 `CurrentBuild < 22000` 判断），
    Win11 上菜单项置灰并如实标注「Windows 11 已移除该设置」，不假装能用。
- 3b（自注入 hook，必做）：✅ **已完成**。
  路线：符号级 inline hook —— 注入 `tbhook.dll`，改 `Taskbar.View.dll` 里
  `GetFrameSize` / `GetIconHeightInViewPixels` 的返回值（`48 × dpi/96 × 倍率`）。
  符号解析走 hybrid：内置偏移表 → 注册表缓存 → 联网下载 PDB 解析
  （实测 42 MB / 11 秒）。实现细节与安全规则见 [PHASE3B.md](./PHASE3B.md) §10，
  收尾与验证记录见 [PHASE4.md](./PHASE4.md)。

**验收**：自绘元素缩放即时生效且不影响系统缩放（✅）；任务栏倍率 0.8–1.5 连续生效（✅ 48→60/72/38 px）；
退出程序后任务栏恢复原状且 explorer 无 DLL 残留（✅）；与 TTB 同开无异常（⚠️ 需用户端确认）。

### Phase 4 · 打磨与发布（✅ 本轮完成，见 [PHASE4.md](./PHASE4.md)）

已交付：设置窗口（原生 Win32）、诊断导出、开机自启、便携版打包（`pack.ps1` → `dist/`）、README。
未做（已明确留作后续）：中英双语、代码签名、完整 24 h soak test。

**总工期预估**：约 4–5 周（含 3b）。

---

## 9. 决策记录

| # | 决策 | 结论 |
|---|---|---|
| D1 | 技术栈 | ✅ **Rust**（`windows` / `windows-sys`，无 UI 框架，单文件 exe） |
| D2 | 任务栏本体尺寸 | ✅ **零注入为主 + 可选注入 hook 补齐**：3a 在主程序内（三档 + 自绘元素缩放），3b 由主程序自注入 hook 实现连续尺寸 |
| D3 | 放大动画形态 | ✅ **v1 向上生长**（不遮挡原图标、点击零转发），先完成可行性验证；v1.5 完全覆盖式留作后续 |
| D4 | 多显示器范围 | ✅ **直接做全部任务栏**（不再只做主任务栏） |
| D5 | 发布形态 | ✅ **便携 exe**（无安装包、无写注册表以外副作用） |

> 三项已确认，无阻塞项。

---

## 10. 明确不做（避免范围蔓延）

- 不替换 / 不重写任务栏（不做 StartAllBack 类产品）。
- 不做任务栏透明度 / 模糊（交给 TranslucentTB，避免正面竞争）。
- 不做开始菜单、窗口管理器、虚拟桌面增强。
- 不做在线更新、账号、遥测。
