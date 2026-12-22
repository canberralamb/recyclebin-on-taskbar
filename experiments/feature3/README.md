# Feature 3 spike 实验代码

> **实验性 / 未验证 / 不合并稳定版**
>
> 结论见 [docs/FEATURE3_SPIKE_RESULTS.md](../../docs/FEATURE3_SPIKE_RESULTS.md)：**NO-GO**。

本目录是 Feature 3“任务栏最右侧槽位”的最小注入原型，仅用于受控测试，不是可发布功能。

## 组件

- `helper/`：注入 explorer 的 helper DLL。目标固定为 Windows 11 build 26100 + `Taskbar.View.dll` 2124.16705.20.0。
- `ctl/`：注入/关闭/状态控制器。
- `pdbtool/`：离线读取本机已缓存 PDB 的开发工具；不联网下载符号。
- `tools/measure_taskbar.ps1`：UI Automation 测量任务栏元素位置并截图。
- `evidence/`：本轮关键日志、截图、环境快照和崩溃事件。

## 构建（离线）

```powershell
$env:Path = "$env:USERPROFILE\.cargo\bin;$env:Path"
$env:CARGO_TARGET_DIR = 'C:\bt-target\f3-helper'
cargo build --offline --manifest-path experiments/feature3/helper/Cargo.toml --release
$env:CARGO_TARGET_DIR = 'C:\bt-target\f3-ctl'
cargo build --offline --manifest-path experiments/feature3/ctl/Cargo.toml --release
```

## 使用（仅限受控测试环境）

```powershell
# 1. 先记录任务栏基线；owner_pid 必须是会持续运行的主程序 PID
.\experiments\feature3\tools\measure_taskbar.ps1 -Label baseline

# 2. 显式开启；默认关闭，只有此命令才注入
& 'C:\bt-target\f3-ctl\release\f3ctl.exe' enable `
  'C:\bt-target\f3-helper\release\f3helper.dll' <owner_pid> 100

# 3. 查看状态
& 'C:\bt-target\f3-ctl\release\f3ctl.exe' status

# 4. 关闭并等待 helper 卸载
& 'C:\bt-target\f3-ctl\release\f3ctl.exe' disable
```

如果 explorer 崩溃、任务栏消失或安全软件拦截：**立即停止测试**，先恢复 explorer/任务栏，再记录事件；不要继续扩大测试范围。

## 已知失败点

- hook 能命中 `SystemTrayFrame::MeasureOverride`，但原型没有安全取得 `IFrameworkElement`，槽位未生效。
- 扩大接口子对象扫描后 explorer 发生 `0xc0000409`（`ucrtbase.dll`）崩溃；因此本轮停止并判定 NO-GO。
