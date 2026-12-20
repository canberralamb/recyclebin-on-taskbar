# Phase 5 — 菜单整理、Win11 悬停动画对齐与性能优化

> 日期：2026-12-20 · 环境：Windows 11 24H2（26100）、2560×1440 100%、深色主题、TranslucentTB 2026.4.0
> 产物：`recyclebin-on-taskbar 0.1.2`（release 464,896 字节，含 Phase 7 光标修复）
>
> **最终菜单方案（见 [PHASE6.md](./PHASE6.md)）**：按用户要求，所有设置项已全部放回
> 托盘右键菜单，设置窗口已删除。本文 §1 记录的"设置窗口作为唯一入口"中间方案已被取代；
> §2–§5 的悬停动画与性能优化在最终 0.1.2 中保持不变。

---

## 1. 菜单整理：设置只保留一套

> 注：本节记录的是开发过程中的中间方案；最终 0.1.2 已改为
> **设置全部在托盘右键菜单、无设置窗口**，最终菜单结构见 [PHASE6.md](./PHASE6.md)。

### 问题

托盘图标右键菜单里直接列出了 `显示回收站图标`、`开机自启`、`任务栏对齐守护` 等设置，
而菜单里的 `设置…` 打开设置窗口后，里面又是**同一套**开关。两处入口、两套状态刷新逻辑，
既显得重复，也容易在后续改动时出现两边不一致。

### 方案

- **托盘右键菜单只保留常用动作**（4 项 + 1 条分隔线）：
  `打开回收站` / `设置…` / `关于 recyclebin-on-taskbar` / ─── / `退出`
- **设置窗口成为所有设置项的唯一入口**：
  - 常规：`显示回收站图标`、`开机自启`
  - 任务栏对齐守护：`关闭` / `提示` / `自动修复`，以及 `立即设置任务栏居中…`
  - 维护：`打开日志`、`导出诊断…`、`重启资源管理器`
  - 底部：`关闭`
- 设置窗口的控件仍通过 `RUN_COMMAND_MSG` 复用主窗口的 `handle_menu`，逻辑只有一份。
- `--selftest-tray-menu` 增加**反向检查**：托盘菜单里一旦重新出现
  `显示回收站图标` / `开机自启` / `任务栏对齐守护` / `立即设置任务栏居中` /
  `导出诊断` / `打开日志文件夹` / `重启资源管理器` 中的任意一项就判 FAIL，防止重复设置回归。

### 结果

```
打开回收站
设置…
关于 recyclebin-on-taskbar
──────────────
退出
```

设置窗口截图：`docs/assets/phase5_settings.png`；托盘菜单截图：`docs/assets/phase5_tray_menu.png`。

---

## 2. 学习 Win11 原版任务栏悬停动画

### 2.1 解包过程

目标文件（本机 Windows 11 24H2）：

- `C:\Windows\SystemApps\MicrosoftWindows.Client.Core_cw5n1h2txyewy\Taskbar.View.dll`
- 同目录 `resources.pri`（XAML 编译后的 XBF v2 资源都在这里）

步骤：

1. 在 `resources.pri` 中定位 `XBF\0` 魔数，枚举出 106 个 XBF 资源；
2. 找到包含 `Taskbar.TaskListButton` / `BackgroundElement.BackgroundTransition` 字符串的那个
   （文件偏移 `0x2d6544`，metadata `0xba30`，node `0xdb5b`，共 `0x19593` 字节）；
3. 用 [chausner/xbftools](https://github.com/chausner/xbftools) 的 `xbf2xaml` 反编译。
   该版本对 24H2 的某个新 node section 会越界，给 `XbfReader` 打了一个只跳过未知
   secondary section 的小补丁后，成功拿到 `Taskbar.TaskListButton` 模板与
   `Taskbar.TaskbarResources` 的视觉状态/颜色资源。

### 2.2 反编译得到的原始定义（节选）

`Taskbar.TaskListButton` 模板里的背景元素：

```xml
<Border x:Name="BackgroundElement"
        Background="{ThemeResource ShellTaskbarItemFillColorTransparentBrush}"
        CornerRadius="{TemplateBinding CornerRadius}"
        IsHitTestVisible="False">
  <Border.BackgroundTransition>
    <BrushTransition Duration="0:0:0.083" />
  </Border.BackgroundTransition>
</Border>
```

`CommonStates` 里的悬停/按下状态（`Inactive` = 未运行的应用按钮，正是我们这种独立图标）：

```xml
<VisualState x:Name="InactivePointerOver">
  <VisualState.Setters>
    <Setter Target="BackgroundElement.Background"
            Value="{ThemeResource ShellTaskbarItemFillColorAltSecondaryBrush}" />
  </VisualState.Setters>
</VisualState>
<VisualState x:Name="InactivePressed">
  <VisualState.Setters>
    <Setter Target="BackgroundElement.Background"
            Value="{ThemeResource ShellTaskbarItemFillColorTertiaryBrush}" />
  </VisualState.Setters>
</VisualState>
```

颜色资源（`Taskbar.TaskbarResources` 的 Light / Dark 主题字典）：

| 资源 | 深色主题 | 浅色主题 | 用途 |
|---|---|---|---|
| `ShellTaskbarItemFillColorPrimary` | `#15FFFFFF`（白 8.2%） | `#B3FFFFFF`（白 70%） | `ActivePointerOver` |
| `ShellTaskbarItemFillColorSecondary` | `#0FFFFFFF`（白 5.9%） | `#80FFFFFF`（白 50%） | `InactivePointerOver`、`ActiveNormal` |
| `ShellTaskbarItemFillColorTertiary` | `#0AFFFFFF`（白 3.9%） | `#4CFFFFFF`（白 30%） | `InactivePressed`、`ActivePressed` |
| `ShellTaskbarItemFillColorTransparent` | `#00FFFFFF` | `#00FFFFFF` | 常态（无底板） |

几何：

- 任务栏按钮：UIA 实测 `44×48`（100% 缩放，2560×1440）；
- 悬停底板：`44×40`，上下各留 4 px；
- 圆角：默认 `4`（模板 `CornerRadius` 的默认值，见
  [Windows 11 Taskbar Styling Guide](https://github.com/ramensoftware/windows-11-taskbar-styling-guide#task-list-buttons-corner-radius)）；
- 图标：任务栏标准 24×24；回收站图标在 24 px 时实际字形只有 18×21（桶形本身偏窄），
  26 px 时为 20×24，视觉重量更接近其他任务栏图标，因此取 **26 px 固定尺寸**。

### 2.3 结论：原版到底是什么动画

1. **只有背景画刷在渐变**：`BrushTransition` 在 83 ms 内把 `Background` 从透明色线性过渡到
   悬停色（WinUI 的 `BrushTransition` 使用线性缓动，不是弹簧/缩放）。
2. **图标不缩放**：模板里没有任何针对图标的 `ScaleTransform` 或 `PointerOver` 缩放动画。
3. **底板是 44×40、圆角 4、低不透明度**：深色下只有白色 5.9%，浅色下是白色 50%
   （浅色任务栏本身很亮，所以白色高透明度看起来仍然是"淡淡一层"）。
4. **按下态比悬停态更淡**（深色 3.9%），同样走 83 ms 过渡。

### 2.4 旧实现 vs 新实现

| 项 | 旧实现 | 新实现（对齐原版） |
|---|---|---|
| 叠加窗口 / 底板 | 32×32 | **44×40** |
| 底板圆角 | `0.28×32 ≈ 9 px` | **4 px** |
| 悬停底板不透明度（深色） | 白 26/255 ≈ 10.2% | **白 15/255 ≈ 5.9%** |
| 悬停底板颜色（浅色） | 黑 26/255 ≈ 10.2% | **白 128/255 = 50%**（原版 `#80FFFFFF`） |
| 图标尺寸 | 24 px，悬停时 ×1.14 ≈ 27.4 px | **固定 26 px，悬停不放大** |
| 渐显 / 渐隐 | 无，瞬间出现/消失 | **83 ms 线性过渡**，从当前值重新计时 |
| 按下态 | 白 48/255 ≈ 18.8% | **白 10/255 ≈ 3.9%**（原版 Tertiary） |
| 拖放悬停 | 强调色 70/255，图标缩到 90% | 强调色 70/255，图标保持 26 px（只换底板颜色） |

---

## 3. 实现位置

| 文件 | 内容 |
|---|---|
| `app/src/ui/hover.rs`（新增） | 原版参数常量、圆角矩形抗锯齿覆盖率（SDF）、`Fade` 线性过渡与 4 个单元测试 |
| `app/src/ui/theme.rs` | 用原版 `ShellTaskbarItemFillColor*` 数值生成悬停/按下/拖放底板颜色 |
| `app/src/ui/recycle_overlay.rs` | 44×40 窗口、26 px 固定图标、15 ms 帧计时器（仅过渡期间存在）、状态机 |
| `app/src/ui/surface.rs` | 预乘 BGRA 图标 + 预计算覆盖率掩码 + 整数合成；移除逐帧浮点重采样 |
| `app/src/shell/recycle_state.rs` | 图标提取后一次性预乘；移除未使用的 `display_name`，增加纯色圆兜底 |
| `app/src/app.rs` | 新托盘菜单、全屏检测节流、回收站轮询降频、移除逐次轮询的 z 序遍历 |
| `app/src/ui/settings.rs` | 新布局：设置项 + 对齐守护 + 维护动作；按客户区反推窗口外框，修复底部按钮被裁切 |
| `app/src/selftest.rs` | 托盘菜单自检改为"必需动作 + 禁止重复设置项" |

动画状态机：

```
idle ──hover──► fade(0 → hover色, 83ms, linear) ──► hover
hover ──leave──► fade(hover色 → 0, 83ms) ──► idle
hover ──press──► fade(hover色 → press色, 83ms) ──► pressed
任何状态 ──drop enter──► fade(当前色 → 强调色, 83ms) ──► drop_hover
```

- 过渡中途再次进入/离开：`from` 取当前采样值，重新计时 83 ms，不会跳变；
- 过渡结束：`KillTimer`，静止时没有帧循环；
- 隐藏（全屏 / 左对齐 / 用户关闭显示）：立即 `snap` 到透明并停止计时器，恢复时不会残留高亮。

---

## 4. 性能与组件清理

### 4.1 实测（release 0.1.2，30 s 平均，单核百分比）

| 指标 | 旧记录（Phase 1） | 新实测 |
|---|---|---|
| 空闲 CPU | 0.23% | **0.156%** |
| 悬停静止 CPU | 0.63% | **0.521%** |
| 工作集 | 15.9 MB | **15.3 MB** |
| 私有内存 | 2.34 MB | **1.98 MB** |
| 线程数（空闲） | 7 | **1–7**（后台回收站查询线程只在查询期间存在） |
| GDI / USER 对象 | 0（静态时记录） | **13 / 9–10**（含分层窗口 DIB、托盘图标等，远低于 100/50 预算） |
| exe 体积 | 422 KB | **464,896 字节** |

> CPU 时间按 15.625 ms 粒度记账，短采样会有 ±0.1% 的抖动；上表取 30 s 平均。
> 连续 12 s 反复移入/移出（每 150 ms 一次）的动画期间平均约 0.9%–1.6% 单核。

### 4.2 做了哪些优化

1. **图标只重采样一次**：旧实现每帧对 26 px 图标做双线性浮点缩放；新实现加载时一次性
   转成预乘 BGRA，之后每帧只做整数 alpha-over 拷贝。
2. **底板掩码预计算**：圆角覆盖率只在尺寸/DPI 变化时计算；每帧用整数乘法合成。
3. **动画计时器按需存在**：只有 83 ms 过渡期间才有 15 ms 的 `WM_TIMER`；静止后销毁。
4. **去掉每次输入轮询里的 z 序遍历**：旧实现每 30 ms 从叠加层沿 `GW_HWNDPREV` 走一遍
   （本机实测链上有 11+ 个窗口）。现在依赖 `EVENT_OBJECT_REORDER` 钩子即时修复，
   250 ms 巡检兜底；悬停静止 CPU 因此明显下降。
5. **全屏检测节流**：`SHQueryUserNotificationState` + `WindowFromPoint` 不再每 250 ms 无条件执行；
   只有全量扫描、前台窗口变化、或距上次检测超过 1 s 时才做（F11 切换全屏时前台 HWND 可能不变，
   所以保留 1 s 兜底）。
6. **回收站状态轮询降频**：`SHChangeNotify` 注册成功时，兜底查询从每 10 s 改为每 60 s；
   只有注册失败才保持 10 s 轮询。启动、`TaskbarCreated`、`SHChangeNotify` 事件仍即时刷新。
7. **去掉悬停 enter/leave 的逐次日志写入**（旧日志里大量 `hover enter/leave`，每次都要开关文件）。
8. **清理未使用代码**：`empty_recycle_bin`、`display_name`、`icon_rect`、`AlignGuard::label`、
   `dpi::of_window`、`test_marker`、`fill_round_rect` / `blend_icon` / `fill_min_alpha` 等。
9. **工作区只构建正式程序**：`spike/` 从 workspace 排除（源码保留作 Phase 0 证据，不再参与
   `cargo build`）；`app/Cargo.toml` 去掉未使用的 `Win32_Storage_FileSystem` 特性。
   （`windows-core`、`Win32_System_Com_StructuredStorage`、`Win32_System_Kernel`、
   `Win32_Security` 经实测仍是 `#[implement]` / `STGMEDIUM` / 异常过滤 / `CreateMutexW` 所需，保留。）

---

## 5. 验证记录

### 5.1 自动化

| 项 | 结果 |
|---|---|
| `cargo test -p recyclebin-on-taskbar` | **4 passed**：掩码四角透明/中心不透明、83 ms 线性、 中途改目标从当前值出发、相同目标不重启动画 |
| `--selftest-tray-menu` | **PASS**：4 个必需动作全部存在；7 个设置项均未在托盘菜单重复出现 |
| `--selftest-menu` | **PASS**：原生回收站右键菜单仍为 11 项（打开 / 固定到快速访问 / 清空回收站 / … / 属性） |
| `--selftest-drop` | **PASS**：`via cf-hdrop`，回收站 189 → 190 → 清理回 189 |

### 5.2 悬停动画逐帧采样（真实屏幕截图，深色主题）

在光标移入叠加层后连续截图，取底板内、图标外的像素估算 alpha（0–255）：

| 移入后时间 | 实测 alpha | 说明 |
|---|---|---|
| 0–16 ms | 0.46 | 尚未检测到（30 ms 输入轮询 + 15 ms 帧计时器） |
| 42 ms | 5.51 | 渐显中 |
| 59 ms | 8.42 | 渐显中 |
| 83 ms | 11.75 | 渐显中 |
| 100 ms | 14.27 | 接近目标 |
| 108 ms 起 | 15.54 | 稳定（目标 15/255 ≈ 5.9%，四舍五入后 15.5） |

移出后：`15.54 → 9.68 → 4.25 → 0.46`，约 83 ms 内回到透明。

几何验证（截图坐标，任务栏左上角为原点）：

- 底板差异包围盒：`x=6..49, y=4..43` → **44×40**，位于任务栏 `y=1392` 的 `1396..1435`；
- 图标亮色字形包围盒：空闲 `19×23`，悬停 `19×23` → **悬停不放大**；
- 底板四角有抗锯齿过渡，圆角 4 px。

对比图：`docs/assets/phase5_hover_compare.png`（空闲 / 渐显中 / 悬停完成）。

### 5.3 未覆盖 / 说明

- 本机开着 TranslucentTB，自动化移动光标时原生任务栏的悬停底板没有在截图中出现，
  因此**原版参数来自反编译的 XAML + UIA 实测几何**，而不是对原生悬停画面的像素采样；
  我们的实现则通过上面的逐帧截图独立验证。
- 浅色主题的 `#80FFFFFF` / `#4CFFFFFF` 来自原版 Light 字典，未在浅色桌面下逐帧截图。
- 多显示器 / 混合 DPI 未重新实测；代码按 `taskbar.dpi` 对 44×40、4 px、26 px 做等比缩放。

---

## 6. 变更文件

- `app/src/ui/hover.rs`（新增）
- `app/src/ui/mod.rs`、`theme.rs`、`surface.rs`、`recycle_overlay.rs`、`settings.rs`
- `app/src/shell/recycle_state.rs`、`context_menu.rs`
- `app/src/platform/taskbar.rs`、`dpi.rs`
- `app/src/app.rs`、`config.rs`、`selftest.rs`、`main.rs`
- `app/Cargo.toml`、`Cargo.toml`、`pack.ps1`
- `README.md`、`docs/PLAN.md`、`docs/PHASE5.md`
- `docs/assets/phase5_*.png`
