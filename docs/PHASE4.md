# Phase 4 — 打磨与发布（收尾记录）

> 注：本文件最初记录了"任务栏尺寸 hook"的收尾工作，该功能后来被**整体移除**
> （原因见 [PLAN.md](./PLAN.md) Phase 3）。下面只保留仍然有效的部分。
>
> 后续调整（见 [PHASE6.md](./PHASE6.md)）：设置窗口已按用户要求移除，
> 所有设置项回到托盘右键菜单；下文关于设置窗口的记录仅作历史存档。

## 1. 交付内容

| 项 | 状态 | 说明 |
|---|---|---|
| 托盘菜单自检 | ✅ | `--selftest-tray-menu` 枚举整棵菜单树并检查必需项，防止菜单项漏加/加错分支 |
| 设置窗口 | ✅ | `app/src/ui/settings.rs`，原生 Win32（无第三方 UI），所有开关集中一处 |
| 诊断导出 | ✅ | `app/src/diagnostics.rs`：系统版本 + 配置 + 任务栏几何 + 日志末尾 200 行 |
| 便携版打包 | ✅ | `pack.ps1` → `dist\recyclebin-on-taskbar-<版本>\`（exe + README + docs）与同名 zip |
| README | ✅ | 面向用户：快速开始、功能、参数表、已知限制、卸载 |
| 生命周期 | ✅ | 对齐守护 / 自启 / 托盘 / 叠加层跟随任务栏变化 |
| 中英双语 | ❌ 未做 | 目前全中文；i18n 需要给所有字符串建资源表，收益低于风险，留作后续 |
| 代码签名 | ❌ 未做 | 需要证书；便携版未签名，首次运行可能触发 SmartScreen |
| 24 h soak test | ⚠️ 未跑满 | 只做了短时观察，完整 soak 需要长时间挂机 |

## 2. 设置窗口

- 原生 Win32 子控件（`BUTTON` 的 checkbox/radio/groupbox/button），点击后把命令 ID
  转给主窗口（`RUN_COMMAND_MSG`），复用托盘菜单那套 `handle_menu`，避免两套逻辑分叉。

## 3. 改名（better-taskbar → recyclebin-on-taskbar）

| 位置 | 处理 |
|---|---|
| 可执行文件 / Cargo 包名 | `recyclebin-on-taskbar` |
| 注册表配置 | `HKCU\Software\RecycleBinOnTaskbar`（启动时从旧键一次性迁移） |
| 开机自启值 | `HKCU\...\Run\RecycleBinOnTaskbar`（从旧值迁移并指向新 exe） |
| 数据目录 | `%LOCALAPPDATA%\RecycleBinOnTaskbar\` |
| 窗口类 / 互斥体 | `RecycleBinOnTaskbar*` |

## 4. 验证记录

| 场景 | 结果 |
|---|---|
| 菜单自检 | `--selftest-tray-menu` → PASS |
| 改名的构建 | 启动后叠加层正常创建、配置已迁移、日志写到新目录 |
| 便携包 | `dist\recyclebin-on-taskbar-0.1.0\` 内 exe 直接运行可用 |
