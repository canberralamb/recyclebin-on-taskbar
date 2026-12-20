# Phase 7 — 修复首次启动后悬停图标光标一直转圈

> 日期：2026-12-21 · 版本：`recyclebin-on-taskbar 0.1.2`
> 前置记录：[PHASE6.md](./PHASE6.md)（菜单最终方案）；悬停动画与性能优化保持不变

---

## 1. 现象

每次首次启动程序后，把鼠标移到任务栏左侧的回收站图标上，光标会变成
**箭头 + 转圈**（Windows 的「后台工作中」光标）并一直转；左键或右键点击一次图标后，
光标才恢复正常箭头，之后也不再出现。

## 2. 定位过程

用 `GetCursorInfo` 在叠加层上采样光标句柄：

| 采样点 | `hCursor` | 系统光标 |
|---|---|---|
| 光标在叠加层上（修复前） | `0x10019` | `IDC_APPSTARTING`（箭头 + 转圈） |
| 在 `WM_SETCURSOR` 里 `SetCursor(IDC_ARROW)` 之后立刻查询 | `0x10003` | `IDC_ARROW` |
| 光标在其它窗口上 | 随窗口而变（如 Chrome 里是 `IDC_IBEAM`） | 正常 |

- 进程 `Responding=True`，悬停期间 CPU 约 1.2%（单核），`SendMessageTimeout` 正常返回
  → **不是界面线程卡死**；
- 在 `WM_SETCURSOR` 里显式 `SetCursor` 后句柄已经是箭头，但处理函数返回后又被系统改回
  `IDC_APPSTARTING` → 是系统在覆盖光标，而不是窗口过程设错；
- 用最小 Win32 窗口复现：新建的弹出窗口在启动后最初几秒悬停同样是 `IDC_APPSTARTING`，
  约 4–5 秒后或点击一次后自动变回箭头。

**根因**：Windows 给由 shell 启动的 GUI 进程设置的**启动反馈光标**
（`STARTUPINFO` 的 `STARTF_FORCEONFEEDBACK`，即「后台工作中」箭头 + 转圈）。
按微软文档，系统在进程**第一次调用 `GetMessage`** 后关闭反馈光标；但反馈状态是
shell 在 `CreateProcess` 之后**异步**设置的，进程内第一次 `GetMessage` 可能早于它生效，
此后系统不再理会后续调用，反馈光标只能等兜底超时（实测约 3–5 s）才消失。
本程序在进入消息循环前就装了 250 ms 定时器，`GetMessage` 每次都被定时器消息立即唤醒、
从未真正阻塞等待输入，进一步延长了反馈状态。点击图标会产生真实输入，反馈光标随即结束
——与「点一次之后就不转了」完全吻合。

## 3. 修复

| 位置 | 改动 |
|---|---|
| `app/src/app.rs` `dismiss_startup_feedback()` | 向本线程投递一条 `WM_NULL`，再用 `GetMessage(…, WM_NULL, WM_NULL)` 只取出它，主动告知系统「启动完成」，立刻结束启动反馈光标（仅 `PeekMessage` 不够，必须真正调用 `GetMessage`；过滤 `WM_NULL` 避免误吞其它待处理消息；投递失败则不调用，避免阻塞） |
| `app/src/app.rs` `run()` / `on_tick()` | 进入 `GetMessage` 主循环前调用一次；启动后的前 24 个 tick（24 × 250 ms ≈ 6 s）每个 tick 再调用一次，覆盖 shell 异步设置反馈光标的竞态窗口 |
| `app/src/ui/recycle_overlay.rs` `fix_busy_cursor()` | 每个 tick 检查：光标在叠加层上且当前句柄仍是 `IDC_APPSTARTING` 时，主动 `SetCursor(IDC_ARROW)`；用于「叠加层在静止的光标下方出现、没有新的 `WM_SETCURSOR`」的情况 |
| `app/src/ui/recycle_overlay.rs` | 叠加层窗口类设置 `hCursor = IDC_ARROW`；`WM_SETCURSOR` 中显式 `SetCursor(IDC_ARROW)` 并返回 `TRUE`，不再交给 `DefWindowProc` 的默认处理 |
| `app/src/app.rs`、`app/src/shell/context_menu.rs` | 消息窗口、菜单宿主窗口的 `WNDCLASSW` 同样设置标准箭头光标 |

版本号保持 **0.1.2**，未改动任何菜单、动画或性能参数。

## 4. 验证

| 项 | 结果 |
|---|---|
| 启动后立刻把光标移到图标上，每 100 ms 采样 25 次，连续 3 次启动 | 每次均为 `ARROW` × 24、`IBEAM` × 1（首次采样早于 `WM_SETCURSOR` 到达），**无 `APPSTARTING`** |
| 光标先停在图标位置再启动（叠加层在光标下方出现），连续 3 次启动 | 每次均为 `ARROW` × 25，**无 `APPSTARTING`** |
| 启动后等待 8 s 再悬停 | `ARROW` |
| 移开再移回图标 | `ARROW` |
| 悬停底板截图 | 44×40 圆角底板正常渐显（`docs/assets/phase7_hover.png`） |
| `cargo test -p recyclebin-on-taskbar` | **4 passed** |
| `--selftest-tray-menu` / `--selftest-menu` / `--selftest-drop` | 全部 **PASS** |
| release 产物 | `recyclebin-on-taskbar.exe` **464,896 字节**；zip **396,848 字节** |

## 5. 未变部分

- 悬停动画：83 ms 线性渐显/渐隐、44×40 底板、4 px 圆角、固定 26 px 图标（见 PHASE5）；
- 托盘右键菜单包含全部设置项，无独立设置窗口（见 PHASE6）；
- 性能优化、原生右键菜单、拖放删除、空/满图标、全屏自动隐藏、对齐守护均未改动。
