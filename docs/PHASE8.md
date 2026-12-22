# Phase 8 — v0.1.3：占用空间标签与按删除时间自动清理

> 日期：2026-12-22 · 版本：`recyclebin-on-taskbar 0.1.3`
> 范围：只实现 Feature 1、Feature 2；Feature 3（任务栏最右侧槽位）按约定另开实验分支。

---

## 1. Feature 1：图标旁显示回收站占用空间

### 数据

- 后台线程调用 `SHQueryRecycleBinW(NULL)`，一次取回 `i64NumItems` 与 `i64Size`；
  主线程通过 `BIN_RESULT_MSG` 的 `LPARAM` 收到字节数。
- `SHChangeNotify` 触发刷新，保留 60 s 兜底轮询；查询失败保持旧值。
- 空/满状态或字节数任一变化都会重排/重绘，不再只在空满变化时更新。

### 显示

- 图标固定 26 px；标签使用 `Segoe UI Variable Text`（回退 `Segoe UI`）12 px 常规字重。
- 文字用 GDI 灰度抗锯齿渲染到 32bpp DIB，再按主题色预乘 alpha；
  深色主题纯白，浅色主题 89% 黑（`#E4000000`）。
- 胶囊高度 40 px、圆角 4 px、83 ms 线性渐显不变；左右内边距 9 px，图标与标签间距 6 px。
- 标签按（文本、字号、主题）缓存，仅在变化时重新光栅化；DPI 变化时重建。
- 格式化使用 1024 进制：`0 B`、`1.0 KB`、`10 KB`、`1.0 MB`、`128 MB`、`1.0 GB`；
  小于 9.95 保留 1 位小数，否则取整；四舍五入到 1024 时进位到下一单位。
- 托盘菜单新增“显示回收站占用空间”，默认开启。

### 交互

- 热区仍是整个胶囊（图标 + 标签），点击、右键菜单、拖放删除逻辑不变。
- 任务栏靠左时仍由对齐守护抑制；Feature 3 的右侧槽位不在本版本中。

![占用空间标签](assets/phase8_size.png)

---

## 2. Feature 2：按“删除时间”保留 7/30/90 天

### 语义

- 永久删除回收站中“删除时间早于当前时间 N×24 小时”的项目；
  不按原文件的修改时间，也不按“每 N 天清空全部”。
- 托盘菜单“自动清理”提供：关闭（默认）/ 保留 7 天 / 保留 30 天 / 保留 90 天。
- 启用或更改保留天数时弹确认框；启用后每天本地时间 03:00 检查一次，
  错过（关机/睡眠）则在下次启动或唤醒后补跑。
- 首次启用从下一个计划时间开始，避免刚打开就立即删除；另有“立即清理一次…”。
- 只在程序运行时执行，不注册计划任务/服务；程序未运行不会清理。

### 实现

- 枚举：`SHGetKnownFolderItem(FOLDERID_RecycleBinFolder)` +
  `BindToHandler(BHID_EnumItems)` → `IEnumShellItems`。
- 删除时间：`IShellItem2::GetFileTime(PKEY_Recycle_DateDeleted)`；
  `PKEY_Recycle_DateDeleted = {9B174B33-40FF-11D2-A27E-00C04FC30871}, 3`。
  读不到日期的项目跳过并计数，绝不用文件修改时间代替。
- 删除：`IFileOperation`，`FOF_NO_UI`，不设 `FOF_ALLOWUNDO` / `FOFX_RECYCLEONDELETE`；
  批量排队，`IFileOperationProgressSink::PostDeleteItem` 统计成功/失败。
- 在独立 STA 工作线程执行，完成后回主线程刷新标签/空满图标；不阻塞消息循环。
- 记录 `LastCleanupDate`、`LastCleanupDeleted`、`LastCleanupFailed`；
  诊断报告与托盘菜单显示上次结果。

### 安全边界

- 只处理回收站命名空间里的 shell item，不碰原始路径或其他目录。
- 删除时间缺失、在未来、离线驱动器项目跳过；被占用文件失败后保留。
- 与用户手动清空/还原并发时，以 shell 返回为准。
- 从回收站删除是永久删除，无撤销；启用/手动执行均有确认。

---

## 3. 验证

| 项 | 结果 |
|---|---|
| `cargo test -p recyclebin-on-taskbar` | **10 passed**（新增格式化 3 项、年龄过滤/调度 3 项） |
| `--selftest-tray-menu` | **PASS**：新菜单项、自动清理选项、启用态“立即清理一次…”与上次结果均存在 |
| `--selftest-cleanup` | **PASS**：临时文件入回收站 → 枚举找到 → 用生产删除链路永久删除 → 条目数恢复 |
| 任务栏截图 | 深色主题下图标 + `19 GB` 标签正常显示；关闭“显示占用空间”后恢复 44×40 图标态 |
| 旧功能回归 | 点击/右键/拖放/悬停代码路径未改；本轮未重复做真实鼠标拖放与多 DPI 人工验收 |
| release 产物 | `recyclebin-on-taskbar.exe` 550,400 字节；便携 zip 460,329 字节 |

> 说明：自动清理的“按年龄筛选”由单元测试覆盖；集成自检只删除本次自检创建的临时项目，
> 没有对用户回收站里的真实旧项目执行自动清理。

## 4. 未包含

- Feature 3（任务栏最右侧槽位 / 注入布局模块）不在 v0.1.3 中；
- 任务栏靠左对齐仍按原策略由对齐守护处理。
