# recyclebin-on-taskbar

把**回收站**放到 Windows 11 任务栏最左侧（像 macOS 的废纸篓），保留原生交互：
点击打开、拖文件进去删除、空/满两种图标、原生右键菜单。

便携版：解压后直接运行 `recyclebin-on-taskbar.exe`，不需要安装、不需要管理员权限，
**不注入 explorer、不改系统设置**。

---

## 快速开始

1. 解压 `recyclebin-on-taskbar-<版本>-x64.zip`。
2. 双击 `recyclebin-on-taskbar.exe`。
3. 托盘出现图标后，**右键**它即可打开菜单。

> 图标要嵌在「居中」任务栏的最左侧。若检测到任务栏被改成「靠左」，
> 程序会按「对齐守护」的设置提示或自动改回居中。

## 功能

### 回收站图标（核心）

- 点击 = 打开回收站。
- 把文件/文件夹拖到这个图标上 = 删除到回收站（走 shell 原生语义，支持撤销）。
- 图标区分空/满两种状态，状态变化会即时刷新。
- 右键 = 原生回收站右键菜单（打开、清空、属性…）。
- 托盘菜单可临时隐藏图标（`显示回收站图标`）。
- 开启无边框全屏程序（游戏、全屏视频等）时自动隐藏图标，退出全屏后自动恢复。

### 对齐守护

任务栏被设为「靠左」时图标会和系统图标挤在一起，因此：

- `关闭`：不处理；
- `提示`（默认）：弹提示，并临时隐藏图标；
- `自动修复`：直接把任务栏改回居中（需重启 explorer 生效，菜单里有「立即设置任务栏居中…」）。

### 其它

- **开机自启**（写 `HKCU\...\Run`，不需要管理员）。
- **设置窗口**：托盘菜单 → `设置…`。
- **诊断导出**：托盘菜单 → `导出诊断…`，生成一个文本文件（系统版本 + 配置 +
  任务栏几何 + 日志末尾），反馈问题时直接附上。

## 命令行参数

| 参数 | 说明 |
|---|---|
| `--autostart` | 由开机自启调用（静默启动） |
| `--quit` | 让正在运行的实例退出 |
| `--set-autostart=0/1` | 直接开关开机自启 |
| `--open-settings` | 让正在运行的实例打开设置窗口 |
| `--export-diagnostics` | 让正在运行的实例导出诊断文件 |
| `--selftest-tray-menu` | 打印托盘菜单结构并检查必需项（开发用） |
| `--selftest-menu` / `--selftest-drop` | 检查原生右键菜单 / 拖放链路（开发用） |

## 已知限制

- 只支持 **Windows 11**；任务栏必须**居中**。
- 只做「回收站放到任务栏」这一件事：**不提供**任务栏尺寸 / 图标缩放 / Dock 放大动画
  （尺寸调节做过又移除了，原因见 [docs/PLAN.md](./docs/PLAN.md) Phase 3）。
- 与 TranslucentTB 等任务栏美化工具天然共存：本程序只画自己的分层窗口，
  不注入、不改任务栏本身。

## 卸载

1. 托盘菜单 → `退出`。
2. 删除整个程序目录。
3. 如需清干净：删除 `HKCU\Software\RecycleBinOnTaskbar`，
   以及 `HKCU\Software\Microsoft\Windows\CurrentVersion\Run\RecycleBinOnTaskbar`（若开过自启）。

## 从源码构建

```powershell
# 需要 rustup（stable-x86_64-pc-windows-gnu）与 WinLibs mingw64
.\build.ps1 build --release      # 产物在 C:\bt-target\release
.\pack.ps1                       # 打包到 dist\recyclebin-on-taskbar-<版本>-x64.zip
```

| 目录 | 说明 |
|---|---|
| `app/` | 主程序（托盘、回收站叠加层、设置窗口、诊断） |
| `docs/` | 设计与阶段记录（[PLAN.md](./docs/PLAN.md)、[PHASE1.md](./docs/PHASE1.md)、[PHASE4.md](./docs/PHASE4.md)） |
