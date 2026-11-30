# Phase 1 实施与验收记录（功能1 MVP）

> 日期：2026-11-27 · 环境：Windows 11 24H2 26100 · 2560×1440 100% · 深色主题
> 产物：`app/`（正式工程）· 截图：[任务栏图标](assets/phase1_taskbar_icon.png) · 日志：`%LOCALAPPDATA%\RecycleBinOnTaskbar\recyclebin-on-taskbar.log`

---

## 1. 交付内容

| 模块 | 文件 | 说明 |
|---|---|---|
| 入口 | [main.rs](../app/src/main.rs) | 单实例、DPI、崩溃兜底、命令行开关 |
| 主控 | [app.rs](../app/src/app.rs) | 消息窗口、托盘菜单、任务栏同步、对齐守护 |
| 配置 | [config.rs](../app/src/config.rs) | `HKCU\Software\RecycleBinOnTaskbar` |
| 托盘 | [tray.rs](../app/src/tray.rs) | 图标 + 气泡 |
| 任务栏 | [taskbar.rs](../app/src/platform/taskbar.rs) | 主/副屏发现、几何、自动隐藏判定 |
| 自启 | [startup.rs](../app/src/platform/startup.rs) | Run 键开关 |
| 渲染 | [surface.rs](../app/src/ui/surface.rs) | 32bpp 预乘 BGRA + `UpdateLayeredWindow` |
| 叠加层 | [recycle_overlay.rs](../app/src/ui/recycle_overlay.rs) | 绘制、悬停、点击、右键、拖放 |
| 主题 | [theme.rs](../app/src/ui/theme.rs) | 深浅色 + 强调色 |
| 回收站 | [recycle_state.rs](../app/src/shell/recycle_state.rs) | 状态查询、空/满图标 |
| 菜单 | [context_menu.rs](../app/src/shell/context_menu.rs) | 原生 `IContextMenu` |
| 拖放 | [drop_target.rs](../app/src/shell/drop_target.rs) | `IDropTarget` → `IFileOperation` |
| 自检 | [selftest.rs](../app/src/selftest.rs) | 无界面验收（drop/menu/purge） |

构建：`.\build.ps1 build -p recyclebin-on-taskbar --release`（产物 `C:\bt-target\release\recyclebin-on-taskbar.exe`）

---

## 2. 验收结果（对照 PLAN §8 Phase 1）

| 验收项 | 结果 | 证据 |
|---|---|---|
| 启动即生效 | ✅ | 启动后 1 个叠加层出现在 `(6,1400) 32×32`，截图见上 |
| 拖入可删除（真实拖拽） | ✅ | 资源管理器真实拖拽 → 日志 `拖放回收成功 via shell-item-array`，文件消失，回收站 14→15 |
| 拖入可删除（CF_HDROP 来源） | ✅ | `--selftest-drop` → `via cf-hdrop`，结论 PASS |
| 点击打开 | ✅ | 合成点击 → 日志 `点击回收站图标 -> 打开` → "回收站" 窗口出现 |
| 右键原生菜单 | ✅ | 11 项，含图标：打开 / 固定到快速访问 / 清空回收站 / 恢复误删文件▶ / 固定到开始 / 创建快捷方式 / 属性 |
| explorer 重启后恢复 | ✅ | kill explorer → 日志 `任务栏 656146 消失，移除叠加层` → `收到 TaskbarCreated` → 为新 hwnd `198872` 重建叠加层 |
| 开机自启开关 | ✅ | `--set-autostart=on` 写入 `"...\recyclebin-on-taskbar.exe" --autostart`，`=off` 后键值删除 |
| 空/满图标切换 | ⚠️ 逻辑就绪，未实测 | 见 §5 |
| 空闲 RSS ≤ 15 MB | ⚠️ 15.9 MB（工作集） | 私有内存仅 **2.34 MB**，其余为共享系统 DLL 页 |
| 空闲 CPU ≈ 0% | ⚠️ **0.23%**（单核） | 悬停时 0.63% |

---

## 3. 资源实测（release）

| 指标 | 值 |
|---|---|
| exe 体积 | **422 KB**（`opt-level=z` + `lto=fat` + `strip`） |
| 工作集 / 私有内存 | 15.5 MB / **2.2 MB** |
| 空闲 CPU（12–20 s 均值） | **≈0 %**（采样 0 ms） |
| 悬停 CPU（10 s 均值） | 0.63 % 单核 |
| GDI 对象 | 0（静态时） |
| 冷启动到图标可见 | **20 ms**（原 11 200 ms，见 §4.5） |

> 空闲 CPU 来源：250 ms 几何巡检 + 每 10 s 一次全量枚举；悬停时额外启用 30 ms 输入轮询。
> 已比首版（0.94%）降低 4 倍：全量枚举从 2 s 放宽到 10 s，快速轮询改为"光标靠近任务栏才启用"。

---

## 4. 本轮踩到的 6 个真实问题（都已修）

| # | 现象 | 根因 | 修复 |
|---|---|---|---|
| 1 | 任务栏枚举到 0 个 | Win11 24H2 上 `Shell_TrayWnd` **不出现在 `EnumWindows`** 结果（`FindWindow` 能找到） | 主任务栏改 `FindWindowW`，副屏才用枚举 |
| 2 | `RegisterDragDrop` 失败 | 未调用 `OleInitialize` | 入口初始化 OLE |
| 3 | 悬停不亮 | 光标一次性跳到图标后静止 → 没有 `WM_MOUSEMOVE` | `WM_SETCURSOR` + 光标轮询 |
| 4 | 点击/右键完全无反应 | 分层 `WS_EX_NOACTIVATE` 窗口在本机**收不到按钮消息**（命中测试正常，`WM_NCHITTEST`/`WM_SETCURSOR` 有） | `GetAsyncKeyState` 轮询按键边沿 |
| 5 | 右键菜单一片空白 | shell 菜单是 owner-draw；且没有可激活的前台 owner，`WM_DRAWITEM` 不投递 | 新建隐藏但**可激活**的菜单宿主窗口 + `IContextMenu2::HandleMenuMsg` 转发 |
| 6 | 中文源码被写坏 | 用 `Get-Content \| Set-Content` 往返（PS 5.1 按 ANSI 读 UTF-8） | 只用编辑器工具改源码；PS 脚本里读写文件用 `[IO.File]::ReadAllText(..., UTF8)` |

**架构层面的收获**：叠加层不能依赖窗口消息做交互，**光标/按键轮询才是可靠底座**（正好与 PLAN §6.8 的"分级采样"一致）。窗口消息仅用于命中测试与光标样式。

---

## 4.5 追加修复：TranslucentTB 亚克力盖住图标（2026-11-28）

### 现象
开启 TTB（桌面=模糊、最大化=亚克力）后，任务栏最左侧的回收站图标看起来"在任务栏图层下方、被模糊/亚克力罩住"。

### 排查结论
不是模糊效果作用到我们窗口，而是 **z 序**问题：

1. 我们的叠加层与 `Shell_TrayWnd` 都是 `WS_EX_TOPMOST`。
2. 只要有人把**任务栏**重新提到 topmost 顶端（TTB 重新应用效果 / explorer 重启竞态 / 某些"保持在最上层"行为），任务栏连同它的 blur/亚克力就会**盖住**我们的图标。
3. 复现（对任务栏执行 `SetWindowPos(tb, HWND_TOPMOST, …)`）后立刻出现用户描述的画面：

| 指标 | 正常 | 被盖住 |
|---|---|---|
| 图标区域最大亮度 | 250 | **83** |
| 锐度（相邻像素梯度均值） | 39.9 | **3.65** |
| `WindowFromPoint(22,1414)` | 叠加层 | **`Shell_TrayWnd`** |

对照修复后的三态截图：[空闲/blur](assets/ttb_fix_idle.png)、[悬停](assets/ttb_fix_hover.png)、[最大化/亚克力](assets/ttb_fix_acrylic.png) —— 图标均清晰。

### 修复
- `SetWinEventHook(EVENT_OBJECT_REORDER)` 即时感知 z 序变化 → 投递消息 → 发现任务栏在自己之上就 `SetWindowPos(overlay, HWND_TOPMOST, …)` 并重绘；
- 250 ms 巡检 + 光标在图标上时 30 ms 轮询作为兜底；
- 关键实测坑：`SetWindowPos(overlay, hWndInsertAfter = 任务栏, …)` **返回成功但不移动窗口**，必须用 `HWND_TOPMOST`。

### 验证
| 项 | 结果 |
|---|---|
| 单次抢 topmost | 100 ms 内自动恢复（日志 `任务栏曾被提到上层，已重新置顶叠加层`） |
| 每 200 ms 抢一次、持续 10 s（人为对抗） | 可见率 **100 %**，期间 CPU 1.09 % 单核 |
| 空闲 CPU（加钩子后，15 s） | **0 ms（≈0 %）** |
| 线程数 / 私有内存 | 7 / 2.23 MB |
| 拖放链路回归 | `--selftest-drop` PASS，回收站 16→17→清理回 16 |

### 顺带修掉的两个 Phase 1 缺陷

**① 启动 11 秒白屏**：排查时发现日志里"启动 → 显示图标"之间隔了 11–12 秒。原因是 `SHQueryRecycleBinW(NULL)` 会遍历所有驱动器，机械盘休眠/刚开机时要等盘转起来，而它被放在消息循环里同步调用。
改为：图标先用"满"状态立即显示，回收站状态放到后台线程查询后 `PostMessage` 回主线程更新。实测启动到图标出现从 **11 200 ms 降到 20 ms**。

**② release 优化配置从未生效**：`[profile.release]` 写在了 `app/Cargo.toml`，但 Cargo 在 workspace 里会忽略成员 crate 的 profile（一直有 warning 提示忽略了它）。移到根 `Cargo.toml` 后，`opt-level=z + lto=fat + strip` 才真正应用，exe 从 **1.93 MB 降到 422 KB**。

---

## 5. 未完成 / 需人工确认
1. **空/满图标切换**：逻辑已实现（`SHQueryRecycleBinW` → 空桶/满桶图标），但实测需要把回收站清空——会删除你现有的 14 个条目，故未执行。
   验证方法：手动清空回收站，图标应变成空桶；再删一个文件，图标应变回满桶。
2. **桌面 / 第三方程序拖入**：机制与资源管理器一致（都提供 `Shell IDList Array` 或 `CF_HDROP`），但只实测了资源管理器来源。
3. **多显示器**：本机单屏；代码已按"全部任务栏"实现（`Shell_SecondaryTrayWnd` 也会建叠加层），未实测。
4. **混合 DPI**：本机 100%，未实测 150%/200%。
5. **TranslucentTB 同开**：已完成修复与验证（见 §4.5）。TTB 2026.4.0，桌面=模糊、最大化=亚克力，图标清晰、可点击、可拖放。
6. **左对齐抑制**：任务栏靠左时自动隐藏图标并弹气泡提示，未实测（需改系统设置）。

---

## 6. 使用说明

托盘图标（回收站形状）右键菜单：

| 菜单项 | 作用 |
|---|---|
| 显示回收站图标 | 开关任务栏图标 |
| 开机自启 | 写入/删除 HKCU Run 项 |
| 任务栏对齐守护 | 关闭 / 提示 / 自动修复 |
| 立即设置任务栏居中… | 写 `TaskbarAl=1`，可一键重启资源管理器 |
| 打开回收站 / 重启资源管理器 / 打开日志文件夹 | 维护 |
| 关于 / 退出 | — |

命令行开关：

```
recyclebin-on-taskbar.exe                 正常启动
recyclebin-on-taskbar.exe --autostart     静默启动（不弹气泡，自启时使用）
recyclebin-on-taskbar.exe --quit          退出已运行实例
recyclebin-on-taskbar.exe --set-autostart=on|off
recyclebin-on-taskbar.exe --selftest-drop     拖放链路自检（会临时放 1 个文件并自动清理）
recyclebin-on-taskbar.exe --selftest-menu     右键菜单自检（不弹窗）
recyclebin-on-taskbar.exe --purge-test-items  清理自检遗留的测试条目
```

日志：`%LOCALAPPDATA%\RecycleBinOnTaskbar\recyclebin-on-taskbar.log`（>512 KB 自动滚动）

---

## 7. 后续（Phase 2）接入点

- `Overlay` 已支持按 `icon_scale` 重排（Phase 3 的滑杆可直接复用）
- `poll_input` 已在悬停时运行，放大动画可挂在同一轮询里（需要平滑插值 → 改用 16 ms 帧计时器）
- 切片/放大在 `spike/s5` 已验证可行，需按 SPIKE §6.3 的结论内缩 6 px
