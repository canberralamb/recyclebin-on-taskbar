# Phase 4 — 打磨与发布（收尾记录）

本轮把 Phase 3b 剩余部分和 Phase 4 一起做完，全部在本机（26100.1301 / 2560×1440 / 100% DPI）实测。

## 1. 交付内容

| 项 | 状态 | 说明 |
|---|---|---|
| 任务栏尺寸：未知 Windows 版本自动适配 | ✅ | 内置偏移表 → 注册表缓存 → **从 Microsoft 符号服务器下载 PDB 并解析**（`app/src/symbols.rs`）。下载实测 42 MB / 11 秒；解析出 `frame=0x74b90 icon_ts=0x75a34 icon_d=0x294618`，与内置表一致 |
| 多显示器 DPI | ✅（有限） | 取 `Shell_TrayWnd` 的 DPI 并换算；检测到 `Shell_SecondaryTrayWnd` DPI 不同时如实记日志。混合 DPI 下按主任务栏换算，已在 README/PLAN 标注限制 |
| 托盘菜单缺失项（用户反馈） | ✅ 已定位并修复 | 根因不是代码：当时运行的是 18:55 的旧 exe。新增 `--selftest-tray-menu` 自检，枚举菜单树并检查必需项，避免"菜单项漏加/加错分支"再次发生 |
| 设置窗口 | ✅ | `app/src/ui/settings.rs`，原生 Win32（无第三方 UI），所有开关集中一处，点击即生效 |
| 诊断导出 | ✅ | `app/src/diagnostics.rs`，输出配置 + 任务栏几何 + 注入状态 + 符号缓存 + 日志末尾 200 行 |
| 便携版打包 | ✅ | `pack.ps1` → `dist\better-taskbar-<版本>\`（exe + tbhook.dll + README + docs）与同名 zip（约 0.5 MB） |
| README | ✅ | 面向用户：快速开始、功能、参数表、已知限制、卸载 |
| 退出/重启生命周期 | ✅ | 启动按配置恢复倍率；正常退出把任务栏还原为系统尺寸并卸载 DLL；explorer 重启后自动重装 |
| 中英双语 | ❌ 未做 | 目前全中文；i18n 需要给所有字符串建资源表，收益低于风险，明确留作后续 |
| 代码签名 | ❌ 未做 | 需要证书；便携版未签名，首次运行可能触发 SmartScreen |
| 24 h soak test | ⚠️ 未跑满 | 只做了短时观察（句柄/私有内存无异常增长），完整 soak 需要长时间挂机 |

## 2. 关键实现点

### 2.1 符号解析（hybrid）

```
内置偏移表（已知 build）
   ↓ 未命中
注册表缓存（CacheVersion 与当前版本一致）
   ↓ 未命中
PDB：读 Taskbar.View.dll 的 PE 调试目录取 GUID+Age
     → https://msdl.microsoft.com/download/symbols/<pdb>/<key>/<pdb>
     → 纯 Rust `pdb` crate 解析 public symbol（符号名是 mangled 的）
     → 写回注册表缓存
```

- 本机**没有** `symsrv.dll`，所以不能用 dbghelp 的符号服务器路径；改用 WinHTTP 自己下载。
- 符号匹配用"名字片段 + 枚举后缀"，见 `symbols.rs` 里 `SYM_FRAME` / `SYM_ICON_TS` / `SYM_ICON_D`。
  早期用 `@@SAN` 片段时 `@@SANN`（double 版）会被误匹配成枚举版，已修。
- GUI 里遇到未知 build 会弹窗征求同意（用户选的 hybrid 策略）；命令行 `--taskbar-scale=` 直接联网。

### 2.2 设置窗口

- 原生 Win32 子控件（`BUTTON` 的 checkbox/radio/groupbox/button），
  点击后把命令 ID 转给主窗口（`RUN_COMMAND_MSG`），复用托盘菜单那套 `handle_menu`，
  避免两套逻辑分叉；随后自己按配置刷新勾选状态。

### 2.3 生命周期

| 时机 | 行为 |
|---|---|
| 程序启动 | 若配置里倍率 ≠ 1.0，自动重新注入并生效（explorer 可能在这期间重启过） |
| 托盘/设置里改倍率 | 已注入则只更新注册表，DLL 内部 200 ms 轮询后重排 |
| 选 1.0x | 还原补丁 → 卸载 DLL → 触发重排 → 任务栏回到 48 px |
| 正常退出 | 同"选 1.0x"，保证用户关掉程序后系统回到原状 |
| explorer 重启 | 收到 `TaskbarCreated` 后按配置重装 |
| 进程被强杀 | hook 会留在 explorer 里；再运行一次并选 1.0x 即可还原 |

## 3. 验证记录

| 场景 | 结果 |
|---|---|
| 内置表路径（本机版本） | 1.25x → 60 px，1.5x → 72 px，0.8x → 38 px，1.0x → 48 px |
| 缓存/PDB 解析路径（临时禁用内置表） | 解析出同一组 RVA，注入后 60 px |
| 纯下载路径（清空符号缓存） | 42 MB / 11 秒，解析后注入成功 |
| 启动恢复 | 配置 1.5x，启动后任务栏 72 px |
| 正常退出 | 卸载 DLL、任务栏 48 px、explorer 内无 `tbhook.dll` 残留 |
| 菜单自检 | `--selftest-tray-menu` → PASS（含"任务栏尺寸""回收站图标缩放""设置…""导出诊断…"） |
| 便携包 | `dist\better-taskbar-0.1.0\` 内 exe + dll 直接运行可用 |

## 4. 后续可选

1. 中英双语（资源表 + 运行时切换）。
2. 代码签名 / SmartScreen 信誉。
3. 24 h soak：长时间运行后检查句柄、GDI 对象、私有内存。
4. 与 TranslucentTB 的自动化回归（切换动态模式后确认图标与背景）。
