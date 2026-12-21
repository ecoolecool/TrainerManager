# TrainerManager Rust 便携版重构 — 第 1 阶段契约

> 目标：把单文件 C# WinForms 应用（v5.33，约 4800 行 `TrainerManager.cs`，.NET Framework 4.8）
> 重构为 Rust 多 Crate 工作区桌面应用，**严格保持绿色便携版形态**（免安装、解压即用、不写注册表）。
> 本文档是第 1 阶段交付：模块映射、便携目录结构、Crate 依赖、命名管道 JSON Schema、
> WebView2 postMessage 协议与 `pf.*` 权限边界。后续阶段以本文档为契约实现。

---

## 1. 三个高危坑与对策

### 坑 1：UAC / 提权清单（app.manifest）——"Rust 没有 /win32manifest 这道自动工序"

- **现象/根因**：
  1. C# 编译时用 `/win32manifest:app.manifest` 自动把清单嵌进 PE；Rust 侧没有这道工序，
     必须靠 `winres` / `embed-resource` + `.rc` 显式嵌入。**漏嵌或只嵌了一个二进制**，
     就会出现：200% 缩放下系统 DPI 不感知导致发糊、`darkMode` 声明丢失、
     受支持 OS 声明丢失（Win7 兼容提示异常）。
  2. 更隐蔽的是**提权身份不一致对便携目录与管道的影响**：原版有"以管理员运行"勾选
     （启动修改器用），若主程序自身也被提权，则配置/备份链由管理员身份写入，
     ACL 属主变成 Administrators，之后非提权运行**写不进去**——表现为"配置偶尔丢失"
     或误判"目录只读"降级；同理，提权实例创建的命名管道默认 DACL 不允许非提权进程
     连接，CLI/外部 Agent 通道在混合提权场景**静默断联**。
- **对策（新架构硬性规定）**：
  - 清单统一：`asInvoker`（显式声明）+ `PerMonitorV2`（替代原 `dpiAware=true`）+
    `darkMode enabled` + 原有 4 个 supportedOS GUID + `longPathAware`；
    由 `tm-platform/build.rs` 用 `embed-resource` 嵌入，唯一出处，禁止手写第二份。
  - **主程序永不提权**；提权只发生在"启动修改器进程"这一个动作上
    （`ShellExecuteW` + `runas` 动词，UAC 弹窗只针对修改器），与原版勾选行为等价。
  - 命名管道创建时显式设置 DACL：允许当前用户交互会话（含同用户提权实例），
    管道名按便携根哈希派生（见 §5），混合提权下仍可发现并连接。
  - 配置写入一律"临时文件 + `MoveFileEx(REPLACE_EXISTING)` 原子替换"；
    写失败走备份回退链并**显式提示**，绝不静默丢配置。

### 坑 2：便携目录写权限 / WebView2 缓存隔离——"user_data_folder 不是纯缓存"

- **现象/根因**：
  1. WebView2 的 `user_data_folder` 内含**浏览器进程单例锁**与会话数据。两个实例
     （多开是需求）若共用同一目录（默认落 exe 目录或 `%LOCALAPPDATA%`），第二个实例
     `CreateCoreWebView2Environment` 直接失败；必须按便携根哈希隔离
     （`cache/webview2_<hash8>/`）。
  2. 便携目录只读时（U 盘写保护、光盘模拟、受保护共享），WebView2 初始化**硬失败**
     并可能拖死主程序；退出时若不杀浏览器进程、不清锁文件，下次启动报"文件夹被占用"。
  3. 不能假设 WebView2 Runtime 必装（Win7 / 精简系统），缺失时要有降级路径。
- **对策**：
  - 每实例 `user_data_folder = cache/webview2_<hash8>/`（hash8 规则同 §5），
    跨目录多开互不抢占。
  - 启动时探测 `data/` 可写性（建删临时文件）；只读则进入**只读模式**：
    设置页降级为原生面板、WebView2 面板只读打开或提示，配置回退链只读不写。
  - WebView2 面板**按需打开**（目录设置/手动封面/规则编辑），退出时
    `Close()` + 杀子进程 + 清理本实例临时锁；Runtime 缺失时提示安装或降级原生面板，
    默认**不**捆绑 Fixed Version Runtime（保小包体），`build.ps1` 提供可选开关。

### 坑 3：FLiNG/Steam 网络抓取与 Direct2D 渲染线程解耦——"别把原版 UI 线程阻塞换成数据竞争崩溃"

- **现象/根因**：
  1. 原版痛点是网络 IO 在 UI 线程同步等待。Rust 里最常见的"修复"是把 reqwest 回调
     直接塞进渲染循环或跨线程改 UI 状态：轻则冻结（又回到同步等待），重则
     **设备丢失崩溃**（DXGI_ERROR_DEVICE_REMOVED 后回调里摸已失效的 D2D 资源）。
  2. COM 套间约束：D2D/DWrite/Composition 与 WebView2 都必须在**有消息泵的主线程**
     创建与使用，不能把 HWND/设备搬到 tokio 工作线程；WebView2 子窗口更不能挂到
     渲染线程的 HWND 上。
  3. Steam 限流（429）/FLiNG 慢响应会让"重试"蔓延进帧预算，掉帧、无响应。
- **对策（线程模型硬性规定，见 §4.3）**：
  - 网络抓取/下载只存在于 **tokio 工作线程**，产出不可变 `Result<T>`；
    UI/渲染线程经 `crossbeam` 通道消费快照并应用到视图模型，**永不反向阻塞**。
  - 设备丢失只触发 D2D 资源重建（渲染线程内部），不触碰网络层；网络重试走独立
    退避队列，与渲染帧完全解耦。
  - WebView2 宿主固定在主线程消息泵上；常驻界面（卡片/网格/列表/徽章）**不拉
    WebView**，纯 D2D+Composition 渲染。

---

## 2. 模块映射表（C# 4800 行 → Cargo workspace）

行号以 `D:\Trainer\TrainerManager.cs`（v5.33）为准。"去向"为 `crate::module`。

| # | C# 方法/区域（行号） | 原职责 | 去向 | 迁移要点 |
|---|---|---|---|---|
| 1 | `LoadDir/ChangeDir/SaveIni` (1287/1308/1324)；`LoadGameNames/SaveGameName` (416/444)；`LoadRecentMarks/SaveRecentMarks` (513/530)；`LoadCoverIds/SaveCoverId` (1497/1518)；`LoadManualGames/SaveManualGame` (1542/1558)；`LoadExtraGamePaths` (2434)；`LoadSteamAppIdCache/PruneNegativeCache` (2593/2618)；`LoadFlingCache/SaveFlingCache` (3035/3057)；`LogDownload` (3429) | ini/txt 散落持久化 | `core::portable` + `core::config` | 统一为 Serde JSON + 备份链（当前→上次→每日）+ schema 版本迁移；旧文件迁移在 `app::migration` 一次性完成，迁移后只读保留旧文件 |
| 2 | `Entry/FlingInfo/FlingFile` 结构；`CleanGameName` (1371)；`SanitizeFileName` (1468)；`NormName` (2452)；`HasCjk` (2263)；`TokenizeWords` (2272)；`FlingNormalize` (3076)；`Initials` (1650)；`FormatSize` (1398)；`FnvHash` (1625)；`IsTrainerFile` (1438) | 模型/命名/清洗 | `core::model` + `core::naming` | 纯函数，单测覆盖；清洗规则 v5.31 行为对齐 |
| 3 | `MatchNorm` (2460)；`NameMatchScore` (2294)；`UnescapeJsonString` (2329)；`CleanHtmlTitle` (2338)；`PickBestAppId` (2347) | 名称匹配/评分 | `core::match` | v5.24 匹配度选优逻辑逐条对齐（"空洞骑士"用例进单测） |
| 4 | `MarkRecent/GetRecentMark` (541/547) + 7 天过期 | 新增/更新徽章 | `core::marks` | 过期计算纯函数化（注入"今天"以便测试） |
| 5 | `SteamSearchAppId` (2359)；`SteamSearchAppIdStoreApi` (2373)；`SteamSearchAppIdStore` (2394)；`SteamChineseName` (2236) | Steam 搜索/中文名 | `core::steam` | 解析/匹配纯逻辑；HTTP 经 `trait Fetcher` 注入，实现在 `app::net`（可测试、可 mock） |
| 6 | `FetchFlingInfo/FetchFlingFiles` 解析部分 (3159/3223)；`GuessExtension` (3248)；`UpdateDateRange` (3794)；`FlingInfo/GetFlingInfo` (576) | FLiNG 页面解析/版本比对 | `core::fling` | 版本比对抽象为 `trait VersionCompare`；下载动作留在 `app` |
| 7 | `GetPlatform` (2416)；`DetectPlatforms` (2651)；`FindGameDir` (2776)；数据源 `SteamInstalledAppIds` (2478)；`EpicInstalledNames` (2528) | 平台检测 | 规则→`core::detect`；原始读取（注册表/AppData/文件扫描）→`platform::win32` | core 只吃 `ScanSnapshot` 纯数据，不碰 Win32 |
| 8 | `FetchMissingCoversQuiet/RecacheAllCovers/FetchMissingCovers/FetchCovers` (921/934/1857/1977)；`TryFetchSteamCover` (2049/2168)；`FetchCoverManual` (2055) | 封面编排/缓存 | 编排→`app::cover`；解码/降采样/占位图→`platform::image` | 限流/重试队列在 `app::sched`；手动输入名称流程保留 |
| 9 | `CheckUpdates` (3089)；`DownloadLatest` (3264)；`DownloadFileCore` (3394)；`FixTrainerExt` (3440) | 更新检查/下载 | 检查编排→`app::update`；下载管线→`app::download` | 进度事件走通道；`_download_log.txt` 迁移为 `data/download_log.jsonl` |
| 10 | `Scan/AddEntry` (1407/1446) | 扫描登记修改器 | `app::scan` + `core::config` | 相对便携根路径映射在此层解析 |
| 11 | `ApplyPalette` (205)；`LoadThemeMode/SystemAppsLight` (1331/1353)；`DarkCombo/DarkVScroll` (1051/29)；`ApplyTitleBar/AddTitleBar` (4354/4373)；`DarkProgressBar/MakeButton/MakeMsgBtn` (4415/1119/4579) | 主题/控件外观 | `platform::theme` + `platform::ui` | 深/浅/跟随系统三态与 macOS 风格配色对齐 |
| 12 | `ShowFiles/ShowTiles` (3887/3954)；`GameListBox/OnDrawItem` (4112/4158)；`DrawCover/DrawPlaceholderTile/DrawAllGamesIcon/RoundedRect/ThumbBitmap/DownscaleCover` (1741/1681/1707/1669/1799/1607)；`MakeTileTip/SyncScrollbars` (555/958) | 双视图绘制 | 视图状态/筛选/置顶排序→`app::state`；绘制→`platform::render` + `platform::ui` | GDI+ → Direct2D+DirectWrite+Composition；胶囊徽章/置灰未安装等视觉逐条对齐 |
| 13 | `DarkMsgForm/MeasureWrapped/DrawIcon` (4462/4537/4606)；`ProgressForm/Report/Finish` (4655/4715/4731)；`ShowFlingInfo` (3456)；`Show*OptionsMenu/AttachGameMenu/EnsureGameSelected` (1809/1825/1841/1183/947) | 弹窗/菜单/进度 | `platform::ui`（原生覆盖层） | 常驻界面不拉 WebView；弹窗仍为原生 D2D 绘制 |
| 14 | `RunSelected/RunEntry/SelectedEntry` (4077/4065/4058)；`OpenFolder/OpenFlingPage` (4095/3366)；`DwmSetWindowAttribute` (1047/4351)；`ReleaseCapture/SendMessage` (4367/4369)；`Main/MainForm` (4768/583) | 进程/Shell/入口 | `platform::shell` + `app::command` | 提权启动修改器走 `runas` 动词（主程序不提权，见坑 1） |
| 15 | （无对应，新增） | CLI/管道/插件/迁移 | `app::automation` + `app::plugin` + `app::migration` + `core::plugin_api` | QuickJS 限定 `plugins/`；`pf.*` 边界见 §6 |

---

## 3. 便携目录结构（Portable-First）

```
<portable-root>/                      # exe 所在目录；启动时探测可写性，只读则降级提示
  TrainerManager.exe                  # app crate 产物
  使用说明.txt
  data/                               # 配置与持久状态（可写探测目标）
    config.json                       # 主配置，含 "schema_version"
    config.backup.json                # 上一次备份
    config.daily/2026-12-21.json      # 每日备份（保留 7 天）
    game_names.json                   # 原 GameNames.txt
    game_paths.json                   # 原 GamePaths.txt 登记
    marks.json                        # 原 _recent_marks.txt（新增/更新徽章）
    fling_cache.json                  # 原 _fling_updates.txt
    steam_apps.json                   # 原 _steam_apps.txt + 负缓存
    cover_ids.json                    # 原 _covers/CoverIds.txt
    manual_games.json                 # 手动获取封面的游戏记录
    download_log.jsonl                # 原 _download_log.txt
  cache/
    covers/<game-key>.img             # 封面缓存（解码在 platform::image）
    webview2_<hash8>/                 # WebView2 user_data_folder（每实例隔离）
  plugins/
    plugins.json                      # 插件清单（名称/入口/权限声明）
    <name>.pf.js                      # QuickJS 插件，仅本目录内加载
  <修改器目录>                        # 默认 D:\Trainer 或登记路径
```

**修改器目录兼容与盘符漂移**：`config.json` 中每个登记目录存双形态
`{"absolute": "D:\\Trainer", "portable_rel": "…相对 portable-root…"}`。
启动时若 `absolute` 不存在（U 盘盘符变化），依次尝试 `portable_rel`、
已登记盘符列表；都失败才提示重选，不静默改配置。

**只读降级**：`data/` 不可写 → 只读模式：配置只读、WebView2 面板原生降级、
提示一次；绝不静默丢数据。

---

## 4. Cargo workspace 与 Crate 依赖

### 4.1 布局

```
trainermanager-rs/
  Cargo.toml                # [workspace]，统一依赖版本
  crates/
    core/                   # tm-core   （严禁 Win32/UI/WebView2）
    platform/               # tm-platform
    app/                    # tm-app（bin: TrainerManager.exe）
  build.ps1                 # 便携打包脚本（阶段 4 交付）
```

### 4.2 依赖（版本以阶段 2 的 Cargo.lock 为准）

| Crate | 依赖 | 用途 |
|---|---|---|
| `tm-core` | serde, serde_json, thiserror, chrono, sha2, url, regex-lite(手写分词) | 模型/纯逻辑/配置/匹配/比对抽象/插件 API trait |
| `tm-platform` | windows(Features: Win32_UI_*, Win32_Globalization, Graphics_Direct2D_*, Graphics_DirectWrite_*, UI_Composition_*, Win32_Dwm, Win32_Pipes, Win32_Shell, Win32_Registry), embed-resource, image(webp/jpg 解码), webview2-com | Win32/COM/Shell/托盘交互、D2D 渲染、WebView2 宿主、管道底层、清单嵌入 |
| `tm-app` | tokio(rt-multi-thread), reqwest(rustls-tls), clap, crossbeam-channel, rquickjs, serde | 状态机/调度/下载管线/CLI+管道服务端/QuickJS 插件 |

依赖方向：`app → platform → core`、`app → core`；**core 不依赖任何上层**。

### 4.3 线程模型

```
tokio 工作线程:  FLiNG/Steam 抓取、下载、扫描 IO   → 只产出不可变 Result<T>
      │  mpsc/oneshot 通道（事件：进度/结果/错误）
      ▼
主线程(消息泵):  输入、WebView2 宿主、视图模型应用
      │  快照（Arc<snapshot>，COW 写时复制）
      ▼
渲染:  D2D+DirectWrite+Composition，设备丢失→仅重建渲染资源
```

规则：UI 状态只被主线程写；渲染只读快照；网络永不回调 UI 对象。

---

## 5. CLI 与命名管道接口（JSON Schema）

### 5.1 管道名

`\\.\pipe\TrainerManager_<hash8>`，`hash8 = sha256(lower(portable-root 绝对路径))[0..8]`。
CLI 与 GUI 同根互连；不同目录多开互不串扰；显式 DACL 兼容同用户提权实例（坑 1）。

### 5.2 CLI（clap，tm-app bin 子命令）

`TrainerManager.exe scan | check-updates | download | list-outdated | set-dir | serve`
（`serve` 为隐藏 GUI 子命令，供管道服务端自动拉起实例）。

### 5.3 请求/响应信封

```json
{
  "request_id": "uuid",
  "cmd": "scan | check-updates | download | list-outdated | set-dir | ping",
  "args": { }
}
```
```json
{
  "request_id": "uuid",
  "ok": true,
  "data": { },
  "error": null
}
```
错误时 `ok=false, error={"code":"…","message":"…"}`；
异步命令另推事件消息 `{"event":"progress","request_id":…,"done":n,"total":m,"msg":"…"}`。

### 5.4 各命令 args/data（JSON Schema draft-07 摘要）

| cmd | args | data |
|---|---|---|
| `ping` | `{}` | `{version, portable_root, writable}` |
| `scan` | `{kind:"platform"|"covers"|"all", installed_only?:bool}` | `{scanned:int, marked:[{game,platform}]}` |
| `check-updates` | `{installed_only:bool}` | `{outdated:[{game,en,fling_date,local_date,files_new:int}]}` |
| `download` | `{game?:string, all_outdated?:bool, dry_run?:bool}` | `{downloaded:[…], failed:[{game,reason}]}` |
| `list-outdated` | `{}` | 同 `check-updates`（读缓存不联网） |
| `set-dir` | `{trainer_dir?:string, install_dirs?:[string], portable_rel?:bool}` | `{trainer_dir, install_dirs}` |

---

## 6. WebView2 postMessage 协议与 `pf.*` 权限边界

### 6.1 消息格式（强类型，JS 侧无直接宿主对象）

web→host：`{"type":"host.request","req_id":…,"api":"pf.xxx","payload":{…}}`
host→web：`{"type":"host.response","req_id":…,"ok":bool,"data":…}`
host→web：`{"type":"host.event","event":"scan.progress|download.progress|config.changed|theme.changed","payload":{…}}`

### 6.2 `pf.*` 方法与权限分级（默认拒绝）

| 方法 | 设置页 | 插件面板 | 说明 |
|---|---|---|---|
| `pf.host.info` | ✅ | ✅(只读) | 版本/portable-root/主题 |
| `pf.config.get` / `pf.config.set` | ✅ | ❌ | set 仅白名单键（theme、dirs、names 编辑） |
| `pf.games.list` / `pf.game.get` | ✅ | ✅ | 读模型 |
| `pf.covers.search` / `pf.covers.fetch` | ✅ | ✅ | 触发封面抓取，进度走 event |
| `pf.platforms.scan` / `pf.updates.check` | ✅ | ✅ | 只读检查 |
| `pf.updates.download` | ✅ | ❌ | 下载需设置页 |
| `pf.dirs.get` / `pf.dirs.set` | ✅ | ❌ | set 宿主二次确认弹窗 |
| `pf.trainer.run` | ✅(宿主确认) | ❌ | 宿主弹确认，web 不可绕过 |
| `pf.shell.open` | ✅ | ✅ | **域名白名单**：flingtrainer.com / store.steampowered.com / help 本地页；禁 file:// 与任意进程 |

**不暴露**：任意文件读写、注册表、原始管道控制、白名单外进程启动。
插件清单 `plugins.json` 中声明所需 `pf.*`，越权调用返回 `error.code=denied` 并记日志。

### 6.3 生命周期

面板按需 `EnsureCoreWebView2Environment`（user_data_folder 隔离，§3）；
页面退出/程序退出时 `Close()` + 杀浏览器子进程 + 清理临时锁文件；
只读模式下 WebView2 面板降级为原生表单。

---

## 7. 阶段验收标准（摘要）

- **阶段 1（本文档）**：契约冻结；映射表覆盖 137 个方法无遗漏。
- **阶段 2**：`tm-core` 全模块 + 单测（命名清洗、匹配评分、7 天过期、FLiNG 比对、
  配置备份回退、便携路径解析含盘符漂移用例）。
- **阶段 3**：`tm-platform` 窗口/Composition/D2D 骨架跑通双视图绘制；封面解码；
  设备丢失注入测试可恢复；清单嵌入生效（PerMonitorV2 在 200% 下清晰）。
- **阶段 4**：网络管线、CLI/管道服务端（ping 往返 < 50ms）、WebView2 设置页宿主、
  旧配置一键迁移、`build.ps1` 产出 `TrainerManager-vX.Y.Z-portable.zip` 且解压即用。