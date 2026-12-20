# 修改器管理器（Trainer Manager）

一个单文件 C# WinForms 游戏修改器管理工具，当前版本 **v5.33**。
用于集中管理、下载、启动 FLiNG 等来源的游戏修改器，自动扫描登记、获取封面、检测更新。

## 功能特性

- 游戏列表：中文名 + 英文名双语显示，封面图标视图（全部游戏）/ 修改器文件列表两种视图
- 平台安装检测：自动识别 Steam / Epic / 本机自定义安装（PC 标记）
- 修改器更新检测：联网比对 FLiNG 页面，可只检查已安装游戏或全部游戏；
  有新版本的游戏显示徽章并置顶，支持直接下载更新
- 游戏封面：从 Steam 自动获取（中英名称互备、商店搜索兜底），支持手动输入名称获取
- 新增/更新标识：下载过的游戏显示绿色"新增"/橙色"更新"胶囊徽章（7 天有效）
- 目录管理：修改器存放目录、游戏安装目录登记
- 深色/浅色主题，跟随系统外观

## 运行环境

- Windows 10 / 11（系统自带 .NET Framework 4.8，免安装）
- Windows 7 / 8 需先安装 .NET Framework 4.8

## 编译

仓库根目录执行：

```powershell
powershell -NoProfile -ExecutionPolicy Bypass -File build.ps1
```

也可直接用 csc 单文件编译（无需项目文件）：

```powershell
csc /nologo /target:winexe /win32manifest:app.manifest ^
    /r:System.Windows.Forms.dll /r:System.Drawing.dll /r:System.Core.dll ^
    /out:TrainerManager.exe TrainerManager.cs
```

产物在 `bin\` 目录（`*.exe` 不入库，发布包请自行命名版本号）。

## 目录说明

| 文件 | 说明 |
| --- | --- |
| `TrainerManager.cs` | 全部程序源码（单文件，约 4800 行） |
| `app.manifest` | 应用程序清单（DPI、执行级别等） |
| `build.ps1` | 一键编译脚本 |
| `docs\使用说明.txt` | 用户帮助文件，随发布包一起分发 |
| `CHANGELOG.md` | 各版本更新日志（倒序） |

版本更新内容见 [CHANGELOG.md](CHANGELOG.md)。

## 使用说明

见 [docs/使用说明.txt](docs/使用说明.txt)。运行时需要一个存放修改器的目录，
程序首次运行默认为 `D:\Trainer`，可在界面"目录选择"中修改。

## 许可

个人工具，仅供学习交流使用。