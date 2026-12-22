# Feature 3 可行性测试结果（任务栏最右侧槽位）

> 结论：**NO-GO**
>
> 实验分支：`experiment/feature3-right-slot`
>
> 基线提交：`f2bb969`（`main`，v0.1.3 之后）
>
> 测试日期：2026-12-22
>
> 状态：**实验性 / 未验证 / 不合并稳定版**

## 1. 结论摘要

本轮按 `docs/FEATURE3_RIGHT_SLOT.md` 的路线 A 做了最小注入原型，但**没有达到“让原生托盘/时钟向左让出固定槽位”这一关键目标**。

- 注入链路、build/版本门控、hook 安装与卸载可以工作；在目标 build 上，`SystemTrayFrame::MeasureOverride` 的 hook 确实被命中。
- 但在 hook 内通过 `QueryInterface` 获取 `IFrameworkElement` 失败（`0x80004002 E_NOINTERFACE`）；扩大接口子对象扫描范围后，**explorer.exe 发生崩溃**（WER：`BEX64`，`ucrtbase.dll`，`0xc0000409`，错误偏移 `0xa514e`）。
- 崩溃后任务栏短暂消失，Windows 自动重启 explorer；最终已恢复任务栏、稳定版程序和 TranslucentTB，实验注册表键已删除。
- 关键验收项第 1（精确让位）、第 3（flyout 锚点）、第 6（生命周期/无残留）均未通过或无法验证；第 2（靠左对齐）因槽位未生效而无法验证。按计划中的 go/no-go 标准，结论为 **NO-GO**。

**建议：停止 Feature 3 的继续开发与发布，不合并稳定版。** 如未来重启该方向，必须先解决“安全地取得可修改布局的 XAML 元素”这一前置问题，并在隔离虚拟机中重新做崩溃面评估。

## 2. 测试环境

| 项目 | 值 |
|---|---|
| 操作系统 | Windows 11 家庭中文版，24H2，Build **26100.1301**，x64 |
| 任务栏实现 | `C:\Windows\SystemApps\MicrosoftWindows.Client.Core_cw5n1h2txyewy\Taskbar.View.dll`，版本 **2124.16705.20.0** |
| 显示器 | 单显示器，2560×1440，主屏 `\\.\DISPLAY1` |
| DPI | 100%（`AppliedDPI=96`） |
| 任务栏对齐 | 居中（`TaskbarAl` 缺失，按代码语义视为居中） |
| 任务栏位置 | 底部；`Shell_TrayWnd` 矩形 `(0,1392)-(2560,1440)` |
| 任务栏高度 | 48 px |
| 稳定版程序 | `recyclebin-on-taskbar` v0.1.3 正在运行（PID 13504，路径 `C:\bt-target\release\recyclebin-on-taskbar.exe`） |
| TranslucentTB | 正在运行（PID 14788，2026.4.0.0） |
| 安全软件 | Windows Defender 启用；未修改安全设置，未尝试绕过 |
| 已知冲突软件 | 未发现 StartAllBack / ExplorerPatcher 进程或模块 |
| 原始应用配置 | `ShowRecycleBin=1`、`ShowBinSize=1`、`AlignGuard=1`、`CleanupDays=0` |

环境原始快照见 [environment.json](../experiments/feature3/evidence/environment.json)。

## 3. 实现/注入方式概述

实验代码全部位于 `experiments/feature3/`，不修改稳定版 `app/`：

- `helper/`：独立 helper DLL（Rust cdylib）。
  - 通过 `CreateRemoteThread(LoadLibraryW)` 注入 explorer。
  - 只接受 Windows build **26100** 且 `Taskbar.View.dll` 版本为 **2124.16705.20.0**；不匹配则 no-op 并写日志。
  - 检测 StartAllBack / ExplorerPatcher / StartIsBack；发现则 no-op。
  - 目标函数：`SystemTrayFrame::MeasureOverride`，RVA `0x73fcc`（本机版本）。
  - 前 12 字节替换为 `mov rax, detour; jmp rax`；另建 trampoline 复制原始前 14 字节后跳回 `target+14`。
  - 尝试在 hook 中取得 `IFrameworkElement`，读取原 `Margin`，把 `Right` 增加槽位宽度（100 px），以让父布局为右侧内容让位。
  - 关闭/owner 退出时：置恢复标志，触发任务栏重排，恢复原 `Margin`，还原原始字节，再 `FreeLibraryAndExitThread`。
- `ctl/`：控制器，负责写 `HKCU\Software\RecycleBinOnTaskbar\Feature3Spike`、注入 DLL、等待状态、关闭并等待 helper 卸载。
- `pdbtool/`：离线读取本机已缓存的 `Taskbar.View.pdb`，只用于开发阶段确认符号/RVA；**没有联网下载 PDB**。
- `tools/measure_taskbar.ps1`：用 UI Automation 读取任务栏元素矩形并保存截图/JSON。

> 说明：实验只实现了“注入 + hook + 尝试改 Margin”的最小原型，没有把右侧模式接入稳定版托盘菜单/配置，也没有实现 explorer 重启后的自动重新注入。
>
> 安全说明：造成 explorer 崩溃的“广泛扫描对象内所有模块指针并调用 QueryInterface”的路径，在提交的 helper 中已由 `ENABLE_WIDE_QI_SCAN = false` 默认关闭；默认只探测本 build 观察到的少量接口子对象槽位，失败即 no-op。崩溃证据来自开启该诊断路径的那一轮测试。

## 4. 验收项结果

状态只使用 `PASS / FAIL / BLOCKED / NOT TESTED`。

| # | 验收项 | 状态 | 证据/说明 |
|---|---|---|---|
| 1 | 托盘/时钟精确向左移动固定槽位 | **FAIL** | 100 px 槽位启用后，UIA 基线/最终坐标不变；helper 记录 `ActiveElements=0`，`IFrameworkElement` QI 失败。见 §5.2、§5.3 |
| 2 | 回收站图标贴任务栏最右侧、无重叠、无异常空隙 | **NOT TESTED** | 槽位未生效，未接入右侧叠加层 |
| 3 | 任务栏靠左对齐可用，不被 AlignGuard 隐藏/拦截 | **NOT TESTED** | 依赖第 1 项；未改 `TaskbarAl`，未验证右侧模式下的 AlignGuard 豁免 |
| 4 | 时钟/日期 flyout 锚点正确 | **NOT TESTED** | 槽位未生效，未打开面板验证 |
| 5 | 通知中心 flyout 锚点正确 | **NOT TESTED** | 同上 |
| 6 | 快速设置 flyout 锚点正确 | **NOT TESTED** | 同上 |
| 7 | 托盘溢出面板锚点正确 | **NOT TESTED** | 同上 |
| 8 | 开始菜单/任务视图等 shell UI 不受影响 | **NOT TESTED** | 同上 |
| 9 | 自动隐藏正常 | **NOT TESTED** | 未切换自动隐藏 |
| 10 | 独占全屏/无边框全屏正常 | **NOT TESTED** | 未运行全屏程序 |
| 11 | 100% / 125% / 150% / 200% DPI | **NOT TESTED** | 仅记录 100% 基线；未改 DPI |
| 12 | 多显示器 / 混合 DPI | **NOT TESTED** | 本机仅单显示器 |
| 13 | 任务栏在屏幕左/右/上/下 | **NOT TESTED** | 仅测试底部任务栏 |
| 14 | explorer 重启后自动恢复槽位 | **FAIL** | helper 随旧 explorer 退出；没有自动重新注入机制，必须重新执行控制器 |
| 15 | 关闭功能后撤销预留 | **BLOCKED** | 从未成功应用 Margin；hook 卸载本身已验证 |
| 16 | 正常退出后不留空白槽位 | **NOT TESTED** | 没有成功预留槽位 |
| 17 | 主程序崩溃后不留空白槽位 | **NOT TESTED** | owner 存活检测代码存在，但未执行到该场景；随后 explorer 崩溃，按安全要求停止扩大测试 |
| 18 | 重复开启/关闭稳定 | **PASS（仅 hook 生命周期）** | 多次 enable/disable 均成功还原 hook 并卸载 helper；最终 active hook 期间发生 explorer 崩溃，见第 19 项 |
| 19 | explorer 稳定性 | **FAIL** | 19:45:32 explorer 崩溃：`ucrtbase.dll`，`0xc0000409`，WER `BEX64`；任务栏短暂消失后自动恢复 |
| 20 | 点击打开回收站 | **NOT TESTED** | 未接入右侧叠加层 |
| 21 | 拖文件/文件夹到图标回收 | **NOT TESTED** | 同上 |
| 22 | 原生右键菜单 | **NOT TESTED** | 同上 |
| 23 | 悬停底板 | **NOT TESTED** | 同上 |
| 24 | 占用空间标签 | **NOT TESTED** | 同上 |
| 25 | 自动清理不受影响 | **NOT TESTED** | 未修改/未触发自动清理 |
| 26 | 与 TranslucentTB 共存 | **NOT TESTED** | TTB 全程运行且未崩溃，但右侧槽位未生效，不能据此判定共存通过 |
| 27 | StartAllBack / ExplorerPatcher 检测 | **NOT TESTED** | 检测代码已写，但本机未安装这些软件，未做真实冲突验证 |
| 28 | 关闭后 explorer 无 hook/布局残留 | **PASS** | 最终 explorer 中无 `f3helper.dll`；`Taskbar.View.dll+0x73fcc` 前 14 字节为原始 `48 89 5C 24 10 ...`；实验注册表键已删除 |
| 29 | 不修改系统安全设置、不绕过安全软件 | **PASS** | 未改 Defender/安全策略；未尝试规避拦截 |
| 30 | 安全软件拦截时停止并记录 | **NOT TESTED** | 未观察到安全软件拦截 |
| 31 | build/符号不匹配自动禁用并提示 | **NOT TESTED** | 只有目标 build，未构造不匹配环境 |

## 5. 关键证据

### 5.1 基线

UI Automation 基线（`00-baseline.json`）：

| 元素 | x | y | 宽 | 高 |
|---|---:|---:|---:|---:|
| 开始 | 950 | 1392 | 45 | 48 |
| 任务视图 | 995 | 1392 | 44 | 48 |
| 显示隐藏的图标（托盘溢出） | 2131 | 1392 | 32 | 48 |
| 时钟 | 2447 | 1392 | 73 | 48 |
| 通知 | 2520 | 1392 | 28 | 48 |
| 显示桌面 | 2548 | 1392 | 12 | 48 |

基线截图：[00-baseline.png](../experiments/feature3/evidence/00-baseline.png)

### 5.2 槽位启用后没有移动

启用 100 px 槽位后（`13-all-module-scan.json`，以及最终 `17-final-restored.json`），托盘溢出、时钟、通知、显示桌面坐标与基线一致；`ActiveElements` 始终为 0。代表性日志：

```text
[1797939862] hook installed at 0x7ff85f2f3fcc ...
[1797939862] active: width=100 owner=13504
[1797939862] measure hit #1 this=0x66a72ea0
[1797939862] apply_one: no IFrameworkElement for 0x66a72ea0
```

这说明 hook 已进入 `SystemTrayFrame::MeasureOverride`，但没有取得可写 `Margin` 的 `IFrameworkElement`，因此没有发生任何布局预留。

### 5.3 崩溃日志

最终一轮扩大接口子对象扫描后，helper 日志停在：

```text
[1797939930] helper attached pid=19128
[1797939931] hook installed at 0x7ff856d83fcc ...
[1797939931] active: width=100 owner=13504
[1797939932] measure hit #1 this=0x5f879050
[1797939932] debug QI IUnknown at +0x38: hr=0x0 out=0x5f879068
```

随后 explorer 进程 PID 从 19128 变为 29692（未由测试脚本主动重启）。Windows 事件日志：

```text
出错应用程序名称： Explorer.EXE，版本： 10.0.26100.1301
出错模块名称： ucrtbase.dll，版本： 10.0.26100.863
异常代码： 0xc0000409
错误偏移： 0x00000000000a514e
事件名称: BEX64
```

完整事件文本：[explorer-crash.txt](../experiments/feature3/evidence/explorer-crash.txt)

崩溃瞬间截图（任务栏消失、资源管理器窗口显示“正在处理…”）：[15-qi-debug.png](../experiments/feature3/evidence/15-qi-debug.png)

### 5.4 最终恢复状态

- 最终 explorer PID 29692，任务栏可见且响应正常。
- 最终 UIA 坐标与基线一致（见 `17-final-restored.json`）。
- 最终截图：[17-final-restored.png](../experiments/feature3/evidence/17-final-restored.png)
- `f3helper.dll` 不在 explorer 模块列表中。
- `Taskbar.View.dll+0x73fcc` 前 14 字节为原始字节：`48 89 5C 24 10 48 89 74 24 18 55 57 41 56`。
- 实验注册表键 `HKCU\Software\RecycleBinOnTaskbar\Feature3Spike` 已删除。
- 稳定版 v0.1.3 仍在运行（PID 13504），TranslucentTB 仍在运行（PID 14788）。

## 6. 问题与风险

1. **核心目标未实现**：没有找到安全、可靠的 `IFrameworkElement` 获取路径；`QueryInterface` 返回 `E_NOINTERFACE`，无法设置 `Margin`。
2. **explorer 崩溃风险已验证为现实风险**：在 explorer 内对候选接口指针做广泛 `QueryInterface` 调用后，explorer 以 `0xc0000409` 崩溃。即使最终能改布局，这种 in-process 崩溃会直接带走任务栏，不能作为稳定版功能发布。
3. **helper 生命周期与 explorer 绑定**：explorer 重启会卸载 helper；当前原型没有自动重新注入，无法满足“重启后恢复”。
4. **无法验证 flyout/DPI/多屏/交互回归**：槽位未生效，后续所有依赖布局的验收项都无法得到有效结论；不能把“没测”当作“通过”。
5. **固定槽位宽度与标签宽度变化**：本次没有进入叠加层适配阶段，右侧模式下的固定宽度、文字在左/图标在右等约束均未验证。

## 7. Go / No-Go 判定

按 `docs/FEATURE3_RIGHT_SLOT.md` §6，关键项第 1、2、3、6 中任意一项不过就不发布。本轮：

- 第 1 项（精确让位）：**FAIL**
- 第 2 项（靠左对齐）：**NOT TESTED**（被第 1 项阻塞）
- 第 3 项（flyout 锚点）：**NOT TESTED**（被第 1 项阻塞）
- 第 6 项（生命周期/无残留）：部分验证（hook 卸载通过），但 explorer 崩溃和无法自动恢复使整体判定为 **FAIL/未满足**

因此结论为 **NO-GO**。

**后续建议（不在本轮继续实施）：**

- 不要将当前原型合入稳定版，也不要发布实验包。
- 若未来重启：先在隔离 VM 中验证一个不依赖广泛 `QueryInterface` 扫描的、可证明安全的 XAML 元素获取方式（例如从已知 C++/WinRT 对象布局或稳定符号直接取得 `IFrameworkElement`），并加入崩溃转储/自动恢复验证。
- 在槽位真正生效前，不要投入时间做 flyout、DPI、多屏和交互回归；这些测试只有在第 1 项通过后才有意义。

## 8. 已执行的清理/恢复步骤

1. 每次测试结束/失败后，通过控制器或重启 explorer 卸载 `f3helper.dll`；最终确认 explorer 中无该模块。
2. 删除实验注册表键 `HKCU\Software\RecycleBinOnTaskbar\Feature3Spike`（包含 `Enabled`、`SlotWidth`、`OwnerPid`、`Uninstall`、`ReadyToUnload`、`HookInstalled`、`Status`、`ActiveElements`、`Hits`）。
3. 未修改 `TaskbarAl`、任务栏位置、DPI、显示器配置；最终 `TaskbarAl` 仍缺失，`TaskbarDa=0`，`ShowTaskViewButton=1`，`AppliedDPI=96`。
4. 未修改 `v0.1.3` tag、GitHub Release 或 `main` 分支；未发布新 Release。
5. 未删除用户回收站中的真实项目；本轮未执行回收站交互测试。
6. 最终重新测量任务栏坐标，确认与基线一致；稳定版 v0.1.3 与 TranslucentTB 均保持运行。

> 残留说明：`%LOCALAPPDATA%\RecycleBinOnTaskbar\feature3-helper.log` 保留为诊断日志；Windows WER 报告由系统保留。两者都不包含 hook 或布局修改。实验代码与证据只存在于实验分支。
