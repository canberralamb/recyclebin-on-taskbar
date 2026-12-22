# recyclebin-on-taskbar 架构与开发上下文

> 当前版本：**v0.1.3**（Windows 11 x64 便携版）
>
> 本文是后续 Agent 使用本工作区的通用上下文入口。历史 Phase/Spike 文档已移除；
> 需要追溯旧实现时请查 git 历史，不要恢复过期计划作为当前约束。

---

## 1. 产品定位与边界

把 Windows 11 的回收站放到任务栏最左侧，保留系统原生交互：
点击打开、拖放删除、空/满图标、原生右键菜单、Win11 风格悬停底板。

当前稳定版（v0.1.3）的硬边界：

- 只支持 **Windows 11 x64**，任务栏必须**居中**（靠左时由对齐守护提示/隐藏/自动修复）。
- 便携 exe，无需安装、无需管理员权限。
- **不注入 explorer、不修改任务栏布局**；只绘制自己的顶层分层窗口。
- 与 TranslucentTB 等只改任务栏 backdrop 的工具天然共存。
- 不做任务栏尺寸调节、图标缩放、Dock 放大动画、开始菜单/窗口管理。

**Feature 3（任务栏最右侧槽位）不在稳定版中。** 它需要修改 explorer 内的任务栏布局，
已决定另开实验分支，默认关闭、显式 opt-in；计划见
[FEATURE3_RIGHT_SLOT.md](./FEATURE3_RIGHT_SLOT.md)。

---

## 2. 当前功能（v0.1.3）

- 回收站图标固定在主/副任务栏最左侧；空/满图标随状态切换。
- 点击打开回收站；拖文件/文件夹到图标上回收；右键弹出系统回收站原生菜单。
- 悬停底板：40 px 高、4 px 圆角、83 ms 线性渐显/渐隐；图标固定 26 px 不放大。
- 图标旁显示当前回收站占用空间（如 `19 GB`）；托盘菜单可关闭。
- 自动清理：按**删除时间**保留 7/30/90 天，默认关闭；每天本地 03:00 检查，错过补跑。
- 对齐守护：关闭 / 提示 / 自动修复；全屏程序自动隐藏图标；explorer 重启自动恢复。
- 开机自启、诊断导出、日志、托盘菜单集中所有设置（无独立设置窗口）。

![占用空间标签](assets/size-label.png)

---

## 3. 运行模型与数据流

单进程 Rust 程序，主线程为 STA 消息循环：

```text
recyclebin-on-taskbar.exe
 └─ 主线程（STA，消息循环）
     ├─ 隐藏消息窗口 MsgWnd：托盘回调 / TaskbarCreated / WM_TIMER / 配置 / 清理结果
     ├─ 每个任务栏一个 Overlay（WS_POPUP | WS_EX_LAYERED | WS_EX_TOOLWINDOW
     │                         | WS_EX_NOACTIVATE | WS_EX_TOPMOST）
     ├─ 托盘图标 Tray
     └─ 按需创建的原生右键菜单宿主窗口
```

主要数据流：

```text
TaskbarWatcher（appbar/rect/DPI/自动隐藏）
    → Overlay.layout() → Surface.compose() → UpdateLayeredWindow

SHChangeNotify / 兜底轮询
    → 后台线程 SHQueryRecycleBinW
    → BIN_RESULT_MSG（empty + size）
    → Overlay.set_bin_state() → 重建标签/重排/重绘

清理调度器（每 10 s 检查一次是否到点）
    → 独立 STA 工作线程
    → 枚举回收站 + 读删除时间 + IFileOperation
    → CLEANUP_RESULT_MSG
    → 更新配置/日志/托盘气泡 + 刷新占用标签
```

线程约定：

- 主线程：窗口、菜单、托盘、配置、Overlay 渲染、输入轮询。
- 回收站查询线程：只做 `SHQueryRecycleBinW`，结果用 `PostMessage` 回主线程。
- 清理工作线程：自己 `CoInitializeEx(COINIT_APARTMENTTHREADED)`，自己枚举和删除，
  不把 `IShellItem` 跨线程传递。

---

## 4. 代码地图

```text
app/src/
├─ main.rs                 入口、单实例、DPI、OLE、自检 CLI
├─ app.rs                  主控：消息窗口、托盘菜单、任务栏同步、清理调度、对齐守护
├─ config.rs               HKCU\Software\RecycleBinOnTaskbar 配置读写
├─ diagnostics.rs          诊断文本导出
├─ selftest.rs             菜单/拖放/清理自检
├─ tray.rs                 托盘图标与气泡
├─ util.rs                 宽字符串、日志、注册表工具
├─ platform/
│  ├─ taskbar.rs           主/副任务栏枚举、appbar 几何、DPI、自动隐藏
│  ├─ fullscreen.rs        全屏窗口检测与隐藏判定
│  ├─ startup.rs           开机自启 Run 键
│  └─ dpi.rs               DPI 换算
├─ ui/
│  ├─ recycle_overlay.rs   叠加窗口：布局、渲染、悬停/点击/拖放/菜单、标签缓存
│  ├─ surface.rs           32bpp 预乘 BGRA DIB 合成与 UpdateLayeredWindow
│  ├─ hover.rs             悬停几何、圆角掩码、83 ms Fade
│  ├─ text.rs              GDI 灰度抗锯齿文字 → 预乘 BGRA 位图
│  ├─ size_label.rs        1024 进制占用空间格式化
│  └─ theme.rs             深浅主题、强调色、悬停/按下/文字颜色
└─ shell/
   ├─ recycle_state.rs     SHQueryRecycleBinW、空/满图标提取
   ├─ cleanup.rs           按删除时间枚举/筛选/永久删除、调度纯函数
   ├─ context_menu.rs      回收站原生 IContextMenu
   ├─ drop_target.rs       IDropTarget → IFileOperation 回收
   └─ ops.rs               打开回收站、重启 explorer、确认/信息框
```

`spike/` 是历史验证工程，已从 workspace 排除，不参与正式构建。
`dist/` 是 `pack.ps1` 产物，已 gitignore。

---

## 5. 关键实现约束

### 5.1 叠加层

- 逻辑尺寸：高 40 px、圆角 4 px、图标 26 px、左右内边距 9 px、图标与标签间距 6 px；
  仅图标时宽 44 px；有标签时宽度按文字位图动态计算。
- 悬停底板：深色 `#0FFFFFFF`、浅色 `#80FFFFFF`；按下：深色 `#0AFFFFFF`、浅色 `#4CFFFFFF`；
  拖放悬停使用强调色。83 ms 线性过渡，动画结束立即销毁帧计时器。
- 输入不走普通按钮消息：主线程 250 ms 巡检，光标靠近任务栏时启用 30 ms 快速轮询，
  用 `GetCursorPos` / `GetAsyncKeyState` 判断悬停、点击、右键。
- 分层窗口透明像素最终给 alpha=1，保证整块胶囊可命中；不要改成 alpha=0。
- z 序守护：`EVENT_OBJECT_REORDER` 钩子 + 250 ms 轮询；被任务栏盖住时重新
  `SetWindowPos(HWND_TOPMOST, …)`。TranslucentTB 共存依赖这一点。
- 全屏（独占或无边框覆盖任务栏）时按显示器隐藏；退出全屏恢复。
- 任务栏靠左时稳定版由 `AlignGuard` 抑制显示；Feature 3 的右侧槽位模式才允许靠左。

### 5.2 回收站状态与占用标签

- `SHQueryRecycleBinW(NULL)` 会遍历所有驱动器，机械盘休眠时可能阻塞数秒；
  **只允许后台线程调用**，主线程不得同步查询。
- 一次查询同时取 `i64NumItems` 与 `i64Size`；空/满或字节数任一变化都要刷新，
  不能只在空满状态变化时更新。
- 刷新主路径是 `SHChangeNotify`（`SHCNE_UPDATEDIR | SHCNE_UPDATEITEM`）；
  注册失败时 10 s 轮询，成功时 60 s 兜底校验。
- 标签格式：1024 进制；`< 9.95` 保留 1 位小数，否则取整；四舍五入到 1024 时进位；
  空回收站显示 `0 B`。
- 标签用 GDI `ANTIALIASED_QUALITY` 灰度抗锯齿渲染到 32bpp DIB，再按主题色预乘 alpha；
  分层窗口不适合 ClearType，不要改成子像素抗锯齿。
- 文字颜色：深色纯白；浅色 89% 黑（`#E4000000`）。字体优先
  `Segoe UI Variable Text`，回退 `Segoe UI`，12 px 常规字重。
- 标签位图按（文本、字号、主题）缓存；DPI/主题/配置变化时重建。

### 5.3 自动清理

- 语义：永久删除回收站中“删除时间早于当前时间 N×24 小时”的项目；
  **不是**按原文件修改时间，也不是每 N 天清空全部。
- 保留天数：`0`（关闭）/ `7` / `30` / `90`；默认关闭。
- 调度：每天本地 03:00；`latest_due_date` 在 03:00 前取昨天、之后取今天；
  `LastCleanupDate` 早于最近应执行日期则补跑。首次启用把上次日期设为今天，
  从下一个计划时间开始；手动“立即清理一次…”不受计划时间限制。
- 只在程序运行时执行，不注册计划任务/服务；程序退出后不会清理。
- 枚举：`SHGetKnownFolderItem(FOLDERID_RecycleBinFolder)` +
  `BindToHandler(BHID_EnumItems)` → `IEnumShellItems`。
- 删除时间：`IShellItem2::GetFileTime(PKEY_Recycle_DateDeleted)`；
  `PKEY_Recycle_DateDeleted = {9B174B33-40FF-11D2-A27E-00C04FC30871}, 3`。
  读不到日期的项目跳过并计数，**绝不能用文件修改时间代替**。
- 删除：`IFileOperation`，`FOF_NO_UI`；**不设** `FOF_ALLOWUNDO` /
  `FOFX_RECYCLEONDELETE`。批量排队，用 `IFileOperationProgressSink::PostDeleteItem`
  统计成功/失败；单项失败不影响其他项。
- 启用/更改保留天数、手动清理前都要确认；从回收站删除是永久删除，无撤销。
- 失败/中止也记录 `LastCleanupDate`，避免每 10 s 重试；下次计划时间再试。
- 清理完成后刷新占用标签和空/满图标；日志记录候选/删除/跳过/失败/释放字节数。

### 5.4 配置（HKCU\Software\RecycleBinOnTaskbar）

| 值 | 含义 |
|---|---|
| `ShowRecycleBin` | 显示回收站图标 |
| `ShowBinSize` | 显示占用空间标签（默认 1） |
| `AlignGuard` | 0 关闭 / 1 提示 / 2 自动修复 |
| `AlignPromptCooldownSecs` | 对齐提示冷却秒数 |
| `CleanupDays` | 0 关闭 / 7 / 30 / 90 |
| `LastCleanupDate` | 上次清理本地日期，`YYYYMMDD` |
| `LastCleanupDeleted` | 上次删除数量 |
| `LastCleanupFailed` | 上次失败数量 |

旧键 `Software\BetterTaskbar` 在首次加载时做一次性迁移。
任务栏对齐值 `TaskbarAl` 在 `HKCU\...\Explorer\Advanced`：1=居中，0=靠左，缺失视为居中。

---

## 6. 构建、测试与发布

```powershell
.\build.ps1 test -p recyclebin-on-taskbar   # 单元测试
.\build.ps1 build                            # debug
.\build.ps1 build --release                  # release
.\pack.ps1                                   # 构建 release + 生成便携目录/zip
.\pack.ps1 -SkipBuild                        # 只重新打包现有 release exe
```

- 构建必须走 `build.ps1`：它把 WinLibs mingw 的 `dlltool/as` 加入 PATH，
  并把 target 设为 ASCII 路径 `C:\bt-target`（仓库路径含中文，mingw ld 不能处理）。
- 版本号在 `app/Cargo.toml`；`pack.ps1` 读取它，产物名为
  `dist/recyclebin-on-taskbar-<version>-x64.zip`。
- 自检 CLI：
  - `--selftest-tray-menu`：检查托盘菜单结构；
  - `--selftest-cleanup`：只操作本次自建的临时项目，验证回收站枚举 + 独立 STA 永久删除；
  - `--selftest-drop` / `--selftest-menu`：拖放 / 原生菜单链路；
  - `--export-diagnostics`、`--quit`、`--set-autostart=0/1` 等维护命令。
- `docs/ARCHITECTURE.md` 是当前架构的唯一入口；`docs/FEATURE3_RIGHT_SLOT.md` 只记录
  Feature 3 实验计划。历史 Phase/Spike 文档已删除，追溯请用 git 历史。

---

## 7. 已知限制与易踩坑

- 稳定版只支持居中任务栏；靠左会被对齐守护抑制。
- 任务栏尺寸/图标缩放/Dock 放大动画曾实现后移除：`TaskbarSi` 在 24H2 失效，
  注入 hook 只改布局函数观感不佳且维护成本高；不要重新引入稳定版。
- 自动清理只在程序运行时生效；永久删除不可撤销。
- `SHQueryRecycleBinW` 不能在 UI 线程同步调用。
- 回收站枚举不要退回 `IShellFolder::EnumObjects`（历史实测会返回 0 子项）；
  当前 `IShellItem` + `BHID_EnumItems` 路径已实测可用。
- `PKEY_Recycle_DateDeleted` 的 PID 是 **3**，不是 4。
- 分层窗口不要用 ClearType；文字与 XAML 时钟相比可能略实一点，这是灰度抗锯齿的取舍。
- 回归时仍需人工覆盖：真实鼠标拖放、多 DPI、多显示器、TranslucentTB、explorer 重启、
  全屏隐藏、z 序守护、自动清理确认框。
- 不要把 Feature 3 的注入代码直接混入稳定版；它必须保持独立、默认关闭、可完整卸载。

---

## 8. Feature 3 当前计划（摘要）

目标：把回收站图标放到任务栏最右侧，让右侧原生内容（托盘/时钟）向左让出固定槽位，
从而支持任务栏靠左对齐等更多样式。

结论：现有“独立顶层叠加窗口”无法让原生任务栏内容重排；Windows 11 也没有受支持的
第三方任务栏槽位 API。已选择 **路线 A：可选的注入布局模块**，另开实验分支，
不进入 v0.1.3 稳定版。

关键约束：

- 默认关闭，只有用户显式开启才注入 explorer；关闭/退出/崩溃必须撤销预留。
- 先只支持目标 build 26100；build/符号不匹配就自动禁用并提示，不联网拉 PDB。
- 槽位宽度固定（文字宽度变化不能让原生内容抖动）；文字在槽位内对齐，图标贴最右。
- 右侧模式启用后，靠左对齐不再被 AlignGuard 隐藏。
- 先做 go/no-go spike：精确让位、flyout 锚点、退出/崩溃不留空槽、explorer 重启恢复、
  多 DPI/多屏/自动隐藏/全屏、TTB 共存、交互回归；关键项不过就不发布。

完整路线、风险、spike 验收项与实现阶段见
[FEATURE3_RIGHT_SLOT.md](./FEATURE3_RIGHT_SLOT.md)。
