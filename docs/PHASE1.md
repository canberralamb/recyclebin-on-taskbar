# Phase 1 实施与验收记录（功能1 MVP）

> 日期：2026-11-27 · 环境：Windows 11 24H2 26100 · 2560×1440 100% · 深色主题
> 产物：`app/`（正式工程）· 截图：[任务栏图标](assets/phase1_taskbar_icon.png) · 日志：`%LOCALAPPDATA%\BetterTaskbar\better-taskbar.log`

---

## 1. 交付内容

| 模块 | 文件 | 说明 |
|---|---|---|
| 入口 | [main.rs](../app/src/main.rs) | 单实例、DPI、崩溃兜底、命令行开关 |
| 主控 | [app.rs](../app/src/app.rs) | 消息窗口、托盘菜单、任务栏同步、对齐守护 |
| 配置 | [config.rs](../app/src/config.rs) | `HKCU\Software\BetterTaskbar` |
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

构建：`.\build.ps1 build -p better-taskbar --release`（产物 `C:\bt-target\release\better-taskbar.exe`）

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
| 开机自启开关 | ✅ | `--set-autostart=on` 写入 `"...\better-taskbar.exe" --autostart`，`=off` 后键值删除 |
| 空/满图标切换 | ⚠️ 逻辑就绪，未实测 | 见 §5 |
| 空闲 RSS ≤ 15 MB | ⚠️ 15.9 MB（工作集） | 私有内存仅 **2.34 MB**，其余为共享系统 DLL 页 |
| 空闲 CPU ≈ 0% | ⚠️ **0.23%**（单核） | 悬停时 0.63% |

---

## 3. 资源实测（release）

| 指标 | 值 |
|---|---|
| exe 体积 | **1.87 MB** |
| 工作集 / 私有内存 | 15.96 MB / **2.34 MB** |
| 空闲 CPU（20 s 均值） | 0.234 % 单核 |
| 悬停 CPU（10 s 均值） | 0.625 % 单核 |
| GDI 对象 | 0（静态时） |
| 冷启动到图标可见 | < 300 ms |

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

## 5. 未完成 / 需人工确认

1. **空/满图标切换**：逻辑已实现（`SHQueryRecycleBinW` → 空桶/满桶图标），但实测需要把回收站清空——会删除你现有的 14 个条目，故未执行。
   验证方法：手动清空回收站，图标应变成空桶；再删一个文件，图标应变回满桶。
2. **桌面 / 第三方程序拖入**：机制与资源管理器一致（都提供 `Shell IDList Array` 或 `CF_HDROP`），但只实测了资源管理器来源。
3. **多显示器**：本机单屏；代码已按"全部任务栏"实现（`Shell_SecondaryTrayWnd` 也会建叠加层），未实测。
4. **混合 DPI**：本机 100%，未实测 150%/200%。
5. **TranslucentTB 同开**：本机未安装，未实测。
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
better-taskbar.exe                 正常启动
better-taskbar.exe --autostart     静默启动（不弹气泡，自启时使用）
better-taskbar.exe --quit          退出已运行实例
better-taskbar.exe --set-autostart=on|off
better-taskbar.exe --selftest-drop     拖放链路自检（会临时放 1 个文件并自动清理）
better-taskbar.exe --selftest-menu     右键菜单自检（不弹窗）
better-taskbar.exe --purge-test-items  清理自检遗留的测试条目
```

日志：`%LOCALAPPDATA%\BetterTaskbar\better-taskbar.log`（>512 KB 自动滚动）

---

## 7. 后续（Phase 2）接入点

- `Overlay` 已支持按 `icon_scale` 重排（Phase 3 的滑杆可直接复用）
- `poll_input` 已在悬停时运行，放大动画可挂在同一轮询里（需要平滑插值 → 改用 16 ms 帧计时器）
- 切片/放大在 `spike/s5` 已验证可行，需按 SPIKE §6.3 的结论内缩 6 px
