# Phase 0 技术验证（Spike）结论

> 实测环境：Windows 11 24H2 (26100) 家庭中文版 · 2560×1440 · DPI 100% · 深色主题 · 无管理员权限
> 实测时间：2026-11-27
> 代码：`spike/`（一次性验证工程，不进入正式产品）· 原始日志：`spike/out/*.log`

---

## 0. 结论速览

| 验证项 | 结论 | 对方案的影响 |
|---|---|---|
| S1 叠加窗口定位渲染 | ✅ 通过 | 主方案成立，不改 |
| S2 回收站状态 / 图标 | ✅ 通过（**仅注册表路径可用**） | 删除 `IShellItemImageFactory` 方案 |
| S3 拖放 → 回收站 | ✅ 通过（**必须走 CF_HDROP**） | 调整 drop 主路径 |
| S4 原生右键菜单 | ✅ 通过（11 项，系统语言） | 不改 |
| S5 UIA 枚举任务栏按钮 | ✅ 可用，但**单次 15–47 ms**（冷启动更慢） | 必须缓存，禁止逐帧枚举 |
| S6 资源基线 | ✅ 远超预期（RSS 8.1 MB / 私有 1.3 MB / GDI 0） | 不改 |
| S7 体积 | ✅ 358 KB（release） | 预算从 3 MB 收紧到 1 MB |
| 工具链 | ⚠️ 需两个特殊处理（见 §1） | 新增 `build.ps1` |

---

## 1. 环境与工具链

### 1.1 实际使用的组合

| 项 | 值 |
|---|---|
| 工具链 | `stable-x86_64-pc-windows-gnu`（rustc 1.100.0） |
| 依赖 | `windows` 0.62.2 + `windows-core` 0.62.2 |
| 链接器 | WinLibs mingw-w64 16.2.0（`winget install BrechtSanders.WinLibs.POSIX.UCRT`，per-user，无需管理员） |
| 目标目录 | `C:\bt-target`（见 §1.3） |
| 首次编译 | 24 s（debug）/ 29 s（release，含 LTO） |

为什么不用 MSVC：本机**没有管理员权限**，VS Build Tools 无法安装；`rustup` 的 MSVC 目标需要 `link.exe` + Windows SDK。GNU 目标自带 mingw 链接器，实测 COM / raw-dylib / `#[implement]` 全部正常。

### 1.2 坑 1：`dlltool.exe` 与 `as.exe` 必须在 PATH

`windows` crate 在 GNU 目标下用 raw-dylib，rustc 会调用 `dlltool` 生成导入库，而 `dlltool` 又需要 `as` 汇编器。

- rustup 的 `self-contained` 目录里**只有 `dlltool.exe`，没有 `as.exe`** → 报 `dlltool could not create import library ... CreateProcess`。
- 把 WinLibs 的 `mingw64\bin` 前置到 PATH 后正常。
- 尝试过的无效做法：`~/.rustup/.../self-contained` 里补文件（rustc 不用它找 dlltool）；`cargo` 的 `[env] PATH prepend`（不作用于 rustc 的子进程查找）。

**落地**：仓库根目录 `build.ps1` 统一注入 PATH；`spike/.cargo/config.toml` 固定 ASCII target 目录。

### 1.3 坑 2：中文路径导致链接失败

仓库在 `E:\4PD0_个人发展\03_软件脚本\...`，mingw `ld` 无法处理非 UTF-8 路径：

```
ld: cannot open output file E:\4PD0_\xb8\xf6...\target\debug\xxx.exe: No such file or directory
```

**落地**：`CARGO_TARGET_DIR=C:\bt-target`（纯 ASCII）。这不是一次性问题——正式工程在同一天然含中文的路径下，必须长期保留该配置。

> 顺带记录的生态细节：`windows` 0.62 的 `#[implement]` 要求把接口 trait 实现在**宏生成的 `<Type>_Impl` 结构**上，而不是自己声明的类型上（`impl IDropTarget_Impl for BinDropTarget_Impl`）。

---

## 2. S1 叠加窗口（回收站定位）

| 项 | 实测值 |
|---|---|
| `Shell_TrayWnd` | 找到，class = `Shell_TrayWnd` |
| `GetWindowRect` | `(0, 1392) 2560×48` |
| `SHAppBarMessage(ABM_GETTASKBARPOS)` | 同上，`uEdge = 3`（底部） |
| `ABM_GETSTATE` | `0`（未开启自动隐藏） |
| `GetDpiForWindow` | `96`（100%） |
| `Shell_SecondaryTrayWnd` 数量 | `0` |
| `RegisterWindowMessageW("TaskbarCreated")` | `49248`（>0，可监听 explorer 重启） |
| `TaskbarAl`（1 居中 / 0 靠左） | **不存在该值** |
| `TaskbarSi`（0/1/2） | 不存在该值（默认中） |
| `SystemUsesLightTheme` | `0`（深色） |
| `AccentColor`(ABGR) | `0xFFD47800` → RGB `#0078D4` |
| 叠加窗口目标位置 | `(4, 1400) 32×32` |
| 实际 `GetWindowRect` | `(4, 1400) 32×32`（完全一致） |
| `WS_EX_LAYERED` | 存在 |
| 前台窗口被抢？ | 否（`WS_EX_NOACTIVATE` 生效） |
| 屏幕采样（叠加区域均值） | `(1, 191, 4)`，目标 `(0, 200, 0)` → 渲染成功 |
| 销毁后同一区域 | `(32, 54, 69)` → 恢复任务栏原样，无残留 |

**重要发现**：`TaskbarAl` 在 24H2 **默认不存在**，Windows 视作"居中"。
→ AlignGuard 必须把 *缺失* 也当作居中，否则首次运行会误报"请改回居中"。

---

## 3. S2 回收站状态与图标

| 项 | 结果 |
|---|---|
| `SHQueryRecycleBinW(NULL)` | `items = 14`，`size = 19800` bytes（跨盘汇总，正确） |
| 取法 A：`IShellItemImageFactory::GetImage(RecycleBinFolder)` | ❌ `HRESULT 0x80070057`（E_INVALIDARG） |
| 取法 B：注册表 `...\CLSID\{645FF040-...}\DefaultIcon` | ✅ 可用 |
| ├ `(Default)` | `C:\Windows\System32\imageres.dll,-54` |
| ├ `Empty` | `imageres.dll,-55` |
| └ `Full` | `imageres.dll,-54` |
| 空/满校验和 | `0x6666b1b04852706` vs `0x202c8eebfae1674` → **确实不同** |
| `(Default)` 与 `Full` | 相同（默认即"满"图标） |
| `SHDefExtractIconW` 提取 | 成功（64×64） |
| `SHChangeNotifyRegister` | 返回 `1`（>0，订阅成功） |

视觉验证：[空回收站](assets/s2_icon_empty.png) / [满回收站](assets/s2_icon_full.png)（imageres.dll -55 / -54，均正确）。

**落地**：
- 状态：`SHQueryRecycleBinW(NULL).i64NumItems == 0`
- 图标：`Empty` → `Full` 值，缺失时回退 `(Default)`；走 `SHDefExtractIconW`（自动尊重用户自定义图标）
- 变化通知：`SHChangeNotifyRegister` + 300 ms 去抖

---

## 4. S3 拖放 → 回收站

真实链路：`CF_HDROP 数据对象` → `IDropTarget::Drop`（`#[implement(IDropTarget)]`，经 `RegisterDragDrop` 注册）→ `IFileOperation`。

| 步骤 | 结果 |
|---|---|
| `RegisterDragDrop` | ok |
| `OleGetClipboard` 取 `IDataObject` | ok |
| 取法 A：`SHCreateShellItemArrayFromDataObject` | ❌ `0x80040064`（DV_E_FORMATETC）——**只带 CF_HDROP 的数据对象不被接受** |
| 取法 B：`IDataObject::GetData(CF_HDROP)` + `DragQueryFileW` | ✅ 取到路径 |
| `IFileOperation` + `FOF_ALLOWUNDO｜FOFX_RECYCLEONDELETE` + `DeleteItem` + `PerformOperations` | ✅ 成功 |
| `Drop()` 返回 | `ok=true，effect=DROPEFFECT_MOVE(0x2)` |
| 文件是否消失 | 是 |
| 回收站计数 | `14 → 15`（+1） |
| 清理后 | `15 → 14`（脚本精确删除自己那一条） |

**落地**：
- Drop 主路径用 **CF_HDROP**（`GetData` → 路径 → `SHCreateItemFromParsingName` → `IFileOperation`）。
- 真实资源管理器拖拽会附带 `Shell IDList Array`，可先试 `SHCreateShellItemArrayFromDataObject`，失败再走 CF_HDROP —— 两种来源都能覆盖。
- **保留系统确认框与进度条**（不设 `FOF_NOCONFIRMATION`），行为与资源管理器一致。
- 注意：拖放结束后必须 `OleSetClipboard(None)` 释放 OLE 剪贴板所有权，否则下次 `OpenClipboard` 会失败（实测踩到）。

**遗留（不影响产品）**：本机用 `IShellFolder::EnumObjects` 枚举回收站**和桌面**都返回 0 子项，我写的枚举辅助函数在该版本上不工作。产品不需要枚举回收站内容；若将来要做"清理单项"，改用 `Shell.Application` 自动化或补齐 pidl 处理。
（Spike 的清理改为在文件系统层按 `$R`/`$I` 同名配对删除，仅用于测试收尾。）

---

## 5. S4 原生右键菜单

`SHGetKnownFolderItem(RecycleBinFolder)` → `BindToHandler(BHID_SFUIObject)` → `IContextMenu` → `QueryContextMenu` 成功（`S_OK`，11 项）：

```
[0] 打开(&O)              [1] 固定到快速访问(&Q)   [2] 清空回收站
[4] --- 分隔 ---          [6] 固定到"开始"(&P)     [8] 创建快捷方式(&S)
[10] 属性(&R)
```

菜单文本、图标、语言全部来自系统，无需自绘。产品里用 `TrackPopupMenuEx(TPM_RETURNCMD)` + `InvokeCommand` 即可，`清空回收站` 的确认逻辑由 shell 负责。

> 注：id 为 31/35/32765/32766 的项文本为空 → 是 shell 的动态/图标项，做自绘菜单时要按类型过滤。

---

## 6. S5 放大动画的数据来源（UIA）

### 6.1 性能（关键数字）

| 操作 | 实测 |
|---|---|
| `ElementFromHandle` + `FindAllBuildCache(Descendants, Button)`（冷启动首次测量） | min 17.07 / avg 25.10 / max 47.02 ms（n=10） |
| 同上（程序已预热，复测） | min 15.27 / **avg 17.59** / max 19.38 ms（n=10） |
| 取 25–26 个元素的 name/id/rect | 5.2–5.5 ms（约 0.2 ms/元素） |
| 找到的按钮数 | 25–26（随打开的窗口数变化） |

**结论：绝不能在悬停时逐帧枚举。** 设计调整为：
1. 光标**进入任务栏矩形**时枚举一次（约 25 ms，一次性可接受）；
2. 缓存矩形 → 动画帧只用缓存；
3. 订阅 `StructureChanged`（窗口开关、任务栏变化）失效缓存；
4. 若枚举超过阈值（如 80 ms）则本次不放大，避免卡顿。

### 6.2 任务栏结构（2560×48）

| 区域 | x 范围 | 单按钮尺寸 |
|---|---|---|
| 左侧空白（可用给回收站图标） | `0 – 950` | — |
| 开始按钮 | `950` | 45×48 |
| 应用按钮 ×14 | `995 – 1611` | 44×48 |
| 应用区右侧空白 | `1611 – 2195` | — |
| 通知区图标 | `2195 – 2548` | 24–73×48 |
| 显示桌面 | `2548` | 12×48 |

- `AutomationId` 规则可用于过滤：`StartButton`、`Appid:*`、`SystemTrayIcon`、`NotifyItemIcon`。
- 应用按钮宽度统一 44 px → 放大动画的网格计算可用固定步长。

### 6.3 截图与放大

- `BitBlt` 抓任务栏 → 按按钮矩形切片 → 1.6× 双线性放大，均可正常工作。
- 视觉结果：[原始切片](assets/s5_icon_slice.png) → [1.6× 放大](assets/s5_icon_scaled.png)。
- **发现**：按按钮矩形（44×48）切片会把任务栏背景一起截进去，放大后出现"背景方块"。产品必须**向内收缩再切**（约 inset 6 px，取 32×32 图标本体），并在合成时按圆角/亮度做边缘处理。

---

## 7. S6 / S7 资源与体积

| 指标 | debug | release |
|---|---|---|
| 工作集（RSS） | 8320 KB | **8296 KB** |
| 私有内存 | 1444 KB | **1376 KB** |
| GDI 对象 | 0 | 0 |
| USER 对象 | 2 | 2 |
| exe 体积 | 19.8 MB | **366 KB（0.35 MB）** |

对照 `docs/PLAN.md` §5 预算（RSS ≤ 15 MB、exe ≤ 3 MB、GPU 0）：**全部满足且大幅优于预算**。这是含 UIA/COM/分层窗口的完整 spike，正式程序预计同量级。

`windows` crate 实际启用的 feature：

```
Win32_Foundation, Win32_UI_WindowsAndMessaging, Win32_UI_HiDpi, Win32_UI_Shell,
Win32_UI_Shell_Common, Win32_UI_Accessibility, Win32_Graphics_Gdi, Win32_System_Com,
Win32_System_Com_StructuredStorage, Win32_System_Ole, Win32_System_Registry,
Win32_System_ProcessStatus, Win32_System_Threading, Win32_System_LibraryLoader,
Win32_System_Memory, Win32_System_Variant, Win32_System_Environment,
Win32_System_DataExchange, Win32_System_SystemServices, Win32_Storage_FileSystem
```

（正式工程可按阶段再裁剪；编译时间与体积都不是瓶颈。）

---

## 8. 对 `PLAN.md` 的修订

| 章节 | 原方案 | 修订 |
|---|---|---|
| §2.1 | AlignGuard 读 `TaskbarAl`，0 时提示 | 值**缺失视为居中**，只有显式 `0` 才提示 |
| §6.3 | 优先 `IShellItemImageFactory`，失败再读注册表 | 直接使用注册表 `Empty`/`Full`（路径 A 实测不可用） |
| §6.4 | `SHCreateShellItemArrayFromDataObject` 为主 | **CF_HDROP 为主**；shell item array 仅作可选前置尝试 |
| §6.6 | "UIA 一次约 1–5 ms，悬停时查询" | **实测 17–47 ms**；必须在进入任务栏时枚举一次并缓存，`StructureChanged` 失效 |
| §6.7 | 按 UIA 矩形切片 | 需**内缩约 6 px** 取图标本体，否则放大带背景块 |
| §3.3 | MSVC + CMake | 无管理员 → **GNU 工具链**；新增 `build.ps1` 与 ASCII target 目录要求 |
| §5 | exe ≤ 3 MB | 实测 0.35 MB，预算收紧到 **≤ 1 MB** |
| §8 Phase 2 | 未提缓存失效 | 新增：`StructureChanged` 订阅 + 枚举超时降级 |

---

## 9. 未验证项（留给 Phase 1/2）

1. **真实人工拖拽**（从资源管理器拖到叠加窗口）——自动化只验证了数据对象→`IFileOperation` 链路；真实拖拽还涉及 `DragEnter/DragOver` 的鼠标反馈与高亮，需人工确认。
2. **explorer 重启后的自动重绑**——只验证了 `TaskbarCreated` 消息可注册，未实际 kill explorer。
3. **自动隐藏任务栏**（本机未开启）——收起/展开时的贴边行为需在开启后复测。
4. **多显示器 / 混合 DPI**——本机单屏 100%，未验证 `Shell_SecondaryTrayWnd`（本方案由 D4 决策覆盖全部任务栏，Phase 1 需实测）。
5. **与 TranslucentTB 同时运行**——本机未安装 TTB，需在 Phase 1 验收时补测。
6. **空闲 CPU**——spike 立即退出，无法测长时空闲；Phase 1 用 10 分钟采样。
7. **Windhawk mod 可行性（Phase 3b）**——未开始。

---

## 10. 复现

```powershell
# 1) 环境（一次性）
winget install BrechtSanders.WinLibs.POSIX.UCRT
# rustup 已安装为 stable-x86_64-pc-windows-gnu

# 2) 构建（PATH + ASCII target 由脚本处理）
.\build.ps1

# 3) 逐项验证
C:\bt-target\debug\bt-spike.exe s1   # 叠加层定位/渲染
C:\bt-target\debug\bt-spike.exe s2   # 回收站状态与图标
C:\bt-target\debug\bt-spike.exe s3   # 拖放→回收站（会临时放一个测试文件，自动清理）
C:\bt-target\debug\bt-spike.exe s4   # 原生右键菜单
C:\bt-target\debug\bt-spike.exe s5   # UIA 枚举 + 截图放大
C:\bt-target\debug\bt-spike.exe s6   # 资源基线
```

每项结果同时写入 `spike/out/<step>.log`，截图写入 `spike/out/*.bmp`。
